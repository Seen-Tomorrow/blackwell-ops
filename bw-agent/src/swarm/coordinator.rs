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
use crate::policy::{ApprovalGate, PolicyMode, SecurityPolicy};
use crate::runtime::prompt::{build_system_prompt, PromptContext};
use crate::runtime::{
    AgentRuntime, CheckpointManager, FileLockMap, RunTurnConfig, SessionState, SessionStore,
};
use crate::swarm::slots::{
    default_reasoning_budget_tokens, resolve_reasoning_effort, AgentRole, SeatSpec,
    SlotCapacitySnapshot, SlotLeasePool,
};
use crate::tools::cache::{FileReadCache, ReadTracker};
use crate::tools::ToolRegistry;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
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

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnAgentSpec {
    pub name: Option<String>,
    pub role: Option<String>,
    pub task: String,
    #[serde(default)]
    pub files: Vec<String>,
    pub reasoning_effort: Option<String>,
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
    pub prompt_tokens: u64,
    pub cached_tokens: u64,
    pub completion_tokens: u64,
    pub elapsed_ms: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnedHandleInfo {
    pub agent_id: String,
    pub name: String,
    pub role: String,
    pub status: String,
}

struct AgentHandle {
    agent_id: String,
    name: String,
    role: AgentRole,
    cancel: CancellationToken,
    done_rx: watch::Receiver<Option<SubagentReport>>,
    live_status: Arc<Mutex<String>>,
}

pub struct SwarmCoordinator {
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
    elevated_executor: Option<Arc<dyn crate::tools::elevated::ElevatedToolExecutor>>,
    root_reasoning_effort: Option<String>,
    checkpoints: Option<Arc<CheckpointManager>>,
    shared_file_locks: FileLockMap,
    event_sink: EventSink,
    root_cancel: CancellationToken,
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
            pool,
            client_factory,
            base_registry,
            base_policy,
            approval_gate,
            audit_log,
            read_cache,
            session_store,
            bundled_bin_dir,
            brave_api_key,
            elevated_executor: None,
            root_reasoning_effort,
            checkpoints,
            shared_file_locks,
            event_sink,
            root_cancel,
            next_seq: AtomicU64::new(1),
            agents: Mutex::new(HashMap::new()),
        }
    }

    pub fn with_elevated_executor(
        mut self,
        elevated_executor: Option<Arc<dyn crate::tools::elevated::ElevatedToolExecutor>>,
    ) -> Self {
        self.elevated_executor = elevated_executor;
        self
    }

    pub fn capacity(&self) -> SlotCapacitySnapshot {
        self.pool.capacity_snapshot()
    }

    pub fn spawn_batch(
        self: &Arc<Self>,
        turn_id: String,
        specs: Vec<SpawnAgentSpec>,
    ) -> Vec<SpawnedHandleInfo> {
        let mut spawned = Vec::with_capacity(specs.len());
        for spec in specs {
            let seq = self.next_seq.fetch_add(1, Ordering::SeqCst);
            let role = AgentRole::parse_subagent(spec.role.as_deref().unwrap_or("worker"));
            let name = spec
                .name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("{}-{seq}", role.as_str()));
            let agent_id = format!("sub-{seq}-{}", sanitize_id(&name));
            let child_cancel = self.root_cancel.child_token();
            let (done_tx, done_rx) = watch::channel(None);
            let live_status = Arc::new(Mutex::new("queued".to_string()));

            self.agents.lock().insert(
                agent_id.clone(),
                AgentHandle {
                    agent_id: agent_id.clone(),
                    name: name.clone(),
                    role,
                    cancel: child_cancel.clone(),
                    done_rx,
                    live_status: live_status.clone(),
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
                        child_cancel,
                        done_tx,
                        live_status,
                    )
                    .await;
            });
        }
        spawned
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_subagent_task(
        self: Arc<Self>,
        turn_id: String,
        agent_id: String,
        name: String,
        role: AgentRole,
        spec: SpawnAgentSpec,
        cancel: CancellationToken,
        done_tx: watch::Sender<Option<SubagentReport>>,
        live_status: Arc<Mutex<String>>,
    ) {
        let t0 = Instant::now();
        let task_preview: String = spec
            .task
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .chars()
            .take(120)
            .collect();

        // Acquire sticky physical (engine, id_slot) lease — waits in wave admission queue if busy.
        let lease = match self
            .pool
            .acquire(role, cancel.clone(), |queue_pos| {
                *live_status.lock() = format!("queued(#{queue_pos})");
                (self.event_sink)(EventEnvelope::now(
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
            })
            .await
        {
            Ok(l) => l,
            Err(err) => {
                *live_status.lock() = "cancelled".to_string();
                let report = SubagentReport {
                    agent_id: agent_id.clone(),
                    name: name.clone(),
                    role: role.as_str().to_string(),
                    seat_id: String::new(),
                    seat_alias: String::new(),
                    slot_id: None,
                    status: "cancelled".to_string(),
                    summary: String::new(),
                    files_read: Vec::new(),
                    files_modified: Vec::new(),
                    commands_run: Vec::new(),
                    prompt_tokens: 0,
                    cached_tokens: 0,
                    completion_tokens: 0,
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    error: Some(err),
                };
                self.emit_completed(&turn_id, &report);
                let _ = done_tx.send(Some(report));
                return;
            }
        };

        let seat = lease.seat.clone();
        let slot_id = lease.slot_id;
        *live_status.lock() = "running".to_string();

        (self.event_sink)(EventEnvelope::now(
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
        (self.event_sink)(EventEnvelope::now(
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
                let report = SubagentReport {
                    agent_id: agent_id.clone(),
                    name: name.clone(),
                    role: role.as_str().to_string(),
                    seat_id: seat.seat_id.clone(),
                    seat_alias: seat.alias.clone(),
                    slot_id: Some(slot_id),
                    status: "failed".to_string(),
                    summary: String::new(),
                    files_read: Vec::new(),
                    files_modified: Vec::new(),
                    commands_run: Vec::new(),
                    prompt_tokens: 0,
                    cached_tokens: 0,
                    completion_tokens: 0,
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    error: Some(e.message),
                };
                self.emit_completed(&turn_id, &report);
                let _ = done_tx.send(Some(report));
                return;
            }
        };

        // Least-privilege policy scoped to this subagent role.
        let sub_policy = Arc::new(SecurityPolicy::new(
            self.base_policy.workspace(),
            self.base_policy.rules_path().map(PathBuf::from),
        ));
        let mode = if role.forces_read_only() {
            PolicyMode::ReadOnly
        } else {
            self.base_policy.mode()
        };
        sub_policy.set_mode(mode);
        sub_policy.set_packs(role.effective_packs(&self.base_policy.packs()));

        // Tap subagent events to collect structured report facts while forwarding live to host.
        let files_read = Arc::new(Mutex::new(Vec::<String>::new()));
        let files_modified = Arc::new(Mutex::new(Vec::<String>::new()));
        let commands_run = Arc::new(Mutex::new(Vec::<String>::new()));
        let fr = files_read.clone();
        let fm = files_modified.clone();
        let cr = commands_run.clone();
        let parent_sink = self.event_sink.clone();
        let parent_sess = self.parent_session_id.clone();

        let tapped_sink: EventSink = Arc::new(move |mut env: EventEnvelope| {
            // Re-anchor session_id to parent so UI routes subagent stream into the active session.
            env.session_id = parent_sess.clone();
            match &env.event {
                AgentEvent::ToolExecutionFinished {
                    tool_name,
                    ok,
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
            registry: self.base_registry.clone(),
            policy: sub_policy,
            approval_gate: self.approval_gate.clone(),
            audit_log: self.audit_log.clone(),
            read_cache: self.read_cache.clone(),
            read_tracker: Arc::new(ReadTracker::new()),
            session_store: self.session_store.clone(),
            bundled_bin_dir: self.bundled_bin_dir.clone(),
            brave_api_key: self.brave_api_key.clone(),
            elevated_executor: self.elevated_executor.clone(),
            checkpoints: self.checkpoints.clone(),
            steer_queue: None,
            shared_file_locks: Some(self.shared_file_locks.clone()),
            event_sink: tapped_sink,
        };

        let base_sys = build_system_prompt(&PromptContext {
            workspace_root: &self.workspace_root,
            seat_alias: &seat.alias,
            slot_ctx: seat.slot_ctx,
            read_only: role.forces_read_only() || self.base_policy.mode() == PolicyMode::ReadOnly,
            swarm_capacity: None,
        });
        let role_sys = format!(
            "{base_sys}\n\nSubagent role: `{}` (name: `{name}`, physical slot S{slot_id}).\n\
             Complete ONLY the assigned scoped task thoroughly and return a concise, factual summary of findings, files modified, and test/command results.",
            role.as_str()
        );

        let sub_session_id = format!("{}__{}", self.parent_session_id, agent_id);
        let mut session = if let Some(ref store) = self.session_store {
            store
                .create(
                    sub_session_id.clone(),
                    format!("[{}] {}", role.as_str(), name),
                    self.workspace_root.display().to_string(),
                    seat.seat_id.clone(),
                    role_sys.clone(),
                    seat.slot_ctx,
                )
                .unwrap_or_else(|_| {
                    ephemeral_session(
                        sub_session_id.clone(),
                        name.clone(),
                        self.workspace_root.display().to_string(),
                        seat.seat_id.clone(),
                        role_sys.clone(),
                        seat.slot_ctx,
                    )
                })
        } else {
            ephemeral_session(
                sub_session_id.clone(),
                name.clone(),
                self.workspace_root.display().to_string(),
                seat.seat_id.clone(),
                role_sys.clone(),
                seat.slot_ctx,
            )
        };

        let mut prompt = spec.task.clone();
        if !spec.files.is_empty() {
            prompt.push_str("\n\nFocus files:\n");
            for f in &spec.files {
                prompt.push_str(&format!("- {f}\n"));
            }
        }

        let effective_effort = resolve_reasoning_effort(
            spec.reasoning_effort.as_deref(),
            role,
            self.root_reasoning_effort.as_deref(),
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
                &mut session,
                &agent_id,
                turn_id.clone(),
                prompt,
                cfg,
                cancel,
            )
            .await;

        // Release physical slot lease as soon as turn completes!
        drop(lease);

        let elapsed_ms = t0.elapsed().as_millis() as u64;
        let report = match res {
            Ok(outcome) => {
                let status = if outcome.cancelled {
                    "cancelled"
                } else {
                    "completed"
                };
                *live_status.lock() = status.to_string();
                let m = outcome.last_metrics;
                SubagentReport {
                    agent_id: agent_id.clone(),
                    name: name.clone(),
                    role: role.as_str().to_string(),
                    seat_id: seat.seat_id.clone(),
                    seat_alias: seat.alias.clone(),
                    slot_id: Some(slot_id),
                    status: status.to_string(),
                    summary: outcome.final_text,
                    files_read: files_read.lock().clone(),
                    files_modified: files_modified.lock().clone(),
                    commands_run: commands_run.lock().clone(),
                    prompt_tokens: m.as_ref().map(|x| x.prompt_tokens).unwrap_or(0),
                    cached_tokens: m.as_ref().map(|x| x.cached_tokens).unwrap_or(0),
                    completion_tokens: m.as_ref().map(|x| x.completion_tokens).unwrap_or(0),
                    elapsed_ms,
                    error: None,
                }
            }
            Err(err) => {
                *live_status.lock() = "failed".to_string();
                SubagentReport {
                    agent_id: agent_id.clone(),
                    name: name.clone(),
                    role: role.as_str().to_string(),
                    seat_id: seat.seat_id.clone(),
                    seat_alias: seat.alias.clone(),
                    slot_id: Some(slot_id),
                    status: "failed".to_string(),
                    summary: String::new(),
                    files_read: files_read.lock().clone(),
                    files_modified: files_modified.lock().clone(),
                    commands_run: commands_run.lock().clone(),
                    prompt_tokens: 0,
                    cached_tokens: 0,
                    completion_tokens: 0,
                    elapsed_ms,
                    error: Some(err),
                }
            }
        };

        self.emit_completed(&turn_id, &report);
        let _ = done_tx.send(Some(report));
    }

    fn emit_completed(&self, turn_id: &str, report: &SubagentReport) {
        (self.event_sink)(EventEnvelope::now(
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
                map.values()
                    .map(|h| (h.agent_id.clone(), h.done_rx.clone()))
                    .collect()
            } else {
                let mut out = Vec::new();
                for id in agent_ids {
                    if let Some(h) = map.get(&id) {
                        out.push((h.agent_id.clone(), h.done_rx.clone()));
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
                            prompt_tokens: 0,
                            cached_tokens: 0,
                            completion_tokens: 0,
                            elapsed_ms: 0,
                            error: Some("Channel closed".into()),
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
                    Ok(reports) => Ok(reports),
                    Err(_) => Err(format!("wait_agents timed out after {}ms", timeout.as_millis())),
                }
            }
        }
    }

    pub fn status_of(&self, agent_id: Option<&str>) -> serde_json::Value {
        let map = self.agents.lock();
        let mut handles: Vec<&AgentHandle> = map
            .values()
            .filter(|h| agent_id.is_none_or(|id| id == h.agent_id))
            .collect();
        // Sort deterministically by numeric spawn sequence (`sub-<seq>-...`) so status
        // matches spawn order instead of HashMap iteration order.
        handles.sort_by_key(|h| {
            let seq = h
                .agent_id
                .strip_prefix("sub-")
                .and_then(|s| s.split('-').next())
                .and_then(|n| n.parse::<u64>().ok())
                .unwrap_or(u64::MAX);
            (seq, h.agent_id.clone())
        });
        let list: Vec<serde_json::Value> = handles
            .into_iter()
            .map(|h| {
                serde_json::json!({
                    "agentId": h.agent_id,
                    "name": h.name,
                    "role": h.role.as_str(),
                    "status": h.live_status.lock().clone(),
                    "completed": h.done_rx.borrow().is_some(),
                })
            })
            .collect();
        serde_json::json!({
            "capacity": self.pool.capacity_snapshot(),
            "agents": list,
        })
    }

    pub fn cancel_agent(&self, agent_id: &str) -> Result<String, String> {
        let map = self.agents.lock();
        let Some(handle) = map.get(agent_id) else {
            return Err(format!("Unknown subagent id: '{agent_id}'"));
        };
        handle.cancel.cancel();
        Ok(format!("Cancelled subagent '{agent_id}'"))
    }

    pub fn cancel_all(&self) -> usize {
        let map = self.agents.lock();
        let mut count = 0usize;
        for h in map.values() {
            if h.done_rx.borrow().is_none() && !h.cancel.is_cancelled() {
                h.cancel.cancel();
                count += 1;
            }
        }
        count
    }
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
