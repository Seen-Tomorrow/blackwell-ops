//! Direct `llama-server` HTTP/SSE client (`/v1/chat/completions`, `/props`, `/slots`).
//!
//! Exploits local-inference features hidden by cloud APIs:
//! - Deterministic JSON payload construction for hot KV prefix reuse
//! - Explicit `id_slot` pinning & `cache_prompt: true`
//! - Exact `/props` reasoning-effort introspection & `/slots` per-slot `n_ctx`
//! - Exact `usage` + `timings` parsing from SSE stream
//! - Instant hard cancel via `CancellationToken` socket drop + optional slot release

use crate::llm::media::{self, MediaKind};
use crate::llm::{
    BoxFuture, ChatMessage, LlamaTimings, LlmError, LlmEvent, LlmEventStream, LlmRequest,
    LlmUsage, ModelCaps, ModelClient, ModelProviderKind, ToolSchema,
};
use futures_util::StreamExt;
use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use std::sync::OnceLock;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub struct LlamaSlotInfo {
    pub id: i32,
    pub n_ctx: u64,
    pub is_processing: bool,
}

#[derive(Debug, Clone)]
pub struct LlamaPropsInfo {
    pub default_n_ctx: u64,
    pub supports_reasoning_effort: bool,
    pub reasoning_effort_levels: Vec<String>,
    pub model_alias: Option<String>,
    pub vision: Option<bool>,
    pub video: Option<bool>,
    pub audio: Option<bool>,
}

#[derive(Clone)]
pub struct LlamaServerClient {
    base_url: String,
    http: reqwest::Client,
    caps: ModelCaps,
}

fn shared_streaming_client() -> Result<reqwest::Client, LlmError> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(5))
                .pool_max_idle_per_host(16)
                .tcp_nodelay(true)
                // Streaming responses can run long; cancellation uses CancellationToken.
                .build()
                .map_err(|e| format!("HTTP client init failed: {e}"))
        })
        .clone()
        .map_err(LlmError::new)
}

impl LlamaServerClient {
    pub fn new(base_url: impl Into<String>, caps: ModelCaps) -> Result<Self, LlmError> {
        let http = shared_streaming_client()?;
        let base_url = base_url.into().trim_end_matches('/').to_string();
        Ok(Self {
            base_url,
            http,
            caps,
        })
    }

