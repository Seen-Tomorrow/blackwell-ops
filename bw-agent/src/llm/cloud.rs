//! Frontier Cloud `ModelClient` (`OpenAI`, `Anthropic`, `Gemini`) over
//! streaming SSE using the existing `reqwest` HTTP stack (zero extra crates).
//!
//! Pure request-encoding (`build_*_request_body`) and SSE chunk-parsing
//! (`parse_*_sse_chunk`) helpers are kept public and side-effect free so they
//! can be unit-tested deterministically without network access.

use crate::llm::llama::encode_messages as encode_openai_messages;
use crate::llm::media::{self, MediaAttachment, MediaKind};
use crate::llm::{
    BoxFuture, ChatMessage, LlmError, LlmEvent, LlmEventStream, LlmRequest, LlmUsage, ModelCaps,
    ModelClient, ModelProviderKind, ToolSchema,
};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::OnceLock;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteModelInfo {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    pub vision: bool,
    pub audio: bool,
}

const OPENAI_NON_CHAT_TOKENS: &[&str] = &[
    "text-embedding",
    "embedding",
    "whisper",
    "tts",
    "dall-e",
    "moderation",
    "babbage",
    "davinci",
    "omni-moderation",
    "sora",
    "gpt-image",
    "chatgpt-image",
    "transcribe",
    "realtime",
];

fn is_openai_chat_model(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    !OPENAI_NON_CHAT_TOKENS.iter().any(|tok| lower.contains(tok))
}

pub fn parse_openai_models_response(body: &Value) -> Vec<RemoteModelInfo> {
    let Some(items) = body.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        let Some(id) = item
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if !is_openai_chat_model(id) {
            continue;
        }
        if !seen.insert(id.to_string()) {
            continue;
        }
        let lower = id.to_ascii_lowercase();
        let vision = lower.contains("gpt-4")
            || lower.contains("gpt-5")
            || lower.contains("o1")
            || lower.contains("o3")
            || lower.contains("o4")
            || lower.contains("vision");
        let audio = lower.contains("audio");
        out.push(RemoteModelInfo {
            id: id.to_string(),
            display_name: None,
            context_window: item.get("context_window").and_then(Value::as_u64),
            vision,
            audio,
        });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

pub fn parse_anthropic_models_response(body: &Value) -> Vec<RemoteModelInfo> {
    let Some(items) = body.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        let Some(id) = item
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if !seen.insert(id.to_string()) {
            continue;
        }
        let display_name = item
            .get("display_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        out.push(RemoteModelInfo {
            id: id.to_string(),
            display_name,
            context_window: item.get("max_input_tokens").and_then(Value::as_u64),
            vision: true,
            audio: false,
        });
    }
    out
}

pub fn parse_gemini_models_response(body: &Value) -> Vec<RemoteModelInfo> {
    let Some(items) = body.get("models").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        let supports_generate = item
            .get("supportedGenerationMethods")
            .and_then(Value::as_array)
            .is_some_and(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .any(|m| m == "generateContent")
            });
        if !supports_generate {
            continue;
        }
        let Some(raw_name) = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let id = raw_name.strip_prefix("models/").unwrap_or(raw_name).trim();
        if id.is_empty() || !seen.insert(id.to_string()) {
            continue;
        }
        let display_name = item
            .get("displayName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        out.push(RemoteModelInfo {
            id: id.to_string(),
            display_name,
            context_window: item.get("inputTokenLimit").and_then(Value::as_u64),
            vision: true,
            audio: true,
        });
    }
    out
}

/// Enumerates live models from the remote provider API without hardcoding model IDs.
/// Never includes `api_key` in returned error strings.
pub async fn list_remote_models(
    kind: ModelProviderKind,
    base_url: &str,
    api_key: &str,
) -> Result<Vec<RemoteModelInfo>, LlmError> {
    if kind == ModelProviderKind::LocalLlama {
        return Err(LlmError::new(
            "list_remote_models does not support LocalLlama",
        ));
    }
    let base = base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(LlmError::new("list_remote_models requires a non-empty base URL"));
    }
    let key = api_key.trim();
    if key.is_empty() {
        return Err(LlmError::new("list_remote_models requires a non-empty API key"));
    }

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| LlmError::new(format!("Model enumeration HTTP client failed: {e}")))?;

    let req = match kind {
        ModelProviderKind::CloudOpenAi => client
            .get(format!("{base}/models"))
            .bearer_auth(key),
        ModelProviderKind::CloudAnthropic => client
            .get(format!("{base}/models?limit=100"))
            .header("x-api-key", key)
            .header("anthropic-version", ANTHROPIC_API_VERSION),
        ModelProviderKind::CloudGemini => client
            .get(format!("{base}/models?pageSize=100"))
            .header("x-goog-api-key", key),
        ModelProviderKind::LocalLlama => unreachable!(),
    };

    let resp = req.send().await.map_err(|e| {
        let safe_msg = e.to_string().replace(key, "[REDACTED]");
        LlmError::new(format!("Failed to list remote models: {safe_msg}"))
    })?;
    let status = resp.status();
    if !status.is_success() {
        let snippet = resp
            .text()
            .await
            .unwrap_or_default()
            .replace(key, "[REDACTED]");
        let short = if snippet.len() > 240 {
            format!("{}…", &snippet[..crate::tools::digest::floor_char_boundary(&snippet, 240)])
        } else {
            snippet
        };
        return Err(LlmError {
            message: format!("Remote models API returned HTTP {status}: {}", short.trim()),
            cancelled: false,
            status_code: Some(status.as_u16()),
        });
    }
    let body: Value = resp
        .json()
        .await
        .map_err(|e| LlmError::new(format!("Failed to parse remote models JSON: {e}")))?;

    let models = match kind {
        ModelProviderKind::CloudOpenAi => parse_openai_models_response(&body),
        ModelProviderKind::CloudAnthropic => parse_anthropic_models_response(&body),
        ModelProviderKind::CloudGemini => parse_gemini_models_response(&body),
        ModelProviderKind::LocalLlama => unreachable!(),
    };
    if models.is_empty() {
        return Err(LlmError::new("Remote provider returned no compatible chat models"));
    }
    Ok(models)
}

const ANTHROPIC_API_VERSION: &str = "2023-06-01";
const ANTHROPIC_DEFAULT_MAX_TOKENS: u32 = 8192;

fn shared_cloud_client() -> Result<reqwest::Client, LlmError> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .pool_max_idle_per_host(16)
                .tcp_nodelay(true)
                .build()
                .map_err(|e| format!("Cloud HTTP client init failed: {e}"))
        })
        .clone()
        .map_err(LlmError::new)
}

#[derive(Clone)]
pub struct RemoteApiClient {
    kind: ModelProviderKind,
    base_url: String,
    api_key: String,
    default_model: String,
    http: reqwest::Client,
    caps: ModelCaps,
}

impl RemoteApiClient {
    /// Creates a streaming Frontier Cloud client for OpenAI, Anthropic, or Gemini.
    /// Rejects `ModelProviderKind::LocalLlama`, empty `api_key`, or empty `base_url`.
    pub fn new(
        kind: ModelProviderKind,
        base_url: String,
        api_key: String,
        default_model: String,
        max_ctx: u64,
    ) -> Result<Self, LlmError> {
        if kind == ModelProviderKind::LocalLlama {
            return Err(LlmError::new(
                "RemoteApiClient does not support LocalLlama; use LlamaServerClient",
            ));
        }
        let api_key = api_key.trim().to_string();
        if api_key.is_empty() {
            return Err(LlmError::new("RemoteApiClient requires a non-empty API key"));
        }
        let base_url = base_url.trim().trim_end_matches('/').to_string();
        if base_url.is_empty() {
            return Err(LlmError::new("RemoteApiClient requires a non-empty base URL"));
        }
        let http = shared_cloud_client()?;
        let caps = ModelCaps {
            max_ctx,
            supports_slot_pinning: false,
            supports_cache_prompt: false,
            reasoning_levels: Vec::new(),
            supports_thinking_toggle: false,
            vision: false,
            video: false,
            audio: false,
            kind,
        };
        Ok(Self {
            kind,
            base_url,
            api_key,
            default_model: default_model.trim().to_string(),
            http,
            caps,
        })
    }

