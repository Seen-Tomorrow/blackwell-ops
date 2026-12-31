//! Direct `llama-server` HTTP/SSE client (`/v1/chat/completions`, `/props`, `/slots`).
//!
//! Exploits local-inference features hidden by cloud APIs:
//! - Deterministic JSON payload construction for hot KV prefix reuse
//! - Explicit `id_slot` pinning & `cache_prompt: true`
//! - Exact `/props` reasoning-effort introspection & `/slots` per-slot `n_ctx`
//! - Exact `usage` + `timings` parsing from SSE stream
//! - Instant hard cancel via `CancellationToken` socket drop + optional slot release

use crate::llm::media::{self, MediaAttachment, MediaKind};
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

    body.insert(
        "messages".into(),
        Value::Array(encode_messages(&req.messages, caps)?),
    );

    if !req.tools.is_empty() {
        let tools: Vec<Value> = req.tools.iter().map(encode_tool).collect();
        body.insert("tools".into(), Value::Array(tools));
        body.insert("tool_choice".into(), json!("auto"));
    }

    Ok(Value::Object(body))
}

/// Bounded exponential backoff delays for pre-stream transient errors (503, 429,
/// slot-busy, or connection reset before the first SSE chunk).
pub(crate) const PRE_STREAM_RETRY_DELAYS_MS: [u64; 3] = [250, 750, 2000];

pub(crate) fn encode_messages(
    messages: &[ChatMessage],
    caps: &ModelCaps,
) -> Result<Vec<Value>, LlmError> {
    let last_user_idx = messages
        .iter()
        .rposition(|m| matches!(m, ChatMessage::User { .. }));
    let last_non_tool_idx = messages
        .iter()
        .rposition(|m| !matches!(m, ChatMessage::Tool { .. }));
    let mut encoded = Vec::with_capacity(messages.len());
    for (idx, msg) in messages.iter().enumerate() {
        let is_latest = match msg {
            ChatMessage::User { .. } => last_user_idx == Some(idx),
            ChatMessage::Tool { .. } => last_non_tool_idx.map_or(true, |i| idx > i),
            _ => false,
        };
        encoded.push(encode_message(msg, is_latest, caps)?);
    }
    Ok(encoded)
}

fn has_disk_backed_media(messages: &[ChatMessage], caps: &ModelCaps) -> bool {
    let needs_disk_read = |a: &MediaAttachment| {
        if a.source.starts_with("data:") {
            return false;
        }
        match a.kind {
            MediaKind::Image => caps.vision,
            MediaKind::Video => caps.video,
            MediaKind::Audio => caps.audio,
        }
    };
    messages.iter().any(|m| match m {
        ChatMessage::User { attachments, .. } | ChatMessage::Tool { attachments, .. } => {
            attachments.iter().any(needs_disk_read)
        }
        _ => false,
    })
}