    pub fn from_port(port: u16, caps: ModelCaps) -> Result<Self, LlmError> {
        Self::new(format!("http://127.0.0.1:{port}"), caps)
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Probes `/props` and `/slots` to construct exact `ModelCaps`.
    pub async fn probe_and_connect(
        base_url: impl Into<String>,
        vision: bool,
    ) -> Result<Self, LlmError> {
        let base = base_url.into().trim_end_matches('/').to_string();
        let probe_http = reqwest::Client::builder()
            .connect_timeout(Duration::from_millis(800))
            .timeout(Duration::from_secs(3))
            .build()
            .map_err(|e| LlmError::new(format!("Probe HTTP client error: {e}")))?;

        let props = probe_props_with_client(&probe_http, &base).await.ok();
        let slots = probe_slots_with_client(&probe_http, &base).await.unwrap_or_default();

        let min_slot_ctx = slots
            .iter()
            .map(|s| s.n_ctx)
            .filter(|&n| n > 0)
            .min()
            .unwrap_or(0);
        let max_ctx = if min_slot_ctx > 0 {
            min_slot_ctx
        } else if let Some(ref p) = props {
            if p.default_n_ctx > 0 {
                p.default_n_ctx
            } else {
                32_768
            }
        } else {
            32_768
        };

        let reasoning_levels = props
            .as_ref()
            .filter(|p| p.supports_reasoning_effort)
            .map(|p| p.reasoning_effort_levels.clone())
            .unwrap_or_default();

        let caps = ModelCaps {
            max_ctx,
            supports_slot_pinning: true,
            supports_cache_prompt: true,
            reasoning_levels,
            supports_thinking_toggle: true,
            vision: props.as_ref().and_then(|p| p.vision).unwrap_or(vision),
            video: props.as_ref().and_then(|p| p.video).unwrap_or(false),
            audio: props.as_ref().and_then(|p| p.audio).unwrap_or(false),
            kind: ModelProviderKind::LocalLlama,
        };
        Self::new(base, caps)
    }

    pub async fn probe_props(&self) -> Result<LlamaPropsInfo, LlmError> {
        probe_props_with_client(&self.http, &self.base_url).await
    }

    pub async fn probe_slots(&self) -> Result<Vec<LlamaSlotInfo>, LlmError> {
        probe_slots_with_client(&self.http, &self.base_url).await
    }
}

async fn probe_props_with_client(
    client: &reqwest::Client,
    base_url: &str,
) -> Result<LlamaPropsInfo, LlmError> {
    let resp = client
        .get(format!("{base_url}/props"))
        .send()
        .await
        .map_err(|e| LlmError::new(format!("GET /props failed: {e}")))?;
    if !resp.status().is_success() {
        return Err(LlmError {
            message: format!("GET /props returned HTTP {}", resp.status()),
            cancelled: false,
            status_code: Some(resp.status().as_u16()),
        });
    }
    let body: Value = resp
        .json()
        .await
        .map_err(|e| LlmError::new(format!("GET /props invalid JSON: {e}")))?;
    let caps = body.get("chat_template_caps");
    let supports_reasoning_effort = caps
        .and_then(|c| c.get("supports_reasoning_effort"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let reasoning_effort_levels = caps
        .and_then(|c| c.get("reasoning_effort_levels"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let default_n_ctx = body
        .get("default_generation_settings")
        .and_then(|g| g.get("n_ctx"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let model_alias = body
        .get("model_alias")
        .and_then(Value::as_str)
        .map(str::to_string);
    let modalities = body.get("modalities");
    let vision = modalities
        .and_then(|m| m.get("vision"))
        .and_then(Value::as_bool);
    let video = modalities
        .and_then(|m| m.get("video"))
        .and_then(Value::as_bool);
    let audio = modalities
        .and_then(|m| m.get("audio"))
        .and_then(Value::as_bool);

    Ok(LlamaPropsInfo {
        default_n_ctx,
        supports_reasoning_effort,
        reasoning_effort_levels,
        model_alias,
        vision,
        video,
        audio,
    })
}

async fn probe_slots_with_client(
    client: &reqwest::Client,
    base_url: &str,
) -> Result<Vec<LlamaSlotInfo>, LlmError> {
    let resp = client
        .get(format!("{base_url}/slots"))
        .send()
        .await
        .map_err(|e| LlmError::new(format!("GET /slots failed: {e}")))?;
    if !resp.status().is_success() {
        return Err(LlmError {
            message: format!("GET /slots returned HTTP {}", resp.status()),
            cancelled: false,
            status_code: Some(resp.status().as_u16()),
        });
    }
    let body: Value = resp
        .json()
        .await
        .map_err(|e| LlmError::new(format!("GET /slots invalid JSON: {e}")))?;
    let Some(arr) = body.as_array() else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let id = item.get("id").and_then(Value::as_i64).unwrap_or(0) as i32;
        let n_ctx = item.get("n_ctx").and_then(Value::as_u64).unwrap_or(0);
        let is_processing = item
            .get("is_processing")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        out.push(LlamaSlotInfo {
            id,
            n_ctx,
            is_processing,
        });
    }
    Ok(out)
}

/// Builds the exact `/v1/chat/completions` JSON request body with deterministic
/// field ordering so `llama-server` prompt caching stays hot across turns.
pub fn build_chat_completions_body(req: &LlmRequest, caps: &ModelCaps) -> Result<Value, LlmError> {
    let mut body = Map::new();
    body.insert("model".into(), json!(req.model));
    body.insert("stream".into(), json!(true));
    body.insert("stream_options".into(), json!({ "include_usage": true }));
    body.insert("cache_prompt".into(), json!(req.cache_prompt));

    if let Some(slot_id) = req.id_slot {
        if caps.supports_slot_pinning {
            body.insert("id_slot".into(), json!(slot_id));
        }
    }

    if let Some(ref effort) = req.reasoning_effort {
        let trimmed = effort.trim();
        if !trimmed.is_empty() {
            let is_off = trimmed.eq_ignore_ascii_case("none") || trimmed.eq_ignore_ascii_case("off");
            if is_off
                || caps
                    .reasoning_levels
                    .iter()
                    .any(|lvl| lvl.eq_ignore_ascii_case(trimmed))
            {
                body.insert("reasoning_effort".into(), json!(trimmed));
            }
        }
    }

    if let Some(budget) = req.reasoning_budget_tokens {
        if budget >= 0 {
            body.insert("reasoning_budget_tokens".into(), json!(budget));
            if let Some(ref msg) = req.reasoning_budget_message {
                if !msg.trim().is_empty() {
                    body.insert("reasoning_budget_message".into(), json!(msg));
                }
            }
        }
    }

    if let Some(enable_thinking) = req.enable_thinking {
        if caps.supports_thinking_toggle {
            body.insert(
                "chat_template_kwargs".into(),
                json!({ "enable_thinking": enable_thinking }),
            );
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

    let last_user_idx = req
        .messages
        .iter()
        .rposition(|m| matches!(m, ChatMessage::User { .. }));
    let mut messages = Vec::with_capacity(req.messages.len());
    for (idx, msg) in req.messages.iter().enumerate() {
        messages.push(encode_message(msg, last_user_idx == Some(idx))?);
    }
    body.insert("messages".into(), Value::Array(messages));

    if !req.tools.is_empty() {
        let tools: Vec<Value> = req.tools.iter().map(encode_tool).collect();
        body.insert("tools".into(), Value::Array(tools));
        body.insert("tool_choice".into(), json!("auto"));
    }

    Ok(Value::Object(body))
}

fn has_disk_backed_media(messages: &[ChatMessage]) -> bool {
    messages.iter().any(|m| match m {
        ChatMessage::User { attachments, .. } => {
            attachments.iter().any(|a| !a.source.starts_with("data:"))
        }
        _ => false,
    })
}

fn encode_message(msg: &ChatMessage, is_latest_user: bool) -> Result<Value, LlmError> {
    match msg {
        ChatMessage::System { content } => Ok(json!({
            "role": "system",
            "content": content,
        })),
        ChatMessage::User {
            content,
            attachments,
        } => {
            if attachments.is_empty() {
                Ok(json!({
                    "role": "user",
                    "content": content,
                }))
            } else {
                let mut meta_lines = Vec::with_capacity(attachments.len());
                let mut media_parts = Vec::with_capacity(attachments.len());
                for att in attachments {
                    match media::attachment_to_data_url(att) {
                        Ok(url) => {
                            meta_lines.push(media::format_attachment_metadata_line(att));
                            match att.kind {
                                MediaKind::Image => {
                                    media_parts.push(json!({
                                        "type": "image_url",
                                        "image_url": { "url": url },
                                    }));
                                }
                                MediaKind::Video => {
                                    media_parts.push(json!({
                                        "type": "video_url",
                                        "video_url": { "url": url },
                                    }));
                                }
                                MediaKind::Audio => {
                                    meta_lines.push(format!(
                                        "[audio input encoding pending: {}]",
                                        att.name
                                    ));
                                }
                            }
                        }
                        Err(e) => {
                            if is_latest_user {
                                return Err(LlmError::new(format!(
                                    "Failed to load attachment '{}': {e}",
                                    att.name
                                )));
                            }
                            meta_lines.push(format!(
                                "[attachment unavailable on disk: {} ({})]",
                                att.name, att.source
                            ));
                        }
                    }
                }
                let text_block = if !content.is_empty() && !meta_lines.is_empty() {
                    format!("{content}\n\n{}", meta_lines.join("\n"))
                } else if !meta_lines.is_empty() {
                    meta_lines.join("\n")
                } else {
                    content.clone()
                };
                let mut parts = Vec::with_capacity(media_parts.len() + 1);
                parts.extend(media_parts);
                if !text_block.is_empty() {
                    parts.push(json!({ "type": "text", "text": text_block }));
                }
                Ok(json!({
                    "role": "user",
                    "content": parts,
                }))
            }
        }
        ChatMessage::Assistant {
            content,
            reasoning_content,
            tool_calls,
        } => {
            let mut obj = Map::new();
            obj.insert("role".into(), json!("assistant"));
            if let Some(text) = content {
                obj.insert("content".into(), json!(text));
            } else if tool_calls.is_empty() {
                obj.insert("content".into(), json!(""));
            } else {
                obj.insert("content".into(), Value::Null);
            }
            if let Some(reasoning) = reasoning_content {
                if !reasoning.is_empty() {
                    obj.insert("reasoning_content".into(), json!(reasoning));
                }
            }
            if !tool_calls.is_empty() {
                let encoded: Vec<Value> = tool_calls
                    .iter()
                    .map(|tc| {
                        json!({
                            "id": tc.id,
                            "type": "function",
                            "function": {
                                "name": tc.name,
                                "arguments": tc.arguments,
                            }
                        })
                    })
                    .collect();
                obj.insert("tool_calls".into(), Value::Array(encoded));
            }
            Ok(Value::Object(obj))
        }
        ChatMessage::Tool {
            tool_call_id,
            name,
            content,
            ..
        } => Ok(json!({
            "role": "tool",
            "tool_call_id": tool_call_id,
            "name": name,
            "content": content,
        })),
    }
}

fn encode_tool(tool: &ToolSchema) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": tool.name,
            "description": tool.description,
            "parameters": tool.parameters,
        }
    })
}

/// Parses one SSE `data: ...` JSON payload from `llama-server /v1/chat/completions`
/// into zero or more normalized `LlmEvent`s.
pub fn parse_sse_data_payload(data: &str) -> Result<Vec<LlmEvent>, LlmError> {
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
        .map_err(|e| LlmError::new(format!("Malformed SSE chunk JSON: {e}")))?;

    if let Some(err) = val.get("error") {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| err.to_string());
        return Err(LlmError::new(format!("llama-server error: {msg}")));
    }

    let mut events = Vec::new();

    if let Some(choices) = val.get("choices").and_then(Value::as_array) {
        if let Some(choice) = choices.first() {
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

    if let Some(timings) = val.get("timings").and_then(Value::as_object) {
        let cache_n = timings.get("cache_n").and_then(Value::as_u64).unwrap_or(0);
        let prompt_n = timings.get("prompt_n").and_then(Value::as_u64).unwrap_or(0);
        let prompt_ms = timings.get("prompt_ms").and_then(Value::as_f64).unwrap_or(0.0);
        let prompt_per_second = timings
            .get("prompt_per_second")
            .and_then(Value::as_f64)
            .or_else(|| {
                if prompt_ms > 0.0 && prompt_n > 0 {
                    Some((prompt_n as f64) * 1000.0 / prompt_ms)
                } else {
                    None
                }
            });
        let predicted_n = timings
            .get("predicted_n")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let predicted_ms = timings
            .get("predicted_ms")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let predicted_per_second = timings
            .get("predicted_per_second")
            .and_then(Value::as_f64)
            .or_else(|| {
                if predicted_ms > 0.0 && predicted_n > 0 {
                    Some((predicted_n as f64) * 1000.0 / predicted_ms)
                } else {
                    None
                }
            });
        events.push(LlmEvent::Timings(LlamaTimings {
            cache_n,
            prompt_n,
            prompt_ms,
            prompt_per_second,
            predicted_n,
            predicted_ms,
            predicted_per_second,
        }));
    }

    Ok(events)
}

impl ModelClient for LlamaServerClient {
    fn capabilities(&self) -> ModelCaps {
        self.caps.clone()
    }

    fn complete_stream<'a>(
        &'a self,
        req: LlmRequest,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<LlmEventStream, LlmError>> {
        let url = format!("{}/v1/chat/completions", self.base_url);
        let caps = self.caps.clone();
        let http = self.http.clone();

        Box::pin(async move {
            let body = if has_disk_backed_media(&req.messages) {
                tokio::task::spawn_blocking(move || build_chat_completions_body(&req, &caps))
                    .await
                    .map_err(|e| LlmError::new(format!("Media encoding task failed: {e}")))??
            } else {
                build_chat_completions_body(&req, &caps)?
            };

            let resp = tokio::select! {
                _ = cancel.cancelled() => return Err(LlmError::cancelled()),
                r = http.post(&url).json(&body).send() => r.map_err(|e| LlmError::new(format!("POST {url} failed: {e}")))?,
            };

            let status = resp.status();
            if !status.is_success() {
                let err_body = resp.text().await.unwrap_or_default();
                return Err(LlmError {
                    message: format!("llama-server HTTP {status}: {}", err_body.trim()),
                    cancelled: false,
                    status_code: Some(status.as_u16()),
                });
            }

            let byte_stream = resp.bytes_stream();
            struct SseState<S> {
                inner: S,
                buf: String,
                pending: VecDeque<Result<LlmEvent, LlmError>>,
                cancel: CancellationToken,
                finished: bool,
            }

            let state = SseState {
                inner: byte_stream,
                buf: String::new(),
                pending: VecDeque::new(),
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
                            let s = String::from_utf8_lossy(&bytes);
                            st.buf.push_str(&s);
                            while let Some(nl_pos) = st.buf.find('\n') {
                                let line = st.buf[..nl_pos].trim_end_matches('\r').to_string();
                                st.buf.drain(..=nl_pos);
                                let trimmed = line.trim();
                                if trimmed.is_empty() || trimmed.starts_with(':') {
                                    continue;
                                }
                                if let Some(payload) = trimmed.strip_prefix("data:") {
                                    match parse_sse_data_payload(payload) {
                                        Ok(evts) => {
                                            for e in evts {
                                                st.pending.push_back(Ok(e));
                                            }
                                        }
                                        Err(e) => {
                                            st.finished = true;
                                            st.pending.push_back(Err(e));
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                        Some(Err(e)) => {
                            st.finished = true;
                            return Some((
                                Err(LlmError::new(format!("SSE stream read error: {e}"))),
                                st,
                            ));
                        }
                        None => {
                            // Flush any trailing line without newline.
                            let rem = st.buf.trim().to_string();
                            st.buf.clear();
                            if let Some(payload) = rem.strip_prefix("data:") {
                                match parse_sse_data_payload(payload) {
                                    Ok(evts) => {
                                        for e in evts {
                                            st.pending.push_back(Ok(e));
                                        }
                                    }
                                    Err(e) => st.pending.push_back(Err(e)),
                                }
                            }
                            st.finished = true;
                            if let Some(item) = st.pending.pop_front() {
                                return Some((item, st));
                            }
                            return None;
                        }
                    }
                }
            });

            Ok(Box::pin(stream) as LlmEventStream)
        })
    }

    fn cancel_slot<'a>(&'a self, id_slot: i32) -> BoxFuture<'a, ()> {
        let url = format!("{}/slots/{id_slot}/release", self.base_url);
        let http = self.http.clone();
        Box::pin(async move {
            let _ = tokio::time::timeout(Duration::from_millis(400), http.post(&url).send()).await;
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::MediaAttachment;

    fn sample_req(messages: Vec<ChatMessage>) -> LlmRequest {
        LlmRequest {
            model: "local".into(),
            messages,
            tools: Vec::new(),
            id_slot: Some(0),
            cache_prompt: true,
            reasoning_effort: None,
            reasoning_budget_tokens: None,
            reasoning_budget_message: None,
            enable_thinking: None,
            temperature: None,
            top_p: None,
            max_tokens: None,
        }
    }

    #[test]
    fn builds_single_content_array_with_raw_images_and_video() {
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("bw-llama-media-{pid}"));
        let _ = std::fs::create_dir_all(&dir);
        let img1 = dir.join("a.png");
        let img2 = dir.join("b.jpg");
        let vid = dir.join("clip.mp4");
        std::fs::write(&img1, b"foo").unwrap();
        std::fs::write(&img2, b"bar").unwrap();
        std::fs::write(&vid, b"foobar").unwrap();

        let req = sample_req(vec![ChatMessage::User {
            content: "Compare frames and clip".into(),
            attachments: vec![
                MediaAttachment {
                    kind: MediaKind::Image,
                    mime: "image/png".into(),
                    name: "a.png".into(),
                    size_bytes: 3,
                    source: img1.display().to_string(),
                },
                MediaAttachment {
                    kind: MediaKind::Image,
                    mime: "image/jpeg".into(),
                    name: "b.jpg".into(),
                    size_bytes: 3,
                    source: img2.display().to_string(),
                },
                MediaAttachment {
                    kind: MediaKind::Video,
                    mime: "video/mp4".into(),
                    name: "clip.mp4".into(),
                    size_bytes: 6,
                    source: vid.display().to_string(),
                },
            ],
        }]);

        let body = build_chat_completions_body(&req, &ModelCaps::default()).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        let parts = body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(parts.len(), 4);
        assert_eq!(
            parts[0],
            json!({ "type": "image_url", "image_url": { "url": "data:image/png;base64,Zm9v" } })
        );
        assert_eq!(
            parts[1],
            json!({ "type": "image_url", "image_url": { "url": "data:image/jpeg;base64,YmFy" } })
        );
        assert_eq!(
            parts[2],
            json!({ "type": "video_url", "video_url": { "url": "data:video/mp4;base64,Zm9vYmFy" } })
        );
        assert_eq!(parts[3]["type"], "text");
        let text = parts[3]["text"].as_str().unwrap();
        assert!(text.starts_with("Compare frames and clip\n\n"), "got: {text}");
        assert!(
            text.contains(&format!("[Attached image: {} (3 B)]", img1.display())),
            "got: {text}"
        );
        assert!(
            text.contains(&format!("[Attached image: {} (3 B)]", img2.display())),
            "got: {text}"
        );
        assert!(
            text.contains(&format!("[Attached video: {} (6 B)]", vid.display())),
            "got: {text}"
        );
    }

    #[test]
    fn missing_media_errors_on_latest_turn_and_degrades_on_history() {
        let missing = MediaAttachment {
            kind: MediaKind::Video,
            mime: "video/mp4".into(),
            name: "gone.mp4".into(),
            size_bytes: 10,
            source: "Z:\\definitely-missing\\gone.mp4".into(),
        };

        let err = build_chat_completions_body(
            &sample_req(vec![ChatMessage::User {
                content: "Inspect".into(),
                attachments: vec![missing.clone()],
            }]),
            &ModelCaps::default(),
        )
        .unwrap_err();
        assert!(err.message.contains("gone.mp4"));

        let body = build_chat_completions_body(
            &sample_req(vec![
                ChatMessage::User {
                    content: "Earlier".into(),
                    attachments: vec![missing],
                },
                ChatMessage::Assistant {
                    content: Some("Noted.".into()),
                    reasoning_content: None,
                    tool_calls: Vec::new(),
                },
                ChatMessage::User {
                    content: "Follow up".into(),
                    attachments: Vec::new(),
                },
            ]),
            &ModelCaps::default(),
        )
        .unwrap();
        let old_parts = body["messages"][0]["content"].as_array().unwrap();
        let old_text = old_parts[0]["text"].as_str().unwrap();
        assert!(old_text.contains("Earlier"), "got: {old_text}");
        assert!(
            old_text.contains("[attachment unavailable on disk: gone.mp4 (Z:\\definitely-missing\\gone.mp4)]"),
            "got: {old_text}"
        );
    }
}