    /// Overrides modality/reasoning capabilities while enforcing cloud invariants
    /// (`supports_slot_pinning = false`, `supports_cache_prompt = false`, matching `kind`).
    pub fn with_caps(mut self, mut caps: ModelCaps) -> Self {
        caps.supports_slot_pinning = false;
        caps.supports_cache_prompt = false;
        caps.kind = self.kind;
        self.caps = caps;
        self
    }

    pub fn kind(&self) -> ModelProviderKind {
        self.kind
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn default_model(&self) -> &str {
        &self.default_model
    }

    pub fn endpoint_url(&self, model: &str) -> String {
        let effective = resolve_model_name(model, &self.default_model);
        match self.kind {
            ModelProviderKind::CloudOpenAi => format!("{}/chat/completions", self.base_url),
            ModelProviderKind::CloudAnthropic => format!("{}/messages", self.base_url),
            ModelProviderKind::CloudGemini => {
                format!("{}/models/{effective}:streamGenerateContent?alt=sse", self.base_url)
            }
            ModelProviderKind::LocalLlama => format!("{}/v1/chat/completions", self.base_url),
        }
    }
}

fn resolve_model_name<'a>(requested: &'a str, default_model: &'a str) -> &'a str {
    let trimmed = requested.trim();
    if !trimmed.is_empty() {
        trimmed
    } else {
        default_model.trim()
    }
}

fn has_disk_backed_media(messages: &[ChatMessage], caps: &ModelCaps) -> bool {
    let needs_disk = |att: &MediaAttachment| {
        if att.source.starts_with("data:") {
            return false;
        }
        match att.kind {
            MediaKind::Image => caps.vision,
            MediaKind::Video => caps.video,
            MediaKind::Audio => caps.audio,
        }
    };
    messages.iter().any(|m| match m {
        ChatMessage::User { attachments, .. } | ChatMessage::Tool { attachments, .. } => {
            attachments.iter().any(needs_disk)
        }
        _ => false,
    })
}

fn parse_tool_args_object(raw: &str) -> Value {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return json!({});
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Object(map)) => Value::Object(map),
        Ok(other) => json!({ "value": other }),
        Err(_) => json!({ "raw": raw }),
    }
}

fn attachment_supported(kind: MediaKind, caps: &ModelCaps) -> bool {
    match kind {
        MediaKind::Image => caps.vision,
        MediaKind::Video => caps.video,
        MediaKind::Audio => caps.audio,
    }
}

fn build_request_body_for_kind(
    kind: ModelProviderKind,
    req: &LlmRequest,
    caps: &ModelCaps,
    default_model: &str,
) -> Result<Value, LlmError> {
    match kind {
        ModelProviderKind::CloudOpenAi => build_openai_request_body(req, caps, default_model),
        ModelProviderKind::CloudAnthropic => build_anthropic_request_body(req, caps, default_model),
        ModelProviderKind::CloudGemini => build_gemini_request_body(req, caps),
        ModelProviderKind::LocalLlama => Err(LlmError::new("LocalLlama is not a cloud provider")),
    }
}

// ---------------------------------------------------------------------------
// OpenAI Chat Completions API
// ---------------------------------------------------------------------------

pub fn build_openai_request_body(
    req: &LlmRequest,
    caps: &ModelCaps,
    default_model: &str,
) -> Result<Value, LlmError> {
    let model = resolve_model_name(&req.model, default_model);
    if model.is_empty() {
        return Err(LlmError::new("OpenAI request requires a non-empty model"));
    }

    let mut body = Map::new();
    body.insert("model".into(), json!(model));
    body.insert("stream".into(), json!(true));
    body.insert("stream_options".into(), json!({ "include_usage": true }));

    if let Some(ref effort) = req.reasoning_effort {
        let trimmed = effort.trim();
        if !trimmed.is_empty()
            && !trimmed.eq_ignore_ascii_case("none")
            && !trimmed.eq_ignore_ascii_case("off")
        {
            body.insert("reasoning_effort".into(), json!(trimmed));
        }
    }
    if let Some(temp) = req.temperature {
        body.insert("temperature".into(), json!(temp));
    }
    if let Some(top_p) = req.top_p {
        body.insert("top_p".into(), json!(top_p));
    }
    if let Some(max_tokens) = req.max_tokens {
        body.insert("max_tokens".into(), json!(max_tokens));
    }

    body.insert(
        "messages".into(),
        Value::Array(encode_openai_messages(&req.messages, caps)?),
    );

    if !req.tools.is_empty() {
        let tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    }
                })
            })
            .collect();
        body.insert("tools".into(), Value::Array(tools));
        body.insert("tool_choice".into(), json!("auto"));
    }

    Ok(Value::Object(body))
}

pub fn parse_openai_sse_chunk(data: &str) -> Result<Vec<LlmEvent>, LlmError> {
    let trimmed = data.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    if trimmed == "[DONE]" {
        return Ok(vec![LlmEvent::Done {
            finish_reason: None,
        }]);
    }

    let val: Value = serde_json::from_str(trimmed)
        .map_err(|e| LlmError::new(format!("Malformed OpenAI SSE chunk JSON: {e}")))?;

    if let Some(err) = val.get("error") {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| err.to_string());
        return Err(LlmError::new(format!("OpenAI error: {msg}")));
    }

    let mut events = Vec::new();

    if let Some(choice) = val.get("choices").and_then(Value::as_array).and_then(|a| a.first()) {
        if let Some(delta) = choice.get("delta") {
            if let Some(reasoning) = delta
                .get("reasoning_content")
                .or_else(|| delta.get("reasoning"))
                .and_then(Value::as_str)
            {
                if !reasoning.is_empty() {
                    events.push(LlmEvent::ReasoningDelta(reasoning.to_string()));
                }
            }
            if let Some(content) = delta.get("content").and_then(Value::as_str) {
                if !content.is_empty() {
                    events.push(LlmEvent::TextDelta(content.to_string()));
                }
            }
            if let Some(tcs) = delta.get("tool_calls").and_then(Value::as_array) {
                for tc in tcs {
                    let index = tc.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                    let id = tc.get("id").and_then(Value::as_str).map(str::to_string);
                    let func = tc.get("function");
                    let name = func
                        .and_then(|f| f.get("name"))
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    let arguments_chunk = func
                        .and_then(|f| f.get("arguments"))
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    events.push(LlmEvent::ToolCallDelta {
                        index,
                        id,
                        name,
                        arguments_chunk,
                    });
                }
            }
        }
        if let Some(fr) = choice.get("finish_reason").and_then(Value::as_str) {
            if !fr.is_empty() {
                events.push(LlmEvent::Done {
                    finish_reason: Some(fr.to_string()),
                });
            }
        }
    }

    if let Some(usage) = val.get("usage").and_then(Value::as_object) {
        let prompt_tokens = usage.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0);
        let completion_tokens = usage
            .get("completion_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let cached_tokens = usage
            .get("prompt_tokens_details")
            .and_then(|d| d.get("cached_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let reasoning_tokens = usage
            .get("completion_tokens_details")
            .and_then(|d| d.get("reasoning_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        events.push(LlmEvent::Usage(LlmUsage {
            prompt_tokens,
            cached_tokens,
            completion_tokens,
            reasoning_tokens,
        }));
    }

    Ok(events)
}

// ---------------------------------------------------------------------------
// Anthropic Messages API
// ---------------------------------------------------------------------------

