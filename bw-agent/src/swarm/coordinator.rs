//! Native multi-agent `SwarmCoordinator`.
//!
//! Spawns typed subagents (`explorer`, `worker`, `specialist`) on sticky physical
//! `(engine, id_slot)` leases from `SlotLeasePool`, shares the workspace read
//! cache & security policy, isolates each subagent's context, persists its
//! transcript, and returns compact structured `SubagentReport` payloads to root.

use crate::events::{AgentEvent, EventEnvelope, EventSink};
use crate::llm::llama::LlamaServerClient;
use crate::llm::{LlmError, ModelCaps, ModelClient, ModelProviderKind};
use crate::policy::audit::AuditLog;
use crate::policy::{ApprovalGate, PolicyMode, SecurityPolicy, WorkspacePolicy};
use crate::runtime::prompt::{build_system_prompt, PromptContext};
use crate::runtime::{
    AgentRuntime, CheckpointManager, FileLockMap, RunTurnConfig, SessionState, SessionStore,
};
use crate::swarm::slots::{
    default_reasoning_budget_tokens, resolve_reasoning_effort, AgentRole, SeatSpec,
    SlotCapacitySnapshot, SlotLeasePool, SlotReservation,
};
use crate::tools::cache::{FileReadCache, ReadTracker};
use crate::tools::ToolRegistry;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

pub type ModelClientFactory =
    Arc<dyn Fn(&SeatSpec) -> Result<Arc<dyn ModelClient>, LlmError> + Send + Sync>;

