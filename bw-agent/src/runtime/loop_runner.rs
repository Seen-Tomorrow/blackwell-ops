//! Deterministic streaming turn loop & parallel tool executor.
//!
//! - Keeps system prompt + tool schemas byte-identical across turns (hot KV)
//! - Streams `TextDelta` / `ReasoningDelta` live to `EventSink`
//! - Runs `SecurityPolicy` + `ApprovalGate` + `AuditLog` around every tool call
//! - Executes independent tool calls concurrently while serializing edits to the
//!   same canonical file path
//! - Supports instant `CancellationToken` abort + `ModelClient::cancel_slot()`

use crate::events::{
    AgentEvent, EventEnvelope, EventSink, ProposedToolCall, TurnMetricsPayload,
};
use crate::llm::normalize::{parse_tool_arguments, try_recover_raw_tool_calls, ToolCallAccumulator};
use crate::llm::{
    ChatMessage, LlamaTimings, LlmEvent, LlmRequest, LlmUsage, MediaAttachment, ModelClient,
    ToolCallRecord,
};
use crate::policy::audit::{AuditInput, AuditLog};
use crate::policy::{ApprovalGate, ApprovalRequest, PolicyDecision, SecurityPolicy};
use crate::runtime::checkpoint::CheckpointManager;
use crate::runtime::context::{maybe_compact_tier2, maybe_prune_tier1};
use crate::runtime::session::{SessionRecord, SessionState, SessionStore};
use crate::tools::cache::{FileReadCache, ReadTracker};
use crate::tools::{ToolContext, ToolOutput, ToolRegistry};
use futures_util::StreamExt;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

const DEFAULT_MAX_STEPS: u32 = 32;
const DEFAULT_BUDGET_MSG: &str =
    "\n[Thinking budget reached — stop deliberating and emit the tool call or final answer now.]";

pub type FileLockMap = Arc<AsyncMutex<HashMap<PathBuf, Arc<AsyncMutex<()>>>>>;
pub type SteerQueue = Arc<AsyncMutex<VecDeque<String>>>;

#[derive(Debug, Clone)]
pub struct RunTurnConfig {
    pub model_name: String,
    pub seat_id: String,
    pub id_slot: Option<i32>,
    pub reasoning_effort: Option<String>,
    pub reasoning_budget_tokens: Option<i32>,
    pub enable_thinking: Option<bool>,
    pub attachments: Vec<MediaAttachment>,
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub max_tokens: Option<u32>,
    pub max_steps: u32,
}