fn encode_anthropic_media_block(
    att: &MediaAttachment,
    caps: &ModelCaps,
    is_latest: bool,
) -> Result<(Option<Value>, Option<String>), LlmError> {
    if !attachment_supported(att.kind, caps) || att.kind != MediaKind::Image {
        return Ok((
            None,
            Some(format!(
                "[attachment omitted: {} ({}, {}) — not supported for Anthropic messages]",
                att.name,
                att.mime,
                media::format_human_bytes(att.size_bytes)
            )),
        ));
    }
    match media::attachment_to_base64(att) {
        Ok(data) => Ok((
            Some(json!({
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": att.mime,
                    "data": data,
                }
            })),
            Some(media::format_attachment_metadata_line(att)),
        )),
        Err(e) => {
            if is_latest {
                Err(LlmError::new(format!(
                    "Failed to load attachment '{}': {e}",
                    att.name
                )))
            } else {
                Ok((
                    None,
                    Some(format!(
                        "[attachment unavailable on disk: {} ({})]",
                        att.name, att.source
                    )),
                ))
            }
        }
    }
}

pub fn build_anthropic_request_body(
    req: &LlmRequest,
    caps: &ModelCaps,
    default_model: &str,
) -> Result<Value, LlmError> {
    let model = resolve_model_name(&req.model, default_model);
    if model.is_empty() {
        return Err(LlmError::new("Anthropic request requires a non-empty model"));
    }

    let last_user_idx = req
        .messages
        .iter()
        .rposition(|m| matches!(m, ChatMessage::User { .. }));
    let last_non_tool_idx = req
        .messages
        .iter()
        .rposition(|m| !matches!(m, ChatMessage::Tool { .. }));

    let mut system_parts: Vec<String> = Vec::new();
    let mut messages: Vec<Value> = Vec::new();
    let mut pending_tool_results: Vec<Value> = Vec::new();

    let flush_tool_results = |pending: &mut Vec<Value>, out: &mut Vec<Value>| {
        if !pending.is_empty() {
            out.push(json!({
                "role": "user",
                "content": std::mem::take(pending),
            }));
        }
    };

    for (idx, msg) in req.messages.iter().enumerate() {
        match msg {
            ChatMessage::System { content } => {
                if !content.trim().is_empty() {
                    system_parts.push(content.clone());
                }
            }
            ChatMessage::User {
                content,
                attachments,
            } => {
                flush_tool_results(&mut pending_tool_results, &mut messages);
                if attachments.is_empty() {
                    messages.push(json!({
                        "role": "user",
                        "content": content,
                    }));
                } else {
                    let is_latest = last_user_idx == Some(idx);
                    let mut blocks = Vec::new();
                    let mut meta_lines = Vec::new();
                    for att in attachments {
                        let (block, meta) = encode_anthropic_media_block(att, caps, is_latest)?;
                        if let Some(b) = block {
                            blocks.push(b);
                        }
                        if let Some(m) = meta {
                            meta_lines.push(m);
                        }
                    }
                    let text = if !content.is_empty() && !meta_lines.is_empty() {
                        format!("{content}\n\n{}", meta_lines.join("\n"))
                    } else if !meta_lines.is_empty() {
                        meta_lines.join("\n")
                    } else {
                        content.clone()
                    };
                    if !text.is_empty() {
                        blocks.push(json!({ "type": "text", "text": text }));
                    }
                    messages.push(json!({
                        "role": "user",
                        "content": blocks,
                    }));
                }
            }
            ChatMessage::Assistant {
                content,
                reasoning_content,
                tool_calls,
            } => {
                flush_tool_results(&mut pending_tool_results, &mut messages);
                let mut blocks = Vec::new();
                if let Some(reasoning) = reasoning_content {
                    if !reasoning.is_empty() {
                        blocks.push(json!({
                            "type": "thinking",
                            "thinking": reasoning,
                        }));
                    }
                }
                if let Some(text) = content {
                    if !text.is_empty() {
                        blocks.push(json!({
                            "type": "text",
                            "text": text,
                        }));
                    }
                }
                for tc in tool_calls {
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": tc.id,
                        "name": tc.name,
                        "input": parse_tool_args_object(&tc.arguments),
                    }));
                }
                if blocks.is_empty() {
                    blocks.push(json!({ "type": "text", "text": "" }));
                }
                messages.push(json!({
                    "role": "assistant",
                    "content": blocks,
                }));
            }
            ChatMessage::Tool {
                tool_call_id,
                name: _,
                content,
                attachments,
            } => {
                let is_latest = last_non_tool_idx.map_or(true, |i| idx > i);
                if attachments.is_empty() {
                    pending_tool_results.push(json!({
                        "type": "tool_result",
                        "tool_use_id": tool_call_id,
                        "content": content,
                    }));
                } else {
                    let mut blocks = Vec::new();
                    let mut meta_lines = Vec::new();
                    for att in attachments {
                        let (block, meta) = encode_anthropic_media_block(att, caps, is_latest)?;
                        if let Some(b) = block {
                            blocks.push(b);
                        }
                        if let Some(m) = meta {
                            meta_lines.push(m);
                        }
                    }
                    let text = if !content.is_empty() && !meta_lines.is_empty() {
                        format!("{content}\n\n{}", meta_lines.join("\n"))
                    } else if !meta_lines.is_empty() {
                        meta_lines.join("\n")
                    } else {
                        content.clone()
                    };
                    if !text.is_empty() {
                        blocks.insert(0, json!({ "type": "text", "text": text }));
                    }
                    pending_tool_results.push(json!({
                        "type": "tool_result",
                        "tool_use_id": tool_call_id,
                        "content": blocks,
                    }));
                }
            }
        }
    }
    flush_tool_results(&mut pending_tool_results, &mut messages);

    let mut body = Map::new();
    body.insert("model".into(), json!(model));
    body.insert("stream".into(), json!(true));
    body.insert(
        "max_tokens".into(),
        json!(req.max_tokens.unwrap_or(ANTHROPIC_DEFAULT_MAX_TOKENS)),
    );
    if !system_parts.is_empty() {
        body.insert("system".into(), json!(system_parts.join("\n\n")));
    }
    if let Some(temp) = req.temperature {
        body.insert("temperature".into(), json!(temp));
    }
    if let Some(top_p) = req.top_p {
        body.insert("top_p".into(), json!(top_p));
    }
    if req.enable_thinking == Some(true) {
        if let Some(budget) = req.reasoning_budget_tokens {
            if budget > 0 {
                body.insert(
                    "thinking".into(),
                    json!({ "type": "enabled", "budget_tokens": budget }),
                );
            }
        }
    }
    body.insert("messages".into(), Value::Array(messages));
    if !req.tools.is_empty() {
        let tools: Vec<Value> = req.tools.iter().map(encode_anthropic_tool).collect();
        body.insert("tools".into(), Value::Array(tools));
    }

    Ok(Value::Object(body))
}

fn encode_anthropic_tool(tool: &ToolSchema) -> Value {
    json!({
        "name": tool.name,
        "description": tool.description,
        "input_schema": tool.parameters,
    })
}