pub fn default_llama_client_factory() -> ModelClientFactory {
    Arc::new(|seat: &SeatSpec| {
        let caps = ModelCaps {
            max_ctx: seat.slot_ctx,
            supports_slot_pinning: true,
            supports_cache_prompt: true,
            reasoning_levels: seat.reasoning_levels.clone(),
            supports_thinking_toggle: true,
            vision: seat.vision,
            video: seat.video,
            audio: seat.audio,
            kind: ModelProviderKind::LocalLlama,
        };
        let client = LlamaServerClient::from_port(seat.port, caps)?;
        Ok(Arc::new(client) as Arc<dyn ModelClient>)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SubagentWorkspaceMode {
    #[default]
    Inherit,
    Worktree,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnAgentSpec {
    pub name: Option<String>,
    pub role: Option<String>,
    pub task: String,
    #[serde(default)]
    pub files: Vec<String>,
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub workspace: SubagentWorkspaceMode,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentReport {
    pub agent_id: String,
    pub name: String,
    pub role: String,
    pub seat_id: String,
    pub seat_alias: String,
    pub slot_id: Option<i32>,
    /// `"completed"` | `"failed"` | `"cancelled"`
    pub status: String,
    pub summary: String,
    pub files_read: Vec<String>,
    pub files_modified: Vec<String>,
    pub commands_run: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_stat: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    pub prompt_tokens: u64,
    pub cached_tokens: u64,
    pub completion_tokens: u64,
    pub elapsed_ms: u64,
    pub error: Option<String>,
    #[serde(default)]
    pub failed_tool_calls: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelAgentResult {
    pub agent_id: String,
    pub cancelled: bool,
    pub already_finished: bool,
    pub status: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnedHandleInfo {
    pub agent_id: String,
    pub name: String,
    pub role: String,
    pub status: String,
}

struct RetainedAgentState {
    session: SessionState,
    workspace_root: PathBuf,
    worktree_path: Option<PathBuf>,
    read_tracker: Arc<ReadTracker>,
    reasoning_effort: Option<String>,
}

struct AgentHandle {
    agent_id: String,
    name: String,
    role: AgentRole,
    cancel: Mutex<CancellationToken>,
    done_rx: Mutex<watch::Receiver<Option<SubagentReport>>>,
    live_status: Arc<Mutex<String>>,
    /// Retained after the subagent completes and drops its physical `SlotLease`,
    /// enabling `send_message` follow-up turns with zero idle GPU slot cost.
    /// `None` while the subagent is actively executing a turn.
    retained: Arc<Mutex<Option<RetainedAgentState>>>,
    /// Tracked independently so worktree cleanup stays safe and inspectable.
    worktree_path: Arc<Mutex<Option<PathBuf>>>,
    /// True once this handle's latest report has been collected via `wait_agents` or `send_message`,
    /// preventing subsequent `wait_agents()` calls without `agent_ids` from replaying prior waves.
    delivered: Arc<AtomicBool>,
}

/// Per-turn dependencies refreshed on a session-scoped `SwarmCoordinator`
/// so the subagent registry and monotonic `sub-N` IDs persist across user turns.
pub struct SwarmTurnRefresh {
    pub pool: Arc<SlotLeasePool>,
    pub base_registry: Arc<ToolRegistry>,
    pub base_policy: Arc<SecurityPolicy>,
    pub approval_gate: Arc<dyn ApprovalGate>,
    pub brave_api_key: Option<String>,
    pub elevated_executor: Option<Arc<dyn crate::tools::elevated::ElevatedToolExecutor>>,
    pub root_reasoning_effort: Option<String>,
    pub event_sink: EventSink,
    pub root_cancel: CancellationToken,
}

struct SwarmTurnContext {
    pool: Arc<SlotLeasePool>,
    base_registry: Arc<ToolRegistry>,
    base_policy: Arc<SecurityPolicy>,
    approval_gate: Arc<dyn ApprovalGate>,
    brave_api_key: Option<String>,
    elevated_executor: Option<Arc<dyn crate::tools::elevated::ElevatedToolExecutor>>,
    root_reasoning_effort: Option<String>,
    event_sink: EventSink,
    root_cancel: CancellationToken,
}

impl SwarmTurnContext {
    fn from_refresh(r: SwarmTurnRefresh) -> Self {
        Self {
            pool: r.pool,
            base_registry: r.base_registry,
            base_policy: r.base_policy,
            approval_gate: r.approval_gate,
            brave_api_key: r.brave_api_key,
            elevated_executor: r.elevated_executor,
            root_reasoning_effort: r.root_reasoning_effort,
            event_sink: r.event_sink,
            root_cancel: r.root_cancel,
        }
    }
}

pub struct SwarmCoordinator {
    parent_session_id: String,
    workspace_root: PathBuf,
    client_factory: ModelClientFactory,
    audit_log: Option<Arc<AuditLog>>,
    read_cache: Arc<FileReadCache>,
    session_store: Option<SessionStore>,
    bundled_bin_dir: Option<PathBuf>,
    checkpoints: Option<Arc<CheckpointManager>>,
    shared_file_locks: FileLockMap,
    turn_ctx: Mutex<SwarmTurnContext>,
    next_seq: AtomicU64,
    agents: Mutex<HashMap<String, AgentHandle>>,
}

impl SwarmCoordinator {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        parent_session_id: String,
        workspace_root: PathBuf,
        pool: Arc<SlotLeasePool>,
        client_factory: ModelClientFactory,
        base_registry: Arc<ToolRegistry>,
        base_policy: Arc<SecurityPolicy>,
        approval_gate: Arc<dyn ApprovalGate>,
        audit_log: Option<Arc<AuditLog>>,
        read_cache: Arc<FileReadCache>,
        session_store: Option<SessionStore>,
        bundled_bin_dir: Option<PathBuf>,
        brave_api_key: Option<String>,
        root_reasoning_effort: Option<String>,
        checkpoints: Option<Arc<CheckpointManager>>,
        shared_file_locks: FileLockMap,
        event_sink: EventSink,
        root_cancel: CancellationToken,
    ) -> Self {
        Self {
            parent_session_id,
            workspace_root,
            client_factory,
            audit_log,
            read_cache,
            session_store,
            bundled_bin_dir,
            checkpoints,
            shared_file_locks,
            turn_ctx: Mutex::new(SwarmTurnContext {
                pool,
                base_registry,
                base_policy,
                approval_gate,
                brave_api_key,
                elevated_executor: None,
                root_reasoning_effort,
                event_sink,
                root_cancel,
            }),
            next_seq: AtomicU64::new(1),
            agents: Mutex::new(HashMap::new()),
        }
    }

    pub fn with_elevated_executor(
        self,
        elevated_executor: Option<Arc<dyn crate::tools::elevated::ElevatedToolExecutor>>,
    ) -> Self {
        self.turn_ctx.lock().elevated_executor = elevated_executor;
        self
    }

    /// Replaces per-turn dependencies while preserving all registered subagents,
    /// retained conversation state, worktrees, and the monotonic `sub-N` counter.
    pub fn refresh_for_turn(&self, ctx: SwarmTurnRefresh) {
        *self.turn_ctx.lock() = SwarmTurnContext::from_refresh(ctx);
    }

    /// Restores idle, resumable subagent handles from persisted `<parent>__*.jsonl`
    /// transcripts and advances `next_seq` past the highest restored `sub-N` ID.
    pub fn hydrate_from_sessions(&self, persisted: Vec<SessionState>) {
        let prefix = format!("{}__", self.parent_session_id);
        let root_cancel = self.turn_ctx.lock().root_cancel.clone();
        let mut map = self.agents.lock();
        let mut max_seq = 0u64;

        for session in persisted {
            let Some(agent_id) = session.meta.id.strip_prefix(&prefix).map(str::to_string) else {
                continue;
            };
            if agent_id.is_empty() || !agent_id.starts_with("sub-") {
                continue;
            }
            let seq = parse_agent_seq(&agent_id);
            if seq != u64::MAX && seq > max_seq {
                max_seq = seq;
            }
            if map.contains_key(&agent_id) {
                continue;
            }

            let (role, name) = parse_subagent_title(&session.meta.title, &agent_id);
            let summary = session
                .messages
                .iter()
                .rev()
                .find_map(|m| match m {
                    crate::llm::ChatMessage::Assistant {
                        content: Some(text),
                        ..
                    } if !text.trim().is_empty() => Some(text.clone()),
                    _ => None,
                })
                .unwrap_or_default();
            let m = session.last_metrics.as_ref();
            let report = SubagentReport {
                agent_id: agent_id.clone(),
                name: name.clone(),
                role: role.as_str().to_string(),
                seat_id: session.meta.seat_id.clone(),
                seat_alias: String::new(),
                slot_id: None,
                status: "completed".to_string(),
                summary,
                files_read: Vec::new(),
                files_modified: Vec::new(),
                commands_run: Vec::new(),
                diff_stat: None,
                worktree_path: None,
                prompt_tokens: m.map(|x| x.prompt_tokens).unwrap_or(0),
                cached_tokens: m.map(|x| x.cached_tokens).unwrap_or(0),
                completion_tokens: m.map(|x| x.completion_tokens).unwrap_or(0),
                elapsed_ms: 0,
                error: None,
                failed_tool_calls: 0,
                tool_errors: Vec::new(),
            };
            let (_done_tx, done_rx) = watch::channel(Some(report));
            let workspace_root = if session.meta.cwd.trim().is_empty() {
                self.workspace_root.clone()
            } else {
                PathBuf::from(&session.meta.cwd)
            };
            map.insert(
                agent_id.clone(),
                AgentHandle {
                    agent_id,
                    name,
                    role,
                    cancel: Mutex::new(root_cancel.child_token()),
                    done_rx: Mutex::new(done_rx),
                    live_status: Arc::new(Mutex::new("completed".to_string())),
                    retained: Arc::new(Mutex::new(Some(RetainedAgentState {
                        session,
                        workspace_root,
                        worktree_path: None,
                        read_tracker: Arc::new(ReadTracker::new()),
                        reasoning_effort: None,
                    }))),
                    worktree_path: Arc::new(Mutex::new(None)),
                    delivered: Arc::new(AtomicBool::new(true)),
                },
            );
        }

        if max_seq > 0 {
            self.next_seq
                .fetch_max(max_seq.saturating_add(1), Ordering::SeqCst);
        }
    }

    pub fn capacity(&self) -> SlotCapacitySnapshot {
        let pool = self.turn_ctx.lock().pool.clone();
        pool.capacity_snapshot()
    }

    pub fn spawn_batch(
        self: &Arc<Self>,
        turn_id: String,
        specs: Vec<SpawnAgentSpec>,
    ) -> Vec<SpawnedHandleInfo> {
        let (pool, root_cancel) = {
            let ctx = self.turn_ctx.lock();
            (ctx.pool.clone(), ctx.root_cancel.clone())
        };
        let mut spawned = Vec::with_capacity(specs.len());
        for spec in specs {
            let seq = self.next_seq.fetch_add(1, Ordering::SeqCst);
            let role = AgentRole::parse_subagent(spec.role.as_deref().unwrap_or("explorer"));
            let name = spec
                .name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("{}-{seq}", role.as_str()));
            let agent_id = format!("sub-{seq}-{}", sanitize_id(&name));
            let child_cancel = root_cancel.child_token();
            let (done_tx, done_rx) = watch::channel(None);
            let reservation = pool.reserve_now(role);
            let initial_live_status = match &reservation {
                SlotReservation::Leased(_) => "running",
                _ => "queued",
            };
            let live_status = Arc::new(Mutex::new(initial_live_status.to_string()));
            let retained = Arc::new(Mutex::new(None));
            let worktree_path = Arc::new(Mutex::new(None));
            let delivered = Arc::new(AtomicBool::new(false));

            self.agents.lock().insert(
                agent_id.clone(),
                AgentHandle {
                    agent_id: agent_id.clone(),
                    name: name.clone(),
                    role,
                    cancel: Mutex::new(child_cancel.clone()),
                    done_rx: Mutex::new(done_rx),
                    live_status: live_status.clone(),
                    retained: retained.clone(),
                    worktree_path: worktree_path.clone(),
                    delivered,
                },
            );

            spawned.push(SpawnedHandleInfo {
                agent_id: agent_id.clone(),
                name: name.clone(),
                role: role.as_str().to_string(),
                status: "spawned".to_string(),
            });

            let coord = self.clone();
            let t_id = turn_id.clone();
            tokio::spawn(async move {
                coord
                    .run_subagent_task(
                        t_id,
                        agent_id,
                        name,
                        role,
                        spec,
                        reservation,
                        child_cancel,
                        done_tx,
                        live_status,
                        retained,
                        worktree_path,
                    )
                    .await;
            });
        }
        spawned
    }

    /// Continues a finished/idle subagent's conversation with a follow-up user message.
    /// Re-acquires a matching physical `SlotLease`, runs another turn against the retained
    /// `SessionState`, releases the lease before returning, and preserves state for future turns.
    pub async fn send_message(
        &self,
        agent_id: &str,
        message: String,
        cancel: CancellationToken,
    ) -> Result<SubagentReport, String> {
        let trimmed = message.trim();
        if trimmed.is_empty() {
            return Err("Message cannot be empty".to_string());
        }

        let root_cancel = self.turn_ctx.lock().root_cancel.clone();
        let (name, role, retained_arc, worktree_arc, live_status, delivered_arc, done_tx, turn_cancel) = {
            let map = self.agents.lock();
            let Some(handle) = map.get(agent_id) else {
                return Err(format!("Unknown subagent id: '{agent_id}'"));
            };
            let (tx, rx) = watch::channel(None);
            let turn_cancel = root_cancel.child_token();
            *handle.done_rx.lock() = rx;
            *handle.cancel.lock() = turn_cancel.clone();
            (
                handle.name.clone(),
                handle.role,
                handle.retained.clone(),
                handle.worktree_path.clone(),
                handle.live_status.clone(),
                handle.delivered.clone(),
                tx,
                turn_cancel,
            )
        };

        let mut state = retained_arc.lock().take().ok_or_else(|| {
            format!(
                "Subagent '{agent_id}' is currently busy or has no retained state; wait for completion first"
            )
        })?;

        // Bridge caller cancellation token into turn_cancel so either caller or control_agent stops it.
        let bridge_cancel = turn_cancel.clone();
        let caller_cancel = cancel.clone();
        let stop_bridge = CancellationToken::new();
        let stop_bridge_c = stop_bridge.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = stop_bridge_c.cancelled() => {}
                _ = caller_cancel.cancelled() => bridge_cancel.cancel(),
            }
        });

        let turn_id = format!("msg-{}-{}", sanitize_id(agent_id), chrono::Utc::now().timestamp_millis());
        let report = self
            .execute_subagent_turn(
                turn_id.clone(),
                agent_id.to_string(),
                name,
                role,
                trimmed.to_string(),
                &mut state,
                turn_cancel,
                &live_status,
                false,
                None,
            )
            .await;

        stop_bridge.cancel();

        // Keep worktree pointer synced and restore retained state BEFORE notifying waiters.
        *worktree_arc.lock() = state.worktree_path.clone();
        *retained_arc.lock() = Some(state);
        delivered_arc.store(true, Ordering::SeqCst);

        self.emit_completed(&turn_id, &report);
        let _ = done_tx.send(Some(report.clone()));
        Ok(report)
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_subagent_task(
        self: Arc<Self>,
        turn_id: String,
        agent_id: String,
        name: String,
        role: AgentRole,
        spec: SpawnAgentSpec,
        reservation: SlotReservation,
        cancel: CancellationToken,
        done_tx: watch::Sender<Option<SubagentReport>>,
        live_status: Arc<Mutex<String>>,
        retained_arc: Arc<Mutex<Option<RetainedAgentState>>>,
        worktree_arc: Arc<Mutex<Option<PathBuf>>>,
    ) {
        let t0 = Instant::now();
        let (effective_workspace, wt_path) = match spec.workspace {
            SubagentWorkspaceMode::Inherit => (self.workspace_root.clone(), None),
            SubagentWorkspaceMode::Worktree => {
                let repo_root = self.workspace_root.clone();
                let parent_id = self.parent_session_id.clone();
                let sub_id = agent_id.clone();
                let wt_res = tokio::task::spawn_blocking(move || {
                    create_git_worktree(&repo_root, &parent_id, &sub_id)
                })
                .await
                .map_err(|e| format!("Worktree task panicked: {e}"))
                .and_then(|r| r);

                match wt_res {
                    Ok(wt) => {
                        *worktree_arc.lock() = Some(wt.clone());
                        (wt.clone(), Some(wt))
                    }
                    Err(err) => {
                        *live_status.lock() = "failed".to_string();
                        let report = SubagentReport {
                            agent_id: agent_id.clone(),
                            name: name.clone(),
                            role: role.as_str().to_string(),
                            seat_id: String::new(),
                            seat_alias: String::new(),
                            slot_id: None,
                            status: "failed".to_string(),
                            summary: String::new(),
                            files_read: Vec::new(),
                            files_modified: Vec::new(),
                            commands_run: Vec::new(),
                            diff_stat: None,
                            worktree_path: None,
                            prompt_tokens: 0,
                            cached_tokens: 0,
                            completion_tokens: 0,
                            elapsed_ms: t0.elapsed().as_millis() as u64,
                            error: Some(err),
                            failed_tool_calls: 0,
                            tool_errors: Vec::new(),
                        };
                        self.emit_completed(&turn_id, &report);
                        let _ = done_tx.send(Some(report));
                        return;
                    }
                }
            }
        };

        let mut prompt = spec.task.clone();
        if !spec.files.is_empty() {
            prompt.push_str("\n\nFocus files:\n");
            for f in &spec.files {
                prompt.push_str(&format!("- {f}\n"));
            }
        }

        let sub_session_id = format!("{}__{}", self.parent_session_id, agent_id);
        let session = ephemeral_session(
            sub_session_id,
            format!("[{}] {}", role.as_str(), name),
            effective_workspace.display().to_string(),
            String::new(),
            String::new(),
            0,
        );

        let mut state = RetainedAgentState {
            session,
            workspace_root: effective_workspace,
            worktree_path: wt_path,
            read_tracker: Arc::new(ReadTracker::new()),
            reasoning_effort: spec.reasoning_effort.clone(),
        };

        let report = self
            .execute_subagent_turn(
                turn_id.clone(),
                agent_id,
                name,
                role,
                prompt,
                &mut state,
                cancel,
                &live_status,
                true,
                Some(reservation),
            )
            .await;

        // If the initial spawn had its lease cancelled before starting, clean up empty worktree.
        if report.slot_id.is_none() && report.status == "cancelled" {
            if let Some(wt) = state.worktree_path.take() {
                let repo_root = self.workspace_root.clone();
                let _ = tokio::task::spawn_blocking(move || remove_git_worktree(&repo_root, &wt)).await;
                *worktree_arc.lock() = None;
            }
        } else {
            // Retain state BEFORE sending done_tx so immediate send_message after wait sees it.
            *worktree_arc.lock() = state.worktree_path.clone();
            *retained_arc.lock() = Some(state);
        }

        self.emit_completed(&turn_id, &report);
        let _ = done_tx.send(Some(report));
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_subagent_turn(
        &self,
        turn_id: String,
        agent_id: String,
        name: String,
        role: AgentRole,
        prompt: String,
        state: &mut RetainedAgentState,
        cancel: CancellationToken,
        live_status: &Arc<Mutex<String>>,
        is_initial_spawn: bool,
        reservation: Option<SlotReservation>,
    ) -> SubagentReport {
        let t0 = Instant::now();
        let task_preview: String = prompt
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .chars()
            .take(120)
            .collect();
        let wt_str = state
            .worktree_path
            .as_ref()
            .map(|p| p.display().to_string());

        let (
            pool,
            base_registry,
            base_policy,
            approval_gate,
            brave_api_key,
            elevated_executor,
            root_reasoning_effort,
            event_sink,
        ) = {
            let ctx = self.turn_ctx.lock();
            (
                ctx.pool.clone(),
                ctx.base_registry.clone(),
                ctx.base_policy.clone(),
                ctx.approval_gate.clone(),
                ctx.brave_api_key.clone(),
                ctx.elevated_executor.clone(),
                ctx.root_reasoning_effort.clone(),
                ctx.event_sink.clone(),
            )
        };

        // Acquire sticky physical (engine, id_slot) lease — reuse synchronous pre-reservation if present.
        let mut on_queued = |queue_pos: usize| {
            *live_status.lock() = format!("queued(#{queue_pos})");
            (event_sink)(EventEnvelope::now(
                &self.parent_session_id,
                &agent_id,
                AgentEvent::SubagentQueued {
                    turn_id: turn_id.clone(),
                    subagent_id: agent_id.clone(),
                    name: name.clone(),
                    role: role.as_str().to_string(),
                    queue_position: queue_pos,
                },
            ));
        };
        let lease_res = match reservation {
            Some(SlotReservation::Leased(l)) => Ok(l),
            Some(SlotReservation::Queued(qt)) => {
                pool.acquire_with_ticket(role, cancel.clone(), Some(qt), &mut on_queued)
                    .await
            }
            Some(SlotReservation::NoSlots) | None => {
                pool.acquire(role, cancel.clone(), &mut on_queued).await
            }
        };
        let lease = match lease_res {
            Ok(l) => l,
            Err(err) => {
                *live_status.lock() = "cancelled".to_string();
                return SubagentReport {
                    agent_id,
                    name,
                    role: role.as_str().to_string(),
                    seat_id: String::new(),
                    seat_alias: String::new(),
                    slot_id: None,
                    status: "cancelled".to_string(),
                    summary: String::new(),
                    files_read: Vec::new(),
                    files_modified: Vec::new(),
                    commands_run: Vec::new(),
                    diff_stat: None,
                    worktree_path: wt_str,
                    prompt_tokens: 0,
                    cached_tokens: 0,
                    completion_tokens: 0,
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    error: Some(err),
                    failed_tool_calls: 0,
                    tool_errors: Vec::new(),
                };
            }
        };

        let seat = lease.seat.clone();
        let slot_id = lease.slot_id;
        *live_status.lock() = "running".to_string();

        if is_initial_spawn {
            (event_sink)(EventEnvelope::now(
                &self.parent_session_id,
                &agent_id,
                AgentEvent::SubagentSpawned {
                    turn_id: turn_id.clone(),
                    subagent_id: agent_id.clone(),
                    name: name.clone(),
                    role: role.as_str().to_string(),
                    seat_id: seat.seat_id.clone(),
                    seat_alias: seat.alias.clone(),
                    slot_id: Some(slot_id),
                    task_preview,
                },
            ));
        }
        (event_sink)(EventEnvelope::now(
            &self.parent_session_id,
            &agent_id,
            AgentEvent::SubagentStatusChanged {
                turn_id: turn_id.clone(),
                subagent_id: agent_id.clone(),
                status: "running".to_string(),
                seat_id: Some(seat.seat_id.clone()),
                seat_alias: Some(seat.alias.clone()),
                slot_id: Some(slot_id),
            },
        ));

        let client = match (self.client_factory)(&seat) {
            Ok(c) => c,
            Err(e) => {
                *live_status.lock() = "failed".to_string();
                drop(lease);
                return SubagentReport {
                    agent_id,
                    name,
                    role: role.as_str().to_string(),
                    seat_id: seat.seat_id,
                    seat_alias: seat.alias,
                    slot_id: Some(slot_id),
                    status: "failed".to_string(),
                    summary: String::new(),
                    files_read: Vec::new(),
                    files_modified: Vec::new(),
                    commands_run: Vec::new(),
                    diff_stat: None,
                    worktree_path: wt_str,
                    prompt_tokens: 0,
                    cached_tokens: 0,
                    completion_tokens: 0,
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    error: Some(e.message),
                    failed_tool_calls: 0,
                    tool_errors: Vec::new(),
                };
            }
        };

        // Initialize persisted session & system prompt once on the initial spawn.
        if is_initial_spawn {
            let base_sys = build_system_prompt(&PromptContext {
                workspace_root: &state.workspace_root,
                seat_alias: &seat.alias,
                slot_ctx: seat.slot_ctx,
                read_only: role.forces_read_only() || base_policy.mode() == PolicyMode::ReadOnly,
                swarm_capacity: None,
            });
            let role_sys = format!(
                "{base_sys}\n\nSubagent role: `{}` (name: `{name}`, physical slot S{slot_id}).\n\
                 Complete ONLY the assigned scoped task thoroughly and return a concise, factual summary of findings, files modified, and test/command results.",
                role.as_str()
            );
            let sub_session_id = state.session.meta.id.clone();
            let title = format!("[{}] {}", role.as_str(), name);
            state.session = if let Some(ref store) = self.session_store {
                store
                    .create(
                        sub_session_id.clone(),
                        title.clone(),
                        state.workspace_root.display().to_string(),
                        seat.seat_id.clone(),
                        role_sys.clone(),
                        seat.slot_ctx,
                    )
                    .unwrap_or_else(|_| {
                        ephemeral_session(
                            sub_session_id,
                            title,
                            state.workspace_root.display().to_string(),
                            seat.seat_id.clone(),
                            role_sys,
                            seat.slot_ctx,
                        )
                    })
            } else {
                ephemeral_session(
                    sub_session_id,
                    title,
                    state.workspace_root.display().to_string(),
                    seat.seat_id.clone(),
                    role_sys,
                    seat.slot_ctx,
                )
            };
        } else {
            state.session.meta.seat_id = seat.seat_id.clone();
            state.session.meta.slot_ctx = seat.slot_ctx;
        }

        // Least-privilege policy scoped to this subagent role and workspace (inherit or worktree).
        let ws_policy = if state.worktree_path.is_some() {
            let mut wp = WorkspacePolicy::single_root(&state.workspace_root);
            wp.allow_external_reads = base_policy.allow_external_reads();
            wp
        } else {
            base_policy.workspace()
        };
        let sub_policy = Arc::new(SecurityPolicy::new(
            ws_policy,
            base_policy.rules_path().map(PathBuf::from),
        ));
        let mode = if role.forces_read_only() {
            PolicyMode::ReadOnly
        } else {
            base_policy.mode()
        };
        sub_policy.set_mode(mode);
        sub_policy.set_packs(role.effective_packs(&base_policy.packs()));

        // Tap subagent events to collect structured report facts while forwarding live to host.
        let files_read = Arc::new(Mutex::new(Vec::<String>::new()));
        let files_modified = Arc::new(Mutex::new(Vec::<String>::new()));
        let commands_run = Arc::new(Mutex::new(Vec::<String>::new()));
        let failed_tool_calls = Arc::new(AtomicUsize::new(0));
        let tool_errors = Arc::new(Mutex::new(Vec::<String>::new()));
        let fr = files_read.clone();
        let fm = files_modified.clone();
        let cr = commands_run.clone();
        let ftc = failed_tool_calls.clone();
        let te = tool_errors.clone();
        let parent_sink = event_sink.clone();
        let parent_sess = self.parent_session_id.clone();

        let tapped_sink: EventSink = Arc::new(move |mut env: EventEnvelope| {
            // Re-anchor session_id to parent so UI routes subagent stream into the active session.
            env.session_id = parent_sess.clone();
            match &env.event {
                AgentEvent::ToolExecutionFinished {
                    tool_name,
                    ok,
                    output,
                    file_path,
                    ..
                } => {
                    if *ok {
                        if let Some(ref fp) = file_path {
                            if tool_name == "edit_file" || tool_name == "write_file" {
                                let mut list = fm.lock();
                                if !list.contains(fp) {
                                    list.push(fp.clone());
                                }
                            } else if tool_name == "read_file" {
                                let mut list = fr.lock();
                                if !list.contains(fp) {
                                    list.push(fp.clone());
                                }
                            }
                        }
                    } else {
                        ftc.fetch_add(1, Ordering::Relaxed);
                        let mut errs = te.lock();
                        if errs.len() < 5 {
                            let first_line: String = output
                                .lines()
                                .map(str::trim)
                                .find(|l| !l.is_empty())
                                .unwrap_or("tool error")
                                .chars()
                                .take(160)
                                .collect();
                            errs.push(format!("{tool_name}: {first_line}"));
                        }
                    }
                }
                AgentEvent::ToolExecutionStarted {
                    tool_name,
                    summary,
                    ..
                } => {
                    if tool_name == "exec_batch" {
                        cr.lock().push(summary.clone());
                    }
                }
                _ => {}
            }
            (parent_sink)(env);
        });

        let runtime = AgentRuntime {
            registry: base_registry,
            policy: sub_policy,
            approval_gate,
            audit_log: self.audit_log.clone(),
            read_cache: self.read_cache.clone(),
            read_tracker: state.read_tracker.clone(),
            session_store: self.session_store.clone(),
            bundled_bin_dir: self.bundled_bin_dir.clone(),
            brave_api_key,
            elevated_executor,
            // Keep root workspace checkpoints clean when subagent edits an isolated worktree.
            checkpoints: if state.worktree_path.is_some() {
                None
            } else {
                self.checkpoints.clone()
            },
            steer_queue: None,
            shared_file_locks: Some(self.shared_file_locks.clone()),
            event_sink: tapped_sink,
        };

        let effective_effort = resolve_reasoning_effort(
            state.reasoning_effort.as_deref(),
            role,
            root_reasoning_effort.as_deref(),
            &seat.reasoning_levels,
        );

        let cfg = RunTurnConfig {
            model_name: seat.model_name.clone(),
            seat_id: seat.seat_id.clone(),
            id_slot: Some(slot_id),
            reasoning_effort: effective_effort,
            reasoning_budget_tokens: default_reasoning_budget_tokens(role),
            max_steps: 24,
            ..Default::default()
        };

        let res = runtime
            .run_turn(
                client.as_ref(),
                &mut state.session,
                &agent_id,
                turn_id,
                prompt,
                cfg,
                cancel,
            )
            .await;

        // Release physical slot lease as soon as turn completes!
        drop(lease);

        let diff_stat = if let Some(ref wt) = state.worktree_path {
            let wt_c = wt.clone();
            tokio::task::spawn_blocking(move || capture_worktree_diff_stat(&wt_c))
                .await
                .ok()
                .flatten()
        } else {
            None
        };

        let elapsed_ms = t0.elapsed().as_millis() as u64;
        match res {
            Ok(outcome) => {
                let status = if outcome.cancelled {
                    "cancelled"
                } else {
                    "completed"
                };
                *live_status.lock() = status.to_string();
                let m = outcome.last_metrics;
                SubagentReport {
                    agent_id,
                    name,
                    role: role.as_str().to_string(),
                    seat_id: seat.seat_id,
                    seat_alias: seat.alias,
                    slot_id: Some(slot_id),
                    status: status.to_string(),
                    summary: outcome.final_text,
                    files_read: files_read.lock().clone(),
                    files_modified: files_modified.lock().clone(),
                    commands_run: commands_run.lock().clone(),
                    diff_stat,
                    worktree_path: wt_str,
                    prompt_tokens: m.as_ref().map(|x| x.prompt_tokens).unwrap_or(0),
                    cached_tokens: m.as_ref().map(|x| x.cached_tokens).unwrap_or(0),
                    completion_tokens: m.as_ref().map(|x| x.completion_tokens).unwrap_or(0),
                    elapsed_ms,
                    error: None,
                    failed_tool_calls: failed_tool_calls.load(Ordering::Relaxed),
                    tool_errors: tool_errors.lock().clone(),
                }
            }
            Err(err) => {
                *live_status.lock() = "failed".to_string();
                SubagentReport {
                    agent_id,
                    name,
                    role: role.as_str().to_string(),
                    seat_id: seat.seat_id,
                    seat_alias: seat.alias,
                    slot_id: Some(slot_id),
                    status: "failed".to_string(),
                    summary: String::new(),
                    files_read: files_read.lock().clone(),
                    files_modified: files_modified.lock().clone(),
                    commands_run: commands_run.lock().clone(),
                    diff_stat,
                    worktree_path: wt_str,
                    prompt_tokens: 0,
                    cached_tokens: 0,
                    completion_tokens: 0,
                    elapsed_ms,
                    error: Some(err),
                    failed_tool_calls: failed_tool_calls.load(Ordering::Relaxed),
                    tool_errors: tool_errors.lock().clone(),
                }
            }
        }
    }

    fn emit_completed(&self, turn_id: &str, report: &SubagentReport) {
        let sink = self.turn_ctx.lock().event_sink.clone();
        (sink)(EventEnvelope::now(
            &self.parent_session_id,
            &report.agent_id,
            AgentEvent::SubagentCompleted {
                turn_id: turn_id.to_string(),
                subagent_id: report.agent_id.clone(),
                name: report.name.clone(),
                role: report.role.clone(),
                status: report.status.clone(),
                summary: report.summary.clone(),
                files_modified: report.files_modified.clone(),
                elapsed_ms: report.elapsed_ms,
                prompt_tokens: report.prompt_tokens,
                cached_tokens: report.cached_tokens,
                completion_tokens: report.completion_tokens,
            },
        ));
    }

    /// Waits for `agent_ids` (or all known agents if empty) in `"all"` or `"any"` mode.
    pub async fn wait(
        &self,
        agent_ids: Vec<String>,
        wait_any: bool,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> Result<Vec<SubagentReport>, String> {
        let receivers: Vec<(String, watch::Receiver<Option<SubagentReport>>)> = {
            let map = self.agents.lock();
            if agent_ids.is_empty() {
                let mut pending: Vec<&AgentHandle> = map
                    .values()
                    .filter(|h| !h.delivered.load(Ordering::SeqCst))
                    .collect();
                pending.sort_by_key(|h| (parse_agent_seq(&h.agent_id), h.agent_id.clone()));
                pending
                    .into_iter()
                    .map(|h| (h.agent_id.clone(), h.done_rx.lock().clone()))
                    .collect()
            } else {
                let mut out = Vec::new();
                for id in agent_ids {
                    if let Some(h) = map.get(&id) {
                        out.push((h.agent_id.clone(), h.done_rx.lock().clone()));
                    } else {
                        return Err(format!("Unknown subagent id: '{id}'"));
                    }
                }
                out
            }
        };

        if receivers.is_empty() {
            return Ok(Vec::new());
        }

        let wait_fut = async move {
            if wait_any {
                let mut futs = Vec::with_capacity(receivers.len());
                for (_, mut rx) in receivers {
                    futs.push(Box::pin(async move {
                        loop {
                            if let Some(rep) = rx.borrow().clone() {
                                return rep;
                            }
                            if rx.changed().await.is_err() {
                                break;
                            }
                        }
                        SubagentReport {
                            agent_id: "unknown".into(),
                            name: "unknown".into(),
                            role: "worker".into(),
                            seat_id: String::new(),
                            seat_alias: String::new(),
                            slot_id: None,
                            status: "failed".into(),
                            summary: String::new(),
                            files_read: vec![],
                            files_modified: vec![],
                            commands_run: vec![],
                            diff_stat: None,
                            worktree_path: None,
                            prompt_tokens: 0,
                            cached_tokens: 0,
                            completion_tokens: 0,
                            elapsed_ms: 0,
                            error: Some("Channel closed".into()),
                            failed_tool_calls: 0,
                            tool_errors: Vec::new(),
                        }
                    }));
                }
                let (first, _, _) = futures_util::future::select_all(futs).await;
                vec![first]
            } else {
                let mut futs = Vec::with_capacity(receivers.len());
                for (_, mut rx) in receivers {
                    futs.push(async move {
                        loop {
                            if let Some(rep) = rx.borrow().clone() {
                                return Some(rep);
                            }
                            if rx.changed().await.is_err() {
                                return None;
                            }
                        }
                    });
                }
                futures_util::future::join_all(futs)
                    .await
                    .into_iter()
                    .flatten()
                    .collect()
            }
        };

        tokio::select! {
            _ = cancel.cancelled() => Err("wait_agents cancelled".to_string()),
            res = tokio::time::timeout(timeout, wait_fut) => {
                match res {
                    Ok(reports) => {
                        let map = self.agents.lock();
                        for rep in &reports {
                            if let Some(h) = map.get(&rep.agent_id) {
                                h.delivered.store(true, Ordering::SeqCst);
                            }
                        }
                        Ok(reports)
                    }
                    Err(_) => Err(format!("wait_agents timed out after {}ms", timeout.as_millis())),
                }
            }
        }
    }

    pub fn status_of(&self, agent_id: Option<&str>) -> serde_json::Value {
        let pool = self.turn_ctx.lock().pool.clone();
        let map = self.agents.lock();
        let mut handles: Vec<&AgentHandle> = map
            .values()
            .filter(|h| agent_id.is_none_or(|id| id == h.agent_id))
            .collect();
        // Sort deterministically by numeric spawn sequence (`sub-<seq>-...`) so status
        // matches spawn order instead of HashMap iteration order.
        handles.sort_by_key(|h| (parse_agent_seq(&h.agent_id), h.agent_id.clone()));
        let list: Vec<serde_json::Value> = handles
            .into_iter()
            .map(|h| {
                let mut obj = serde_json::json!({
                    "agentId": h.agent_id,
                    "name": h.name,
                    "role": h.role.as_str(),
                    "status": h.live_status.lock().clone(),
                    "completed": h.done_rx.lock().borrow().is_some(),
                    "delivered": h.delivered.load(Ordering::SeqCst),
                    "resumable": h.retained.lock().is_some(),
                });
                if let Some(wt) = h.worktree_path.lock().as_ref() {
                    obj["worktreePath"] = serde_json::Value::String(wt.display().to_string());
                }
                obj
            })
            .collect();
        serde_json::json!({
            "capacity": pool.capacity_snapshot(),
            "agents": list,
        })
    }

    pub fn cancel_agent(&self, agent_id: &str) -> Result<CancelAgentResult, String> {
        let map = self.agents.lock();
        let Some(handle) = map.get(agent_id) else {
            return Err(format!("Unknown subagent id: '{agent_id}'"));
        };
        if let Some(status) = handle
            .done_rx
            .lock()
            .borrow()
            .as_ref()
            .map(|r| r.status.clone())
        {
            return Ok(CancelAgentResult {
                agent_id: agent_id.to_string(),
                cancelled: false,
                already_finished: true,
                message: format!(
                    "Subagent '{agent_id}' already finished with status '{status}' (nothing to cancel)"
                ),
                status,
            });
        }
        let already_cancelled = {
            let cancel = handle.cancel.lock();
            if cancel.is_cancelled() {
                true
            } else {
                cancel.cancel();
                false
            }
        };
        if already_cancelled {
            let status = handle.live_status.lock().clone();
            Ok(CancelAgentResult {
                agent_id: agent_id.to_string(),
                cancelled: false,
                already_finished: false,
                status,
                message: format!("Cancellation already requested for subagent '{agent_id}'"),
            })
        } else {
            Ok(CancelAgentResult {
                agent_id: agent_id.to_string(),
                cancelled: true,
                already_finished: false,
                status: "cancelling".to_string(),
                message: format!("Cancellation requested for subagent '{agent_id}'"),
            })
        }
    }

    pub fn cancel_all(&self) -> usize {
        let map = self.agents.lock();
        let mut count = 0usize;
        for h in map.values() {
            let cancel = h.cancel.lock();
            if h.done_rx.lock().borrow().is_none() && !cancel.is_cancelled() {
                cancel.cancel();
                count += 1;
            }
        }
        count
    }

    /// Removes the isolated git worktree owned by `agent_id`, if present and idle.
    pub fn cleanup_agent_worktree(&self, agent_id: &str) -> Result<String, String> {
        let wt_opt = {
            let map = self.agents.lock();
            let Some(handle) = map.get(agent_id) else {
                return Err(format!("Unknown subagent id: '{agent_id}'"));
            };
            if handle.done_rx.lock().borrow().is_none() {
                return Err(format!(
                    "Subagent '{agent_id}' is still running; cancel or wait before cleaning its worktree"
                ));
            }
            let wt = handle.worktree_path.lock().take();
            if let Some(retained) = handle.retained.lock().as_mut() {
                retained.worktree_path = None;
            }
            wt
        };
        let Some(wt) = wt_opt else {
            return Ok(format!("Subagent '{agent_id}' has no active worktree"));
        };
        remove_git_worktree(&self.workspace_root, &wt)?;
        Ok(format!(
            "Removed worktree for '{agent_id}': {}",
            wt.display()
        ))
    }

    /// Removes all idle isolated git worktrees created by this coordinator.
    /// Returns the number of worktrees removed.
    pub fn cleanup_worktrees(&self) -> usize {
        let targets: Vec<PathBuf> = {
            let map = self.agents.lock();
            let mut out = Vec::new();
            for handle in map.values() {
                if handle.done_rx.lock().borrow().is_none() {
                    continue;
                }
                if let Some(wt) = handle.worktree_path.lock().take() {
                    if let Some(retained) = handle.retained.lock().as_mut() {
                        retained.worktree_path = None;
                    }
                    out.push(wt);
                }
            }
            out
        };

        let mut removed = 0usize;
        for wt in targets {
            if remove_git_worktree(&self.workspace_root, &wt).is_ok() {
                removed += 1;
            }
        }
        removed
    }
}

fn parse_agent_seq(agent_id: &str) -> u64 {
    agent_id
        .strip_prefix("sub-")
        .and_then(|s| s.split('-').next())
        .and_then(|n| n.parse::<u64>().ok())
        .unwrap_or(u64::MAX)
}

fn parse_subagent_title(title: &str, fallback_name: &str) -> (AgentRole, String) {
    let trimmed = title.trim();
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some((role_str, name_part)) = rest.split_once(']') {
            let role = AgentRole::parse_subagent(role_str);
            let name = name_part.trim();
            let resolved_name = if name.is_empty() {
                fallback_name.to_string()
            } else {
                name.to_string()
            };
            return (role, resolved_name);
        }
    }
    let resolved_name = if trimmed.is_empty() {
        fallback_name.to_string()
    } else {
        trimmed.to_string()
    };
    (AgentRole::Explorer, resolved_name)
}

fn run_git_hidden(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = std::process::Command::new("git");
    cmd.args(args)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let output = cmd
        .output()
        .map_err(|e| format!("Failed to spawn git {}: {e}", args.join(" ")))?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if !output.status.success() {
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("exit code {:?}", output.status.code())
        };
        return Err(format!("git {} failed: {detail}", args.join(" ")));
    }
    Ok(stdout)
}

fn create_git_worktree(
    repo_root: &Path,
    parent_session_id: &str,
    agent_id: &str,
) -> Result<PathBuf, String> {
    let base = std::env::temp_dir().join("bw-agent-worktrees");
    std::fs::create_dir_all(&base)
        .map_err(|e| format!("Failed to create worktree temp dir {}: {e}", base.display()))?;
    let wt_dir = base.join(format!(
        "{}-{}-{}",
        sanitize_id(parent_session_id),
        sanitize_id(agent_id),
        std::process::id()
    ));
    if wt_dir.exists() {
        let _ = remove_git_worktree(repo_root, &wt_dir);
    }
    let wt_arg = wt_dir.to_string_lossy().to_string();
    run_git_hidden(repo_root, &["worktree", "add", "--detach", &wt_arg, "HEAD"])?;
    Ok(crate::policy::canonicalize_best_effort(&wt_dir))
}

fn remove_git_worktree(repo_root: &Path, wt_dir: &Path) -> Result<(), String> {
    let wt_arg = wt_dir.to_string_lossy().to_string();
    let res = run_git_hidden(repo_root, &["worktree", "remove", "--force", &wt_arg]);
    if wt_dir.exists() {
        let _ = std::fs::remove_dir_all(wt_dir);
    }
    res.map(|_| ())
}

fn capture_worktree_diff_stat(wt_dir: &Path) -> Option<String> {
    let stat = run_git_hidden(wt_dir, &["diff", "--stat"]).ok()?;
    if !stat.is_empty() {
        return Some(stat);
    }
    let status = run_git_hidden(wt_dir, &["status", "--short"]).ok()?;
    if !status.is_empty() {
        return Some(status);
    }
    None
}

fn sanitize_id(s: &str) -> String {
    let clean: String = s
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(20)
        .collect();
    if clean.is_empty() {
        "agent".to_string()
    } else {
        clean.to_ascii_lowercase()
    }
}

fn ephemeral_session(
    id: String,
    title: String,
    cwd: String,
    seat_id: String,
    sys_prompt: String,
    slot_ctx: u64,
) -> SessionState {
    let now = chrono::Utc::now().timestamp_millis();
    SessionState {
        meta: crate::runtime::SessionMeta {
            id,
            title,
            cwd,
            seat_id,
            created_at_ms: now,
            updated_at_ms: now,
            message_count: 1,
            last_prompt_tokens: 0,
            last_cached_tokens: 0,
            slot_ctx,
        },
        messages: vec![crate::llm::ChatMessage::System {
            content: sys_prompt,
        }],
        last_metrics: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{BoxFuture, ChatMessage, LlmEvent, LlmEventStream, LlmRequest};
    use crate::policy::AutoDenyGate;
    use crate::swarm::SwarmMode;
    use serde_json::json;

    fn unique_tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bw-agent-swarm-coord-{tag}-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    struct ScriptedMockClient {
        caps: ModelCaps,
        seen_requests: Arc<Mutex<Vec<Vec<ChatMessage>>>>,
        responses: Arc<Mutex<Vec<Vec<LlmEvent>>>>,
    }

    impl ModelClient for ScriptedMockClient {
        fn capabilities(&self) -> ModelCaps {
            self.caps.clone()
        }

        fn complete_stream<'a>(
            &'a self,
            req: LlmRequest,
            _cancel: CancellationToken,
        ) -> BoxFuture<'a, Result<LlmEventStream, LlmError>> {
            self.seen_requests.lock().push(req.messages);
            let events = {
                let mut q = self.responses.lock();
                if q.is_empty() {
                    vec![
                        LlmEvent::TextDelta("ok".into()),
                        LlmEvent::Done {
                            finish_reason: Some("stop".into()),
                        },
                    ]
                } else {
                    q.remove(0)
                }
            };
            let stream = futures_util::stream::iter(events.into_iter().map(Ok));
            Box::pin(async move { Ok(Box::pin(stream) as LlmEventStream) })
        }

        fn cancel_slot<'a>(&'a self, _slot_id: i32) -> BoxFuture<'a, ()> {
            Box::pin(async {})
        }
    }

    fn make_worker_seat() -> SeatSpec {
        SeatSpec {
            seat_id: "seat:1".into(),
            alias: "WORKER".into(),
            role: "worker".into(),
            port: 0,
            model_name: "mock-worker".into(),
            parallel: 1,
            slot_ctx: 32_768,
            reasoning_levels: vec![],
            vision: false,
            video: false,
            audio: false,
        }
    }

    fn make_coordinator(
        ws: &Path,
        factory: ModelClientFactory,
    ) -> (Arc<SwarmCoordinator>, Arc<SlotLeasePool>) {
        let pool = Arc::new(SlotLeasePool::new(vec![make_worker_seat()], SwarmMode::WorkerPool));
        let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(ws), None));
        let coord = Arc::new(SwarmCoordinator::new(
            format!("sess-{}", std::process::id()),
            ws.to_path_buf(),
            pool.clone(),
            factory,
            Arc::new(ToolRegistry::with_core_coding_tools()),
            policy,
            Arc::new(AutoDenyGate),
            None,
            Arc::new(FileReadCache::new()),
            None,
            None,
            None,
            None,
            None,
            Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            Arc::new(|_| {}),
            CancellationToken::new(),
        ));
        (coord, pool)
    }

    #[tokio::test]
    async fn send_message_continues_conversation_and_releases_slot_lease_between_calls() {
        let ws = unique_tmp_dir("resume");
        let seen = Arc::new(Mutex::new(Vec::<Vec<ChatMessage>>::new()));
        let responses = Arc::new(Mutex::new(vec![
            vec![
                LlmEvent::TextDelta("First reply: remembered blue".into()),
                LlmEvent::Done {
                    finish_reason: Some("stop".into()),
                },
            ],
            vec![
                LlmEvent::TextDelta("Second reply: still blue".into()),
                LlmEvent::Done {
                    finish_reason: Some("stop".into()),
                },
            ],
        ]));
        let seen_c = seen.clone();
        let resp_c = responses.clone();
        let factory: ModelClientFactory = Arc::new(move |seat| {
            Ok(Arc::new(ScriptedMockClient {
                caps: ModelCaps {
                    max_ctx: seat.slot_ctx,
                    supports_slot_pinning: true,
                    supports_cache_prompt: true,
                    ..Default::default()
                },
                seen_requests: seen_c.clone(),
                responses: resp_c.clone(),
            }) as Arc<dyn ModelClient>)
        });

        let (coord, pool) = make_coordinator(&ws, factory);
        let spawned = coord.spawn_batch(
            "t1".into(),
            vec![SpawnAgentSpec {
                name: Some("mem".into()),
                role: Some("worker".into()),
                task: "Remember the color blue.".into(),
                files: vec![],
                reasoning_effort: None,
                workspace: SubagentWorkspaceMode::Inherit,
            }],
        );
        let agent_id = spawned[0].agent_id.clone();

        let first = coord
            .wait(vec![agent_id.clone()], false, Duration::from_secs(5), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(first[0].status, "completed");
        assert!(first[0].summary.contains("remembered blue"));
        assert_eq!(pool.capacity_snapshot().active_leases, 0, "slot lease must be released while idle");

        let status = coord.status_of(Some(&agent_id));
        assert_eq!(status["agents"][0]["resumable"], json!(true));

        let second = coord
            .send_message(&agent_id, "What color did I ask you to remember?".into(), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(second.status, "completed");
        assert!(second.summary.contains("still blue"));
        assert_eq!(pool.capacity_snapshot().active_leases, 0, "slot lease must be released after send_message");

        let reqs = seen.lock();
        assert_eq!(reqs.len(), 2);
        let follow_up_msgs = &reqs[1];
        assert!(follow_up_msgs.len() >= 4, "follow-up turn must include full prior transcript");
        let joined = format!("{follow_up_msgs:?}");
        assert!(joined.contains("Remember the color blue."));
        assert!(joined.contains("First reply: remembered blue"));
        assert!(joined.contains("What color did I ask you to remember?"));

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn worktree_mode_isolates_edits_captures_diff_stat_and_cleans_up() {
        let repo = unique_tmp_dir("wt-repo");
        run_git_hidden(&repo, &["init"]).unwrap();
        run_git_hidden(&repo, &["config", "core.autocrlf", "false"]).unwrap();
        run_git_hidden(&repo, &["config", "user.email", "test@example.com"]).unwrap();
        run_git_hidden(&repo, &["config", "user.name", "Test"]).unwrap();
        let tracked = repo.join("hello.txt");
        std::fs::write(&tracked, "base line\n").unwrap();
        run_git_hidden(&repo, &["add", "hello.txt"]).unwrap();
        run_git_hidden(&repo, &["commit", "-m", "init"]).unwrap();

        let edit_args = json!({
            "path": "hello.txt",
            "edits": [{ "old_text": "base line", "new_text": "worktree line" }]
        })
        .to_string();
        let responses = Arc::new(Mutex::new(vec![
            vec![
                LlmEvent::ToolCallDelta {
                    index: 0,
                    id: Some("tc1".into()),
                    name: Some("edit_file".into()),
                    arguments_chunk: Some(edit_args),
                },
                LlmEvent::Done {
                    finish_reason: Some("tool_calls".into()),
                },
            ],
            vec![
                LlmEvent::TextDelta("Edited inside isolated worktree.".into()),
                LlmEvent::Done {
                    finish_reason: Some("stop".into()),
                },
            ],
        ]));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let factory: ModelClientFactory = Arc::new(move |seat| {
            Ok(Arc::new(ScriptedMockClient {
                caps: ModelCaps {
                    max_ctx: seat.slot_ctx,
                    ..Default::default()
                },
                seen_requests: seen.clone(),
                responses: responses.clone(),
            }) as Arc<dyn ModelClient>)
        });

        let (coord, _pool) = make_coordinator(&repo, factory);
        let spawned = coord.spawn_batch(
            "t-wt".into(),
            vec![SpawnAgentSpec {
                name: Some("wt-edit".into()),
                role: Some("worker".into()),
                task: "Edit hello.txt in worktree".into(),
                files: vec!["hello.txt".into()],
                reasoning_effort: None,
                workspace: SubagentWorkspaceMode::Worktree,
            }],
        );
        let reports = coord
            .wait(
                vec![spawned[0].agent_id.clone()],
                false,
                Duration::from_secs(10),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let rep = &reports[0];
        assert_eq!(rep.status, "completed", "error: {:?}", rep.error);

        // Root repo must remain untouched.
        assert_eq!(std::fs::read_to_string(&tracked).unwrap(), "base line\n");

        let wt_path = PathBuf::from(rep.worktree_path.as_ref().expect("worktree_path set"));
        assert!(wt_path.exists());
        assert_eq!(
            std::fs::read_to_string(wt_path.join("hello.txt")).unwrap(),
            "worktree line\n"
        );
        let diff_stat = rep.diff_stat.as_ref().expect("diff_stat captured");
        assert!(diff_stat.contains("hello.txt"), "unexpected diff_stat: {diff_stat}");

        assert_eq!(coord.cleanup_worktrees(), 1);
        assert!(!wt_path.exists(), "worktree directory must be removed on cleanup");

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[tokio::test]
    async fn worktree_mode_fails_cleanly_on_non_git_directory() {
        let non_git = unique_tmp_dir("wt-nongit");
        let factory: ModelClientFactory = Arc::new(|_| Err(LlmError::new("should not be called")));
        let (coord, pool) = make_coordinator(&non_git, factory);
        let spawned = coord.spawn_batch(
            "t-ng".into(),
            vec![SpawnAgentSpec {
                name: Some("ng".into()),
                role: Some("worker".into()),
                task: "Try worktree".into(),
                files: vec![],
                reasoning_effort: None,
                workspace: SubagentWorkspaceMode::Worktree,
            }],
        );
        let reports = coord
            .wait(
                vec![spawned[0].agent_id.clone()],
                false,
                Duration::from_secs(5),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(reports[0].status, "failed");
        assert!(reports[0].error.is_some());
        assert_eq!(pool.capacity_snapshot().active_leases, 0);

        let _ = std::fs::remove_dir_all(&non_git);
    }

    #[tokio::test]
    async fn spawn_reports_live_active_leases_and_wait_does_not_replay_prior_wave_reports() {
        struct GatedMockClient {
            gate: Arc<tokio::sync::Notify>,
        }
        impl ModelClient for GatedMockClient {
            fn capabilities(&self) -> ModelCaps {
                ModelCaps {
                    max_ctx: 32_768,
                    ..Default::default()
                }
            }
            fn complete_stream<'a>(
                &'a self,
                _req: LlmRequest,
                _cancel: CancellationToken,
            ) -> BoxFuture<'a, Result<LlmEventStream, LlmError>> {
                let gate = self.gate.clone();
                Box::pin(async move {
                    gate.notified().await;
                    let stream = futures_util::stream::iter([
                        Ok(LlmEvent::TextDelta("done".into())),
                        Ok(LlmEvent::Done {
                            finish_reason: Some("stop".into()),
                        }),
                    ]);
                    Ok(Box::pin(stream) as LlmEventStream)
                })
            }
            fn cancel_slot<'a>(&'a self, _slot_id: i32) -> BoxFuture<'a, ()> {
                Box::pin(async {})
            }
        }

        let ws = unique_tmp_dir("wave-replay");
        let gate = Arc::new(tokio::sync::Notify::new());
        let gate_c = gate.clone();
        let factory: ModelClientFactory = Arc::new(move |_| {
            Ok(Arc::new(GatedMockClient {
                gate: gate_c.clone(),
            }) as Arc<dyn ModelClient>)
        });

        let brain_seat = SeatSpec {
            seat_id: "seat:0".into(),
            alias: "BRAIN".into(),
            role: "brain".into(),
            port: 0,
            model_name: "mock-brain".into(),
            parallel: 1,
            slot_ctx: 32_768,
            reasoning_levels: vec![],
            vision: false,
            video: false,
            audio: false,
        };
        let mut seat = make_worker_seat();
        seat.parallel = 2;
        let pool = Arc::new(SlotLeasePool::new(vec![brain_seat, seat], SwarmMode::WorkerPool));
        let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&ws), None));
        let coord = Arc::new(SwarmCoordinator::new(
            format!("sess-wave-{}", std::process::id()),
            ws.clone(),
            pool.clone(),
            factory,
            Arc::new(ToolRegistry::new()),
            policy,
            Arc::new(AutoDenyGate),
            None,
            Arc::new(FileReadCache::new()),
            None,
            None,
            None,
            None,
            None,
            Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            Arc::new(|_| {}),
            CancellationToken::new(),
        ));

        // Wave 1: active_leases must be 2 immediately before any async yield.
        let wave1 = coord.spawn_batch(
            "w1".into(),
            vec![
                SpawnAgentSpec {
                    name: Some("w1-a".into()),
                    role: Some("worker".into()),
                    task: "a".into(),
                    files: vec![],
                    reasoning_effort: None,
                    workspace: SubagentWorkspaceMode::Inherit,
                },
                SpawnAgentSpec {
                    name: Some("w1-b".into()),
                    role: Some("worker".into()),
                    task: "b".into(),
                    files: vec![],
                    reasoning_effort: None,
                    workspace: SubagentWorkspaceMode::Inherit,
                },
            ],
        );
        assert_eq!(coord.capacity().active_leases, 2);

        let w1_wait = {
            let c = coord.clone();
            tokio::spawn(async move {
                c.wait(vec![], false, Duration::from_secs(5), CancellationToken::new())
                    .await
                    .unwrap()
            })
        };
        tokio::time::sleep(Duration::from_millis(25)).await;
        gate.notify_waiters();
        let w1_reports = w1_wait.await.unwrap();
        assert_eq!(w1_reports.len(), 2);
        assert_eq!(w1_reports[0].agent_id, wave1[0].agent_id);
        assert_eq!(w1_reports[1].agent_id, wave1[1].agent_id);
        assert_eq!(coord.capacity().active_leases, 0);

        // Second wait with no agent_ids must return empty (no replay).
        let empty = coord
            .wait(vec![], false, Duration::from_secs(5), CancellationToken::new())
            .await
            .unwrap();
        assert!(empty.is_empty(), "expected no replayed reports, got {empty:?}");

        // Wave 2: active_leases must be 2 immediately and wait() must return ONLY wave 2.
        let wave2 = coord.spawn_batch(
            "w2".into(),
            vec![
                SpawnAgentSpec {
                    name: Some("w2-a".into()),
                    role: Some("worker".into()),
                    task: "c".into(),
                    files: vec![],
                    reasoning_effort: None,
                    workspace: SubagentWorkspaceMode::Inherit,
                },
                SpawnAgentSpec {
                    name: Some("w2-b".into()),
                    role: Some("worker".into()),
                    task: "d".into(),
                    files: vec![],
                    reasoning_effort: None,
                    workspace: SubagentWorkspaceMode::Inherit,
                },
            ],
        );
        assert_eq!(coord.capacity().active_leases, 2);

        let w2_wait = {
            let c = coord.clone();
            tokio::spawn(async move {
                c.wait(vec![], false, Duration::from_secs(5), CancellationToken::new())
                    .await
                    .unwrap()
            })
        };
        tokio::time::sleep(Duration::from_millis(25)).await;
        gate.notify_waiters();
        let w2_reports = w2_wait.await.unwrap();
        assert_eq!(w2_reports.len(), 2, "must not replay wave 1 reports");
        assert_eq!(w2_reports[0].agent_id, wave2[0].agent_id);
        assert_eq!(w2_reports[1].agent_id, wave2[1].agent_id);

        // Explicit lookup by agent_id still works after delivery.
        let replay_explicit = coord
            .wait(
                vec![wave1[0].agent_id.clone()],
                false,
                Duration::from_secs(5),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(replay_explicit.len(), 1);
        assert_eq!(replay_explicit[0].agent_id, wave1[0].agent_id);

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn refresh_for_turn_preserves_registry_monotonic_ids_and_resumability_across_turns() {
        let ws = unique_tmp_dir("refresh-turn");
        let seen_requests = Arc::new(Mutex::new(Vec::<Vec<ChatMessage>>::new()));
        let factory: ModelClientFactory = {
            let seen = seen_requests.clone();
            Arc::new(move |_seat| {
                let responses = Arc::new(Mutex::new(vec![vec![
                    LlmEvent::TextDelta("turn reply".into()),
                    LlmEvent::Done {
                        finish_reason: Some("stop".into()),
                    },
                ]]));
                Ok(Arc::new(ScriptedMockClient {
                    caps: ModelCaps::default(),
                    seen_requests: seen.clone(),
                    responses,
                }) as Arc<dyn ModelClient>)
            })
        };

        let make_pool = || {
            let mut seat = make_worker_seat();
            seat.parallel = 2;
            Arc::new(SlotLeasePool::new(vec![seat], SwarmMode::WorkerPool))
        };
        let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&ws), None));
        let events_turn1 = Arc::new(Mutex::new(Vec::<String>::new()));
        let e1 = events_turn1.clone();
        let sink1: EventSink = Arc::new(move |env| {
            e1.lock().push(env.agent_id);
        });
        let cancel1 = CancellationToken::new();

        let coord = Arc::new(SwarmCoordinator::new(
            format!("sess-refresh-{}", std::process::id()),
            ws.clone(),
            make_pool(),
            factory,
            Arc::new(ToolRegistry::new()),
            policy.clone(),
            Arc::new(AutoDenyGate),
            None,
            Arc::new(FileReadCache::new()),
            None,
            None,
            None,
            None,
            None,
            Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            sink1,
            cancel1.clone(),
        ));

        let wave1 = coord.spawn_batch(
            "t1".into(),
            vec![SpawnAgentSpec {
                name: Some("alpha".into()),
                role: Some("explorer".into()),
                task: "first task".into(),
                files: vec![],
                reasoning_effort: None,
                workspace: SubagentWorkspaceMode::Inherit,
            }],
        );
        assert_eq!(wave1[0].agent_id, "sub-1-alpha");
        let w1_reports = coord
            .wait(vec![], false, Duration::from_secs(5), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(w1_reports.len(), 1);
        assert!(!events_turn1.lock().is_empty());

        // Simulate Turn 1 ending and cancelling turn 1's root token, then Turn 2 refreshing.
        cancel1.cancel();
        let events_turn2 = Arc::new(Mutex::new(Vec::<String>::new()));
        let e2 = events_turn2.clone();
        let sink2: EventSink = Arc::new(move |env| {
            e2.lock().push(env.agent_id);
        });
        let cancel2 = CancellationToken::new();
        coord.refresh_for_turn(SwarmTurnRefresh {
            pool: make_pool(),
            base_registry: Arc::new(ToolRegistry::new()),
            base_policy: policy,
            approval_gate: Arc::new(AutoDenyGate),
            brave_api_key: None,
            elevated_executor: None,
            root_reasoning_effort: None,
            event_sink: sink2,
            root_cancel: cancel2,
        });

        // Follow-up send_message to sub-1-alpha succeeds under the new turn token and sink.
        let followup = coord
            .send_message(
                &wave1[0].agent_id,
                "follow up".into(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(followup.status, "completed");
        assert!(events_turn2.lock().iter().any(|id| id == "sub-1-alpha"));

        // New spawn advances monotonically to sub-2 rather than resetting to sub-1.
        let wave2 = coord.spawn_batch(
            "t2".into(),
            vec![SpawnAgentSpec {
                name: Some("beta".into()),
                role: Some("explorer".into()),
                task: "second task".into(),
                files: vec![],
                reasoning_effort: None,
                workspace: SubagentWorkspaceMode::Inherit,
            }],
        );
        assert_eq!(wave2[0].agent_id, "sub-2-beta");
        let w2_reports = coord
            .wait(vec![], false, Duration::from_secs(5), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(w2_reports.len(), 1);
        assert_eq!(w2_reports[0].agent_id, "sub-2-beta");

        let status = coord.status_of(None);
        let agents = status["agents"].as_array().unwrap();
        assert_eq!(agents.len(), 2);
        assert_eq!(agents[0]["agentId"], "sub-1-alpha");
        assert_eq!(agents[1]["agentId"], "sub-2-beta");

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn hydrate_from_sessions_advances_next_seq_and_enables_send_message_after_restart() {
        let ws = unique_tmp_dir("hydrate-restart");
        let sessions_dir = ws.join("sessions");
        let store = SessionStore::new(&sessions_dir).unwrap();
        let parent_id = format!("sess-hydrate-{}", std::process::id());
        let sub_id = format!("{parent_id}__sub-4-surveyor");

        let mut persisted_sub = store
            .create(
                sub_id,
                "[explorer] surveyor".into(),
                ws.display().to_string(),
                "worker-0".into(),
                "You are surveyor.".into(),
                32_768,
            )
            .unwrap();
        persisted_sub.messages.push(ChatMessage::User {
            content: "initial task".into(),
            attachments: vec![],
        });
        persisted_sub.messages.push(ChatMessage::Assistant {
            content: Some("initial summary".into()),
            reasoning_content: None,
            tool_calls: vec![],
        });

        let seen_requests = Arc::new(Mutex::new(Vec::<Vec<ChatMessage>>::new()));
        let factory: ModelClientFactory = {
            let seen = seen_requests.clone();
            Arc::new(move |_seat| {
                let responses = Arc::new(Mutex::new(vec![vec![
                    LlmEvent::TextDelta("resumed reply".into()),
                    LlmEvent::Done {
                        finish_reason: Some("stop".into()),
                    },
                ]]));
                Ok(Arc::new(ScriptedMockClient {
                    caps: ModelCaps::default(),
                    seen_requests: seen.clone(),
                    responses,
                }) as Arc<dyn ModelClient>)
            })
        };

        let mut seat = make_worker_seat();
        seat.parallel = 2;
        let pool = Arc::new(SlotLeasePool::new(vec![seat], SwarmMode::WorkerPool));
        let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&ws), None));
        let coord = Arc::new(SwarmCoordinator::new(
            parent_id,
            ws.clone(),
            pool,
            factory,
            Arc::new(ToolRegistry::new()),
            policy,
            Arc::new(AutoDenyGate),
            None,
            Arc::new(FileReadCache::new()),
            Some(store),
            None,
            None,
            None,
            None,
            Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            Arc::new(|_| {}),
            CancellationToken::new(),
        ));

        coord.hydrate_from_sessions(vec![persisted_sub]);

        let status = coord.status_of(None);
        let agents = status["agents"].as_array().unwrap();
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0]["agentId"], "sub-4-surveyor");
        assert_eq!(agents[0]["role"], "explorer");
        assert_eq!(agents[0]["name"], "surveyor");
        assert_eq!(agents[0]["delivered"], true);
        assert_eq!(agents[0]["resumable"], true);

        // Next spawn skips past restored sub-4 -> sub-5.
        let spawned = coord.spawn_batch(
            "t2".into(),
            vec![SpawnAgentSpec {
                name: Some("next".into()),
                role: Some("explorer".into()),
                task: "fresh task".into(),
                files: vec![],
                reasoning_effort: None,
                workspace: SubagentWorkspaceMode::Inherit,
            }],
        );
        assert_eq!(spawned[0].agent_id, "sub-5-next");

        // Hydrated agent is immediately resumable via send_message with prior history intact.
        let resumed = coord
            .send_message(
                "sub-4-surveyor",
                "continue after restart".into(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(resumed.status, "completed");
        assert_eq!(resumed.summary, "resumed reply");

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn cancel_agent_reports_already_finished_without_claiming_cancelled() {
        let ws = unique_tmp_dir("cancel-status");
        let gate = Arc::new(tokio::sync::Notify::new());
        let seen_requests = Arc::new(Mutex::new(Vec::<Vec<ChatMessage>>::new()));
        let use_gate = Arc::new(AtomicBool::new(false));
        let factory: ModelClientFactory = {
            let gate = gate.clone();
            let seen = seen_requests.clone();
            let use_gate = use_gate.clone();
            Arc::new(move |_seat| {
                let gate = gate.clone();
                let seen = seen.clone();
                let should_block = use_gate.load(Ordering::SeqCst);
                struct ToggleClient {
                    gate: Arc<tokio::sync::Notify>,
                    seen: Arc<Mutex<Vec<Vec<ChatMessage>>>>,
                    block: bool,
                }
                impl ModelClient for ToggleClient {
                    fn capabilities(&self) -> ModelCaps {
                        ModelCaps::default()
                    }
                    fn complete_stream<'a>(
                        &'a self,
                        req: LlmRequest,
                        cancel: CancellationToken,
                    ) -> BoxFuture<'a, Result<LlmEventStream, LlmError>> {
                        self.seen.lock().push(req.messages);
                        let gate = self.gate.clone();
                        let block = self.block;
                        Box::pin(async move {
                            if block {
                                tokio::select! {
                                    _ = cancel.cancelled() => return Err(LlmError::cancelled()),
                                    _ = gate.notified() => {}
                                }
                            }
                            let events = vec![
                                Ok(LlmEvent::TextDelta("done".into())),
                                Ok(LlmEvent::Done {
                                    finish_reason: Some("stop".into()),
                                }),
                            ];
                            Ok(Box::pin(futures_util::stream::iter(events)) as LlmEventStream)
                        })
                    }
                    fn cancel_slot<'a>(&'a self, _slot_id: i32) -> BoxFuture<'a, ()> {
                        Box::pin(async {})
                    }
                }
                Ok(Arc::new(ToggleClient {
                    gate,
                    seen,
                    block: should_block,
                }) as Arc<dyn ModelClient>)
            })
        };

        let mut seat = make_worker_seat();
        seat.parallel = 2;
        let pool = Arc::new(SlotLeasePool::new(vec![seat], SwarmMode::WorkerPool));
        let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&ws), None));
        let coord = Arc::new(SwarmCoordinator::new(
            format!("sess-cancel-{}", std::process::id()),
            ws.clone(),
            pool,
            factory,
            Arc::new(ToolRegistry::new()),
            policy,
            Arc::new(AutoDenyGate),
            None,
            Arc::new(FileReadCache::new()),
            None,
            None,
            None,
            None,
            None,
            Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            Arc::new(|_| {}),
            CancellationToken::new(),
        ));

        // Part 1: cancelling an already-finished agent must NOT claim cancelled.
        let fast = coord.spawn_batch(
            "t1".into(),
            vec![SpawnAgentSpec {
                name: Some("fast".into()),
                role: Some("explorer".into()),
                task: "quick".into(),
                files: vec![],
                reasoning_effort: None,
                workspace: SubagentWorkspaceMode::Inherit,
            }],
        );
        let fast_reports = coord
            .wait(vec![], false, Duration::from_secs(5), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(fast_reports[0].status, "completed");

        let late_cancel = coord.cancel_agent(&fast[0].agent_id).unwrap();
        assert!(!late_cancel.cancelled);
        assert!(late_cancel.already_finished);
        assert_eq!(late_cancel.status, "completed");

        // Part 2: cancelling an in-flight agent returns cancelled=true and finishes as "cancelled".
        use_gate.store(true, Ordering::SeqCst);
        let slow = coord.spawn_batch(
            "t2".into(),
            vec![SpawnAgentSpec {
                name: Some("slow".into()),
                role: Some("explorer".into()),
                task: "block".into(),
                files: vec![],
                reasoning_effort: None,
                workspace: SubagentWorkspaceMode::Inherit,
            }],
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
        let active_cancel = coord.cancel_agent(&slow[0].agent_id).unwrap();
        assert!(active_cancel.cancelled);
        assert!(!active_cancel.already_finished);
        let slow_reports = coord
            .wait(
                vec![slow[0].agent_id.clone()],
                false,
                Duration::from_secs(5),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(slow_reports[0].status, "cancelled");

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn subagent_report_records_failed_tool_calls_and_tool_errors() {
        let ws = unique_tmp_dir("failed-tool-report");
        let seen_requests = Arc::new(Mutex::new(Vec::<Vec<ChatMessage>>::new()));
        let responses = Arc::new(Mutex::new(vec![
            vec![
                LlmEvent::ToolCallDelta {
                    index: 0,
                    id: Some("call-1".into()),
                    name: Some("read_file".into()),
                    arguments_chunk: Some(r#"{"path":"definitely_missing_probe.txt"}"#.into()),
                },
                LlmEvent::Done {
                    finish_reason: Some("tool_calls".into()),
                },
            ],
            vec![
                LlmEvent::TextDelta("Target file does not exist.".into()),
                LlmEvent::Done {
                    finish_reason: Some("stop".into()),
                },
            ],
        ]));
        let factory: ModelClientFactory = {
            let seen = seen_requests.clone();
            let responses = responses.clone();
            Arc::new(move |_seat| {
                Ok(Arc::new(ScriptedMockClient {
                    caps: ModelCaps::default(),
                    seen_requests: seen.clone(),
                    responses: responses.clone(),
                }) as Arc<dyn ModelClient>)
            })
        };

        let mut seat = make_worker_seat();
        seat.parallel = 2;
        let pool = Arc::new(SlotLeasePool::new(vec![seat], SwarmMode::WorkerPool));
        let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&ws), None));
        let coord = Arc::new(SwarmCoordinator::new(
            format!("sess-tool-err-{}", std::process::id()),
            ws.clone(),
            pool,
            factory,
            Arc::new(ToolRegistry::with_standard_tools()),
            policy,
            Arc::new(AutoDenyGate),
            None,
            Arc::new(FileReadCache::new()),
            None,
            None,
            None,
            None,
            None,
            Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            Arc::new(|_| {}),
            CancellationToken::new(),
        ));

        let spawned = coord.spawn_batch(
            "t1".into(),
            vec![SpawnAgentSpec {
                name: Some("missing-reader".into()),
                role: Some("explorer".into()),
                task: "open missing file".into(),
                files: vec![],
                reasoning_effort: None,
                workspace: SubagentWorkspaceMode::Inherit,
            }],
        );
        let reports = coord
            .wait(
                vec![spawned[0].agent_id.clone()],
                false,
                Duration::from_secs(5),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].status, "completed");
        assert_eq!(reports[0].failed_tool_calls, 1);
        assert_eq!(reports[0].tool_errors.len(), 1);
        assert!(
            reports[0].tool_errors[0].contains("read_file"),
            "expected tool name in tool_errors[0], got {:?}",
            reports[0].tool_errors[0]
        );

        let _ = std::fs::remove_dir_all(&ws);
    }
}