impl Default for RunTurnConfig {
    fn default() -> Self {
        Self {
            model_name: "default".to_string(),
            seat_id: "seat:0".to_string(),
            id_slot: Some(0),
            reasoning_effort: None,
            reasoning_budget_tokens: None,
            enable_thinking: None,
            attachments: Vec::new(),
            temperature: None,
            top_p: None,
            max_tokens: None,
            max_steps: DEFAULT_MAX_STEPS,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TurnOutcome {
    pub turn_id: String,
    pub final_text: String,
    pub steps: u32,
    pub cancelled: bool,
    pub last_metrics: Option<TurnMetricsPayload>,
}

pub struct AgentRuntime {
    pub registry: Arc<ToolRegistry>,
    pub policy: Arc<SecurityPolicy>,
    pub approval_gate: Arc<dyn ApprovalGate>,
    pub audit_log: Option<Arc<AuditLog>>,
    pub read_cache: Arc<FileReadCache>,
    pub read_tracker: Arc<ReadTracker>,
    pub session_store: Option<SessionStore>,
    pub bundled_bin_dir: Option<PathBuf>,
    pub brave_api_key: Option<String>,
    pub elevated_executor: Option<Arc<dyn crate::tools::elevated::ElevatedToolExecutor>>,
    pub checkpoints: Option<Arc<CheckpointManager>>,
    pub steer_queue: Option<SteerQueue>,
    pub shared_file_locks: Option<FileLockMap>,
    pub event_sink: EventSink,
}

impl AgentRuntime {
    fn emit(&self, session_id: &str, agent_id: &str, event: AgentEvent) {
        (self.event_sink)(EventEnvelope::now(session_id, agent_id, event));
    }

    fn persist_message(&self, session_id: &str, msg: &ChatMessage) {
        if let Some(ref store) = self.session_store {
            let _ = store.append_record(
                session_id,
                &SessionRecord::Message {
                    ts_ms: chrono::Utc::now().timestamp_millis(),
                    message: msg.clone(),
                },
            );
        }
    }

    pub async fn run_turn(
        &self,
        client: &dyn ModelClient,
        session: &mut SessionState,
        agent_id: &str,
        turn_id: String,
        user_text: String,
        cfg: RunTurnConfig,
        cancel: CancellationToken,
    ) -> Result<TurnOutcome, String> {
        let session_id = session.meta.id.clone();
        let caps = client.capabilities();
        let slot_ctx = if caps.max_ctx > 0 {
            caps.max_ctx
        } else {
            session.meta.slot_ctx.max(32_768)
        };
        session.meta.slot_ctx = slot_ctx;

        self.emit(
            &session_id,
            agent_id,
            AgentEvent::TurnStarted {
                turn_id: turn_id.clone(),
                user_text: user_text.clone(),
                seat_id: cfg.seat_id.clone(),
                slot_id: cfg.id_slot,
                attachments: cfg.attachments.clone(),
            },
        );

        let user_msg = ChatMessage::User {
            content: user_text.clone(),
            attachments: cfg.attachments.clone(),
        };
        session.messages.push(user_msg.clone());
        self.persist_message(&session_id, &user_msg);

        // Update session title from first user prompt if still default.
        if session.meta.title == "New Session" || session.meta.title.is_empty() {
            let clean: String = user_text
                .lines()
                .next()
                .unwrap_or("Session")
                .trim()
                .chars()
                .take(64)
                .collect();
            if !clean.is_empty() {
                session.meta.title = clean.clone();
                if let Some(ref store) = self.session_store {
                    let _ = store.append_record(
                        &session_id,
                        &SessionRecord::TitleUpdate {
                            ts_ms: chrono::Utc::now().timestamp_millis(),
                            title: clean,
                        },
                    );
                }
            }
        }

        let visible_tools = self.registry.visible_schemas(&self.policy);
        let max_steps = cfg.max_steps.max(1);
        let mut last_metrics: Option<TurnMetricsPayload> = None;
        let mut final_text = String::new();
        let mut steps_completed = 0u32;

        // Shared across root + all subagents when provided so parallel workers never clobber the same file.
        let file_locks: FileLockMap = self
            .shared_file_locks
            .clone()
            .unwrap_or_else(|| Arc::new(AsyncMutex::new(HashMap::new())));

        // Turn-local, tool-scoped approval cache:
        // - `turn_approved_tools`: populated only when the user chooses "Allow for turn"
        // - `turn_denied_tools`: populated whenever the user declines (decline is terminal for the turn)
        let turn_approved_tools: Arc<parking_lot::Mutex<std::collections::HashSet<String>>> =
            Arc::new(parking_lot::Mutex::new(std::collections::HashSet::new()));
        let turn_denied_tools: Arc<parking_lot::Mutex<std::collections::HashSet<String>>> =
            Arc::new(parking_lot::Mutex::new(std::collections::HashSet::new()));

        for step_idx in 0..max_steps {
            if cancel.is_cancelled() {
                if let Some(slot_id) = cfg.id_slot {
                    client.cancel_slot(slot_id).await;
                }
                self.emit(
                    &session_id,
                    agent_id,
                    AgentEvent::TurnCancelled {
                        turn_id: turn_id.clone(),
                        reason: "Cancelled by user".into(),
                    },
                );
                return Ok(TurnOutcome {
                    turn_id,
                    final_text,
                    steps: steps_completed,
                    cancelled: true,
                    last_metrics,
                });
            }

            // Tier-1 KV-aware hysteresis pruning before sending the next step.
            if let Some(prune) = maybe_prune_tier1(
                &mut session.messages,
                session.meta.last_prompt_tokens,
                slot_ctx,
            ) {
                session.meta.last_prompt_tokens = prune.estimated_after_tokens;
                if let Some(ref store) = self.session_store {
                    let _ = store.append_record(
                        &session_id,
                        &SessionRecord::CompactionCheckpoint {
                            ts_ms: chrono::Utc::now().timestamp_millis(),
                            tier: 1,
                            before_tokens: prune.before_tokens,
                            after_tokens: prune.estimated_after_tokens,
                            pruned_entries: prune.pruned_entries,
                            messages_snapshot: session.messages.clone(),
                        },
                    );
                }
                self.emit(
                    &session_id,
                    agent_id,
                    AgentEvent::ContextCompacted {
                        turn_id: turn_id.clone(),
                        tier: 1,
                        before_tokens: prune.before_tokens,
                        after_tokens: prune.estimated_after_tokens,
                        pruned_entries: prune.pruned_entries,
                    },
                );
            }

            // Tier-2 structured LLM compaction if still >= 88% of slot_ctx after Tier 1.
            if let Some(comp) = maybe_compact_tier2(
                client,
                &cfg.model_name,
                cfg.id_slot,
                &mut session.messages,
                session.meta.last_prompt_tokens,
                slot_ctx,
                cancel.clone(),
            )
            .await
            {
                session.meta.last_prompt_tokens = comp.estimated_after_tokens;
                if let Some(ref store) = self.session_store {
                    let _ = store.append_record(
                        &session_id,
                        &SessionRecord::CompactionCheckpoint {
                            ts_ms: chrono::Utc::now().timestamp_millis(),
                            tier: 2,
                            before_tokens: comp.before_tokens,
                            after_tokens: comp.estimated_after_tokens,
                            pruned_entries: comp.pruned_entries,
                            messages_snapshot: session.messages.clone(),
                        },
                    );
                }
                self.emit(
                    &session_id,
                    agent_id,
                    AgentEvent::ContextCompacted {
                        turn_id: turn_id.clone(),
                        tier: 2,
                        before_tokens: comp.before_tokens,
                        after_tokens: comp.estimated_after_tokens,
                        pruned_entries: comp.pruned_entries,
                    },
                );
            }

            let req = LlmRequest {
                model: cfg.model_name.clone(),
                messages: session.messages.clone(),
                tools: visible_tools.clone(),
                id_slot: cfg.id_slot,
                cache_prompt: true,
                reasoning_effort: cfg.reasoning_effort.clone(),
                reasoning_budget_tokens: cfg.reasoning_budget_tokens,
                reasoning_budget_message: cfg
                    .reasoning_budget_tokens
                    .filter(|&b| b > 0)
                    .map(|_| DEFAULT_BUDGET_MSG.to_string()),
                enable_thinking: cfg.enable_thinking,
                temperature: cfg.temperature,
                top_p: cfg.top_p,
                max_tokens: cfg.max_tokens,
            };

            let step_t0 = Instant::now();
            let mut stream = match client.complete_stream(req, cancel.clone()).await {
                Ok(s) => s,
                Err(e) if e.cancelled => {
                    if let Some(slot_id) = cfg.id_slot {
                        client.cancel_slot(slot_id).await;
                    }
                    self.emit(
                        &session_id,
                        agent_id,
                        AgentEvent::TurnCancelled {
                            turn_id: turn_id.clone(),
                            reason: e.message,
                        },
                    );
                    return Ok(TurnOutcome {
                        turn_id,
                        final_text,
                        steps: steps_completed,
                        cancelled: true,
                        last_metrics,
                    });
                }
                Err(e) => {
                    self.emit(
                        &session_id,
                        agent_id,
                        AgentEvent::Error {
                            turn_id: Some(turn_id.clone()),
                            message: e.message.clone(),
                        },
                    );
                    return Err(e.message);
                }
            };

            let mut text_buf = String::new();
            let mut reasoning_buf = String::new();
            let mut tc_acc = ToolCallAccumulator::default();
            let mut usage: Option<LlmUsage> = None;
            let mut timings: Option<LlamaTimings> = None;
            let mut finish_reason: Option<String> = None;

            while let Some(item) = stream.next().await {
                match item {
                    Ok(LlmEvent::TextDelta(delta)) => {
                        text_buf.push_str(&delta);
                        self.emit(
                            &session_id,
                            agent_id,
                            AgentEvent::TextDelta {
                                turn_id: turn_id.clone(),
                                delta,
                            },
                        );
                    }
                    Ok(LlmEvent::ReasoningDelta(delta)) => {
                        reasoning_buf.push_str(&delta);
                        self.emit(
                            &session_id,
                            agent_id,
                            AgentEvent::ReasoningDelta {
                                turn_id: turn_id.clone(),
                                delta,
                            },
                        );
                    }
                    Ok(LlmEvent::ToolCallDelta {
                        index,
                        id,
                        name,
                        arguments_chunk,
                    }) => {
                        tc_acc.push_delta(
                            index,
                            id.as_deref(),
                            name.as_deref(),
                            arguments_chunk.as_deref(),
                        );
                    }
                    Ok(LlmEvent::Usage(u)) => {
                        usage = Some(u);
                    }
                    Ok(LlmEvent::Timings(t)) => {
                        timings = Some(t);
                    }
                    Ok(LlmEvent::Done { finish_reason: fr }) => {
                        if fr.is_some() {
                            finish_reason = fr;
                        }
                    }
                    Err(e) if e.cancelled => {
                        drop(stream);
                        if let Some(slot_id) = cfg.id_slot {
                            client.cancel_slot(slot_id).await;
                        }
                        self.emit(
                            &session_id,
                            agent_id,
                            AgentEvent::TurnCancelled {
                                turn_id: turn_id.clone(),
                                reason: e.message,
                            },
                        );
                        return Ok(TurnOutcome {
                            turn_id,
                            final_text,
                            steps: steps_completed,
                            cancelled: true,
                            last_metrics,
                        });
                    }
                    Err(e) => {
                        self.emit(
                            &session_id,
                            agent_id,
                            AgentEvent::Error {
                                turn_id: Some(turn_id.clone()),
                                message: e.message.clone(),
                            },
                        );
                        return Err(e.message);
                    }
                }
            }

            let mut tool_calls = tc_acc.finish(step_idx);
            let mut recovered_raw_tool_call = false;
            if tool_calls.is_empty() && finish_reason.as_deref() != Some("tool_calls") {
                if let Some((cleaned, recovered)) = try_recover_raw_tool_calls(&text_buf, step_idx)
                {
                    text_buf = cleaned;
                    tool_calls = recovered;
                    recovered_raw_tool_call = true;
                }
            }

            steps_completed = step_idx + 1;
            let metrics = build_turn_metrics(
                step_idx,
                usage.as_ref(),
                timings.as_ref(),
                cfg.id_slot,
                slot_ctx,
                recovered_raw_tool_call,
                reasoning_buf.len(),
                step_t0.elapsed().as_millis() as u64,
            );
            session.meta.last_prompt_tokens = metrics.prompt_tokens;
            session.meta.last_cached_tokens = metrics.cached_tokens;
            session.last_metrics = Some(metrics.clone());
            last_metrics = Some(metrics.clone());

            if let Some(ref store) = self.session_store {
                let _ = store.append_record(
                    &session_id,
                    &SessionRecord::TurnMetrics {
                        ts_ms: chrono::Utc::now().timestamp_millis(),
                        turn_id: turn_id.clone(),
                        metrics: metrics.clone(),
                    },
                );
            }
            self.emit(
                &session_id,
                agent_id,
                AgentEvent::TurnMetrics {
                    turn_id: turn_id.clone(),
                    metrics,
                },
            );

            let assistant_msg = ChatMessage::Assistant {
                content: if text_buf.is_empty() {
                    None
                } else {
                    Some(text_buf.clone())
                },
                reasoning_content: if reasoning_buf.is_empty() {
                    None
                } else {
                    Some(reasoning_buf)
                },
                tool_calls: tool_calls.clone(),
            };
            session.messages.push(assistant_msg.clone());
            self.persist_message(&session_id, &assistant_msg);

            if tool_calls.is_empty() {
                final_text = text_buf;
                self.emit(
                    &session_id,
                    agent_id,
                    AgentEvent::TurnCompleted {
                        turn_id: turn_id.clone(),
                        final_text: final_text.clone(),
                        steps: steps_completed,
                    },
                );
                return Ok(TurnOutcome {
                    turn_id,
                    final_text,
                    steps: steps_completed,
                    cancelled: false,
                    last_metrics,
                });
            }

            // Emit proposed calls for UI batch grouping.
            let proposed: Vec<ProposedToolCall> = tool_calls
                .iter()
                .map(|tc| ProposedToolCall {
                    id: tc.id.clone(),
                    name: tc.name.clone(),
                    arguments: parse_tool_arguments(&tc.arguments)
                        .unwrap_or_else(|_| Value::String(tc.arguments.clone())),
                })
                .collect();
            self.emit(
                &session_id,
                agent_id,
                AgentEvent::ToolCallsProposed {
                    turn_id: turn_id.clone(),
                    step_index: step_idx,
                    calls: proposed,
                },
            );

            // Execute all tool calls in this assistant step concurrently, returning
            // results in deterministic `tool_calls` order.
            let workspace_root = PathBuf::from(&session.meta.cwd);
            let tool_results = self
                .execute_tool_batch(
                    &session_id,
                    agent_id,
                    &turn_id,
                    &workspace_root,
                    &tool_calls,
                    &file_locks,
                    &turn_approved_tools,
                    &turn_denied_tools,
                    cancel.clone(),
                )
                .await;

            for (tc, tool_msg) in tool_calls.iter().zip(tool_results.into_iter()) {
                let _ = tc;
                session.messages.push(tool_msg.clone());
                self.persist_message(&session_id, &tool_msg);
            }

            // Inject any user mid-turn steering messages at the tool boundary (100% KV-preserving!).
            if let Some(ref sq) = self.steer_queue {
                let mut q = sq.lock().await;
                while let Some(steer_text) = q.pop_front() {
                    let trimmed = steer_text.trim().to_string();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let steer_msg = ChatMessage::User {
                        content: format!("[USER STEER] {trimmed}"),
                        attachments: Vec::new(),
                    };
                    session.messages.push(steer_msg.clone());
                    self.persist_message(&session_id, &steer_msg);
                    self.emit(
                        &session_id,
                        agent_id,
                        AgentEvent::SteerInjected {
                            turn_id: turn_id.clone(),
                            text: trimmed,
                        },
                    );
                }
            }
        }

        let limit_msg = format!("Reached maximum tool steps ({max_steps}) without final answer.");
        self.emit(
            &session_id,
            agent_id,
            AgentEvent::TurnCompleted {
                turn_id: turn_id.clone(),
                final_text: limit_msg.clone(),
                steps: steps_completed,
            },
        );
        Ok(TurnOutcome {
            turn_id,
            final_text: limit_msg,
            steps: steps_completed,
            cancelled: false,
            last_metrics,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_tool_batch(
        &self,
        session_id: &str,
        agent_id: &str,
        turn_id: &str,
        workspace_root: &PathBuf,
        calls: &[ToolCallRecord],
        file_locks: &Arc<AsyncMutex<HashMap<PathBuf, Arc<AsyncMutex<()>>>>>,
        turn_approved_tools: &Arc<parking_lot::Mutex<std::collections::HashSet<String>>>,
        turn_denied_tools: &Arc<parking_lot::Mutex<std::collections::HashSet<String>>>,
        cancel: CancellationToken,
    ) -> Vec<ChatMessage> {
        let mut futures = Vec::with_capacity(calls.len());

        for tc in calls {
            let tc = tc.clone();
            let session_id = session_id.to_string();
            let agent_id = agent_id.to_string();
            let turn_id = turn_id.to_string();
            let workspace_root = workspace_root.clone();
            let file_locks = file_locks.clone();
            let turn_approved_tools = turn_approved_tools.clone();
            let turn_denied_tools = turn_denied_tools.clone();
            let cancel = cancel.clone();

            futures.push(async move {
                let t0 = Instant::now();
                let Some(tool) = self.registry.get(&tc.name) else {
                    let msg = format!(
                        "Unknown tool '{}'. Use only tools listed in the schema.",
                        tc.name
                    );
                    self.emit(
                        &session_id,
                        &agent_id,
                        AgentEvent::ToolExecutionFinished {
                            turn_id: turn_id.clone(),
                            call_id: tc.id.clone(),
                            tool_name: tc.name.clone(),
                            ok: false,
                            duration_ms: 0,
                            output: msg.clone(),
                            diff: None,
                            file_path: None,
                            guard_action: None,
                            guard_reason: None,
                        },
                    );
                    return ChatMessage::Tool {
                        tool_call_id: tc.id,
                        name: tc.name,
                        content: msg,
                        attachments: Vec::new(),
                    };
                };

                let args = match parse_tool_arguments(&tc.arguments) {
                    Ok(v) => v,
                    Err(err) => {
                        let msg = format!(
                            "{err}\nExpected parameters schema: {}",
                            tool.schema().parameters
                        );
                        self.emit(
                            &session_id,
                            &agent_id,
                            AgentEvent::ToolExecutionFinished {
                                turn_id: turn_id.clone(),
                                call_id: tc.id.clone(),
                                tool_name: tc.name.clone(),
                                ok: false,
                                duration_ms: 0,
                                output: msg.clone(),
                                diff: None,
                                file_path: None,
                                guard_action: None,
                                guard_reason: None,
                            },
                        );
                        return ChatMessage::Tool {
                            tool_call_id: tc.id,
                            name: tc.name,
                            content: msg,
                            attachments: Vec::new(),
                        };
                    }
                };

                let summary = tool.summarize_call(&args);

                // Policy & approval check.
                let decision = tool.check_policy(&args, &self.policy);
                let mut verdict_label = "allow".to_string();
                let mut guard_action: Option<String> = None;
                let mut guard_reason: Option<String> = None;

                match decision {
                    PolicyDecision::Allow => {}
                    PolicyDecision::Deny { reason } => {
                        verdict_label = "blocked".to_string();
                        self.write_audit(AuditInput {
                            session_id: session_id.clone(),
                            agent_id: agent_id.clone(),
                            kind: "tool_exec".into(),
                            tool: Some(tc.name.clone()),
                            args_summary: Some(summary.clone()),
                            policy_verdict: verdict_label,
                            ok: Some(false),
                            duration_ms: Some(0),
                            ..Default::default()
                        });
                        let content = format!("[blocked by security policy: {reason}]");
                        self.emit(
                            &session_id,
                            &agent_id,
                            AgentEvent::ToolExecutionFinished {
                                turn_id: turn_id.clone(),
                                call_id: tc.id.clone(),
                                tool_name: tc.name.clone(),
                                ok: false,
                                duration_ms: 0,
                                output: content.clone(),
                                diff: None,
                                file_path: None,
                                guard_action: Some("blocked".into()),
                                guard_reason: Some(reason),
                            },
                        );
                        return ChatMessage::Tool {
                            tool_call_id: tc.id,
                            name: tc.name,
                            content,
                            attachments: Vec::new(),
                        };
                    }
                    PolicyDecision::Ask {
                        reason,
                        summary: ask_summary,
                    } => {
                        if turn_denied_tools.lock().contains(&tc.name) {
                            self.write_audit(AuditInput {
                                session_id: session_id.clone(),
                                agent_id: agent_id.clone(),
                                kind: "tool_exec".into(),
                                tool: Some(tc.name.clone()),
                                args_summary: Some(summary.clone()),
                                policy_verdict: "turn_denied".into(),
                                ok: Some(false),
                                duration_ms: Some(0),
                                ..Default::default()
                            });
                            let content = "[declined by user earlier in this turn: do not retry this destructive action; ask the user how to proceed]".to_string();
                            self.emit(
                                &session_id,
                                &agent_id,
                                AgentEvent::ToolExecutionFinished {
                                    turn_id: turn_id.clone(),
                                    call_id: tc.id.clone(),
                                    tool_name: tc.name.clone(),
                                    ok: false,
                                    duration_ms: 0,
                                    output: content.clone(),
                                    diff: None,
                                    file_path: None,
                                    guard_action: Some("blocked".into()),
                                    guard_reason: Some("Declined earlier in this turn".into()),
                                },
                            );
                            return ChatMessage::Tool {
                                tool_call_id: tc.id,
                                name: tc.name,
                                content,
                                attachments: Vec::new(),
                            };
                        } else if turn_approved_tools.lock().contains(&tc.name) {
                            verdict_label = "turn_approved".to_string();
                            guard_action = Some("prompted".into());
                            guard_reason = Some(reason);
                        } else {
                            let req_id = format!("apr-{}-{}", turn_id, tc.id);
                            self.emit(
                                &session_id,
                                &agent_id,
                                AgentEvent::ApprovalRequested {
                                    request_id: req_id.clone(),
                                    turn_id: turn_id.clone(),
                                    call_id: tc.id.clone(),
                                    tool_name: tc.name.clone(),
                                    reason: reason.clone(),
                                    summary: ask_summary.clone(),
                                    args: args.clone(),
                                },
                            );
                            let outcome = self
                                .approval_gate
                                .request_approval(ApprovalRequest {
                                    request_id: req_id.clone(),
                                    session_id: session_id.clone(),
                                    agent_id: agent_id.clone(),
                                    turn_id: turn_id.clone(),
                                    call_id: tc.id.clone(),
                                    tool_name: tc.name.clone(),
                                    reason: reason.clone(),
                                    summary: ask_summary,
                                    args: args.clone(),
                                })
                                .await;
                            self.emit(
                                &session_id,
                                &agent_id,
                                AgentEvent::ApprovalResolved {
                                    request_id: req_id,
                                    approved: outcome.approved,
                                    reason: outcome.reason.clone(),
                                },
                            );
                            guard_action = Some("prompted".into());
                            guard_reason = Some(reason.clone());
                            if !outcome.approved {
                                turn_denied_tools.lock().insert(tc.name.clone());
                                let deny_why = outcome
                                    .reason
                                    .unwrap_or_else(|| "User declined approval".into());
                                self.write_audit(AuditInput {
                                    session_id: session_id.clone(),
                                    agent_id: agent_id.clone(),
                                    kind: "tool_exec".into(),
                                    tool: Some(tc.name.clone()),
                                    args_summary: Some(summary.clone()),
                                    policy_verdict: "prompted_denied".into(),
                                    ok: Some(false),
                                    duration_ms: Some(t0.elapsed().as_millis() as u64),
                                    ..Default::default()
                                });
                                let content = format!("[declined by user: {deny_why}]");
                                self.emit(
                                    &session_id,
                                    &agent_id,
                                    AgentEvent::ToolExecutionFinished {
                                        turn_id: turn_id.clone(),
                                        call_id: tc.id.clone(),
                                        tool_name: tc.name.clone(),
                                        ok: false,
                                        duration_ms: t0.elapsed().as_millis() as u64,
                                        output: content.clone(),
                                        diff: None,
                                        file_path: None,
                                        guard_action: Some("blocked".into()),
                                        guard_reason: Some(deny_why),
                                    },
                                );
                                return ChatMessage::Tool {
                                    tool_call_id: tc.id,
                                    name: tc.name,
                                    content,
                                    attachments: Vec::new(),
                                };
                            }
                            if outcome.apply_to_turn {
                                turn_approved_tools.lock().insert(tc.name.clone());
                            }
                            verdict_label = "prompted_approved".to_string();
                        }
                    }
                }

                self.emit(
                    &session_id,
                    &agent_id,
                    AgentEvent::ToolExecutionStarted {
                        turn_id: turn_id.clone(),
                        call_id: tc.id.clone(),
                        tool_name: tc.name.clone(),
                        summary: summary.clone(),
                    },
                );

                // Serialize concurrent writes targeting the exact same file path and
                // snapshot pre-turn file bytes into CheckpointManager before mutating.
                let mut write_target_path: Option<PathBuf> = None;
                let file_lock_guard = if tool.is_mutating() {
                    if let Some(raw_p) = args.get("path").and_then(Value::as_str) {
                        if let Ok(resolved) = self.policy.resolve_file_read(raw_p) {
                            let lock = {
                                let mut map = file_locks.lock().await;
                                map.entry(resolved.clone())
                                    .or_insert_with(|| Arc::new(AsyncMutex::new(())))
                                    .clone()
                            };
                            let guard = lock.lock_owned().await;
                            if let Some(ref ckpt) = self.checkpoints {
                                if tc.name == "edit_file" || tc.name == "write_file" {
                                    ckpt.snapshot_before_write(&turn_id, &resolved);
                                }
                            }
                            write_target_path = Some(resolved);
                            Some(guard)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };

                let ctx = ToolContext {
                    workspace_root,
                    policy: self.policy.clone(),
                    read_cache: self.read_cache.clone(),
                    read_tracker: self.read_tracker.clone(),
                    symbol_index: crate::tools::symbols::SymbolIndex::shared(),
                    bundled_bin_dir: self.bundled_bin_dir.clone(),
                    brave_api_key: self.brave_api_key.clone(),
                    elevated_executor: self.elevated_executor.clone(),
                    artifacts_dir: None,
                    tasks: None,
                    interaction_gate: None,
                };

                let output: ToolOutput = tool.execute(args, &ctx, cancel).await;
                if output.ok {
                    if let Some(ref plan_upd) = output.plan_update {
                        self.emit(
                            &session_id,
                            &agent_id,
                            AgentEvent::PlanUpdated {
                                turn_id: turn_id.clone(),
                                explanation: plan_upd.explanation.clone(),
                                steps: plan_upd.steps.clone(),
                            },
                        );
                    }
                    if let (Some(ref ckpt), Some(ref target_p)) = (&self.checkpoints, &write_target_path) {
                        if tc.name == "edit_file" || tc.name == "write_file" {
                            ckpt.record_after_write(&turn_id, target_p, output.diff.as_deref());
                            if let Some(summary) = ckpt.turn_summary(&turn_id) {
                                let rel = summary
                                    .files
                                    .iter()
                                    .find(|f| f.path == target_p.display().to_string())
                                    .map(|f| f.rel_path.clone())
                                    .unwrap_or_else(|| target_p.display().to_string());
                                self.emit(
                                    &session_id,
                                    &agent_id,
                                    AgentEvent::FileCheckpointUpdated {
                                        turn_id: turn_id.clone(),
                                        file_count: summary.files.len(),
                                        rel_path: rel,
                                    },
                                );
                            }
                        }
                    }
                }
                drop(file_lock_guard);

                let duration_ms = t0.elapsed().as_millis() as u64;
                self.write_audit(AuditInput {
                    session_id: session_id.clone(),
                    agent_id: agent_id.clone(),
                    kind: "tool_exec".into(),
                    tool: Some(tc.name.clone()),
                    args_summary: Some(summary),
                    policy_verdict: verdict_label,
                    ok: Some(output.ok),
                    duration_ms: Some(duration_ms),
                    exit_code: output.exit_code,
                    file_sha256_before: output.file_sha256_before,
                    file_sha256_after: output.file_sha256_after,
                });

                self.emit(
                    &session_id,
                    &agent_id,
                    AgentEvent::ToolExecutionFinished {
                        turn_id: turn_id.clone(),
                        call_id: tc.id.clone(),
                        tool_name: tc.name.clone(),
                        ok: output.ok,
                        duration_ms,
                        output: output.content.clone(),
                        diff: output.diff,
                        file_path: output.file_path,
                        guard_action,
                        guard_reason,
                    },
                );

                ChatMessage::Tool {
                    tool_call_id: tc.id,
                    name: tc.name,
                    content: output.content,
                    attachments: output.attachments,
                }
            });
        }

        futures_util::future::join_all(futures).await
    }

    fn write_audit(&self, input: AuditInput) {
        if let Some(ref log) = self.audit_log {
            if let Err(e) = log.append(input) {
                log::warn!("[bw-agent/audit] append failed: {e}");
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_turn_metrics(
    turn_index: u32,
    usage: Option<&LlmUsage>,
    timings: Option<&LlamaTimings>,
    slot_id: Option<i32>,
    slot_ctx: u64,
    recovered_raw_tool_call: bool,
    reasoning_bytes: usize,
    elapsed_ms: u64,
) -> TurnMetricsPayload {
    let timing_prompt_total = timings.map(|t| t.cache_n.saturating_add(t.prompt_n)).unwrap_or(0);
    let prompt_tokens = usage
        .map(|u| u.prompt_tokens)
        .filter(|&p| p > 0)
        .unwrap_or(timing_prompt_total);
    let cached_tokens = timings
        .map(|t| t.cache_n)
        .filter(|&c| c > 0)
        .or_else(|| usage.map(|u| u.cached_tokens))
        .unwrap_or(0)
        .min(prompt_tokens);
    let completion_tokens = usage
        .map(|u| u.completion_tokens)
        .filter(|&c| c > 0)
        .or_else(|| timings.map(|t| t.predicted_n))
        .unwrap_or(0);
    let reported_reasoning = usage.map(|u| u.reasoning_tokens).unwrap_or(0);
    let reasoning_tokens = if reported_reasoning > 0 {
        reported_reasoning
    } else if reasoning_bytes > 0 {
        // llama-server often leaves completion_tokens_details.reasoning_tokens=0;
        // estimate from streamed reasoning bytes (~3.8 B/tok) capped to completion_tokens.
        let est = ((reasoning_bytes as f64) / 3.8).round().max(1.0) as u64;
        if completion_tokens > 0 {
            est.min(completion_tokens)
        } else {
            est
        }
    } else {
        0
    };
    let cache_hit_pct = if prompt_tokens > 0 {
        (cached_tokens as f64) * 100.0 / (prompt_tokens as f64)
    } else {
        0.0
    };

    TurnMetricsPayload {
        turn_index,
        prompt_tokens,
        cached_tokens,
        completion_tokens,
        reasoning_tokens,
        cache_hit_pct,
        prompt_tps: timings.and_then(|t| t.prompt_per_second),
        decode_tps: timings.and_then(|t| t.predicted_per_second),
        slot_id,
        slot_ctx,
        recovered_raw_tool_call,
        elapsed_ms,
    }
}
