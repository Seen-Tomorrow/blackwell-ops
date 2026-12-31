//! Typed, versioned event stream emitted by `bw-agent` to any host
//! (Tauri UI, headless CLI, Windows Service, or benchmark harness).

use crate::llm::MediaAttachment;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const AGENT_EVENT_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventEnvelope {
    pub schema_version: u32,
    pub ts_ms: i64,
    pub session_id: String,
    pub agent_id: String,
    pub event: AgentEvent,
}

impl EventEnvelope {
    pub fn now(session_id: impl Into<String>, agent_id: impl Into<String>, event: AgentEvent) -> Self {
        Self {
            schema_version: AGENT_EVENT_SCHEMA_VERSION,
            ts_ms: chrono::Utc::now().timestamp_millis(),
            session_id: session_id.into(),
            agent_id: agent_id.into(),
            event,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStepStatus {
    Pending,
    InProgress,
    Completed,
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanStep {
    pub title: String,
    pub status: PlanStepStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposedToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnMetricsPayload {
    pub turn_index: u32,
    pub prompt_tokens: u64,
    pub cached_tokens: u64,
    pub completion_tokens: u64,
    pub reasoning_tokens: u64,
    pub cache_hit_pct: f64,
    pub prompt_tps: Option<f64>,
    pub decode_tps: Option<f64>,
    pub slot_id: Option<i32>,
    pub slot_ctx: u64,
    pub recovered_raw_tool_call: bool,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum AgentEvent {
    SessionCreated {
        cwd: String,
        seat_id: String,
        title: String,
    },
    TurnStarted {
        turn_id: String,
        user_text: String,
        seat_id: String,
        slot_id: Option<i32>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<MediaAttachment>,
    },
    TextDelta {
        turn_id: String,
        delta: String,
    },
    ReasoningDelta {
        turn_id: String,
        delta: String,
    },
    ToolCallsProposed {
        turn_id: String,
        step_index: u32,
        calls: Vec<ProposedToolCall>,
    },
    ToolExecutionStarted {
        turn_id: String,
        call_id: String,
        tool_name: String,
        summary: String,
    },
    ToolExecutionFinished {
        turn_id: String,
        call_id: String,
        tool_name: String,
        ok: bool,
        duration_ms: u64,
        output: String,
        diff: Option<String>,
        file_path: Option<String>,
        guard_action: Option<String>,
        guard_reason: Option<String>,
    },
    ApprovalRequested {
        request_id: String,
        turn_id: String,
        call_id: String,
        tool_name: String,
        reason: String,
        summary: String,
        args: Value,
    },
    ApprovalResolved {
        request_id: String,
        approved: bool,
        reason: Option<String>,
    },
    TurnMetrics {
        turn_id: String,
        metrics: TurnMetricsPayload,
    },
    ContextCompacted {
        turn_id: String,
        tier: u8,
        before_tokens: u64,
        after_tokens: u64,
        pruned_entries: usize,
    },
    SteerInjected {
        turn_id: String,
        text: String,
    },
    FileCheckpointUpdated {
        turn_id: String,
        file_count: usize,
        rel_path: String,
    },
    PlanUpdated {
        turn_id: String,
        explanation: Option<String>,
        steps: Vec<PlanStep>,
    },
    SubagentSpawned {
        turn_id: String,
        subagent_id: String,
        name: String,
        role: String,
        seat_id: String,
        seat_alias: String,
        slot_id: Option<i32>,
        task_preview: String,
    },
    SubagentQueued {
        turn_id: String,
        subagent_id: String,
        name: String,
        role: String,
        queue_position: usize,
    },
    SubagentStatusChanged {
        turn_id: String,
        subagent_id: String,
        status: String,
        seat_id: Option<String>,
        seat_alias: Option<String>,
        slot_id: Option<i32>,
    },
    SubagentCompleted {
        turn_id: String,
        subagent_id: String,
        name: String,
        role: String,
        status: String,
        summary: String,
        files_modified: Vec<String>,
        elapsed_ms: u64,
        prompt_tokens: u64,
        cached_tokens: u64,
        completion_tokens: u64,
    },
    TurnCompleted {
        turn_id: String,
        final_text: String,
        steps: u32,
    },
    TurnCancelled {
        turn_id: String,
        reason: String,
    },
    Error {
        turn_id: Option<String>,
        message: String,
    },
}

pub type EventSink = std::sync::Arc<dyn Fn(EventEnvelope) + Send + Sync>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_event_serializes_variant_tags_and_fields_in_camel_case() {
        let approval = serde_json::to_value(AgentEvent::ApprovalRequested {
            request_id: "apr-1".into(),
            turn_id: "turn-1".into(),
            call_id: "call-1".into(),
            tool_name: "win_maint".into(),
            reason: "Recycle".into(),
            summary: "foo.txt".into(),
            args: serde_json::json!({ "action": "recycle" }),
        })
        .unwrap();
        assert_eq!(approval["type"], "approvalRequested");
        assert_eq!(approval["requestId"], "apr-1");
        assert_eq!(approval["turnId"], "turn-1");
        assert_eq!(approval["callId"], "call-1");
        assert_eq!(approval["toolName"], "win_maint");
        assert!(approval.get("request_id").is_none());

        let tool_done = serde_json::to_value(AgentEvent::ToolExecutionFinished {
            turn_id: "t1".into(),
            call_id: "c1".into(),
            tool_name: "edit_file".into(),
            ok: true,
            duration_ms: 12,
            output: "ok".into(),
            diff: None,
            file_path: Some("a.rs".into()),
            guard_action: Some("prompted".into()),
            guard_reason: Some("reason".into()),
        })
        .unwrap();
        assert_eq!(tool_done["type"], "toolExecutionFinished");
        assert_eq!(tool_done["durationMs"], 12);
        assert_eq!(tool_done["filePath"], "a.rs");
        assert_eq!(tool_done["guardAction"], "prompted");
        assert_eq!(tool_done["guardReason"], "reason");

        let sub = serde_json::to_value(AgentEvent::SubagentCompleted {
            turn_id: "t1".into(),
            subagent_id: "sub-1".into(),
            name: "w1".into(),
            role: "worker".into(),
            status: "completed".into(),
            summary: "done".into(),
            files_modified: vec!["a.rs".into()],
            elapsed_ms: 99,
            prompt_tokens: 100,
            cached_tokens: 80,
            completion_tokens: 20,
        })
        .unwrap();
        assert_eq!(sub["type"], "subagentCompleted");
        assert_eq!(sub["subagentId"], "sub-1");
        assert_eq!(sub["filesModified"][0], "a.rs");
        assert_eq!(sub["elapsedMs"], 99);
        assert_eq!(sub["promptTokens"], 100);
        assert_eq!(sub["cachedTokens"], 80);
        assert_eq!(sub["completionTokens"], 20);

        let plan = serde_json::to_value(AgentEvent::PlanUpdated {
            turn_id: "t2".into(),
            explanation: Some("Started".into()),
            steps: vec![PlanStep {
                title: "Write tests".into(),
                status: PlanStepStatus::InProgress,
            }],
        })
        .unwrap();
        assert_eq!(plan["type"], "planUpdated");
        assert_eq!(plan["turnId"], "t2");
        assert_eq!(plan["explanation"], "Started");
        assert_eq!(plan["steps"][0]["title"], "Write tests");
        assert_eq!(plan["steps"][0]["status"], "in_progress");

        let started = serde_json::to_value(AgentEvent::TurnStarted {
            turn_id: "t3".into(),
            user_text: "Watch clip".into(),
            seat_id: "seat:0".into(),
            slot_id: Some(0),
            attachments: vec![MediaAttachment {
                kind: crate::llm::MediaKind::Video,
                mime: "video/mp4".into(),
                name: "clip.mp4".into(),
                size_bytes: 1234,
                source: "C:\\clip.mp4".into(),
            }],
        })
        .unwrap();
        assert_eq!(started["type"], "turnStarted");
        assert_eq!(started["attachments"][0]["kind"], "video");
        assert_eq!(started["attachments"][0]["sizeBytes"], 1234);
    }
}