fn encode_multimodal_parts(
    content: &str,
    attachments: &[MediaAttachment],
    is_latest: bool,
    caps: &ModelCaps,
) -> Result<Vec<Value>, LlmError> {
    let mut meta_lines = Vec::with_capacity(attachments.len());
    let mut media_parts = Vec::with_capacity(attachments.len());
    for att in attachments {
        match att.kind {
            MediaKind::Audio => {
                if !caps.audio {
                    meta_lines.push(format!(
                        "[audio attachment omitted: {} ({}) — active seat has audio disabled]",
                        att.name,
                        media::format_human_bytes(att.size_bytes)
                    ));
                    continue;
                }
                match media::attachment_to_base64(att) {
                    Ok(b64) => {
                        meta_lines.push(media::format_attachment_metadata_line(att));
                        media_parts.push(json!({
                            "type": "input_audio",
                            "input_audio": {
                                "data": b64,
                                "format": media::audio_format_for_mime(&att.mime),
                            },
                        }));
                    }
                    Err(e) => {
                        if is_latest {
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
            MediaKind::Image | MediaKind::Video => {
                if att.kind == MediaKind::Image && !caps.vision {
                    meta_lines.push(format!(
                        "[image attachment omitted: {} ({}) — active seat has vision disabled]",
                        att.name,
                        media::format_human_bytes(att.size_bytes)
                    ));
                    continue;
                }
                if att.kind == MediaKind::Video && !caps.video {
                    meta_lines.push(format!(
                        "[video attachment omitted: {} ({}) — active seat has video disabled]",
                        att.name,
                        media::format_human_bytes(att.size_bytes)
                    ));
                    continue;
                }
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
                            MediaKind::Audio => unreachable!(),
                        }
                    }
                    Err(e) => {
                        if is_latest {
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
        }
    }
    let text_block = if !content.is_empty() && !meta_lines.is_empty() {
        format!("{content}\n\n{}", meta_lines.join("\n"))
    } else if !meta_lines.is_empty() {
        meta_lines.join("\n")
    } else {
        content.to_string()
    };
    let mut parts = Vec::with_capacity(media_parts.len() + 1);
    parts.extend(media_parts);
    if !text_block.is_empty() {
        parts.push(json!({ "type": "text", "text": text_block }));
    }
    Ok(parts)
}

pub(crate) fn encode_message(
    msg: &ChatMessage,
    is_latest: bool,
    caps: &ModelCaps,
) -> Result<Value, LlmError> {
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
                let parts = encode_multimodal_parts(content, attachments, is_latest, caps)?;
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
            attachments,
        } => {
            if attachments.is_empty() {
                Ok(json!({
                    "role": "tool",
                    "tool_call_id": tool_call_id,
                    "name": name,
                    "content": content,
                }))
            } else {
                let parts = encode_multimodal_parts(content, attachments, is_latest, caps)?;
                Ok(json!({
                    "role": "tool",
                    "tool_call_id": tool_call_id,
                    "name": name,
                    "content": parts,
                }))
            }
        }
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

/// Returns true when an error before the first SSE chunk is eligible for bounded
/// exponential backoff retry (`503`, `429`, slot-busy JSON body, or pre-stream
/// transport/connection reset).
pub(crate) fn is_transient_pre_stream_error(status_code: Option<u16>, body_or_message: &str) -> bool {
    if matches!(status_code, Some(503 | 429)) {
        return true;
    }
    let lower = body_or_message.to_ascii_lowercase();
    let slot_busy = lower.contains("no slot")
        || lower.contains("no available slot")
        || lower.contains("all slots")
        || lower.contains("slot is busy")
        || lower.contains("slot busy")
        || lower.contains("slot unavailable")
        || lower.contains("slots are busy")
        || lower.contains("server is busy")
        || lower.contains("server busy")
        || lower.contains("loading model")
        || lower.contains("too many requests")
        || lower.contains("rate limit")
        || lower.contains("overloaded");
    if slot_busy {
        return true;
    }
    if status_code.is_none() {
        return is_transient_transport_message(&lower);
    }
    false
}

fn is_transient_transport_message(lower: &str) -> bool {
    lower.contains("connection reset")
        || lower.contains("reset by peer")
        || lower.contains("forcibly closed")
        || lower.contains("broken pipe")
        || lower.contains("unexpected eof")
        || lower.contains("connection closed")
        || lower.contains("connection aborted")
        || lower.contains("connection refused")
        || lower.contains("os error 10054")
        || lower.contains("os error 10053")
        || lower.contains("os error 10061")
        || lower.contains("error sending request")
        || lower.contains("incomplete message")
}

async fn sleep_before_retry(delay: Duration, cancel: &CancellationToken) -> Result<(), LlmError> {
    tokio::select! {
        _ = cancel.cancelled() => Err(LlmError::cancelled()),
        _ = tokio::time::sleep(delay) => Ok(()),
    }
}

fn drain_sse_lines(
    buf: &mut String,
    pending: &mut VecDeque<Result<LlmEvent, LlmError>>,
    finished: &mut bool,
) {
    while let Some(nl_pos) = buf.find('\n') {
        let line = buf[..nl_pos].trim_end_matches('\r').to_string();
        buf.drain(..=nl_pos);
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(':') {
            continue;
        }
        if let Some(payload) = trimmed.strip_prefix("data:") {
            match parse_sse_data_payload(payload) {
                Ok(evts) => {
                    for e in evts {
                        pending.push_back(Ok(e));
                    }
                }
                Err(e) => {
                    *finished = true;
                    pending.push_back(Err(e));
                    break;
                }
            }
        }
    }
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
            let body = if has_disk_backed_media(&req.messages, &caps) {
                tokio::task::spawn_blocking(move || build_chat_completions_body(&req, &caps))
                    .await
                    .map_err(|e| LlmError::new(format!("Media encoding task failed: {e}")))??
            } else {
                build_chat_completions_body(&req, &caps)?
            };

            let mut attempt: usize = 0;
            let (byte_stream, initial_buf, initial_pending, initial_finished) = loop {
                if cancel.is_cancelled() {
                    return Err(LlmError::cancelled());
                }

                let send_res = tokio::select! {
                    _ = cancel.cancelled() => return Err(LlmError::cancelled()),
                    r = http.post(&url).json(&body).send() => r,
                };

                let resp = match send_res {
                    Ok(r) => r,
                    Err(e) => {
                        let msg = format!("POST {url} failed: {e}");
                        let retryable = e.is_connect()
                            || e.is_timeout()
                            || is_transient_pre_stream_error(None, &e.to_string());
                        if retryable && attempt < PRE_STREAM_RETRY_DELAYS_MS.len() {
                            let delay = Duration::from_millis(PRE_STREAM_RETRY_DELAYS_MS[attempt]);
                            attempt += 1;
                            sleep_before_retry(delay, &cancel).await?;
                            continue;
                        }
                        return Err(LlmError::new(msg));
                    }
                };

                let status = resp.status();
                if !status.is_success() {
                    let code = status.as_u16();
                    let err_body = tokio::select! {
                        _ = cancel.cancelled() => return Err(LlmError::cancelled()),
                        t = resp.text() => t.unwrap_or_default(),
                    };
                    if is_transient_pre_stream_error(Some(code), &err_body)
                        && attempt < PRE_STREAM_RETRY_DELAYS_MS.len()
                    {
                        let delay = Duration::from_millis(PRE_STREAM_RETRY_DELAYS_MS[attempt]);
                        attempt += 1;
                        sleep_before_retry(delay, &cancel).await?;
                        continue;
                    }
                    return Err(LlmError {
                        message: format!("llama-server HTTP {status}: {}", err_body.trim()),
                        cancelled: false,
                        status_code: Some(code),
                    });
                }

                // Wait for the first chunk inside the retry loop so connection resets
                // before streaming starts can be retried cleanly. Once bytes arrive,
                // never retry.
                let mut byte_stream = resp.bytes_stream();
                let first_chunk = tokio::select! {
                    _ = cancel.cancelled() => return Err(LlmError::cancelled()),
                    chunk = byte_stream.next() => chunk,
                };

                match first_chunk {
                    Some(Ok(bytes)) => {
                        let mut buf = String::new();
                        let mut pending = VecDeque::new();
                        let mut finished = false;
                        buf.push_str(&String::from_utf8_lossy(&bytes));
                        drain_sse_lines(&mut buf, &mut pending, &mut finished);
                        break (byte_stream, buf, pending, finished);
                    }
                    Some(Err(e)) => {
                        let msg = format!("SSE stream read error: {e}");
                        if is_transient_pre_stream_error(None, &e.to_string())
                            && attempt < PRE_STREAM_RETRY_DELAYS_MS.len()
                        {
                            let delay = Duration::from_millis(PRE_STREAM_RETRY_DELAYS_MS[attempt]);
                            attempt += 1;
                            sleep_before_retry(delay, &cancel).await?;
                            continue;
                        }
                        return Err(LlmError::new(msg));
                    }
                    None => {
                        break (byte_stream, String::new(), VecDeque::new(), true);
                    }
                }
            };

            struct SseState<S> {
                inner: S,
                buf: String,
                pending: VecDeque<Result<LlmEvent, LlmError>>,
                cancel: CancellationToken,
                finished: bool,
            }

            let state = SseState {
                inner: byte_stream,
                buf: initial_buf,
                pending: initial_pending,
                cancel,
                finished: initial_finished,
            };

            let stream = futures_util::stream::unfold(state, |mut st| async move {
                loop {
                    if st.cancel.is_cancelled() {
                        st.finished = true;
                        return Some((Err(LlmError::cancelled()), st));
                    }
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
                            drain_sse_lines(&mut st.buf, &mut st.pending, &mut st.finished);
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

        let mm_caps = ModelCaps {
            vision: true,
            video: true,
            ..Default::default()
        };
        let body = build_chat_completions_body(&req, &mm_caps).unwrap();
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

        let vid_caps = ModelCaps {
            video: true,
            ..Default::default()
        };
        let err = build_chat_completions_body(
            &sample_req(vec![ChatMessage::User {
                content: "Inspect".into(),
                attachments: vec![missing.clone()],
            }]),
            &vid_caps,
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
            &vid_caps,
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

    #[test]
    fn encodes_input_audio_when_enabled_and_omits_payload_when_disabled() {
        let dir = std::env::temp_dir().join(format!("bw-llama-audio-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let wav = dir.join("clip.wav");
        std::fs::write(&wav, b"foobar").unwrap();

        let disk_att = MediaAttachment {
            kind: MediaKind::Audio,
            mime: "audio/wav".into(),
            name: "clip.wav".into(),
            size_bytes: 6,
            source: wav.display().to_string(),
        };
        let inline_att = MediaAttachment {
            kind: MediaKind::Audio,
            mime: "audio/mpeg".into(),
            name: "tone.mp3".into(),
            size_bytes: 3,
            source: "data:audio/mpeg;base64,Zm9v".into(),
        };
        let user_msg = ChatMessage::User {
            content: "Transcribe both".into(),
            attachments: vec![disk_att.clone(), inline_att],
        };

        let audio_caps = ModelCaps {
            audio: true,
            ..Default::default()
        };
        let encoded_on = encode_message(&user_msg, true, &audio_caps).unwrap();
        let parts = encoded_on["content"].as_array().unwrap();
        assert_eq!(parts.len(), 3);
        assert_eq!(
            parts[0],
            json!({
                "type": "input_audio",
                "input_audio": { "data": "Zm9vYmFy", "format": "wav" }
            })
        );
        assert_eq!(
            parts[1],
            json!({
                "type": "input_audio",
                "input_audio": { "data": "Zm9v", "format": "mp3" }
            })
        );
        let text_on = parts[2]["text"].as_str().unwrap();
        assert!(text_on.contains("[Attached audio:"), "got: {text_on}");
        assert!(text_on.contains("tone.mp3"), "got: {text_on}");

        let missing_audio = ChatMessage::User {
            content: "Listen".into(),
            attachments: vec![MediaAttachment {
                kind: MediaKind::Audio,
                mime: "audio/wav".into(),
                name: "secret.wav".into(),
                size_bytes: 2048,
                source: "Z:\\never-read-when-disabled\\secret.wav".into(),
            }],
        };
        let encoded_off = encode_message(&missing_audio, true, &ModelCaps::default()).unwrap();
        let off_parts = encoded_off["content"].as_array().unwrap();
        assert_eq!(off_parts.len(), 1);
        assert_eq!(off_parts[0]["type"], "text");
        let text_off = off_parts[0]["text"].as_str().unwrap();
        assert!(
            text_off.contains("[audio attachment omitted: secret.wav (2.0 KB)"),
            "got: {text_off}"
        );
        assert!(text_off.contains("audio disabled"), "got: {text_off}");
        assert!(!text_off.contains("input_audio"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn encodes_tool_messages_plain_when_empty_and_multimodal_when_attached() {
        let plain = ChatMessage::Tool {
            tool_call_id: "call_1".into(),
            name: "read_file".into(),
            content: "hello".into(),
            attachments: Vec::new(),
        };
        let encoded_plain = encode_message(&plain, true, &ModelCaps::default()).unwrap();
        assert_eq!(
            encoded_plain,
            json!({
                "role": "tool",
                "tool_call_id": "call_1",
                "name": "read_file",
                "content": "hello",
            })
        );

        let attached = ChatMessage::Tool {
            tool_call_id: "call_2".into(),
            name: "read_file".into(),
            content: "Media file: shot.png".into(),
            attachments: vec![
                MediaAttachment {
                    kind: MediaKind::Image,
                    mime: "image/png".into(),
                    name: "shot.png".into(),
                    size_bytes: 3,
                    source: "data:image/png;base64,Zm9v".into(),
                },
                MediaAttachment {
                    kind: MediaKind::Audio,
                    mime: "audio/flac".into(),
                    name: "clip.flac".into(),
                    size_bytes: 3,
                    source: "data:audio/flac;base64,YmFy".into(),
                },
            ],
        };
        let audio_caps = ModelCaps {
            vision: true,
            audio: true,
            ..Default::default()
        };
        let encoded_mm = encode_message(&attached, true, &audio_caps).unwrap();
        assert_eq!(encoded_mm["role"], "tool");
        assert_eq!(encoded_mm["tool_call_id"], "call_2");
        assert_eq!(encoded_mm["name"], "read_file");
        let parts = encoded_mm["content"].as_array().unwrap();
        assert_eq!(parts.len(), 3);
        assert_eq!(
            parts[0],
            json!({ "type": "image_url", "image_url": { "url": "data:image/png;base64,Zm9v" } })
        );
        assert_eq!(
            parts[1],
            json!({ "type": "input_audio", "input_audio": { "data": "YmFy", "format": "flac" } })
        );
        assert_eq!(parts[2]["type"], "text");
        assert!(parts[2]["text"]
            .as_str()
            .unwrap()
            .starts_with("Media file: shot.png"));

        let vision_only_caps = ModelCaps {
            vision: true,
            ..Default::default()
        };
        let encoded_no_audio = encode_message(&attached, true, &vision_only_caps).unwrap();
        let no_audio_parts = encoded_no_audio["content"].as_array().unwrap();
        assert_eq!(no_audio_parts.len(), 2);
        assert_eq!(no_audio_parts[0]["type"], "image_url");
        assert!(no_audio_parts[1]["text"]
            .as_str()
            .unwrap()
            .contains("audio attachment omitted: clip.flac"));

        let encoded_text_only = encode_message(&attached, true, &ModelCaps::default()).unwrap();
        let text_only_parts = encoded_text_only["content"].as_array().unwrap();
        assert_eq!(text_only_parts.len(), 1);
        let text_only = text_only_parts[0]["text"].as_str().unwrap();
        assert!(text_only.contains("image attachment omitted: shot.png"));
        assert!(text_only.contains("vision disabled"));
        assert!(text_only.contains("audio attachment omitted: clip.flac"));
        assert!(text_only.contains("audio disabled"));
    }

    #[test]
    fn encodes_tool_attachment_missing_degrades_only_after_subsequent_message() {
        let missing_tool = ChatMessage::Tool {
            tool_call_id: "call_old".into(),
            name: "read_file".into(),
            content: "Media file".into(),
            attachments: vec![MediaAttachment {
                kind: MediaKind::Image,
                mime: "image/png".into(),
                name: "old.png".into(),
                size_bytes: 5,
                source: "Z:\\definitely-missing\\old.png".into(),
            }],
        };
        let vis_caps = ModelCaps {
            vision: true,
            ..Default::default()
        };
        assert!(encode_messages(&[missing_tool.clone()], &vis_caps).is_err());

        let msgs = vec![
            missing_tool,
            ChatMessage::Assistant {
                content: Some("Saw it".into()),
                reasoning_content: None,
                tool_calls: Vec::new(),
            },
        ];
        let encoded = encode_messages(&msgs, &vis_caps).unwrap();
        let txt = encoded[0]["content"][0]["text"].as_str().unwrap();
        assert!(txt.contains("attachment unavailable on disk: old.png"));

        // When vision is disabled, disk read is skipped even on latest message.
        let omitted = encode_messages(&msgs[..1], &ModelCaps::default()).unwrap();
        let omitted_txt = omitted[0]["content"][0]["text"].as_str().unwrap();
        assert!(omitted_txt.contains("image attachment omitted: old.png"));
        assert!(omitted_txt.contains("vision disabled"));
    }

    #[test]
    fn retry_eligibility_helper_matches_only_transient_pre_stream_errors() {
        assert!(is_transient_pre_stream_error(Some(503), "service unavailable"));
        assert!(is_transient_pre_stream_error(Some(429), "rate limited"));
        assert!(is_transient_pre_stream_error(
            Some(500),
            r#"{"error":{"message":"no available slot"}}"#
        ));
        assert!(is_transient_pre_stream_error(
            Some(503),
            r#"{"error":{"message":"Loading model"}}"#
        ));
        assert!(is_transient_pre_stream_error(
            None,
            "connection reset by peer"
        ));
        assert!(is_transient_pre_stream_error(
            None,
            "tcp connect error: os error 10054"
        ));

        assert!(!is_transient_pre_stream_error(Some(400), "bad request"));
        assert!(!is_transient_pre_stream_error(Some(401), "unauthorized"));
        assert!(!is_transient_pre_stream_error(Some(404), "not found"));
        assert!(!is_transient_pre_stream_error(
            Some(400),
            "invalid id_slot 99"
        ));
        assert!(!is_transient_pre_stream_error(None, "invalid JSON payload"));
    }

    #[tokio::test]
    async fn complete_stream_retries_transient_503_and_respects_cancel_during_backoff() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut req_count = 0usize;
            while req_count < 2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                req_count += 1;
                if req_count == 1 {
                    let err_body = r#"{"error":{"message":"server is busy"}}"#;
                    let resp = format!(
                        "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err_body}",
                        err_body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                } else {
                    let body = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                }
            }
            req_count
        });

        let client = LlamaServerClient::new(format!("http://{addr}"), ModelCaps::default()).unwrap();
        let req = sample_req(vec![ChatMessage::User {
            content: "ping".into(),
            attachments: Vec::new(),
        }]);
        let mut stream = client
            .complete_stream(req.clone(), CancellationToken::new())
            .await
            .unwrap();
        let mut got_text = String::new();
        while let Some(item) = stream.next().await {
            if let Ok(LlmEvent::TextDelta(t)) = item {
                got_text.push_str(&t);
            }
        }
        assert_eq!(got_text, "ok");
        assert_eq!(server.await.unwrap(), 2);

        // Cancel during backoff sleep returns cancelled promptly.
        let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let server2 = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener2.accept().await {
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let resp = "HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        let client2 =
            LlamaServerClient::new(format!("http://{addr2}"), ModelCaps::default()).unwrap();
        let cancel = CancellationToken::new();
        let cancel_clone = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            cancel_clone.cancel();
        });
        let err = match client2.complete_stream(req, cancel).await {
            Ok(_) => panic!("expected cancelled error"),
            Err(e) => e,
        };
        assert!(err.cancelled, "expected cancelled error, got: {err}");
        let _ = server2.await;
    }
}
