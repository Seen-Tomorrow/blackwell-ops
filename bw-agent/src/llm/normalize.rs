//! Streamed tool-call coalescing & defensive GGUF output normalization.
//!
//! Handles real-world quirks across Qwen, GLM, DeepSeek, Gemma, and GPT-OSS
//! GGUF templates:
//! - Missing or empty `id` on continuation deltas -> deterministic fallback ID
//! - Split argument JSON chunks -> accumulated cleanly per `index`
//! - Leaked raw `<tool_call>{...}</tool_call>` blocks when `tool_calls` is empty

use crate::llm::ToolCallRecord;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Default)]
pub struct ToolCallAccumulator {
    by_index: BTreeMap<usize, PartialToolCall>,
}

#[derive(Debug, Default)]
struct PartialToolCall {
    id: String,
    name: String,
    arguments: String,
}

impl ToolCallAccumulator {
    pub fn push_delta(
        &mut self,
        index: usize,
        id: Option<&str>,
        name: Option<&str>,
        arguments_chunk: Option<&str>,
    ) {
        let entry = self.by_index.entry(index).or_default();
        if let Some(id_val) = id.map(str::trim).filter(|s| !s.is_empty()) {
            if entry.id.is_empty() {
                entry.id = id_val.to_string();
            }
        }
        if let Some(name_val) = name.map(str::trim).filter(|s| !s.is_empty()) {
            entry.name.push_str(name_val);
        }
        if let Some(arg_val) = arguments_chunk {
            entry.arguments.push_str(arg_val);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.by_index.is_empty()
    }

    pub fn finish(self, step_index: u32) -> Vec<ToolCallRecord> {
        self.by_index
            .into_iter()
            .filter_map(|(idx, part)| {
                let name = part.name.trim().to_string();
                if name.is_empty() {
                    return None;
                }
                let id = if part.id.trim().is_empty() {
                    format!("call_{step_index}_{idx}")
                } else {
                    part.id
                };
                let args = if part.arguments.trim().is_empty() {
                    "{}".to_string()
                } else {
                    part.arguments
                };
                Some(ToolCallRecord {
                    id,
                    name,
                    arguments: args,
                })
            })
            .collect()
    }
}

/// Fallback parser invoked ONLY when structured `tool_calls` is empty and
/// assistant text contains raw `<tool_call>{...}</tool_call>` tags leaked by a
/// GGUF chat template. Returns `(cleaned_text, recovered_calls)`.
pub fn try_recover_raw_tool_calls(text: &str, step_index: u32) -> Option<(String, Vec<ToolCallRecord>)> {
    if !text.contains("<tool_call>") {
        return None;
    }

    let mut recovered = Vec::new();
    let mut cleaned = String::with_capacity(text.len());
    let mut cursor = 0usize;
    let mut call_idx = 0usize;

    while let Some(rel_start) = text[cursor..].find("<tool_call>") {
        let tag_start = cursor + rel_start;
        cleaned.push_str(&text[cursor..tag_start]);
        let body_start = tag_start + "<tool_call>".len();
        let Some(rel_end) = text[body_start..].find("</tool_call>") else {
            // Unclosed tag: keep remaining text untouched.
            cleaned.push_str(&text[tag_start..]);
            cursor = text.len();
            break;
        };
        let body_end = body_start + rel_end;
        let raw_body = text[body_start..body_end].trim();

        if let Some(call) = parse_raw_tool_call_json(raw_body, step_index, call_idx) {
            recovered.push(call);
            call_idx += 1;
        } else {
            // Not valid tool call JSON; preserve original block.
            cleaned.push_str(&text[tag_start..body_end + "</tool_call>".len()]);
        }
        cursor = body_end + "</tool_call>".len();
    }

    if cursor < text.len() {
        cleaned.push_str(&text[cursor..]);
    }

    if recovered.is_empty() {
        None
    } else {
        Some((cleaned.trim().to_string(), recovered))
    }
}

fn parse_raw_tool_call_json(raw: &str, step_index: u32, idx: usize) -> Option<ToolCallRecord> {
    let val: Value = serde_json::from_str(raw).ok()?;
    let obj = val.as_object()?;
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let args_val = obj
        .get("arguments")
        .or_else(|| obj.get("parameters"))
        .cloned()
        .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
    let arguments = match args_val {
        Value::String(s) => s,
        other => serde_json::to_string(&other).ok()?,
    };
    Some(ToolCallRecord {
        id: format!("call_rec_{step_index}_{idx}"),
        name,
        arguments,
    })
}

/// Parses a tool call's raw JSON argument string, stripping optional surrounding
/// markdown fences if a model accidentally wrapped JSON in ```json ... ```.
pub fn parse_tool_arguments(raw: &str) -> Result<Value, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Value::Object(serde_json::Map::new()));
    }
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        return Ok(v);
    }
    // Strip a single outer ```json ... ``` fence if present.
    if let Some(inner) = strip_json_fence(trimmed) {
        if let Ok(v) = serde_json::from_str::<Value>(inner) {
            return Ok(v);
        }
    }
    serde_json::from_str::<Value>(trimmed).map_err(|e| format!("Invalid tool arguments JSON: {e}"))
}

fn strip_json_fence(s: &str) -> Option<&str> {
    let rest = s.strip_prefix("```")?;
    let nl = rest.find('\n')?;
    let body = &rest[nl + 1..];
    let body = body.strip_suffix("```")?.trim();
    Some(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesces_chunked_tool_calls_with_missing_id() {
        let mut acc = ToolCallAccumulator::default();
        acc.push_delta(0, Some(""), Some("read_file"), Some("{\"path\":"));
        acc.push_delta(0, None, None, Some("\"src/lib.rs\"}"));
        acc.push_delta(1, Some("call_abc"), Some("grep_search"), Some("{\"pattern\":\"fn main\"}"));
        let calls = acc.finish(3);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].id, "call_3_0");
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments, "{\"path\":\"src/lib.rs\"}");
        assert_eq!(calls[1].id, "call_abc");
        assert_eq!(calls[1].name, "grep_search");
    }

    #[test]
    fn recovers_leaked_tool_call_tags() {
        let raw = "Let me check.\n<tool_call>{\"name\":\"read_file\",\"arguments\":{\"path\":\"Cargo.toml\"}}</tool_call>";
        let (clean, calls) = try_recover_raw_tool_calls(raw, 1).expect("should recover");
        assert_eq!(clean, "Let me check.");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "read_file");
        let parsed = parse_tool_arguments(&calls[0].arguments).unwrap();
        assert_eq!(parsed["path"], "Cargo.toml");
    }

    #[test]
    fn strips_markdown_json_fence_on_arguments() {
        let fenced = "```json\n{\"path\":\"README.md\"}\n```";
        let v = parse_tool_arguments(fenced).unwrap();
        assert_eq!(v["path"], "README.md");
    }
}