pub fn parse_anthropic_sse_chunk(
    event: Option<&str>,
    data: &str,
) -> Result<Vec<LlmEvent>, LlmError> {
    let trimmed = data.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }

    let val: Value = serde_json::from_str(trimmed)
        .map_err(|e| LlmError::new(format!("Malformed Anthropic SSE chunk JSON: {e}")))?;

    let event_type = val
        .get("type")
        .and_then(Value::as_str)
        .or(event)
        .unwrap_or("");

    if event_type == "error" || val.get("error").is_some() {
        let err = val.get("error").unwrap_or(&val);
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| err.to_string());
        return Err(LlmError::new(format!("Anthropic error: {msg}")));
    }

    let mut events = Vec::new();
    match event_type {
        "message_start" => {
            if let Some(usage) = val
                .get("message")
                .and_then(|m| m.get("usage"))
                .and_then(Value::as_object)
            {
                events.push(LlmEvent::Usage(parse_anthropic_usage(usage)));
            }
        }
        "content_block_start" => {
            let index = val.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            if let Some(block) = val.get("content_block").and_then(Value::as_object) {
                let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
                match btype {
                    "tool_use" => {
                        let id = block.get("id").and_then(Value::as_str).map(str::to_string);
                        let name = block.get("name").and_then(Value::as_str).map(str::to_string);
                        events.push(LlmEvent::ToolCallDelta {
                            index,
                            id,
                            name,
                            arguments_chunk: None,
                        });
                    }
                    "text" => {
                        if let Some(text) = block.get("text").and_then(Value::as_str) {
                            if !text.is_empty() {
                                events.push(LlmEvent::TextDelta(text.to_string()));
                            }
                        }
                    }
                    "thinking" => {
                        if let Some(thinking) = block.get("thinking").and_then(Value::as_str) {
                            if !thinking.is_empty() {
                                events.push(LlmEvent::ReasoningDelta(thinking.to_string()));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        "content_block_delta" => {
            let index = val.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            if let Some(delta) = val.get("delta").and_then(Value::as_object) {
                let dtype = delta.get("type").and_then(Value::as_str).unwrap_or("");
                match dtype {
                    "text_delta" => {
                        if let Some(text) = delta.get("text").and_then(Value::as_str) {
                            if !text.is_empty() {
                                events.push(LlmEvent::TextDelta(text.to_string()));
                            }
                        }
                    }
                    "thinking_delta" => {
                        if let Some(thinking) = delta.get("thinking").and_then(Value::as_str) {
                            if !thinking.is_empty() {
                                events.push(LlmEvent::ReasoningDelta(thinking.to_string()));
                            }
                        }
                    }
                    "input_json_delta" => {
                        if let Some(partial) = delta.get("partial_json").and_then(Value::as_str) {
                            events.push(LlmEvent::ToolCallDelta {
                                index,
                                id: None,
                                name: None,
                                arguments_chunk: Some(partial.to_string()),
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        "message_delta" => {
            if let Some(usage) = val.get("usage").and_then(Value::as_object) {
                events.push(LlmEvent::Usage(parse_anthropic_usage(usage)));
            }
            if let Some(stop_reason) = val
                .get("delta")
                .and_then(|d| d.get("stop_reason"))
                .and_then(Value::as_str)
            {
                if !stop_reason.is_empty() {
                    events.push(LlmEvent::Done {
                        finish_reason: Some(stop_reason.to_string()),
                    });
                }
            }
        }
        "message_stop" => {
            events.push(LlmEvent::Done {
                finish_reason: None,
            });
        }
        "content_block_stop" | "ping" => {}
        _ => {}
    }

    Ok(events)
}

fn parse_anthropic_usage(usage: &Map<String, Value>) -> LlmUsage {
    let prompt_tokens = usage.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
    let cached_tokens = usage
        .get("cache_read_input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let completion_tokens = usage
        .get("output_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    LlmUsage {
        prompt_tokens,
        cached_tokens,
        completion_tokens,
        reasoning_tokens: 0,
    }
}

// ---------------------------------------------------------------------------
// Google Gemini Generative Language API
// ---------------------------------------------------------------------------

fn encode_gemini_media_part(
    att: &MediaAttachment,
    caps: &ModelCaps,
    is_latest: bool,
) -> Result<(Option<Value>, Option<String>), LlmError> {
    if !attachment_supported(att.kind, caps) {
        return Ok((
            None,
            Some(format!(
                "[attachment omitted: {} ({}, {}) — modality disabled on active Gemini seat]",
                att.name,
                att.mime,
                media::format_human_bytes(att.size_bytes)
            )),
        ));
    }
    match media::attachment_to_base64(att) {
        Ok(data) => Ok((
            Some(json!({
                "inlineData": {
                    "mimeType": att.mime,
                    "data": data,
                }
            })),
            Some(media::format_attachment_metadata_line(att)),
        )),
        Err(e) => {
            if is_latest {
                Err(LlmError::new(format!(
                    "Failed to load attachment '{}': {e}",
                    att.name
                )))
            } else {
                Ok((
                    None,
                    Some(format!(
                        "[attachment unavailable on disk: {} ({})]",
                        att.name, att.source
                    )),
                ))
            }
        }
    }
}

pub fn build_gemini_request_body(req: &LlmRequest, caps: &ModelCaps) -> Result<Value, LlmError> {
    let last_user_idx = req
        .messages
        .iter()
        .rposition(|m| matches!(m, ChatMessage::User { .. }));
    let last_non_tool_idx = req
        .messages
        .iter()
        .rposition(|m| !matches!(m, ChatMessage::Tool { .. }));

    let mut system_parts: Vec<String> = Vec::new();
    let mut contents: Vec<Value> = Vec::new();
    let mut pending_tool_parts: Vec<Value> = Vec::new();

    let flush_tool_parts = |pending: &mut Vec<Value>, out: &mut Vec<Value>| {
        if !pending.is_empty() {
            out.push(json!({
                "role": "user",
                "parts": std::mem::take(pending),
            }));
        }
    };

    for (idx, msg) in req.messages.iter().enumerate() {
        match msg {
            ChatMessage::System { content } => {
                if !content.trim().is_empty() {
                    system_parts.push(content.clone());
                }
            }
            ChatMessage::User {
                content,
                attachments,
            } => {
                flush_tool_parts(&mut pending_tool_parts, &mut contents);
                let is_latest = last_user_idx == Some(idx);
                let mut parts = Vec::new();
                let mut meta_lines = Vec::new();
                for att in attachments {
                    let (part, meta) = encode_gemini_media_part(att, caps, is_latest)?;
                    if let Some(p) = part {
                        parts.push(p);
                    }
                    if let Some(m) = meta {
                        meta_lines.push(m);
                    }
                }
                let text = if !content.is_empty() && !meta_lines.is_empty() {
                    format!("{content}\n\n{}", meta_lines.join("\n"))
                } else if !meta_lines.is_empty() {
                    meta_lines.join("\n")
                } else {
                    content.clone()
                };
                if !text.is_empty() || parts.is_empty() {
                    parts.push(json!({ "text": text }));
                }
                contents.push(json!({
                    "role": "user",
                    "parts": parts,
                }));
            }
            ChatMessage::Assistant {
                content,
                reasoning_content,
                tool_calls,
            } => {
                flush_tool_parts(&mut pending_tool_parts, &mut contents);
                let mut parts = Vec::new();
                if let Some(reasoning) = reasoning_content {
                    if !reasoning.is_empty() {
                        parts.push(json!({ "text": reasoning, "thought": true }));
                    }
                }
                if let Some(text) = content {
                    if !text.is_empty() {
                        parts.push(json!({ "text": text }));
                    }
                }
                for tc in tool_calls {
                    parts.push(json!({
                        "functionCall": {
                            "name": tc.name,
                            "args": parse_tool_args_object(&tc.arguments),
                        }
                    }));
                }
                if parts.is_empty() {
                    parts.push(json!({ "text": "" }));
                }
                contents.push(json!({
                    "role": "model",
                    "parts": parts,
                }));
            }
            ChatMessage::Tool {
                tool_call_id: _,
                name,
                content,
                attachments,
            } => {
                let is_latest = last_non_tool_idx.map_or(true, |i| idx > i);
                let mut meta_lines = Vec::new();
                let mut extra_media = Vec::new();
                for att in attachments {
                    let (part, meta) = encode_gemini_media_part(att, caps, is_latest)?;
                    if let Some(p) = part {
                        extra_media.push(p);
                    }
                    if let Some(m) = meta {
                        meta_lines.push(m);
                    }
                }
                let output = if !meta_lines.is_empty() && !content.is_empty() {
                    format!("{content}\n\n{}", meta_lines.join("\n"))
                } else if !meta_lines.is_empty() {
                    meta_lines.join("\n")
                } else {
                    content.clone()
                };
                pending_tool_parts.push(json!({
                    "functionResponse": {
                        "name": name,
                        "response": { "output": output },
                    }
                }));
                pending_tool_parts.extend(extra_media);
            }
        }
    }
    flush_tool_parts(&mut pending_tool_parts, &mut contents);

    let mut body = Map::new();
    if !system_parts.is_empty() {
        body.insert(
            "systemInstruction".into(),
            json!({
                "parts": [{ "text": system_parts.join("\n\n") }]
            }),
        );
    }
    body.insert("contents".into(), Value::Array(contents));

    if !req.tools.is_empty() {
        let decls: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.parameters,
                })
            })
            .collect();
        body.insert(
            "tools".into(),
            json!([{ "functionDeclarations": decls }]),
        );
    }

    let mut gen_cfg = Map::new();
    if let Some(temp) = req.temperature {
        gen_cfg.insert("temperature".into(), json!(temp));
    }
    if let Some(top_p) = req.top_p {
        gen_cfg.insert("topP".into(), json!(top_p));
    }
    if let Some(max_tokens) = req.max_tokens {
        gen_cfg.insert("maxOutputTokens".into(), json!(max_tokens));
    }
    if let Some(budget) = req.reasoning_budget_tokens {
        if budget >= 0 {
            gen_cfg.insert("thinkingConfig".into(), json!({ "thinkingBudget": budget }));
        }
    } else if req.enable_thinking == Some(false) {
        gen_cfg.insert("thinkingConfig".into(), json!({ "thinkingBudget": 0 }));
    }
    if !gen_cfg.is_empty() {
        body.insert("generationConfig".into(), Value::Object(gen_cfg));
    }

    Ok(Value::Object(body))
}

pub fn parse_gemini_sse_chunk(data: &str) -> Result<Vec<LlmEvent>, LlmError> {
    let trimmed = data.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    if trimmed == "[DONE]" {
        return Ok(vec![LlmEvent::Done {
            finish_reason: None,
        }]);
    }

    let val: Value = serde_json::from_str(trimmed)
        .map_err(|e| LlmError::new(format!("Malformed Gemini SSE chunk JSON: {e}")))?;

    if let Some(err) = val.get("error") {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| err.to_string());
        return Err(LlmError::new(format!("Gemini error: {msg}")));
    }

    let mut events = Vec::new();
    let mut tool_idx: usize = 0;

    if let Some(candidate) = val
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
    {
        if let Some(parts) = candidate
            .get("content")
            .and_then(|c| c.get("parts"))
            .and_then(Value::as_array)
        {
            for part in parts {
                let is_thought = part.get("thought").and_then(Value::as_bool).unwrap_or(false);
                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    if !text.is_empty() {
                        if is_thought {
                            events.push(LlmEvent::ReasoningDelta(text.to_string()));
                        } else {
                            events.push(LlmEvent::TextDelta(text.to_string()));
                        }
                    }
                }
                if let Some(fc) = part.get("functionCall").and_then(Value::as_object) {
                    let id = fc.get("id").and_then(Value::as_str).map(str::to_string);
                    let name = fc.get("name").and_then(Value::as_str).map(str::to_string);
                    let arguments_chunk = fc.get("args").map(|a| a.to_string());
                    events.push(LlmEvent::ToolCallDelta {
                        index: tool_idx,
                        id,
                        name,
                        arguments_chunk,
                    });
                    tool_idx += 1;
                }
            }
        }
        if let Some(fr) = candidate.get("finishReason").and_then(Value::as_str) {
            if !fr.is_empty() {
                events.push(LlmEvent::Done {
                    finish_reason: Some(fr.to_string()),
                });
            }
        }
    }

    if let Some(usage) = val.get("usageMetadata").and_then(Value::as_object) {
        let prompt_tokens = usage
            .get("promptTokenCount")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let cached_tokens = usage
            .get("cachedContentTokenCount")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let completion_tokens = usage
            .get("candidatesTokenCount")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let reasoning_tokens = usage
            .get("thoughtsTokenCount")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        events.push(LlmEvent::Usage(LlmUsage {
            prompt_tokens,
            cached_tokens,
            completion_tokens,
            reasoning_tokens,
        }));
    }

    Ok(events)
}

// ---------------------------------------------------------------------------
// Streaming SSE state machine
// ---------------------------------------------------------------------------

struct CloudStreamState {
    kind: ModelProviderKind,
    current_event: Option<String>,
    anthropic_tool_indices: HashMap<usize, usize>,
    next_tool_index: usize,
    accumulated_usage: LlmUsage,
    emitted_done: bool,
}

impl CloudStreamState {
    fn new(kind: ModelProviderKind) -> Self {
        Self {
            kind,
            current_event: None,
            anthropic_tool_indices: HashMap::new(),
            next_tool_index: 0,
            accumulated_usage: LlmUsage::default(),
            emitted_done: false,
        }
    }

    fn process_data_line(
        &mut self,
        payload: &str,
        pending: &mut VecDeque<Result<LlmEvent, LlmError>>,
        finished: &mut bool,
    ) {
        let ev_name = self.current_event.take();
        let parsed = match self.kind {
            ModelProviderKind::CloudOpenAi => parse_openai_sse_chunk(payload),
            ModelProviderKind::CloudAnthropic => {
                parse_anthropic_sse_chunk(ev_name.as_deref(), payload)
            }
            ModelProviderKind::CloudGemini => parse_gemini_sse_chunk(payload),
            ModelProviderKind::LocalLlama => parse_openai_sse_chunk(payload),
        };

        match parsed {
            Ok(evts) => {
                for evt in evts {
                    match evt {
                        LlmEvent::ToolCallDelta {
                            index,
                            id,
                            name,
                            arguments_chunk,
                        } => match self.kind {
                            ModelProviderKind::CloudAnthropic => {
                                let mapped = *self
                                    .anthropic_tool_indices
                                    .entry(index)
                                    .or_insert_with(|| {
                                        let next = self.next_tool_index;
                                        self.next_tool_index += 1;
                                        next
                                    });
                                pending.push_back(Ok(LlmEvent::ToolCallDelta {
                                    index: mapped,
                                    id,
                                    name,
                                    arguments_chunk,
                                }));
                            }
                            ModelProviderKind::CloudGemini => {
                                let mapped = self.next_tool_index;
                                self.next_tool_index += 1;
                                let resolved_id = id.or_else(|| {
                                    name.as_ref().map(|n| format!("gemini_call_{n}_{mapped}"))
                                });
                                pending.push_back(Ok(LlmEvent::ToolCallDelta {
                                    index: mapped,
                                    id: resolved_id,
                                    name,
                                    arguments_chunk,
                                }));
                            }
                            _ => {
                                pending.push_back(Ok(LlmEvent::ToolCallDelta {
                                    index,
                                    id,
                                    name,
                                    arguments_chunk,
                                }));
                            }
                        },
                        LlmEvent::Usage(u) => {
                            if self.kind == ModelProviderKind::CloudAnthropic {
                                if u.prompt_tokens > 0 {
                                    self.accumulated_usage.prompt_tokens = u.prompt_tokens;
                                }
                                if u.cached_tokens > 0 {
                                    self.accumulated_usage.cached_tokens = u.cached_tokens;
                                }
                                if u.completion_tokens > 0 {
                                    self.accumulated_usage.completion_tokens = u.completion_tokens;
                                }
                                pending.push_back(Ok(LlmEvent::Usage(
                                    self.accumulated_usage.clone(),
                                )));
                            } else {
                                pending.push_back(Ok(LlmEvent::Usage(u)));
                            }
                        }
                        LlmEvent::Done { finish_reason } => {
                            if !self.emitted_done {
                                self.emitted_done = true;
                                pending.push_back(Ok(LlmEvent::Done { finish_reason }));
                            }
                        }
                        other => pending.push_back(Ok(other)),
                    }
                }
            }
            Err(e) => {
                *finished = true;
                pending.push_back(Err(e));
            }
        }
    }

    fn drain_sse_lines(
        &mut self,
        buf: &mut String,
        pending: &mut VecDeque<Result<LlmEvent, LlmError>>,
        finished: &mut bool,
    ) {
        while let Some(nl_pos) = buf.find('\n') {
            let line = buf[..nl_pos].trim_end_matches('\r').to_string();
            buf.drain(..=nl_pos);
            let trimmed = line.trim();
            if trimmed.is_empty() {
                self.current_event = None;
                continue;
            }
            if trimmed.starts_with(':') {
                continue;
            }
            if let Some(ev) = trimmed.strip_prefix("event:") {
                self.current_event = Some(ev.trim().to_string());
                continue;
            }
            if let Some(payload) = trimmed.strip_prefix("data:") {
                self.process_data_line(payload, pending, finished);
                if *finished {
                    break;
                }
            }
        }
    }
}

impl ModelClient for RemoteApiClient {
    fn capabilities(&self) -> ModelCaps {
        self.caps.clone()
    }

    fn complete_stream<'a>(
        &'a self,
        req: LlmRequest,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<LlmEventStream, LlmError>> {
        let kind = self.kind;
        let caps = self.caps.clone();
        let default_model = self.default_model.clone();
        let url = self.endpoint_url(&req.model);
        let api_key = self.api_key.clone();
        let http = self.http.clone();

        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(LlmError::cancelled());
            }

            let body = if has_disk_backed_media(&req.messages, &caps) {
                tokio::task::spawn_blocking(move || {
                    build_request_body_for_kind(kind, &req, &caps, &default_model)
                })
                .await
                .map_err(|e| LlmError::new(format!("Media encoding task failed: {e}")))??
            } else {
                build_request_body_for_kind(kind, &req, &caps, &default_model)?
            };

            let mut request_builder = http.post(&url).json(&body);
            request_builder = match kind {
                ModelProviderKind::CloudOpenAi => request_builder.bearer_auth(&api_key),
                ModelProviderKind::CloudAnthropic => request_builder
                    .header("x-api-key", &api_key)
                    .header("anthropic-version", ANTHROPIC_API_VERSION),
                ModelProviderKind::CloudGemini => {
                    request_builder.header("x-goog-api-key", &api_key)
                }
                ModelProviderKind::LocalLlama => request_builder,
            };

            let resp = tokio::select! {
                _ = cancel.cancelled() => return Err(LlmError::cancelled()),
                res = request_builder.send() => res.map_err(|e| LlmError::new(format!("POST {url} failed: {e}")))?,
            };

            let status = resp.status();
            if !status.is_success() {
                let code = status.as_u16();
                let err_body = tokio::select! {
                    _ = cancel.cancelled() => return Err(LlmError::cancelled()),
                    t = resp.text() => t.unwrap_or_default(),
                };
                return Err(LlmError {
                    message: format!("Cloud API HTTP {status}: {}", err_body.trim()),
                    cancelled: false,
                    status_code: Some(code),
                });
            }

            struct UnfoldState<S> {
                inner: S,
                buf: String,
                pending: VecDeque<Result<LlmEvent, LlmError>>,
                parser: CloudStreamState,
                cancel: CancellationToken,
                finished: bool,
            }

            let state = UnfoldState {
                inner: resp.bytes_stream(),
                buf: String::new(),
                pending: VecDeque::new(),
                parser: CloudStreamState::new(kind),
                cancel,
                finished: false,
            };

            let stream = futures_util::stream::unfold(state, |mut st| async move {
                loop {
                    if let Some(item) = st.pending.pop_front() {
                        return Some((item, st));
                    }
                    if st.finished {
                        return None;
                    }
                    let next_chunk = tokio::select! {
                        _ = st.cancel.cancelled() => {
                            st.finished = true;
                            return Some((Err(LlmError::cancelled()), st));
                        }
                        chunk = st.inner.next() => chunk,
                    };
                    match next_chunk {
                        Some(Ok(bytes)) => {
                            st.buf.push_str(&String::from_utf8_lossy(&bytes));
                            st.parser
                                .drain_sse_lines(&mut st.buf, &mut st.pending, &mut st.finished);
                        }
                        Some(Err(e)) => {
                            st.finished = true;
                            return Some((
                                Err(LlmError::new(format!("Cloud SSE stream read error: {e}"))),
                                st,
                            ));
                        }
                        None => {
                            let rem = st.buf.trim().to_string();
                            st.buf.clear();
                            if let Some(payload) = rem.strip_prefix("data:") {
                                st.parser.process_data_line(
                                    payload,
                                    &mut st.pending,
                                    &mut st.finished,
                                );
                            }
                            st.finished = true;
                            return st.pending.pop_front().map(|item| (item, st));
                        }
                    }
                }
            });

            Ok(Box::pin(stream) as LlmEventStream)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::ToolCallRecord;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn sample_request(model: &str) -> LlmRequest {
        LlmRequest {
            model: model.into(),
            messages: vec![
                ChatMessage::System {
                    content: "You are a concise assistant.".into(),
                },
                ChatMessage::User {
                    content: "Read Cargo.toml".into(),
                    attachments: Vec::new(),
                },
                ChatMessage::Assistant {
                    content: Some("Checking now.".into()),
                    reasoning_content: Some("Need to inspect manifest.".into()),
                    tool_calls: vec![ToolCallRecord {
                        id: "call_1".into(),
                        name: "read_file".into(),
                        arguments: r#"{"path":"Cargo.toml"}"#.into(),
                    }],
                },
                ChatMessage::Tool {
                    tool_call_id: "call_1".into(),
                    name: "read_file".into(),
                    content: "[package]\nname = \"bw-agent\"".into(),
                    attachments: Vec::new(),
                },
            ],
            tools: vec![ToolSchema {
                name: "read_file".into(),
                description: "Read a file".into(),
                parameters: json!({
                    "type": "object",
                    "properties": { "path": { "type": "string" } },
                    "required": ["path"]
                }),
            }],
            id_slot: Some(3),
            cache_prompt: true,
            reasoning_effort: Some("high".into()),
            reasoning_budget_tokens: Some(1024),
            reasoning_budget_message: None,
            enable_thinking: Some(true),
            temperature: Some(0.2),
            top_p: Some(0.9),
            max_tokens: Some(2048),
        }
    }

    #[test]
    fn constructor_rejects_local_llama_and_empty_key_and_sets_cloud_caps() {
        assert!(RemoteApiClient::new(
            ModelProviderKind::LocalLlama,
            "http://127.0.0.1:8080".into(),
            "sk-test".into(),
            "local".into(),
            32_768
        )
        .is_err());

        assert!(RemoteApiClient::new(
            ModelProviderKind::CloudOpenAi,
            "https://api.openai.com/v1".into(),
            "   ".into(),
            "gpt-4o".into(),
            128_000
        )
        .is_err());

        let client = RemoteApiClient::new(
            ModelProviderKind::CloudAnthropic,
            "https://api.anthropic.com/v1/".into(),
            "sk-ant-test".into(),
            "claude-sonnet".into(),
            200_000,
        )
        .unwrap()
        .with_caps(ModelCaps {
            max_ctx: 200_000,
            supports_slot_pinning: true,
            supports_cache_prompt: true,
            vision: true,
            audio: false,
            video: false,
            kind: ModelProviderKind::LocalLlama,
            ..Default::default()
        });

        let caps = client.capabilities();
        assert_eq!(caps.kind, ModelProviderKind::CloudAnthropic);
        assert!(!caps.supports_slot_pinning);
        assert!(!caps.supports_cache_prompt);
        assert!(caps.vision);
        assert_eq!(client.endpoint_url(""), "https://api.anthropic.com/v1/messages");
    }

    #[test]
    fn openai_request_body_and_sse_parsing() {
        let caps = ModelCaps {
            kind: ModelProviderKind::CloudOpenAi,
            supports_slot_pinning: false,
            supports_cache_prompt: false,
            ..Default::default()
        };
        let req = sample_request("gpt-test");
        let body = build_openai_request_body(&req, &caps, "fallback").unwrap();
        assert_eq!(body["model"], "gpt-test");
        assert_eq!(body["stream"], true);
        assert!(body.get("id_slot").is_none());
        assert!(body.get("cache_prompt").is_none());
        assert_eq!(body["reasoning_effort"], "high");
        assert_eq!(body["messages"].as_array().unwrap().len(), 4);
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][2]["tool_calls"][0]["function"]["name"], "read_file");
        assert_eq!(body["messages"][3]["role"], "tool");
        assert_eq!(body["tools"][0]["function"]["name"], "read_file");

        let evts = parse_openai_sse_chunk(
            r#"{"choices":[{"delta":{"reasoning_content":"think ","content":"hi","tool_calls":[{"index":0,"id":"c1","function":{"name":"read_file","arguments":"{\"pa"}}]}}]}"#,
        )
        .unwrap();
        assert!(matches!(evts.first(), Some(LlmEvent::ReasoningDelta(s)) if s == "think "));
        assert!(matches!(evts.get(1), Some(LlmEvent::TextDelta(s)) if s == "hi"));
        assert!(matches!(
            evts.get(2),
            Some(LlmEvent::ToolCallDelta { index: 0, id: Some(id), name: Some(n), arguments_chunk: Some(a) })
            if id == "c1" && n == "read_file" && a == "{\"pa"
        ));

        let usage_evts = parse_openai_sse_chunk(
            r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":100,"completion_tokens":20,"prompt_tokens_details":{"cached_tokens":40},"completion_tokens_details":{"reasoning_tokens":7}}}"#,
        )
        .unwrap();
        assert!(matches!(
            usage_evts.first(),
            Some(LlmEvent::Done { finish_reason: Some(r) }) if r == "tool_calls"
        ));
        assert!(matches!(
            usage_evts.get(1),
            Some(LlmEvent::Usage(u))
            if u.prompt_tokens == 100 && u.cached_tokens == 40 && u.completion_tokens == 20 && u.reasoning_tokens == 7
        ));
        assert!(matches!(
            parse_openai_sse_chunk("[DONE]").unwrap().as_slice(),
            [LlmEvent::Done { finish_reason: None }]
        ));
    }

    #[test]
    fn anthropic_request_body_and_sse_parsing() {
        let caps = ModelCaps {
            kind: ModelProviderKind::CloudAnthropic,
            supports_slot_pinning: false,
            supports_cache_prompt: false,
            ..Default::default()
        };
        let req = sample_request("claude-test");
        let body = build_anthropic_request_body(&req, &caps, "fallback").unwrap();
        assert_eq!(body["model"], "claude-test");
        assert_eq!(body["max_tokens"], 2048);
        assert_eq!(body["system"], "You are a concise assistant.");
        assert_eq!(body["thinking"]["budget_tokens"], 1024);
        assert_eq!(body["messages"].as_array().unwrap().len(), 3);
        assert_eq!(body["messages"][1]["content"][0]["type"], "thinking");
        assert_eq!(body["messages"][1]["content"][1]["type"], "text");
        assert_eq!(body["messages"][1]["content"][2]["type"], "tool_use");
        assert_eq!(body["messages"][2]["role"], "user");
        assert_eq!(body["messages"][2]["content"][0]["type"], "tool_result");
        assert_eq!(body["tools"][0]["input_schema"]["type"], "object");

        let start_evts = parse_anthropic_sse_chunk(
            Some("content_block_start"),
            r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"read_file","input":{}}}"#,
        )
        .unwrap();
        assert!(matches!(
            start_evts.as_slice(),
            [LlmEvent::ToolCallDelta { index: 1, id: Some(id), name: Some(n), arguments_chunk: None }]
            if id == "toolu_1" && n == "read_file"
        ));

        let think_evts = parse_anthropic_sse_chunk(
            Some("content_block_delta"),
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"step 1"}}"#,
        )
        .unwrap();
        assert!(matches!(
            think_evts.as_slice(),
            [LlmEvent::ReasoningDelta(s)] if s == "step 1"
        ));

        let text_evts = parse_anthropic_sse_chunk(
            Some("content_block_delta"),
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hello"}}"#,
        )
        .unwrap();
        assert!(matches!(text_evts.as_slice(), [LlmEvent::TextDelta(s)] if s == "hello"));

        let arg_evts = parse_anthropic_sse_chunk(
            Some("content_block_delta"),
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"a\"}"}}"#,
        )
        .unwrap();
        assert!(matches!(
            arg_evts.as_slice(),
            [LlmEvent::ToolCallDelta { index: 1, id: None, name: None, arguments_chunk: Some(a) }]
            if a == r#"{"path":"a"}"#
        ));

        let delta_evts = parse_anthropic_sse_chunk(
            Some("message_delta"),
            r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":42}}"#,
        )
        .unwrap();
        assert!(matches!(
            delta_evts.first(),
            Some(LlmEvent::Usage(u)) if u.completion_tokens == 42
        ));
        assert!(matches!(
            delta_evts.get(1),
            Some(LlmEvent::Done { finish_reason: Some(r) }) if r == "tool_use"
        ));

        let stop_evts =
            parse_anthropic_sse_chunk(Some("message_stop"), r#"{"type":"message_stop"}"#).unwrap();
        assert!(matches!(
            stop_evts.as_slice(),
            [LlmEvent::Done { finish_reason: None }]
        ));
    }

    #[test]
    fn gemini_request_body_and_sse_parsing() {
        let caps = ModelCaps {
            kind: ModelProviderKind::CloudGemini,
            supports_slot_pinning: false,
            supports_cache_prompt: false,
            ..Default::default()
        };
        let req = sample_request("gemini-test");
        let body = build_gemini_request_body(&req, &caps).unwrap();
        assert_eq!(
            body["systemInstruction"]["parts"][0]["text"],
            "You are a concise assistant."
        );
        assert_eq!(body["contents"].as_array().unwrap().len(), 3);
        assert_eq!(body["contents"][1]["role"], "model");
        assert_eq!(body["contents"][1]["parts"][0]["thought"], true);
        assert_eq!(body["contents"][1]["parts"][2]["functionCall"]["name"], "read_file");
        assert_eq!(body["contents"][2]["parts"][0]["functionResponse"]["name"], "read_file");
        assert_eq!(
            body["tools"][0]["functionDeclarations"][0]["name"],
            "read_file"
        );
        assert_eq!(body["generationConfig"]["maxOutputTokens"], 2048);
        assert_eq!(body["generationConfig"]["thinkingConfig"]["thinkingBudget"], 1024);

        let evts = parse_gemini_sse_chunk(
            r#"{"candidates":[{"content":{"parts":[{"text":"plan","thought":true},{"text":"answer"},{"functionCall":{"name":"read_file","args":{"path":"Cargo.toml"}}}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":50,"cachedContentTokenCount":10,"candidatesTokenCount":12,"thoughtsTokenCount":5}}"#,
        )
        .unwrap();
        assert!(matches!(evts.first(), Some(LlmEvent::ReasoningDelta(s)) if s == "plan"));
        assert!(matches!(evts.get(1), Some(LlmEvent::TextDelta(s)) if s == "answer"));
        assert!(matches!(
            evts.get(2),
            Some(LlmEvent::ToolCallDelta { index: 0, name: Some(n), arguments_chunk: Some(a), .. })
            if n == "read_file" && a.contains("Cargo.toml")
        ));
        assert!(matches!(
            evts.get(3),
            Some(LlmEvent::Done { finish_reason: Some(r) }) if r == "STOP"
        ));
        assert!(matches!(
            evts.get(4),
            Some(LlmEvent::Usage(u))
            if u.prompt_tokens == 50 && u.cached_tokens == 10 && u.completion_tokens == 12 && u.reasoning_tokens == 5
        ));
    }

    #[tokio::test]
    async fn anthropic_mock_loopback_stream_merges_usage_and_maps_headers_and_cancel() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req_buf = vec![0u8; 4096];
            let n = sock.read(&mut req_buf).await.unwrap();
            let req_text = String::from_utf8_lossy(&req_buf[..n]).to_ascii_lowercase();
            assert!(req_text.contains("post /v1/messages "));
            assert!(req_text.contains("x-api-key: sk-ant-mock"));
            assert!(req_text.contains("anthropic-version: 2023-06-01"));

            let sse = concat!(
                "event: message_start\r\n",
                "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":120,\"cache_read_input_tokens\":30,\"output_tokens\":0}}}\r\n\r\n",
                "event: content_block_start\r\n",
                "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\r\n\r\n",
                "event: content_block_delta\r\n",
                "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"ponder\"}}\r\n\r\n",
                "event: content_block_start\r\n",
                "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_1\",\"name\":\"read_file\"}}\r\n\r\n",
                "event: content_block_delta\r\n",
                "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}}\r\n\r\n",
                "event: message_delta\r\n",
                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":15}}\r\n\r\n",
                "event: message_stop\r\n",
                "data: {\"type\":\"message_stop\"}\r\n\r\n",
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                sse.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        });

        let client = RemoteApiClient::new(
            ModelProviderKind::CloudAnthropic,
            format!("http://{addr}/v1"),
            "sk-ant-mock".into(),
            "claude-mock".into(),
            200_000,
        )
        .unwrap();

        let mut stream = client
            .complete_stream(sample_request(""), CancellationToken::new())
            .await
            .unwrap();
        let mut events = Vec::new();
        while let Some(item) = stream.next().await {
            events.push(item.unwrap());
        }
        server.await.unwrap();

        assert!(events
            .iter()
            .any(|e| matches!(e, LlmEvent::ReasoningDelta(s) if s == "ponder")));
        assert!(events.iter().any(|e| matches!(
            e,
            LlmEvent::ToolCallDelta { index: 0, id: Some(id), name: Some(n), .. }
            if id == "tu_1" && n == "read_file"
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            LlmEvent::Usage(u)
            if u.prompt_tokens == 120 && u.cached_tokens == 30 && u.completion_tokens == 15
        )));
        let done_count = events
            .iter()
            .filter(|e| matches!(e, LlmEvent::Done { .. }))
            .count();
        assert_eq!(done_count, 1);

        // Pre-cancelled token aborts cleanly before hitting network.
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let err = client
            .complete_stream(sample_request(""), cancelled)
            .await
            .err()
            .unwrap();
        assert!(err.cancelled);
    }

    #[tokio::test]
    async fn gemini_and_openai_mock_loopback_streams_send_expected_auth_and_parse_events() {
        // OpenAI mock
        let oai_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let oai_addr = oai_listener.local_addr().unwrap();
        let oai_server = tokio::spawn(async move {
            let (mut sock, _) = oai_listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let text = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
            assert!(text.contains("post /v1/chat/completions "));
            assert!(text.contains("authorization: bearer sk-oai-mock"));
            let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                sse.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        });
        let oai = RemoteApiClient::new(
            ModelProviderKind::CloudOpenAi,
            format!("http://{oai_addr}/v1"),
            "sk-oai-mock".into(),
            "gpt-mock".into(),
            128_000,
        )
        .unwrap();
        let mut oai_stream = oai
            .complete_stream(sample_request(""), CancellationToken::new())
            .await
            .unwrap();
        let mut oai_events = Vec::new();
        while let Some(item) = oai_stream.next().await {
            oai_events.push(item.unwrap());
        }
        oai_server.await.unwrap();
        assert!(oai_events
            .iter()
            .any(|e| matches!(e, LlmEvent::TextDelta(s) if s == "ok")));
        assert_eq!(
            oai_events
                .iter()
                .filter(|e| matches!(e, LlmEvent::Done { .. }))
                .count(),
            1
        );

        // Gemini mock
        let gem_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gem_addr = gem_listener.local_addr().unwrap();
        let gem_server = tokio::spawn(async move {
            let (mut sock, _) = gem_listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let text = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
            assert!(text.contains("post /v1beta/models/gemini-mock:streamgeneratecontent?alt=sse "));
            assert!(text.contains("x-goog-api-key: gem-mock-key"));
            let sse = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"gem\"}]},\"finishReason\":\"STOP\"}]}\n\n";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                sse.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        });
        let gem = RemoteApiClient::new(
            ModelProviderKind::CloudGemini,
            format!("http://{gem_addr}/v1beta"),
            "gem-mock-key".into(),
            "gemini-mock".into(),
            1_000_000,
        )
        .unwrap();
        let mut gem_stream = gem
            .complete_stream(sample_request(""), CancellationToken::new())
            .await
            .unwrap();
        let mut gem_events = Vec::new();
        while let Some(item) = gem_stream.next().await {
            gem_events.push(item.unwrap());
        }
        gem_server.await.unwrap();
        assert!(gem_events
            .iter()
            .any(|e| matches!(e, LlmEvent::TextDelta(s) if s == "gem")));
    }

    #[test]
    fn remote_model_parsers_filter_dedup_and_extract_metadata() {
        let oai = parse_openai_models_response(&json!({
            "data": [
                { "id": "text-embedding-3-large" },
                { "id": "whisper-1" },
                { "id": "gpt-4o-mini" },
                { "id": "gpt-4o-mini" },
                { "id": "o3-mini" },
                { "id": "dall-e-3" },
                { "id": "gpt-4o-audio-preview" }
            ]
        }));
        let oai_ids: Vec<&str> = oai.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(oai_ids, vec!["gpt-4o-audio-preview", "gpt-4o-mini", "o3-mini"]);
        assert!(oai[0].audio);
        assert!(oai[1].vision);

        let ant = parse_anthropic_models_response(&json!({
            "data": [
                { "id": "claude-new-1", "display_name": "Claude New 1" },
                { "id": "claude-new-1", "display_name": "Duplicate" },
                { "id": "claude-fast-2", "display_name": "Claude Fast 2" }
            ]
        }));
        assert_eq!(ant.len(), 2);
        assert_eq!(ant[0].id, "claude-new-1");
        assert_eq!(ant[0].display_name.as_deref(), Some("Claude New 1"));
        assert!(ant[0].vision && !ant[0].audio);

        let gem = parse_gemini_models_response(&json!({
            "models": [
                {
                    "name": "models/embedding-001",
                    "supportedGenerationMethods": ["embedContent"]
                },
                {
                    "name": "models/gemini-next",
                    "displayName": "Gemini Next",
                    "inputTokenLimit": 1048576,
                    "supportedGenerationMethods": ["generateContent", "countTokens"]
                }
            ]
        }));
        assert_eq!(gem.len(), 1);
        assert_eq!(gem[0].id, "gemini-next");
        assert_eq!(gem[0].display_name.as_deref(), Some("Gemini Next"));
        assert_eq!(gem[0].context_window, Some(1_048_576));
        assert!(gem[0].vision && gem[0].audio);
    }

    #[tokio::test]
    async fn list_remote_models_uses_provider_auth_headers_and_redacts_key_on_error() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            // 1. OpenAI OK
            {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                assert!(req.contains("get /v1/models "));
                assert!(req.contains("authorization: bearer sk-oai-secret"));
                let body = r#"{"data":[{"id":"gpt-next"}]}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
            // 2. Anthropic OK
            {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                assert!(req.contains("get /v1/models?limit=100 "));
                assert!(req.contains("x-api-key: sk-ant-secret"));
                assert!(req.contains("anthropic-version: 2023-06-01"));
                let body = r#"{"data":[{"id":"claude-next","display_name":"Claude Next"}]}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
            // 3. Gemini 401 echoing key must redact key
            {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                assert!(req.contains("get /v1beta/models?pagesize=100 "));
                assert!(req.contains("x-goog-api-key: gem-secret-xyz"));
                let body = r#"{"error":"bad key gem-secret-xyz"}"#;
                let resp = format!(
                    "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let oai = list_remote_models(
            ModelProviderKind::CloudOpenAi,
            &format!("http://{addr}/v1"),
            "sk-oai-secret",
        )
        .await
        .unwrap();
        assert_eq!(oai[0].id, "gpt-next");

        let ant = list_remote_models(
            ModelProviderKind::CloudAnthropic,
            &format!("http://{addr}/v1"),
            "sk-ant-secret",
        )
        .await
        .unwrap();
        assert_eq!(ant[0].id, "claude-next");

        let err = list_remote_models(
            ModelProviderKind::CloudGemini,
            &format!("http://{addr}/v1beta"),
            "gem-secret-xyz",
        )
        .await
        .unwrap_err();
        assert!(err.message.contains("401"));
        assert!(!err.message.contains("gem-secret-xyz"));
        assert!(err.message.contains("[REDACTED]"));

        server.await.unwrap();
    }
}
