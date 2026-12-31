//! Direct LLM backend abstraction (`ModelClient`) + `llama-server` implementation.
//!
//! v1 ships `LlamaServerClient` speaking `/v1/chat/completions`, `/props`, and
//! `/slots` natively. Future Frontier Cloud providers (OpenAI / Anthropic /
//! Gemini Master Brain orchestrators) implement the same `ModelClient` trait
//! without touching runtime, policy, tools, or swarm code.

pub mod cloud;
pub mod llama;
pub mod media;
pub mod normalize;

pub use media::{MediaAttachment, MediaKind};

use futures_util::stream::BoxStream;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::future::Future;
use std::pin::Pin;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelProviderKind {
    LocalLlama,
    CloudOpenAi,
    CloudAnthropic,
    CloudGemini,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCaps {
    pub max_ctx: u64,
    pub supports_slot_pinning: bool,
    pub supports_cache_prompt: bool,
    pub reasoning_levels: Vec<String>,
    pub supports_thinking_toggle: bool,
    pub vision: bool,
    pub video: bool,
    pub audio: bool,
    pub kind: ModelProviderKind,
}

impl Default for ModelCaps {
    fn default() -> Self {
        Self {
            max_ctx: 32_768,
            supports_slot_pinning: true,
            supports_cache_prompt: true,
            reasoning_levels: Vec::new(),
            supports_thinking_toggle: false,
            vision: false,
            video: false,
            audio: false,
            kind: ModelProviderKind::LocalLlama,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallRecord {
    pub id: String,
    pub name: String,
    /// Raw JSON string (OpenAI/llama.cpp wire format).
    pub arguments: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "lowercase")]
pub enum ChatMessage {
    System {
        content: String,
    },
    User {
        content: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<MediaAttachment>,
    },
    Assistant {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning_content: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tool_calls: Vec<ToolCallRecord>,
    },
    Tool {
        tool_call_id: String,
        name: String,
        content: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<MediaAttachment>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSchema {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone)]
pub struct LlmRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    pub tools: Vec<ToolSchema>,
    pub id_slot: Option<i32>,
    pub cache_prompt: bool,
    pub reasoning_effort: Option<String>,
    /// Native llama-server hard thinking token cap (`-1` = unlimited, `0` = immediate end, `N > 0` = cap).
    pub reasoning_budget_tokens: Option<i32>,
    /// Optional message injected by llama-server before closing the thinking tag when budget runs out.
    pub reasoning_budget_message: Option<String>,
    pub enable_thinking: Option<bool>,
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub max_tokens: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmUsage {
    pub prompt_tokens: u64,
    pub cached_tokens: u64,
    pub completion_tokens: u64,
    pub reasoning_tokens: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlamaTimings {
    pub cache_n: u64,
    pub prompt_n: u64,
    pub prompt_ms: f64,
    pub prompt_per_second: Option<f64>,
    pub predicted_n: u64,
    pub predicted_ms: f64,
    pub predicted_per_second: Option<f64>,
}

#[derive(Debug, Clone)]
pub enum LlmEvent {
    TextDelta(String),
    ReasoningDelta(String),
    ToolCallDelta {
        index: usize,
        id: Option<String>,
        name: Option<String>,
        arguments_chunk: Option<String>,
    },
    Usage(LlmUsage),
    Timings(LlamaTimings),
    Done {
        finish_reason: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct LlmError {
    pub message: String,
    pub cancelled: bool,
    pub status_code: Option<u16>,
}

impl LlmError {
    pub fn new(msg: impl Into<String>) -> Self {
        Self {
            message: msg.into(),
            cancelled: false,
            status_code: None,
        }
    }

    pub fn cancelled() -> Self {
        Self {
            message: "Request cancelled".to_string(),
            cancelled: true,
            status_code: None,
        }
    }
}

impl std::fmt::Display for LlmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for LlmError {}

pub type LlmEventStream = BoxStream<'static, Result<LlmEvent, LlmError>>;
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Provider-agnostic streaming LLM client.
pub trait ModelClient: Send + Sync {
    fn capabilities(&self) -> ModelCaps;

    fn complete_stream<'a>(
        &'a self,
        req: LlmRequest,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<LlmEventStream, LlmError>>;

    /// Optional hard slot release after socket abort (no-op on cloud providers).
    fn cancel_slot<'a>(&'a self, _id_slot: i32) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
}
