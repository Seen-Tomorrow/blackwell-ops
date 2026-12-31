//! Thin Blackwell OPS host adapter for `bw-agent` (BW Native Harness).
//!
//! Zero business logic lives here — this module bridges:
//! 1. Live `llama-server` seats from `EngineStack` (`/props` + `/slots`)
//! 2. `SlotLeasePool` + `SwarmCoordinator` + shared `CheckpointManager` & `FileLockMap`
//! 3. `bw_agent::events::EventEnvelope` -> Tauri event `native-harness-event`
//! 4. `bw_agent::policy::ApprovalGate` -> UI approval prompt responses
//! 5. Persistence under `{app_root}/config/native-harness/`

pub mod media;

use crate::engine::AppContext;
use bw_agent::events::{AgentEvent, EventEnvelope, EventSink, QuestionAnswer, TurnMetricsPayload};
use bw_agent::llm::cloud::{list_remote_models, RemoteApiClient, RemoteModelInfo};
use bw_agent::llm::llama::LlamaServerClient;
use bw_agent::llm::{BoxFuture, ChatMessage, MediaAttachment, MediaKind, ModelCaps, ModelClient, ModelProviderKind};
use bw_agent::policy::audit::{verify_audit_chain, AuditLog};
use bw_agent::policy::{
    ApprovalGate, ApprovalOutcome, ApprovalRequest, AutoDenyGate, PolicyMode, SecurityPolicy,
    ToolPackPolicy, WorkspacePolicy,
};
use bw_agent::runtime::context::compact_session_now;
use bw_agent::runtime::loop_runner::{DEFAULT_MAX_STEPS, MAX_MAX_STEPS, MIN_MAX_STEPS, SeenInstructionDirs};
use bw_agent::runtime::plan_mode::{
    PlanApprovalAction, PlanApprovalGate, PlanApprovalOutcome, PlanApprovalRequest,
};
use bw_agent::runtime::prompt::{build_system_prompt_with_skills, PromptContext};
use bw_agent::runtime::session::{SessionRecord, SessionState};
use bw_agent::runtime::skills::{
    discover_custom_commands, discover_skills, CustomCommandSpec, SkillSummary,
};
use bw_agent::runtime::{
    AgentRuntime, AutomationScheduler, BenchmarkCollector, BenchmarkSummary, CheckpointManager,
    FileLockMap, RevertReport, RunTurnConfig, ScheduleEntry, SessionMeta, SessionStore,
    SteerQueue, TurnCheckpointSummary,
};
use bw_agent::swarm::coordinator::default_llama_client_factory;
use bw_agent::swarm::{SeatSpec, SlotLeasePool, SwarmCoordinator, SwarmMode, SwarmTurnRefresh};
use bw_agent::tools::cache::{FileReadCache, ReadTracker};
use bw_agent::tools::interaction::{InteractionGate, QuestionRequest, QuestionResponse};
use bw_agent::tools::mcp_client::{McpManager, McpReloadReport, McpServerConfig};
use bw_agent::tools::tasks::{TaskManager, TaskSnapshot};
use bw_agent::tools::ToolRegistry;
use parking_lot::Mutex as SyncMutex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

pub const NATIVE_HARNESS_EVENT: &str = "native-harness-event";
pub const NATIVE_HARNESS_ACTIVE_EVENT: &str = "native-harness-active";

fn emit_active_state(app: &AppHandle, active: bool) {
    crate::ipc_emit::emit_guarded(
        app,
        NATIVE_HARNESS_ACTIVE_EVENT,
        serde_json::json!({ "active": active }),
    );
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeSeatTarget {
    pub seat_id: String,
    pub alias: String,
    pub port: u16,
    pub model_name: String,
    pub role: String,
    pub slot_idx: usize,
    pub vision: bool,
    pub video: bool,
    pub audio: bool,
    pub parallel: usize,
    pub slot_ctx: u64,
    pub reasoning_levels: Vec<String>,
}

impl From<&NativeSeatTarget> for SeatSpec {
    fn from(s: &NativeSeatTarget) -> Self {
        Self {
            seat_id: s.seat_id.clone(),
            alias: s.alias.clone(),
            role: s.role.clone(),
            port: s.port,
            model_name: s.model_name.clone(),
            parallel: s.parallel,
            slot_ctx: s.slot_ctx,
            reasoning_levels: s.reasoning_levels.clone(),
            vision: s.vision,
            video: s.video,
            audio: s.audio,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeHarnessStatus {
    pub policy_mode: String,
    pub swarm_mode: String,
    pub packs: ToolPackPolicy,
    pub allow_external_reads: bool,
    pub brave_key_configured: bool,
    pub elevated: bool,
    pub elevated_inherited: bool,
    pub guard_rules_path: String,
    pub audit_log_path: String,
    pub sessions_dir: String,
    pub active_turns: usize,
}

/// CLI entrypoint for the elevated UAC worker (`blackwell-ops.exe --elevated-worker --port <P> [--parent-pid <PID>]`).
pub async fn run_elevated_worker_cli() -> Option<i32> {
    let args: Vec<String> = std::env::args().collect();
    if !args.iter().any(|a| a == "--elevated-worker") {
        return None;
    }
    let port = args
        .windows(2)
        .find(|w| w[0] == "--port")
        .and_then(|w| w[1].parse::<u16>().ok())
        .filter(|&p| p > 0);
    let Some(port) = port else {
        eprintln!("[elevated-worker] missing or invalid --port");
        return Some(2);
    };
    let parent_pid = args
        .windows(2)
        .find(|w| w[0] == "--parent-pid")
        .and_then(|w| w[1].parse::<u32>().ok())
        .filter(|&p| p > 0);
    let token = std::env::var("BLACKWELL_ELEVATED_TOKEN")
        .unwrap_or_default()
        .trim()
        .to_string();
    if token.is_empty() {
        eprintln!("[elevated-worker] missing BLACKWELL_ELEVATED_TOKEN");
        return Some(2);
    }
    let bin_dir = crate::config::app_root_dir().join("bin");
    if bin_dir.is_dir() {
        let mut path_parts = vec![bin_dir];
        if let Some(existing) = std::env::var_os("PATH") {
            path_parts.extend(std::env::split_paths(&existing));
        }
        if let Ok(joined) = std::env::join_paths(path_parts) {
            std::env::set_var("PATH", joined);
        }
    }
    if let Err(e) =
        bw_agent::tools::elevated::serve_elevated_worker(port, token, parent_pid).await
    {
        eprintln!("[elevated-worker] error: {e}");
        return Some(1);
    }
    Some(0)
}

fn generate_elevated_token() -> Result<String, String> {
    use ring::rand::{SecureRandom, SystemRandom};
    let rng = SystemRandom::new();
    let mut bytes = [0u8; 32];
    rng.fill(&mut bytes)
        .map_err(|_| "Failed to generate random session token".to_string())?;
    Ok(hex::encode(bytes))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeSubagentTranscript {
    pub id: String,
    pub title: String,
    pub messages: Vec<ChatMessage>,
    pub last_metrics: Option<TurnMetricsPayload>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeSessionDetail {
    pub meta: SessionMeta,
    pub messages: Vec<ChatMessage>,
    pub last_metrics: Option<TurnMetricsPayload>,
    pub checkpoints: Vec<TurnCheckpointSummary>,
    #[serde(default)]
    pub subagents: Vec<NativeSubagentTranscript>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditVerifyResult {
    pub verified: bool,
    pub record_count: usize,
    pub error: Option<String>,
}

struct TauriApprovalGate {
    pending: Arc<SyncMutex<HashMap<String, oneshot::Sender<ApprovalOutcome>>>>,
}

impl ApprovalGate for TauriApprovalGate {
    fn request_approval<'a>(&'a self, req: ApprovalRequest) -> BoxFuture<'a, ApprovalOutcome> {
        let pending = self.pending.clone();
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            pending.lock().insert(req.request_id.clone(), tx);
            match rx.await {
                Ok(outcome) => outcome,
                Err(_) => ApprovalOutcome {
                    approved: false,
                    reason: Some("Approval request cancelled".to_string()),
                    apply_to_turn: false,
                },
            }
        })
    }
}

struct TauriPlanApprovalGate {
    pending: Arc<SyncMutex<HashMap<String, oneshot::Sender<PlanApprovalOutcome>>>>,
}

impl PlanApprovalGate for TauriPlanApprovalGate {
    fn request_plan_approval<'a>(
        &'a self,
        req: PlanApprovalRequest,
    ) -> BoxFuture<'a, PlanApprovalOutcome> {
        let pending = self.pending.clone();
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            pending.lock().insert(req.request_id.clone(), tx);
            match rx.await {
                Ok(outcome) => outcome,
                Err(_) => PlanApprovalOutcome {
                    action: PlanApprovalAction::Cancel,
                    feedback: Some("Plan approval request cancelled".to_string()),
                },
            }
        })
    }
}

struct TauriInteractionGate {
    session_id: String,
    agent_id: String,
    turn_id: String,
    event_sink: EventSink,
    pending: Arc<SyncMutex<HashMap<String, oneshot::Sender<QuestionResponse>>>>,
}

impl InteractionGate for TauriInteractionGate {
    fn request_questions<'a>(&'a self, req: QuestionRequest) -> BoxFuture<'a, QuestionResponse> {
        let pending = self.pending.clone();
        let session_id = self.session_id.clone();
        let agent_id = self.agent_id.clone();
        let turn_id = self.turn_id.clone();
        let event_sink = self.event_sink.clone();
        Box::pin(async move {
            let request_id = req.request_id.clone();
            let (tx, rx) = oneshot::channel();
            pending.lock().insert(request_id.clone(), tx);
            (event_sink)(EventEnvelope::now(
                &session_id,
                &agent_id,
                AgentEvent::QuestionRequested {
                    request_id: request_id.clone(),
                    turn_id,
                    questions: req.questions,
                },
            ));
            let resp = match rx.await {
                Ok(r) => r,
                Err(_) => QuestionResponse {
                    answers: Vec::new(),
                    cancelled: true,
                },
            };
            (event_sink)(EventEnvelope::now(
                &session_id,
                &agent_id,
                AgentEvent::QuestionResolved {
                    request_id,
                    answers: resp.answers.clone(),
                },
            ));
            resp
        })
    }
}

struct ActiveTurnHandles {
    cancel: CancellationToken,
    steer_queue: SteerQueue,
    coordinator: Option<Arc<SwarmCoordinator>>,
}

struct ElevatedWorkerHandle {
    pid: u32,
    executor: Arc<bw_agent::tools::elevated::TcpElevatedExecutor>,
}

type SharedEngineStack = Arc<tokio::sync::Mutex<crate::engine_stack::EngineStack>>;

pub struct NativeHarnessManager {
    base_dir: PathBuf,
    policy: Arc<SecurityPolicy>,
    swarm_mode: SyncMutex<SwarmMode>,
    audit_log: Option<Arc<AuditLog>>,
    audit_log_path: PathBuf,
    guard_rules_path: PathBuf,
    automations_path: PathBuf,
    sessions_dir: PathBuf,
    checkpoints_dir: PathBuf,
    artifacts_root: PathBuf,
    mcp_config_path: PathBuf,
    cloud_config_path: PathBuf,
    mcp_bootstrapped: AtomicBool,
    cloud_models_cache: SyncMutex<HashMap<String, Vec<RemoteModelInfo>>>,
    cloud_bootstrap_attempted: SyncMutex<HashSet<String>>,
    session_store: Option<SessionStore>,
    registry: SyncMutex<Arc<ToolRegistry>>,
    mcp_manager: Arc<McpManager>,
    engine_stack: Arc<SyncMutex<Option<SharedEngineStack>>>,
    scheduler: Arc<AutomationScheduler>,
    workspace_roots: Arc<SyncMutex<Vec<PathBuf>>>,
    read_cache: Arc<FileReadCache>,
    read_trackers: SyncMutex<HashMap<String, Arc<ReadTracker>>>,
    checkpoints: SyncMutex<HashMap<String, Arc<CheckpointManager>>>,
    tasks: SyncMutex<HashMap<String, Arc<TaskManager>>>,
    seen_instruction_dirs: SyncMutex<HashMap<String, SeenInstructionDirs>>,
    coordinators: SyncMutex<HashMap<String, Arc<SwarmCoordinator>>>,
    active_turns: SyncMutex<HashMap<String, ActiveTurnHandles>>,
    benchmarks: SyncMutex<HashMap<String, Arc<BenchmarkCollector>>>,
    pending_approvals: Arc<SyncMutex<HashMap<String, oneshot::Sender<ApprovalOutcome>>>>,
    pending_plan_approvals: Arc<SyncMutex<HashMap<String, oneshot::Sender<PlanApprovalOutcome>>>>,
    pending_questions: Arc<SyncMutex<HashMap<String, oneshot::Sender<QuestionResponse>>>>,
    elevated_worker: SyncMutex<Option<ElevatedWorkerHandle>>,
}

impl NativeHarnessManager {
    pub fn new() -> Self {
        let base_dir = crate::config::app_root_dir()
            .join("config")
            .join("native-harness");
        let guard_rules_path = base_dir.join("native-harness-guard.json");
        let audit_log_path = base_dir.join("audit.jsonl");
        let automations_path = base_dir.join("automations.json");
        let sessions_dir = base_dir.join("sessions");
        let checkpoints_dir = base_dir.join("checkpoints");
        let artifacts_root = base_dir.join("artifacts");
        let mcp_config_path = base_dir.join("mcp-servers.json");
        let cloud_config_path = base_dir.join("cloud-advisers.json");

        let ws = WorkspacePolicy {
            allowed_roots: Vec::new(),
            allow_external_reads: false,
            protected_paths: vec![
                audit_log_path.clone(),
                guard_rules_path.clone(),
                automations_path.clone(),
                mcp_config_path.clone(),
                cloud_config_path.clone(),
            ],
        };
        let policy = Arc::new(SecurityPolicy::new(ws, Some(guard_rules_path.clone())));
        let audit_log = match AuditLog::open(&audit_log_path) {
            Ok(a) => Some(Arc::new(a)),
            Err(e) => {
                log::warn!("[native-harness] audit log init failed: {e}");
                None
            }
        };
        let session_store = match SessionStore::new(&sessions_dir) {
            Ok(s) => Some(s),
            Err(e) => {
                log::warn!("[native-harness] session store init failed: {e}");
                None
            }
        };

        let engine_stack: Arc<SyncMutex<Option<SharedEngineStack>>> = Arc::new(SyncMutex::new(None));
        let workspace_roots: Arc<SyncMutex<Vec<PathBuf>>> = Arc::new(SyncMutex::new(Vec::new()));
        let read_cache = Arc::new(FileReadCache::new());

        let sched_base_dir = base_dir.clone();
        let sched_guard_path = guard_rules_path.clone();
        let sched_audit_path = audit_log_path.clone();
        let sched_auto_path = automations_path.clone();
        let sched_audit_log = audit_log.clone();
        let sched_stack = engine_stack.clone();
        let sched_ws_roots = workspace_roots.clone();
        let sched_read_cache = read_cache.clone();

        let scheduler = Arc::new(AutomationScheduler::new(
            automations_path.clone(),
            Arc::new(move |entry: ScheduleEntry, cancel: CancellationToken| {
                let base_dir = sched_base_dir.clone();
                let guard_rules_path = sched_guard_path.clone();
                let audit_log_path = sched_audit_path.clone();
                let automations_path = sched_auto_path.clone();
                let audit_log = sched_audit_log.clone();
                let stack_ref = sched_stack.clone();
                let ws_roots_ref = sched_ws_roots.clone();
                let read_cache = sched_read_cache.clone();
                Box::pin(async move {
                    let stack = stack_ref.lock().clone();
                    let ws_roots = ws_roots_ref.lock().clone();
                    execute_scheduled_entry(
                        entry,
                        cancel,
                        stack,
                        base_dir,
                        guard_rules_path,
                        audit_log_path,
                        automations_path,
                        audit_log,
                        ws_roots,
                        read_cache,
                    )
                    .await
                })
            }),
        ));

        let mgr = Self {
            base_dir,
            policy,
            swarm_mode: SyncMutex::new(SwarmMode::Tiered),
            audit_log,
            audit_log_path,
            guard_rules_path,
            automations_path,
            sessions_dir,
            checkpoints_dir,
            artifacts_root,
            mcp_config_path,
            cloud_config_path,
            mcp_bootstrapped: AtomicBool::new(false),
            cloud_models_cache: SyncMutex::new(HashMap::new()),
            cloud_bootstrap_attempted: SyncMutex::new(HashSet::new()),
            session_store,
            registry: SyncMutex::new(Arc::new(ToolRegistry::with_standard_tools())),
            mcp_manager: Arc::new(McpManager::new()),
            engine_stack,
            scheduler,
            workspace_roots,
            read_cache,
            read_trackers: SyncMutex::new(HashMap::new()),
            checkpoints: SyncMutex::new(HashMap::new()),
            tasks: SyncMutex::new(HashMap::new()),
            seen_instruction_dirs: SyncMutex::new(HashMap::new()),
            coordinators: SyncMutex::new(HashMap::new()),
            active_turns: SyncMutex::new(HashMap::new()),
            benchmarks: SyncMutex::new(HashMap::new()),
            pending_approvals: Arc::new(SyncMutex::new(HashMap::new())),
            pending_plan_approvals: Arc::new(SyncMutex::new(HashMap::new())),
            pending_questions: Arc::new(SyncMutex::new(HashMap::new())),
            elevated_worker: SyncMutex::new(None),
        };
        mgr.ensure_scheduler_started();
        mgr
    }

    pub fn attach_engine_stack(&self, stack: SharedEngineStack) {
        *self.engine_stack.lock() = Some(stack);
    }

    pub fn ensure_scheduler_started(&self) {
        if tokio::runtime::Handle::try_current().is_ok() {
            self.scheduler.start();
        }
    }

    async fn ensure_mcp_loaded(&self) {
        if self.mcp_bootstrapped.swap(true, Ordering::SeqCst) {
            return;
        }
        let path = self.mcp_config_path.clone();
        if !path.is_file() {
            return;
        }
        let configs = match tokio::task::spawn_blocking(move || McpManager::load_configs(&path)).await {
            Ok(Ok(c)) => c,
            Ok(Err(e)) => {
                log::warn!("[native-harness] startup MCP config load failed: {e}");
                return;
            }
            Err(e) => {
                log::warn!("[native-harness] startup MCP config load panicked: {e}");
                return;
            }
        };
        if configs.iter().all(|c| !c.enabled) {
            return;
        }
        let mut next_reg = ToolRegistry::with_standard_tools();
        let report = self
            .mcp_manager
            .reload_into(&configs, &mut next_reg, |secret_key| {
                crate::secrets::get_secret(secret_key)
                    .ok()
                    .flatten()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .await;
        if !report.errors.is_empty() {
            log::warn!(
                "[native-harness] startup MCP reload had {} error(s): {}",
                report.errors.len(),
                report.errors.join("; ")
            );
        }
        *self.registry.lock() = Arc::new(next_reg);
    }

    fn load_cloud_config(&self) -> CloudAdviserConfig {
        load_cloud_config_from(&self.cloud_config_path)
    }

    fn save_cloud_config(&self, cfg: &CloudAdviserConfig) -> Result<(), String> {
        save_cloud_config_to(&self.cloud_config_path, cfg)
    }

    fn active_elevated_executor(
        &self,
    ) -> Option<Arc<dyn bw_agent::tools::elevated::ElevatedToolExecutor>> {
        if crate::sidecar_elevate::is_process_elevated() {
            return None;
        }
        let mut guard = self.elevated_worker.lock();
        if let Some(ref h) = *guard {
            if crate::engine_utils::is_process_alive(h.pid) {
                return Some(h.executor.clone());
            }
            *guard = None;
        }
        None
    }

    fn is_elevated(&self) -> bool {
        crate::sidecar_elevate::is_process_elevated() || self.active_elevated_executor().is_some()
    }

    fn store(&self) -> Result<SessionStore, String> {
        if let Some(ref s) = self.session_store {
            return Ok(s.clone());
        }
        SessionStore::new(&self.sessions_dir)
    }

    fn read_tracker_for(&self, session_id: &str) -> Arc<ReadTracker> {
        let mut map = self.read_trackers.lock();
        map.entry(session_id.to_string())
            .or_insert_with(|| Arc::new(ReadTracker::new()))
            .clone()
    }

    fn checkpoints_for(&self, session_id: &str, cwd: &str) -> Arc<CheckpointManager> {
        let mut map = self.checkpoints.lock();
        let ckpt = map
            .entry(session_id.to_string())
            .or_insert_with(|| {
                Arc::new(CheckpointManager::with_disk_backing(
                    cwd,
                    &self.checkpoints_dir,
                    session_id,
                ))
            })
            .clone();
        ckpt.set_workspace_root(cwd);
        ckpt
    }

    fn tasks_for(&self, session_id: &str) -> Arc<TaskManager> {
        let mut map = self.tasks.lock();
        map.entry(session_id.to_string())
            .or_insert_with(|| Arc::new(TaskManager::new()))
            .clone()
    }

    fn seen_dirs_for(&self, session_id: &str) -> SeenInstructionDirs {
        let mut map = self.seen_instruction_dirs.lock();
        map.entry(session_id.to_string())
            .or_insert_with(|| Arc::new(SyncMutex::new(HashSet::new())))
            .clone()
    }

    fn artifacts_dir_for(&self, session_id: &str) -> Result<PathBuf, String> {
        let safe: String = session_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        let dir = self.artifacts_root.join(if safe.is_empty() { "default" } else { &safe });
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("Failed to create artifacts dir {}: {e}", dir.display()))?;
        Ok(dir)
    }

    fn bundled_bin_dir() -> Option<PathBuf> {
        let dir = crate::config::app_root_dir().join("bin");
        if dir.is_dir() {
            Some(dir)
        } else {
            None
        }
    }

    fn load_brave_api_key() -> Option<String> {
        crate::secrets::get_secret("brave_api_key")
            .ok()
            .flatten()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    fn drain_pending_gates(&self, reason: &str) {
        let waiters: Vec<oneshot::Sender<ApprovalOutcome>> = self
            .pending_approvals
            .lock()
            .drain()
            .map(|(_, tx)| tx)
            .collect();
        for tx in waiters {
            let _ = tx.send(ApprovalOutcome {
                approved: false,
                reason: Some(reason.to_string()),
                apply_to_turn: false,
            });
        }
        let plan_waiters: Vec<oneshot::Sender<PlanApprovalOutcome>> = self
            .pending_plan_approvals
            .lock()
            .drain()
            .map(|(_, tx)| tx)
            .collect();
        for tx in plan_waiters {
            let _ = tx.send(PlanApprovalOutcome {
                action: PlanApprovalAction::Cancel,
                feedback: Some(reason.to_string()),
            });
        }
        let question_waiters: Vec<oneshot::Sender<QuestionResponse>> = self
            .pending_questions
            .lock()
            .drain()
            .map(|(_, tx)| tx)
            .collect();
        for tx in question_waiters {
            let _ = tx.send(QuestionResponse {
                answers: Vec::new(),
                cancelled: true,
            });
        }
    }

    pub fn shutdown(&self) {
        self.scheduler.shutdown();
        let handles: Vec<ActiveTurnHandles> = self
            .active_turns
            .lock()
            .drain()
            .map(|(_, h)| h)
            .collect();
        for h in handles {
            h.cancel.cancel();
            if let Some(coord) = h.coordinator {
                coord.cancel_all();
            }
        }
        let coords: Vec<Arc<SwarmCoordinator>> = self
            .coordinators
            .lock()
            .drain()
            .map(|(_, c)| c)
            .collect();
        for coord in coords {
            coord.cancel_all();
        }
        self.drain_pending_gates("Application shutting down");
        let task_mgrs: Vec<Arc<TaskManager>> = self
            .tasks
            .lock()
            .drain()
            .map(|(_, m)| m)
            .collect();
        for m in task_mgrs {
            m.shutdown_all();
        }
        self.mcp_manager.shutdown_all();
        if let Some(h) = self.elevated_worker.lock().take() {
            h.executor.request_shutdown_blocking();
        }
    }
}

fn derive_role(alias: &str) -> String {
    let low = alias.trim().to_ascii_lowercase();
    if low.contains("worker") {
        "worker".to_string()
    } else {
        "brain".to_string()
    }
}

fn build_scheduled_policy(
    entry: &ScheduleEntry,
    base_dir: &Path,
    ws_roots: &[PathBuf],
    audit_log_path: &Path,
    guard_rules_path: &Path,
    automations_path: &Path,
) -> (PathBuf, Arc<SecurityPolicy>) {
    let primary_cwd = ws_roots
        .first()
        .cloned()
        .unwrap_or_else(|| base_dir.to_path_buf());
    let allowed_roots = if ws_roots.is_empty() {
        vec![bw_agent::policy::canonicalize_best_effort(base_dir)]
    } else {
        ws_roots.to_vec()
    };
    let cfg_parent = automations_path.parent().unwrap_or(base_dir);
    let ws = WorkspacePolicy {
        allowed_roots,
        allow_external_reads: false,
        protected_paths: vec![
            bw_agent::policy::canonicalize_best_effort(audit_log_path),
            bw_agent::policy::canonicalize_best_effort(guard_rules_path),
            bw_agent::policy::canonicalize_best_effort(automations_path),
            bw_agent::policy::canonicalize_best_effort(&cfg_parent.join("mcp-servers.json")),
            bw_agent::policy::canonicalize_best_effort(&cfg_parent.join("cloud-advisers.json")),
        ],
    };
    let policy = Arc::new(SecurityPolicy::new(ws, Some(guard_rules_path.to_path_buf())));
    policy.set_mode(entry.policy_mode.to_policy_mode());
    let mut packs = policy.packs();
    packs.browser = false;
    packs.swarm = false;
    policy.set_packs(packs);
    (primary_cwd, policy)
}

#[allow(clippy::too_many_arguments)]
async fn execute_scheduled_entry(
    entry: ScheduleEntry,
    cancel: CancellationToken,
    stack: Option<SharedEngineStack>,
    base_dir: PathBuf,
    guard_rules_path: PathBuf,
    audit_log_path: PathBuf,
    automations_path: PathBuf,
    audit_log: Option<Arc<AuditLog>>,
    ws_roots: Vec<PathBuf>,
    read_cache: Arc<FileReadCache>,
) -> Result<String, String> {
    let Some(stack) = stack else {
        return Err("EngineStack is not attached; cannot run scheduled automation.".to_string());
    };
    let seats = discover_live_seats_from_stack(&stack).await;
    let Some(seat) = seats.into_iter().next() else {
        return Err(
            "No RUNNING llama-server engine available for scheduled automation.".to_string(),
        );
    };

    let (primary_cwd, policy) = build_scheduled_policy(
        &entry,
        &base_dir,
        &ws_roots,
        &audit_log_path,
        &guard_rules_path,
        &automations_path,
    );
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
    let client = LlamaServerClient::from_port(seat.port, caps).map_err(|e| e.message)?;

    let sys_prompt = build_system_prompt_with_skills(
        &PromptContext {
            workspace_root: &primary_cwd,
            seat_alias: &seat.alias,
            slot_ctx: seat.slot_ctx,
            read_only: policy.mode() == PolicyMode::ReadOnly,
            swarm_capacity: None,
        },
        &[],
    );
    let now_ms = chrono::Utc::now().timestamp_millis();
    let session_id = format!("sched-run-{}-{now_ms:x}", entry.id);
    let mut session = SessionState {
        meta: SessionMeta {
            id: session_id,
            title: format!("[Schedule] {}", entry.name),
            cwd: primary_cwd.display().to_string(),
            seat_id: seat.seat_id.clone(),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            message_count: 1,
            last_prompt_tokens: 0,
            last_cached_tokens: 0,
            slot_ctx: seat.slot_ctx,
        },
        messages: vec![ChatMessage::System {
            content: sys_prompt,
        }],
        last_metrics: None,
    };

    let runtime = AgentRuntime {
        registry: Arc::new(ToolRegistry::with_standard_tools()),
        policy,
        approval_gate: Arc::new(AutoDenyGate),
        audit_log,
        read_cache,
        read_tracker: Arc::new(ReadTracker::new()),
        session_store: None,
        bundled_bin_dir: NativeHarnessManager::bundled_bin_dir(),
        brave_api_key: NativeHarnessManager::load_brave_api_key(),
        elevated_executor: None,
        checkpoints: None,
        steer_queue: None,
        shared_file_locks: None,
        event_sink: Arc::new(|_| {}),
    };

    let cfg = RunTurnConfig {
        model_name: seat.model_name.clone(),
        seat_id: seat.seat_id.clone(),
        id_slot: None,
        max_steps: DEFAULT_MAX_STEPS,
        plan_mode: false,
        auto_approve_plan: false,
        plan_approval_gate: None,
        interaction_gate: None,
        tasks: None,
        ..Default::default()
    };

    let outcome = runtime
        .run_turn(
            &client,
            &mut session,
            "scheduler",
            new_id("sched-turn"),
            entry.prompt,
            cfg,
            cancel,
        )
        .await?;

    if outcome.cancelled {
        return Err("Scheduled automation cancelled".to_string());
    }
    let summary = outcome.final_text.trim();
    if summary.is_empty() {
        Ok(format!("Completed in {} step(s)", outcome.steps))
    } else if summary.len() > 2000 {
        let end = bw_agent::tools::digest::floor_char_boundary(summary, 2000);
        Ok(format!("{}...", &summary[..end]))
    } else {
        Ok(summary.to_string())
    }
}

async fn discover_live_seats(ctx: &AppContext) -> Vec<NativeSeatTarget> {
    discover_live_seats_from_stack(&ctx.stack).await
}

async fn discover_live_seats_from_stack(stack: &SharedEngineStack) -> Vec<NativeSeatTarget> {
    let entries = {
        let guard = stack.lock().await;
        guard.get_status()
    };

    let probe_client = reqwest::Client::builder()
        .connect_timeout(Duration::from_millis(500))
        .timeout(Duration::from_millis(1200))
        .build()
        .ok();

    let mut seats = Vec::new();
    for entry in entries
        .into_iter()
        .filter(|e| e.status == "RUNNING" && e.port > 0)
    {
        let parallel = entry.parallel.max(1) as usize;
        let mut slot_ctx = if entry.n_ctx > 0 {
            entry.n_ctx as u64
        } else {
            32_768
        };
        let mut reasoning_levels = Vec::new();
        let mut vision = entry.vision;
        let mut video = false;
        let mut audio = false;

        if let Some(ref client) = probe_client {
            let (probed_ctx, probed_props) = tokio::join!(
                crate::bench_prompts::probe_min_slot_n_ctx(client, entry.port),
                crate::engine_props::probe_props_capabilities(client, entry.port)
            );
            if probed_ctx >= 4096 {
                slot_ctx = probed_ctx as u64;
                if parallel > 1 && entry.n_ctx > 0 && slot_ctx >= entry.n_ctx as u64 {
                    slot_ctx = (entry.n_ctx as u64 / parallel as u64).max(4096);
                }
            }
            if let Some(props) = probed_props {
                reasoning_levels = props.reasoning_levels;
                if let Some(v) = props.vision {
                    vision = v;
                }
                if let Some(v) = props.video {
                    video = v;
                }
                if let Some(a) = props.audio {
                    audio = a;
                }
            }
        }

        let alias = if entry.alias.trim().is_empty() {
            format!("ENGINE-{}", entry.idx)
        } else {
            entry.alias.trim().to_string()
        };
        let model_name = if entry.model_name.trim().is_empty() {
            alias.clone()
        } else {
            entry.model_name.clone()
        };

        seats.push(NativeSeatTarget {
            seat_id: format!("seat:{}", entry.idx),
            role: derive_role(&alias),
            alias,
            port: entry.port,
            model_name,
            slot_idx: entry.idx,
            vision,
            video,
            audio,
            parallel,
            slot_ctx,
            reasoning_levels,
        });
    }
    seats
}

fn new_id(prefix: &str) -> String {
    let ts = chrono::Utc::now().timestamp_millis();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!("{prefix}-{ts:x}-{nanos:08x}")
}

#[tauri::command]
pub async fn native_harness_status(
    mgr: State<'_, NativeHarnessManager>,
) -> Result<NativeHarnessStatus, String> {
    Ok(NativeHarnessStatus {
        policy_mode: mgr.policy.mode().as_str().to_string(),
        swarm_mode: mgr.swarm_mode.lock().as_str().to_string(),
        packs: mgr.policy.packs(),
        allow_external_reads: mgr.policy.allow_external_reads(),
        brave_key_configured: NativeHarnessManager::load_brave_api_key().is_some(),
        elevated: mgr.is_elevated(),
        elevated_inherited: crate::sidecar_elevate::is_process_elevated(),
        guard_rules_path: mgr.guard_rules_path.display().to_string(),
        audit_log_path: mgr.audit_log_path.display().to_string(),
        sessions_dir: mgr.sessions_dir.display().to_string(),
        active_turns: mgr.active_turns.lock().len(),
    })
}

#[tauri::command]
pub async fn native_harness_set_elevated(
    app: AppHandle,
    mgr: State<'_, NativeHarnessManager>,
    elevated: bool,
) -> Result<NativeHarnessStatus, String> {
    if crate::sidecar_elevate::is_process_elevated() {
        if !elevated {
            return Err(
                "Blackwell Ops itself is running as Administrator — restart normally to use Standard privileges."
                    .to_string(),
            );
        }
        return native_harness_status(mgr).await;
    }

    if !elevated {
        let old = mgr.elevated_worker.lock().take();
        if let Some(h) = old {
            h.executor.request_shutdown().await;
            let _ = crate::engine_utils::kill_process_by_pid(h.pid).await;
        }
        return native_harness_status(mgr).await;
    }

    if mgr.active_elevated_executor().is_some() {
        return native_harness_status(mgr).await;
    }

    let listener = std::net::TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("allocate elevated worker port: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("elevated worker local_addr: {e}"))?
        .port();
    drop(listener);

    let token = generate_elevated_token()?;
    let gsudo = crate::sidecar_elevate::stage_gsudo(&app)?;
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;

    let mut cmd = std::process::Command::new(&gsudo);
    cmd.args(["--direct", "-w", "--loglevel", "Error"])
        .arg(&exe)
        .args([
            "--elevated-worker",
            "--port",
            &port.to_string(),
            "--parent-pid",
            &std::process::id().to_string(),
        ])
        .env("BLACKWELL_ELEVATED_TOKEN", &token)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    crate::engine_utils::apply_create_no_window(&mut cmd);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("spawn elevated worker via gsudo: {e}"))?;

    let executor = Arc::new(bw_agent::tools::elevated::TcpElevatedExecutor::new(
        port, token,
    ));

    // Wait up to 30 s so the user has time to click the Windows UAC prompt.
    for _ in 0..300 {
        if let Ok((worker_pid, is_elev)) = executor.ping(Duration::from_millis(200)).await {
            if !is_elev {
                executor.request_shutdown().await;
                return Err(
                    "Admin worker launched without an Administrator token.".to_string(),
                );
            }
            *mgr.elevated_worker.lock() = Some(ElevatedWorkerHandle {
                pid: worker_pid,
                executor,
            });
            return native_harness_status(mgr).await;
        }
        if child.try_wait().ok().flatten().is_some() {
            return Err(
                "Elevation cancelled (UAC declined) or Admin worker failed to start.".to_string(),
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let _ = child.kill();
    Err("Timed out waiting for UAC approval / Admin worker startup.".to_string())
}

#[tauri::command]
pub async fn native_harness_list_seats(
    ctx: State<'_, AppContext>,
    mgr: State<'_, NativeHarnessManager>,
) -> Result<Vec<NativeSeatTarget>, String> {
    let mut seats = discover_live_seats(&ctx).await;
    seats.extend(discover_cloud_adviser_seats(&mgr).await);
    Ok(seats)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CloudAdviserConfig {
    #[serde(default)]
    models: BTreeMap<String, String>,
    #[serde(default)]
    context_windows: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudModelsListResult {
    pub provider: String,
    pub selected_model: Option<String>,
    pub models: Vec<RemoteModelInfo>,
}

fn load_cloud_config_from(path: &Path) -> CloudAdviserConfig {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return CloudAdviserConfig::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn save_cloud_config_to(path: &Path, cfg: &CloudAdviserConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create cloud config dir: {e}"))?;
    }
    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| format!("Failed to serialize cloud adviser config: {e}"))?;
    std::fs::write(path, format!("{json}\n"))
        .map_err(|e| format!("Failed to write cloud adviser config: {e}"))
}

struct CloudProviderSpec {
    provider_id: &'static str,
    seat_id: &'static str,
    secret_key: &'static str,
    alias: &'static str,
    kind: ModelProviderKind,
    base_url: &'static str,
    default_ctx: u64,
    supports_thinking_toggle: bool,
    video: bool,
    audio: bool,
}

const CLOUD_PROVIDER_SPECS: &[CloudProviderSpec] = &[
    CloudProviderSpec {
        provider_id: "openai",
        seat_id: "cloud:openai",
        secret_key: "openai_api_key",
        alias: "OPENAI ADVISER",
        kind: ModelProviderKind::CloudOpenAi,
        base_url: "https://api.openai.com/v1",
        default_ctx: 128_000,
        supports_thinking_toggle: false,
        video: false,
        audio: false,
    },
    CloudProviderSpec {
        provider_id: "anthropic",
        seat_id: "cloud:anthropic",
        secret_key: "anthropic_api_key",
        alias: "ANTHROPIC ADVISER",
        kind: ModelProviderKind::CloudAnthropic,
        base_url: "https://api.anthropic.com/v1",
        default_ctx: 200_000,
        supports_thinking_toggle: true,
        video: false,
        audio: false,
    },
    CloudProviderSpec {
        provider_id: "gemini",
        seat_id: "cloud:gemini",
        secret_key: "gemini_api_key",
        alias: "GEMINI ADVISER",
        kind: ModelProviderKind::CloudGemini,
        base_url: "https://generativelanguage.googleapis.com/v1beta",
        default_ctx: 1_000_000,
        supports_thinking_toggle: true,
        video: true,
        audio: true,
    },
];

fn cloud_provider_spec(seat_id: &str) -> Option<(usize, &'static CloudProviderSpec)> {
    let trimmed = seat_id.trim();
    CLOUD_PROVIDER_SPECS
        .iter()
        .enumerate()
        .find(|(_, spec)| spec.seat_id == trimmed)
}

fn cloud_provider_spec_by_id(provider: &str) -> Option<(usize, &'static CloudProviderSpec)> {
    let trimmed = provider.trim().to_ascii_lowercase();
    CLOUD_PROVIDER_SPECS
        .iter()
        .enumerate()
        .find(|(_, spec)| spec.provider_id == trimmed)
}

fn cloud_seat_target(
    idx: usize,
    spec: &CloudProviderSpec,
    model_name: &str,
    slot_ctx: u64,
) -> NativeSeatTarget {
    NativeSeatTarget {
        seat_id: spec.seat_id.to_string(),
        alias: spec.alias.to_string(),
        port: 0,
        model_name: model_name.to_string(),
        role: "adviser".to_string(),
        slot_idx: 1000 + idx,
        vision: true,
        video: spec.video,
        audio: spec.audio,
        parallel: 1,
        slot_ctx,
        reasoning_levels: Vec::new(),
    }
}

fn build_cloud_client_with_key(
    spec: &CloudProviderSpec,
    api_key: String,
    model_name: &str,
    slot_ctx: u64,
) -> Result<Arc<dyn ModelClient>, String> {
    let model_trimmed = model_name.trim();
    if model_trimmed.is_empty() {
        return Err(format!(
            "No model selected for {}. Fetch or select a model in SETTINGS -> Cloud Advisers.",
            spec.alias
        ));
    }
    let caps = ModelCaps {
        max_ctx: slot_ctx,
        supports_slot_pinning: false,
        supports_cache_prompt: false,
        reasoning_levels: Vec::new(),
        supports_thinking_toggle: spec.supports_thinking_toggle,
        vision: true,
        video: spec.video,
        audio: spec.audio,
        kind: spec.kind,
    };
    let client = RemoteApiClient::new(
        spec.kind,
        spec.base_url.to_string(),
        api_key,
        model_trimmed.to_string(),
        slot_ctx,
    )
    .map_err(|e| format!("Failed to initialize {} client: {}", spec.alias, e.message))?
    .with_caps(caps);
    Ok(Arc::new(client) as Arc<dyn ModelClient>)
}

async fn ensure_cloud_default_model(
    mgr: &NativeHarnessManager,
    spec: &CloudProviderSpec,
    api_key: &str,
    allow_remote_fetch: bool,
) -> Result<(String, u64), String> {
    let cfg = mgr.load_cloud_config();
    if let Some(model) = cfg
        .models
        .get(spec.provider_id)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        let ctx = cfg
            .context_windows
            .get(spec.provider_id)
            .copied()
            .filter(|&v| v > 0)
            .unwrap_or(spec.default_ctx);
        return Ok((model.to_string(), ctx));
    }
    if !allow_remote_fetch {
        return Err(format!(
            "No model selected for {}.",
            spec.alias
        ));
    }
    let models = list_remote_models(spec.kind, spec.base_url, api_key)
        .await
        .map_err(|e| {
            format!(
                "No model selected for {} and remote enumeration failed ({}). Fetch or select a model in SETTINGS -> Cloud Advisers.",
                spec.alias, e.message
            )
        })?;
    let first = models
        .first()
        .cloned()
        .ok_or_else(|| format!("{} returned no models.", spec.alias))?;
    let ctx = first.context_window.filter(|&v| v > 0).unwrap_or(spec.default_ctx);
    mgr.cloud_models_cache
        .lock()
        .insert(spec.provider_id.to_string(), models);
    let mut updated = mgr.load_cloud_config();
    updated
        .models
        .insert(spec.provider_id.to_string(), first.id.clone());
    if let Some(cw) = first.context_window.filter(|&v| v > 0) {
        updated
            .context_windows
            .insert(spec.provider_id.to_string(), cw);
    }
    let _ = mgr.save_cloud_config(&updated);
    Ok((first.id, ctx))
}

async fn resolve_cloud_seat_and_client(
    mgr: &NativeHarnessManager,
    seat_id: &str,
) -> Result<(NativeSeatTarget, Arc<dyn ModelClient>), String> {
    let (idx, spec) = cloud_provider_spec(seat_id)
        .ok_or_else(|| format!("Unknown cloud adviser seat '{seat_id}'."))?;
    let api_key = crate::secrets::get_secret(spec.secret_key)
        .map_err(|e| format!("Failed to read {} API key: {e}", spec.alias))?
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            format!(
                "{} API key is not configured. Add '{}' in Settings before using seat '{}'.",
                spec.alias, spec.secret_key, spec.seat_id
            )
        })?;
    let (model_name, slot_ctx) = ensure_cloud_default_model(mgr, spec, &api_key, true).await?;
    let client = build_cloud_client_with_key(spec, api_key, &model_name, slot_ctx)?;
    Ok((cloud_seat_target(idx, spec, &model_name, slot_ctx), client))
}

async fn discover_cloud_adviser_seats(mgr: &NativeHarnessManager) -> Vec<NativeSeatTarget> {
    let mut out = Vec::new();
    for (idx, spec) in CLOUD_PROVIDER_SPECS.iter().enumerate() {
        let Some(api_key) = crate::secrets::get_secret(spec.secret_key)
            .ok()
            .flatten()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
        else {
            continue;
        };
        let cfg = mgr.load_cloud_config();
        let saved_model = cfg
            .models
            .get(spec.provider_id)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let (model_name, slot_ctx) = if let Some(m) = saved_model {
            let ctx = cfg
                .context_windows
                .get(spec.provider_id)
                .copied()
                .filter(|&v| v > 0)
                .unwrap_or(spec.default_ctx);
            (m, ctx)
        } else {
            let should_try = mgr
                .cloud_bootstrap_attempted
                .lock()
                .insert(spec.provider_id.to_string());
            match ensure_cloud_default_model(mgr, spec, &api_key, should_try).await {
                Ok((m, ctx)) => (m, ctx),
                Err(_) => (String::new(), spec.default_ctx),
            }
        };
        out.push(cloud_seat_target(idx, spec, &model_name, slot_ctx));
    }
    out
}

#[tauri::command]
pub async fn native_harness_cloud_models_list(
    mgr: State<'_, NativeHarnessManager>,
    provider: String,
    force_refresh: Option<bool>,
) -> Result<CloudModelsListResult, String> {
    let (_idx, spec) = cloud_provider_spec_by_id(&provider)
        .ok_or_else(|| format!("Unknown cloud provider '{provider}'."))?;
    let api_key = crate::secrets::get_secret(spec.secret_key)
        .map_err(|e| format!("Failed to read {} API key: {e}", spec.alias))?
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| format!("{} API key is not configured.", spec.alias))?;

    let force = force_refresh.unwrap_or(false);
    let cached = if !force {
        mgr.cloud_models_cache
            .lock()
            .get(spec.provider_id)
            .cloned()
    } else {
        None
    };
    let models = if let Some(c) = cached {
        c
    } else {
        let fetched = list_remote_models(spec.kind, spec.base_url, &api_key)
            .await
            .map_err(|e| e.message)?;
        mgr.cloud_models_cache
            .lock()
            .insert(spec.provider_id.to_string(), fetched.clone());
        fetched
    };

    let mut cfg = mgr.load_cloud_config();
    let existing = cfg
        .models
        .get(spec.provider_id)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let selected_model = if let Some(m) = existing {
        Some(m)
    } else if let Some(first) = models.first() {
        cfg.models
            .insert(spec.provider_id.to_string(), first.id.clone());
        if let Some(cw) = first.context_window.filter(|&v| v > 0) {
            cfg.context_windows
                .insert(spec.provider_id.to_string(), cw);
        }
        mgr.save_cloud_config(&cfg)?;
        Some(first.id.clone())
    } else {
        None
    };

    Ok(CloudModelsListResult {
        provider: spec.provider_id.to_string(),
        selected_model,
        models,
    })
}

#[tauri::command]
pub async fn native_harness_cloud_model_set(
    mgr: State<'_, NativeHarnessManager>,
    provider: String,
    model: String,
    context_window: Option<u64>,
) -> Result<(), String> {
    let (_idx, spec) = cloud_provider_spec_by_id(&provider)
        .ok_or_else(|| format!("Unknown cloud provider '{provider}'."))?;
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return Err("Model ID cannot be empty.".to_string());
    }
    let mut cfg = mgr.load_cloud_config();
    cfg.models
        .insert(spec.provider_id.to_string(), trimmed.to_string());
    if let Some(cw) = context_window.filter(|&v| v > 0) {
        cfg.context_windows
            .insert(spec.provider_id.to_string(), cw);
    } else {
        cfg.context_windows.remove(spec.provider_id);
    }
    mgr.save_cloud_config(&cfg)
}

#[tauri::command]
pub async fn native_harness_set_policy(
    mgr: State<'_, NativeHarnessManager>,
    mode: Option<String>,
    packs: Option<ToolPackPolicy>,
    allow_external_reads: Option<bool>,
) -> Result<NativeHarnessStatus, String> {
    if let Some(m) = mode {
        mgr.policy.set_mode(PolicyMode::parse(&m));
    }
    if let Some(p) = packs {
        mgr.policy.set_packs(p);
    }
    if let Some(ext) = allow_external_reads {
        mgr.policy.set_allow_external_reads(ext);
    }
    native_harness_status(mgr).await
}

#[tauri::command]
pub async fn native_harness_set_swarm_mode(
    mgr: State<'_, NativeHarnessManager>,
    mode: String,
) -> Result<NativeHarnessStatus, String> {
    *mgr.swarm_mode.lock() = SwarmMode::parse(&mode);
    native_harness_status(mgr).await
}

#[tauri::command]
pub async fn native_harness_session_list(
    mgr: State<'_, NativeHarnessManager>,
) -> Result<Vec<SessionMeta>, String> {
    let store = mgr.store()?;
    Ok(store
        .list()
        .into_iter()
        .filter(|m| !m.id.contains("__sub-"))
        .collect())
}

#[tauri::command]
pub async fn native_harness_session_create(
    app: AppHandle,
    ctx: State<'_, AppContext>,
    mgr: State<'_, NativeHarnessManager>,
    cwd: String,
    seat_id: String,
) -> Result<NativeSessionDetail, String> {
    let trimmed_cwd = cwd.trim();
    if trimmed_cwd.is_empty() {
        return Err("Workspace path cannot be empty".to_string());
    }
    let cwd_pb = PathBuf::from(trimmed_cwd);
    if !cwd_pb.is_dir() {
        return Err(format!("Workspace directory does not exist: {trimmed_cwd}"));
    }

    let seats = discover_live_seats(&ctx).await;
    let chosen_seat = seats
        .iter()
        .find(|s| s.seat_id == seat_id)
        .or_else(|| seats.first());
    let seat_alias = chosen_seat.map(|s| s.alias.as_str()).unwrap_or("LOCAL");
    let slot_ctx = chosen_seat.map(|s| s.slot_ctx).unwrap_or(32_768);
    let effective_seat_id = chosen_seat
        .map(|s| s.seat_id.clone())
        .unwrap_or_else(|| seat_id.clone());

    let swarm_mode = *mgr.swarm_mode.lock();
    let seat_specs: Vec<SeatSpec> = seats.iter().map(SeatSpec::from).collect();
    let swarm_capacity = if !seat_specs.is_empty() && mgr.policy.packs().swarm {
        Some(SlotLeasePool::new(seat_specs, swarm_mode).capacity_snapshot())
    } else {
        None
    };

    let skills = discover_skills(Some(&mgr.base_dir), Some(&cwd_pb));
    let sys_prompt = build_system_prompt_with_skills(
        &PromptContext {
            workspace_root: &cwd_pb,
            seat_alias,
            slot_ctx,
            read_only: mgr.policy.mode() == PolicyMode::ReadOnly,
            swarm_capacity,
        },
        &skills,
    );

    let id = new_id("nat");
    let store = mgr.store()?;
    let session = store.create(
        id.clone(),
        "New Session".to_string(),
        cwd_pb.display().to_string(),
        effective_seat_id.clone(),
        sys_prompt,
        slot_ctx,
    )?;

    let env = EventEnvelope::now(
        &id,
        "root",
        AgentEvent::SessionCreated {
            cwd: session.meta.cwd.clone(),
            seat_id: effective_seat_id,
            title: session.meta.title.clone(),
        },
    );
    crate::ipc_emit::emit_guarded(&app, NATIVE_HARNESS_EVENT, env);

    Ok(NativeSessionDetail {
        meta: session.meta,
        messages: session.messages,
        last_metrics: session.last_metrics,
        checkpoints: Vec::new(),
        subagents: Vec::new(),
    })
}

fn load_subagent_states(
    store: &SessionStore,
    sessions_dir: &Path,
    parent_session_id: &str,
) -> Vec<SessionState> {
    let prefix = format!("{parent_session_id}__");
    let Ok(rd) = std::fs::read_dir(sessions_dir) else {
        return Vec::new();
    };
    let mut sub_ids: Vec<String> = rd
        .filter_map(|e| e.ok().map(|x| x.path()))
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("jsonl"))
        })
        .filter_map(|p| {
            let stem = p.file_stem()?.to_str()?;
            if stem.starts_with(&prefix) {
                Some(stem.to_string())
            } else {
                None
            }
        })
        .collect();
    sub_ids.sort();
    sub_ids
        .into_iter()
        .filter_map(|id| store.load(&id).ok())
        .collect()
}

fn load_subagent_transcripts(
    store: &SessionStore,
    sessions_dir: &Path,
    parent_session_id: &str,
) -> Vec<NativeSubagentTranscript> {
    load_subagent_states(store, sessions_dir, parent_session_id)
        .into_iter()
        .map(|st| NativeSubagentTranscript {
            id: st.meta.id,
            title: st.meta.title,
            messages: st.messages,
            last_metrics: st.last_metrics,
        })
        .collect()
}

#[tauri::command]
pub async fn native_harness_session_load(
    mgr: State<'_, NativeHarnessManager>,
    session_id: String,
) -> Result<NativeSessionDetail, String> {
    let store = mgr.store()?;
    let sessions_dir = mgr.sessions_dir.clone();
    let sid = session_id.clone();
    let (state, subagents) = tokio::task::spawn_blocking(move || -> Result<_, String> {
        let state = store.load(&sid)?;
        let subs = load_subagent_transcripts(&store, &sessions_dir, &sid);
        Ok((state, subs))
    })
    .await
    .map_err(|e| format!("session load panicked: {e}"))??;
    let checkpoints = mgr
        .checkpoints_for(&session_id, &state.meta.cwd)
        .list_turns();
    Ok(NativeSessionDetail {
        meta: state.meta,
        messages: state.messages,
        last_metrics: state.last_metrics,
        checkpoints,
        subagents,
    })
}

#[tauri::command]
pub async fn native_harness_session_fork(
    app: AppHandle,
    mgr: State<'_, NativeHarnessManager>,
    session_id: String,
) -> Result<NativeSessionDetail, String> {
    let store = mgr.store()?;
    let forked_id = new_id("nat");
    let src_id = session_id.clone();
    let new_id_clone = forked_id.clone();
    let state = tokio::task::spawn_blocking(move || store.fork(&src_id, new_id_clone))
        .await
        .map_err(|e| format!("session fork panicked: {e}"))??;

    let env = EventEnvelope::now(
        &forked_id,
        "root",
        AgentEvent::SessionCreated {
            cwd: state.meta.cwd.clone(),
            seat_id: state.meta.seat_id.clone(),
            title: state.meta.title.clone(),
        },
    );
    crate::ipc_emit::emit_guarded(&app, NATIVE_HARNESS_EVENT, env);

    Ok(NativeSessionDetail {
        meta: state.meta,
        messages: state.messages,
        last_metrics: state.last_metrics,
        checkpoints: Vec::new(),
        subagents: Vec::new(),
    })
}

#[tauri::command]
pub async fn native_harness_session_delete(
    app: AppHandle,
    mgr: State<'_, NativeHarnessManager>,
    session_id: String,
) -> Result<(), String> {
    let now_empty = {
        let mut active = mgr.active_turns.lock();
        if let Some(h) = active.remove(&session_id) {
            h.cancel.cancel();
            if let Some(coord) = h.coordinator {
                coord.cancel_all();
            }
            Some(active.is_empty())
        } else {
            None
        }
    };
    if now_empty == Some(true) {
        emit_active_state(&app, false);
    }
    if let Some(tm) = mgr.tasks.lock().remove(&session_id) {
        tm.shutdown_all();
    }
    let removed_coord = mgr.coordinators.lock().remove(&session_id);
    if let Some(coord) = removed_coord {
        coord.cancel_all();
        let _ = tokio::task::spawn_blocking(move || coord.cleanup_worktrees()).await;
    }
    mgr.seen_instruction_dirs.lock().remove(&session_id);
    mgr.checkpoints.lock().remove(&session_id);
    mgr.benchmarks.lock().remove(&session_id);
    mgr.read_trackers.lock().remove(&session_id);
    let store = mgr.store()?;
    tokio::task::spawn_blocking(move || store.delete(&session_id))
        .await
        .map_err(|e| format!("session delete panicked: {e}"))?
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn native_harness_turn_start(
    app: AppHandle,
    ctx: State<'_, AppContext>,
    mgr: State<'_, NativeHarnessManager>,
    session_id: String,
    user_text: String,
    seat_id: Option<String>,
    reasoning_effort: Option<String>,
    reasoning_budget_tokens: Option<i32>,
    enable_thinking: Option<bool>,
    attachments: Option<Vec<MediaAttachment>>,
    plan_mode: Option<bool>,
    auto_approve_plan: Option<bool>,
    worker_seat_id: Option<String>,
    max_steps: Option<u32>,
) -> Result<String, String> {
    let trimmed_text = user_text.trim().to_string();
    let att_list = attachments.unwrap_or_default();
    if trimmed_text.is_empty() && att_list.is_empty() {
        return Err("Prompt cannot be empty".to_string());
    }

    mgr.ensure_mcp_loaded().await;
    let store = mgr.store()?;
    let mut session = store.load(&session_id)?;

    let seats = discover_live_seats(&ctx).await;
    let target_seat_id = seat_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&session.meta.seat_id);
    let (seat, client, is_cloud_seat): (NativeSeatTarget, Arc<dyn ModelClient>, bool) =
        if target_seat_id.starts_with("cloud:") {
            let (c_seat, c_client) = resolve_cloud_seat_and_client(&mgr, target_seat_id).await?;
            (c_seat, c_client, true)
        } else {
            let local_seat = seats
                .iter()
                .find(|s| s.seat_id == target_seat_id)
                .or_else(|| seats.first())
                .cloned()
                .ok_or_else(|| {
                    "No RUNNING llama-server engine available. Launch an engine first.".to_string()
                })?;
            let caps = ModelCaps {
                max_ctx: local_seat.slot_ctx,
                supports_slot_pinning: true,
                supports_cache_prompt: true,
                reasoning_levels: local_seat.reasoning_levels.clone(),
                supports_thinking_toggle: true,
                vision: local_seat.vision,
                video: local_seat.video,
                audio: local_seat.audio,
                kind: ModelProviderKind::LocalLlama,
            };
            let local_client = LlamaServerClient::from_port(local_seat.port, caps)
                .map(|c| Arc::new(c) as Arc<dyn ModelClient>)
                .map_err(|e| e.message)?;
            (local_seat, local_client, false)
        };

    let has_video = att_list.iter().any(|a| a.kind == MediaKind::Video);
    let has_image = att_list.iter().any(|a| a.kind == MediaKind::Image);
    if has_video && !seat.video {
        if is_cloud_seat {
            return Err("Selected cloud adviser seat does not support video attachments.".to_string());
        }
        if seat.vision {
            return Err("Selected seat has video disabled (modalities.video=false). Install portable FFmpeg in DOWNLOAD -> SOFTWARE and restart the vision engine seat.".to_string());
        }
        return Err("Selected seat has VISION/VIDEO disabled — enable VISION (mmproj) on a seat in OPS.".to_string());
    }
    if has_image && !seat.vision {
        return Err("Selected seat has VISION disabled — enable VISION (mmproj) on a seat in OPS or pick a vision seat.".to_string());
    }

    let artifacts_dir = mgr.artifacts_dir_for(&session_id)?;
    let mut ws = WorkspacePolicy::single_root(&session.meta.cwd)
        .with_protected_path(mgr.audit_log_path.clone())
        .with_protected_path(mgr.guard_rules_path.clone())
        .with_protected_path(mgr.automations_path.clone())
        .with_protected_path(mgr.mcp_config_path.clone())
        .with_protected_path(mgr.cloud_config_path.clone());
    for extra_root in mgr.workspace_roots.lock().iter() {
        let canon = bw_agent::policy::canonicalize_best_effort(extra_root);
        if !ws.allowed_roots.contains(&canon) {
            ws.allowed_roots.push(canon);
        }
    }
    let canon_artifacts = bw_agent::policy::canonicalize_best_effort(&artifacts_dir);
    if !ws.allowed_roots.contains(&canon_artifacts) {
        ws.allowed_roots.push(canon_artifacts);
    }
    let turn_policy = Arc::new(mgr.policy.clone_for_turn(ws));

    let cancel = CancellationToken::new();
    let steer_queue: SteerQueue = Arc::new(tokio::sync::Mutex::new(VecDeque::new()));

    let turn_id = new_id("turn");
    let turn_id_ret = turn_id.clone();

    let effective_plan_mode = plan_mode.unwrap_or(false);
    let (worker_client, resolved_worker_seat_id, resolved_worker_model): (
        Option<Arc<dyn ModelClient>>,
        Option<String>,
        Option<String>,
    ) = if effective_plan_mode {
        let requested_worker = worker_seat_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(wid) = requested_worker.filter(|w| w.starts_with("cloud:")) {
            let (w_seat, w_client) = resolve_cloud_seat_and_client(&mgr, wid).await?;
            (Some(w_client), Some(w_seat.seat_id), Some(w_seat.model_name))
        } else {
            let w_seat = requested_worker
                .and_then(|wid| seats.iter().find(|s| s.seat_id == wid))
                .or_else(|| seats.iter().find(|s| s.role == "worker"))
                .cloned();
            if let Some(ws) = w_seat {
                let w_caps = ModelCaps {
                    max_ctx: ws.slot_ctx,
                    supports_slot_pinning: true,
                    supports_cache_prompt: true,
                    reasoning_levels: ws.reasoning_levels.clone(),
                    supports_thinking_toggle: true,
                    vision: ws.vision,
                    video: ws.video,
                    audio: ws.audio,
                    kind: ModelProviderKind::LocalLlama,
                };
                let w_client = LlamaServerClient::from_port(ws.port, w_caps)
                    .map(|c| Arc::new(c) as Arc<dyn ModelClient>)
                    .ok();
                (w_client, Some(ws.seat_id), Some(ws.model_name))
            } else {
                (None, Some(seat.seat_id.clone()), Some(seat.model_name.clone()))
            }
        }
    } else {
        (None, None, None)
    };

    let became_active = {
        let mut active = mgr.active_turns.lock();
        if active.contains_key(&session_id) {
            return Err("A turn is already running in this session".to_string());
        }
        let was_empty = active.is_empty();
        active.insert(
            session_id.clone(),
            ActiveTurnHandles {
                cancel: cancel.clone(),
                steer_queue: steer_queue.clone(),
                coordinator: None,
            },
        );
        was_empty
    };
    if became_active {
        emit_active_state(&app, true);
    }

    let collector = BenchmarkCollector::new(&session_id);
    mgr.benchmarks
        .lock()
        .insert(session_id.clone(), collector.clone());

    // Coalesce high-frequency streaming text/reasoning deltas over a 20 ms window so
    // Blackwell multi-lane token bursts (300-1000 tok/s) never saturate WebView2 IPC.
    let delta_buf: Arc<SyncMutex<Option<EventEnvelope>>> = Arc::new(SyncMutex::new(None));
    let flush_cancel = CancellationToken::new();
    {
        let buf = delta_buf.clone();
        let app_flush = app.clone();
        let stop = flush_cancel.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_millis(20));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = stop.cancelled() => {
                        if let Some(pending) = buf.lock().take() {
                            crate::ipc_emit::emit_guarded(&app_flush, NATIVE_HARNESS_EVENT, pending);
                        }
                        break;
                    }
                    _ = interval.tick() => {
                        if let Some(pending) = buf.lock().take() {
                            crate::ipc_emit::emit_guarded(&app_flush, NATIVE_HARNESS_EVENT, pending);
                        }
                    }
                }
            }
        });
    }

    let raw_sink: bw_agent::events::EventSink = {
        let app_emit = app.clone();
        let buf = delta_buf.clone();
        Arc::new(move |env| {
            let is_delta = matches!(
                env.event,
                AgentEvent::TextDelta { .. } | AgentEvent::ReasoningDelta { .. }
            );
            if !is_delta {
                if let Some(pending) = buf.lock().take() {
                    crate::ipc_emit::emit_guarded(&app_emit, NATIVE_HARNESS_EVENT, pending);
                }
                crate::ipc_emit::emit_guarded(&app_emit, NATIVE_HARNESS_EVENT, env);
                return;
            }
            let mut guard = buf.lock();
            if let Some(ref mut pending) = *guard {
                let same_stream = pending.session_id == env.session_id
                    && pending.agent_id == env.agent_id;
                if same_stream {
                    match (&mut pending.event, &env.event) {
                        (
                            AgentEvent::TextDelta { turn_id: t1, delta: d1 },
                            AgentEvent::TextDelta { turn_id: t2, delta: d2 },
                        ) if t1 == t2 => {
                            d1.push_str(d2);
                            pending.ts_ms = env.ts_ms;
                            return;
                        }
                        (
                            AgentEvent::ReasoningDelta { turn_id: t1, delta: d1 },
                            AgentEvent::ReasoningDelta { turn_id: t2, delta: d2 },
                        ) if t1 == t2 => {
                            d1.push_str(d2);
                            pending.ts_ms = env.ts_ms;
                            return;
                        }
                        _ => {}
                    }
                }
                let prev = std::mem::replace(pending, env);
                drop(guard);
                crate::ipc_emit::emit_guarded(&app_emit, NATIVE_HARNESS_EVENT, prev);
            } else {
                *guard = Some(env);
            }
        })
    };
    let event_sink = collector.wrap_sink(raw_sink);
    let approval_gate: Arc<dyn ApprovalGate> = Arc::new(TauriApprovalGate {
        pending: mgr.pending_approvals.clone(),
    });
    let plan_approval_gate: Arc<dyn PlanApprovalGate> = Arc::new(TauriPlanApprovalGate {
        pending: mgr.pending_plan_approvals.clone(),
    });
    let interaction_gate: Arc<dyn InteractionGate> = Arc::new(TauriInteractionGate {
        session_id: session_id.clone(),
        agent_id: "root".to_string(),
        turn_id: turn_id.clone(),
        event_sink: event_sink.clone(),
        pending: mgr.pending_questions.clone(),
    });
    let bundled_bin = NativeHarnessManager::bundled_bin_dir();
    let brave_key = NativeHarnessManager::load_brave_api_key();
    let elevated_executor = mgr.active_elevated_executor();
    let checkpoints = mgr.checkpoints_for(&session_id, &session.meta.cwd);
    let task_manager = mgr.tasks_for(&session_id);
    let seen_instruction_dirs = mgr.seen_dirs_for(&session_id);
    let shared_file_locks: FileLockMap = Arc::new(tokio::sync::Mutex::new(HashMap::new()));
    let base_registry = mgr.registry.lock().clone();

    let swarm_mode = *mgr.swarm_mode.lock();
    let seat_specs: Vec<SeatSpec> = seats.iter().map(SeatSpec::from).collect();
    let pool = Arc::new(SlotLeasePool::new(seat_specs, swarm_mode));
    let existing_coord = mgr.coordinators.lock().get(&session_id).cloned();
    let coordinator = if let Some(existing) = existing_coord {
        existing.refresh_for_turn(SwarmTurnRefresh {
            pool,
            base_registry: base_registry.clone(),
            base_policy: turn_policy.clone(),
            approval_gate: approval_gate.clone(),
            brave_api_key: brave_key.clone(),
            elevated_executor: elevated_executor.clone(),
            root_reasoning_effort: reasoning_effort.clone(),
            event_sink: event_sink.clone(),
            root_cancel: cancel.clone(),
        });
        existing
    } else {
        let store_for_hydrate = store.clone();
        let sessions_dir_for_hydrate = mgr.sessions_dir.clone();
        let sid_for_hydrate = session_id.clone();
        let persisted_subs = tokio::task::spawn_blocking(move || {
            load_subagent_states(
                &store_for_hydrate,
                &sessions_dir_for_hydrate,
                &sid_for_hydrate,
            )
        })
        .await
        .unwrap_or_default();
        let created = Arc::new(
            SwarmCoordinator::new(
                session_id.clone(),
                PathBuf::from(&session.meta.cwd),
                pool,
                default_llama_client_factory(),
                base_registry.clone(),
                turn_policy.clone(),
                approval_gate.clone(),
                mgr.audit_log.clone(),
                mgr.read_cache.clone(),
                Some(store.clone()),
                bundled_bin.clone(),
                brave_key.clone(),
                reasoning_effort.clone(),
                Some(checkpoints.clone()),
                shared_file_locks.clone(),
                event_sink.clone(),
                cancel.clone(),
            )
            .with_elevated_executor(elevated_executor.clone()),
        );
        created.hydrate_from_sessions(persisted_subs);
        mgr.coordinators
            .lock()
            .entry(session_id.clone())
            .or_insert_with(|| created.clone())
            .clone()
    };
    if let Some(h) = mgr.active_turns.lock().get_mut(&session_id) {
        h.coordinator = Some(coordinator.clone());
    }

    mgr.ensure_scheduler_started();
    let root_registry = Arc::new(
        base_registry
            .with_swarm_tools(coordinator.clone())
            .with_plan_tool()
            .with_task_tool()
            .with_interaction_tool()
            .with_schedule_tool(mgr.scheduler.clone()),
    );

    let runtime = AgentRuntime {
        registry: root_registry,
        policy: turn_policy,
        approval_gate,
        audit_log: mgr.audit_log.clone(),
        read_cache: mgr.read_cache.clone(),
        read_tracker: mgr.read_tracker_for(&session_id),
        session_store: Some(store),
        bundled_bin_dir: bundled_bin,
        brave_api_key: brave_key,
        elevated_executor,
        checkpoints: Some(checkpoints.clone()),
        steer_queue: Some(steer_queue),
        shared_file_locks: Some(shared_file_locks),
        event_sink,
    };

    let cfg = RunTurnConfig {
        model_name: seat.model_name.clone(),
        seat_id: seat.seat_id.clone(),
        id_slot: if is_cloud_seat { None } else { Some(0) },
        reasoning_effort,
        reasoning_budget_tokens,
        enable_thinking,
        attachments: att_list,
        max_steps: max_steps
            .unwrap_or(DEFAULT_MAX_STEPS)
            .clamp(MIN_MAX_STEPS, MAX_MAX_STEPS),
        plan_mode: effective_plan_mode,
        auto_approve_plan: auto_approve_plan.unwrap_or(false),
        worker_client,
        worker_seat_id: resolved_worker_seat_id,
        worker_model: resolved_worker_model,
        plan_approval_gate: Some(plan_approval_gate),
        tasks: Some(task_manager),
        artifacts_dir: Some(artifacts_dir),
        interaction_gate: Some(interaction_gate),
        seen_instruction_dirs: Some(seen_instruction_dirs),
        ..Default::default()
    };

    let app_cleanup = app.clone();
    let sess_id_cleanup = session_id.clone();
    tokio::spawn(async move {
        let res = runtime
            .run_turn(
                client.as_ref(),
                &mut session,
                "root",
                turn_id,
                trimmed_text,
                cfg,
                cancel,
            )
            .await;
        if let Err(err) = checkpoints.flush_to_disk() {
            log::warn!("[native-harness] checkpoint flush failed for {sess_id_cleanup}: {err}");
        }
        coordinator.cancel_all();
        flush_cancel.cancel();
        if let Err(err) = res {
            log::warn!("[native-harness] turn error in {sess_id_cleanup}: {err}");
        }
        if let Some(mgr_state) = app_cleanup.try_state::<NativeHarnessManager>() {
            let now_empty = {
                let mut active = mgr_state.active_turns.lock();
                active.remove(&sess_id_cleanup);
                active.is_empty()
            };
            if now_empty {
                emit_active_state(&app_cleanup, false);
            }
        }
    });

    Ok(turn_id_ret)
}

#[tauri::command]
pub async fn native_harness_turn_steer(
    mgr: State<'_, NativeHarnessManager>,
    session_id: String,
    text: String,
) -> Result<bool, String> {
    let trimmed = text.trim().to_string();
    if trimmed.is_empty() {
        return Ok(false);
    }
    let queue = mgr
        .active_turns
        .lock()
        .get(&session_id)
        .map(|h| h.steer_queue.clone());
    if let Some(sq) = queue {
        sq.lock().await.push_back(trimmed);
        Ok(true)
    } else {
        Ok(false)
    }
}

#[tauri::command]
pub async fn native_harness_turn_cancel(
    app: AppHandle,
    mgr: State<'_, NativeHarnessManager>,
    session_id: String,
) -> Result<bool, String> {
    let (handle, now_empty) = {
        let mut active = mgr.active_turns.lock();
        let h = active.remove(&session_id);
        (h, active.is_empty())
    };
    if let Some(h) = handle {
        h.cancel.cancel();
        if let Some(coord) = h.coordinator {
            coord.cancel_all();
        }
        mgr.drain_pending_gates("Turn cancelled");
        if now_empty {
            emit_active_state(&app, false);
        }
        Ok(true)
    } else {
        Ok(false)
    }
}

#[tauri::command]
pub async fn native_harness_respond_plan_approval(
    mgr: State<'_, NativeHarnessManager>,
    request_id: String,
    action: String,
    feedback: Option<String>,
) -> Result<bool, String> {
    let tx = mgr.pending_plan_approvals.lock().remove(&request_id);
    if let Some(sender) = tx {
        let _ = sender.send(PlanApprovalOutcome {
            action: PlanApprovalAction::parse(&action),
            feedback,
        });
        Ok(true)
    } else {
        Ok(false)
    }
}

#[tauri::command]
pub async fn native_harness_respond_question(
    mgr: State<'_, NativeHarnessManager>,
    request_id: String,
    answers: Vec<QuestionAnswer>,
    cancelled: Option<bool>,
) -> Result<bool, String> {
    let tx = mgr.pending_questions.lock().remove(&request_id);
    if let Some(sender) = tx {
        let _ = sender.send(QuestionResponse {
            answers,
            cancelled: cancelled.unwrap_or(false),
        });
        Ok(true)
    } else {
        Ok(false)
    }
}

#[tauri::command]
pub async fn native_harness_tasks_list(
    mgr: State<'_, NativeHarnessManager>,
    session_id: String,
) -> Result<Vec<TaskSnapshot>, String> {
    Ok(mgr
        .tasks
        .lock()
        .get(&session_id)
        .map(|tm| tm.list())
        .unwrap_or_default())
}

#[tauri::command]
pub async fn native_harness_schedules_list(
    mgr: State<'_, NativeHarnessManager>,
) -> Result<Vec<ScheduleEntry>, String> {
    mgr.ensure_scheduler_started();
    Ok(mgr.scheduler.list())
}

#[tauri::command]
pub async fn native_harness_schedule_toggle(
    mgr: State<'_, NativeHarnessManager>,
    id: String,
    enabled: bool,
) -> Result<ScheduleEntry, String> {
    mgr.ensure_scheduler_started();
    mgr.scheduler.toggle(&id, enabled)
}

#[tauri::command]
pub async fn native_harness_schedule_delete(
    mgr: State<'_, NativeHarnessManager>,
    id: String,
) -> Result<bool, String> {
    mgr.scheduler.delete(&id)
}

#[tauri::command]
pub async fn native_harness_task_kill(
    app: AppHandle,
    mgr: State<'_, NativeHarnessManager>,
    session_id: String,
    task_id: String,
) -> Result<TaskSnapshot, String> {
    let tm = mgr
        .tasks
        .lock()
        .get(&session_id)
        .cloned()
        .ok_or_else(|| format!("No background tasks for session '{session_id}'"))?;
    let snap = tokio::task::spawn_blocking(move || tm.kill(&task_id))
        .await
        .map_err(|e| format!("task kill panicked: {e}"))??;
    let env = EventEnvelope::now(
        &session_id,
        "root",
        AgentEvent::BackgroundTaskUpdated {
            task_id: snap.task_id.clone(),
            cmd: snap.cmd.clone(),
            status: snap.status.as_str().to_string(),
            is_daemon: snap.is_daemon,
            exit_code: snap.exit_code,
            elapsed_ms: snap.elapsed_ms,
        },
    );
    crate::ipc_emit::emit_guarded(&app, NATIVE_HARNESS_EVENT, env);
    Ok(snap)
}

#[tauri::command]
pub async fn native_harness_mcp_list(
    mgr: State<'_, NativeHarnessManager>,
) -> Result<Vec<McpServerConfig>, String> {
    let path = mgr.mcp_config_path.clone();
    tokio::task::spawn_blocking(move || McpManager::load_configs(&path))
        .await
        .map_err(|e| format!("mcp list panicked: {e}"))?
}

#[tauri::command]
pub async fn native_harness_mcp_save(
    mgr: State<'_, NativeHarnessManager>,
    configs: Vec<McpServerConfig>,
) -> Result<(), String> {
    let path = mgr.mcp_config_path.clone();
    tokio::task::spawn_blocking(move || McpManager::save_configs(&path, &configs))
        .await
        .map_err(|e| format!("mcp save panicked: {e}"))?
}

#[tauri::command]
pub async fn native_harness_mcp_reload(
    mgr: State<'_, NativeHarnessManager>,
) -> Result<McpReloadReport, String> {
    let path = mgr.mcp_config_path.clone();
    let configs = tokio::task::spawn_blocking(move || McpManager::load_configs(&path))
        .await
        .map_err(|e| format!("mcp load panicked: {e}"))??;
    let mut next_reg = ToolRegistry::with_standard_tools();
    let report = mgr
        .mcp_manager
        .reload_into(&configs, &mut next_reg, |secret_key| {
            crate::secrets::get_secret(secret_key)
                .ok()
                .flatten()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .await;
    *mgr.registry.lock() = Arc::new(next_reg);
    mgr.mcp_bootstrapped.store(true, Ordering::SeqCst);
    Ok(report)
}

#[tauri::command]
pub async fn native_harness_list_skills(
    mgr: State<'_, NativeHarnessManager>,
    cwd: Option<String>,
) -> Result<Vec<SkillSummary>, String> {
    let global_root = mgr.base_dir.clone();
    let ws_root = cwd
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    tokio::task::spawn_blocking(move || discover_skills(Some(&global_root), ws_root.as_deref()))
        .await
        .map_err(|e| format!("list skills panicked: {e}"))
}

#[tauri::command]
pub async fn native_harness_list_commands(
    mgr: State<'_, NativeHarnessManager>,
    cwd: Option<String>,
) -> Result<Vec<CustomCommandSpec>, String> {
    let global_root = mgr.base_dir.clone();
    let ws_root = cwd
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    tokio::task::spawn_blocking(move || {
        discover_custom_commands(Some(&global_root), ws_root.as_deref())
    })
    .await
    .map_err(|e| format!("list commands panicked: {e}"))
}

#[tauri::command]
pub async fn native_harness_workspace_roots_set(
    mgr: State<'_, NativeHarnessManager>,
    roots: Vec<String>,
) -> Result<Vec<String>, String> {
    let mut normalized = Vec::new();
    for raw in roots {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let pb = PathBuf::from(trimmed);
        if !pb.is_dir() {
            return Err(format!("Workspace root directory does not exist: {trimmed}"));
        }
        let canon = bw_agent::policy::canonicalize_best_effort(&pb);
        if !normalized.contains(&canon) {
            normalized.push(canon);
        }
    }
    let out = normalized
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>();
    *mgr.workspace_roots.lock() = normalized;
    Ok(out)
}

#[tauri::command]
pub async fn native_harness_subagent_cancel(
    mgr: State<'_, NativeHarnessManager>,
    session_id: String,
    agent_id: Option<String>,
) -> Result<usize, String> {
    let coordinator = mgr
        .active_turns
        .lock()
        .get(&session_id)
        .and_then(|h| h.coordinator.clone())
        .or_else(|| mgr.coordinators.lock().get(&session_id).cloned());
    let Some(coord) = coordinator else {
        return Ok(0);
    };
    match agent_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => {
            let res = coord.cancel_agent(id)?;
            Ok(usize::from(res.cancelled))
        }
        None => Ok(coord.cancel_all()),
    }
}

#[tauri::command]
pub async fn native_harness_respond_approval(
    mgr: State<'_, NativeHarnessManager>,
    request_id: String,
    approved: bool,
    reason: Option<String>,
    apply_to_turn: Option<bool>,
) -> Result<bool, String> {
    let tx = mgr.pending_approvals.lock().remove(&request_id);
    if let Some(sender) = tx {
        let _ = sender.send(ApprovalOutcome {
            approved,
            reason,
            apply_to_turn: apply_to_turn.unwrap_or(false),
        });
        Ok(true)
    } else {
        Ok(false)
    }
}

#[tauri::command]
pub async fn native_harness_export_metrics(
    mgr: State<'_, NativeHarnessManager>,
    session_id: String,
    verify_audit: Option<bool>,
) -> Result<BenchmarkSummary, String> {
    let collector = mgr
        .benchmarks
        .lock()
        .get(&session_id)
        .cloned()
        .ok_or_else(|| format!("No recorded metrics for session '{session_id}'"))?;
    let audit_check = if verify_audit.unwrap_or(true) {
        Some(verify_audit_chain(&mgr.audit_log_path))
    } else {
        None
    };
    Ok(collector.snapshot(audit_check))
}

#[tauri::command]
pub async fn native_harness_verify_audit(
    mgr: State<'_, NativeHarnessManager>,
) -> Result<AuditVerifyResult, String> {
    match verify_audit_chain(&mgr.audit_log_path) {
        Ok(count) => Ok(AuditVerifyResult {
            verified: true,
            record_count: count,
            error: None,
        }),
        Err(err) => Ok(AuditVerifyResult {
            verified: false,
            record_count: 0,
            error: Some(err),
        }),
    }
}

#[tauri::command]
pub async fn native_harness_checkpoints_list(
    mgr: State<'_, NativeHarnessManager>,
    session_id: String,
) -> Result<Vec<TurnCheckpointSummary>, String> {
    Ok(mgr
        .checkpoints
        .lock()
        .get(&session_id)
        .map(|c| c.list_turns())
        .unwrap_or_default())
}

#[tauri::command]
pub async fn native_harness_checkpoint_revert_turn(
    mgr: State<'_, NativeHarnessManager>,
    session_id: String,
    turn_id: String,
) -> Result<RevertReport, String> {
    let ckpt = mgr
        .checkpoints
        .lock()
        .get(&session_id)
        .cloned()
        .ok_or_else(|| format!("No checkpoints recorded for session '{session_id}'"))?;
    let report = ckpt.revert_turn(&turn_id, &mgr.read_cache)?;
    let _ = ckpt.flush_to_disk();
    Ok(report)
}

#[tauri::command]
pub async fn native_harness_checkpoint_revert_file(
    mgr: State<'_, NativeHarnessManager>,
    session_id: String,
    turn_id: String,
    path: String,
) -> Result<String, String> {
    let ckpt = mgr
        .checkpoints
        .lock()
        .get(&session_id)
        .cloned()
        .ok_or_else(|| format!("No checkpoints recorded for session '{session_id}'"))?;
    let res = ckpt.revert_file(&turn_id, &path, &mgr.read_cache)?;
    let _ = ckpt.flush_to_disk();
    Ok(res)
}

#[tauri::command]
pub async fn native_harness_session_compact(
    app: AppHandle,
    ctx: State<'_, AppContext>,
    mgr: State<'_, NativeHarnessManager>,
    session_id: String,
    seat_id: Option<String>,
) -> Result<bool, String> {
    if mgr.active_turns.lock().contains_key(&session_id) {
        return Err("Cannot compact while a turn is running".to_string());
    }
    let store = mgr.store()?;
    let mut session = store.load(&session_id)?;
    let seats = discover_live_seats(&ctx).await;
    let target = seat_id.as_deref().unwrap_or(&session.meta.seat_id);
    let seat = seats
        .iter()
        .find(|s| s.seat_id == target)
        .or_else(|| seats.first())
        .cloned()
        .ok_or_else(|| "No RUNNING llama-server engine available for compaction".to_string())?;

    let caps = ModelCaps {
        max_ctx: seat.slot_ctx,
        ..Default::default()
    };
    let client = LlamaServerClient::from_port(seat.port, caps).map_err(|e| e.message)?;
    let outcome = compact_session_now(
        &client,
        &seat.model_name,
        Some(0),
        &mut session.messages,
        session.meta.last_prompt_tokens,
        seat.slot_ctx,
        CancellationToken::new(),
    )
    .await;

    let Some(comp) = outcome else {
        return Ok(false);
    };

    let _ = store.append_record(
        &session_id,
        &SessionRecord::CompactionCheckpoint {
            ts_ms: chrono::Utc::now().timestamp_millis(),
            tier: 2,
            before_tokens: comp.before_tokens,
            after_tokens: comp.estimated_after_tokens,
            pruned_entries: comp.pruned_entries,
            messages_snapshot: session.messages,
        },
    );

    let env = EventEnvelope::now(
        &session_id,
        "root",
        AgentEvent::ContextCompacted {
            turn_id: "manual".to_string(),
            tier: 2,
            before_tokens: comp.before_tokens,
            after_tokens: comp.estimated_after_tokens,
            pruned_entries: comp.pruned_entries,
        },
    );
    let _ = app.emit(NATIVE_HARNESS_EVENT, env);
    Ok(true)
}

#[tauri::command]
pub async fn native_harness_list_files(
    cwd: String,
    query: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<String>, String> {
    let root = PathBuf::from(cwd.trim());
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let needle = query
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let max_items = limit.unwrap_or(24).clamp(1, 100);

    tokio::task::spawn_blocking(move || {
        let mut results = Vec::new();
        walk_workspace_files(&root, &root, &needle, max_items, 0, &mut results);
        results
    })
    .await
    .map_err(|e| format!("File walk failed: {e}"))
}

fn walk_workspace_files(
    root: &Path,
    dir: &Path,
    needle: &str,
    limit: usize,
    depth: usize,
    out: &mut Vec<String>,
) {
    if out.len() >= limit || depth > 6 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|x| x.path())).collect();
    entries.sort();
    for p in entries {
        if out.len() >= limit {
            break;
        }
        let name = p
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if matches!(
            name.as_str(),
            ".git" | "node_modules" | "target" | "dist" | ".cargo" | "tmp" | "work" | "foundry"
        ) {
            continue;
        }
        if p.is_dir() {
            walk_workspace_files(root, &p, needle, limit, depth + 1, out);
        } else if p.is_file() {
            let rel = p
                .strip_prefix(root)
                .map(|r| r.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| p.to_string_lossy().replace('\\', "/"));
            if needle.is_empty() || rel.to_ascii_lowercase().contains(needle) {
                out.push(rel);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_provider_specs_cover_all_supported_advisers_with_https_urls() {
        for (seat_id, provider_id, expected_kind, expected_url, expected_video, expected_audio) in [
            (
                "cloud:openai",
                "openai",
                ModelProviderKind::CloudOpenAi,
                "https://api.openai.com/v1",
                false,
                false,
            ),
            (
                "cloud:anthropic",
                "anthropic",
                ModelProviderKind::CloudAnthropic,
                "https://api.anthropic.com/v1",
                false,
                false,
            ),
            (
                "cloud:gemini",
                "gemini",
                ModelProviderKind::CloudGemini,
                "https://generativelanguage.googleapis.com/v1beta",
                true,
                true,
            ),
        ] {
            let (idx, spec) = cloud_provider_spec(seat_id).expect("spec exists");
            assert_eq!(spec.provider_id, provider_id);
            assert_eq!(spec.kind, expected_kind);
            assert_eq!(spec.base_url, expected_url);
            assert_eq!(spec.video, expected_video);
            assert_eq!(spec.audio, expected_audio);
            let target = cloud_seat_target(idx, spec, "dynamic-model-id", spec.default_ctx);
            assert_eq!(target.seat_id, seat_id);
            assert_eq!(target.model_name, "dynamic-model-id");
            assert_eq!(target.role, "adviser");
            assert!(target.vision);
            assert_eq!(target.video, expected_video);
            assert_eq!(target.audio, expected_audio);
        }
        assert!(cloud_provider_spec("cloud:unknown").is_none());
        assert!(cloud_provider_spec_by_id("unknown").is_none());
    }

    #[test]
    fn build_cloud_client_with_key_enforces_key_model_and_cloud_caps() {
        for (_, spec) in CLOUD_PROVIDER_SPECS.iter().enumerate() {
            assert!(build_cloud_client_with_key(spec, "   ".to_string(), "m1", spec.default_ctx).is_err());
            assert!(build_cloud_client_with_key(spec, "test-dummy-key".to_string(), "  ", spec.default_ctx).is_err());
            let client = build_cloud_client_with_key(spec, "test-dummy-key".to_string(), "live-model", spec.default_ctx)
                .expect("client builds");
            let caps = client.capabilities();
            assert_eq!(caps.kind, spec.kind);
            assert_eq!(caps.max_ctx, spec.default_ctx);
            assert!(!caps.supports_slot_pinning);
            assert!(!caps.supports_cache_prompt);
            assert!(caps.vision);
            assert_eq!(caps.video, spec.video);
            assert_eq!(caps.audio, spec.audio);
        }

        let tmp = std::env::temp_dir().join(format!("bw-cloud-cfg-{}", std::process::id()));
        let cfg_path = tmp.join("cloud-advisers.json");
        let mut cfg = CloudAdviserConfig::default();
        cfg.models.insert("openai".into(), "enum-model-1".into());
        cfg.context_windows.insert("openai".into(), 256_000);
        save_cloud_config_to(&cfg_path, &cfg).expect("save cloud config");
        let loaded = load_cloud_config_from(&cfg_path);
        assert_eq!(loaded, cfg);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn scheduled_policy_maps_safe_modes_and_protects_automations_store() {
        let base_dir = std::env::temp_dir().join(format!("bw-sched-wire-{}", std::process::id()));
        let ws_root = base_dir.join("ws");
        let audit_path = base_dir.join("audit.jsonl");
        let guard_path = base_dir.join("native-harness-guard.json");
        let auto_path = base_dir.join("automations.json");

        for (sched_mode, expected_mode) in [
            (bw_agent::runtime::SchedulePolicyMode::ReadOnly, PolicyMode::ReadOnly),
            (bw_agent::runtime::SchedulePolicyMode::Block, PolicyMode::Block),
        ] {
            let entry = ScheduleEntry {
                id: "s1".into(),
                name: "test".into(),
                prompt: "check".into(),
                kind: bw_agent::runtime::ScheduleKind::OneShot,
                duration_seconds: Some(60),
                cron_expression: None,
                enabled: true,
                max_iterations: None,
                iterations_run: 0,
                policy_mode: sched_mode,
                created_at_ms: 0,
                next_run_at_ms: Some(60_000),
                last_run_at_ms: None,
                last_status: None,
                last_error: None,
            };
            let (cwd, policy) = build_scheduled_policy(
                &entry,
                &base_dir,
                &[ws_root.clone()],
                &audit_path,
                &guard_path,
                &auto_path,
            );
            assert_eq!(cwd, ws_root);
            assert_eq!(policy.mode(), expected_mode);
            assert!(!policy.packs().browser);
            assert!(!policy.packs().swarm);
            assert!(policy.workspace().resolve_and_check(&auto_path.display().to_string(), true).is_err());
            assert!(policy
                .workspace()
                .resolve_and_check(&base_dir.join("mcp-servers.json").display().to_string(), true)
                .is_err());
            assert!(policy
                .workspace()
                .resolve_and_check(&base_dir.join("cloud-advisers.json").display().to_string(), true)
                .is_err());
        }
    }

    #[test]
    fn manager_new_outside_tokio_runtime_does_not_panic_and_errors_without_live_engine() {
        let mgr = NativeHarnessManager::new();
        assert!(!mgr.scheduler.is_running());
        assert_eq!(mgr.automations_path, mgr.base_dir.join("automations.json"));
        mgr.shutdown();

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let entry = ScheduleEntry {
            id: "s-no-engine".into(),
            name: "no engine".into(),
            prompt: "ping".into(),
            kind: bw_agent::runtime::ScheduleKind::OneShot,
            duration_seconds: Some(10),
            cron_expression: None,
            enabled: true,
            max_iterations: None,
            iterations_run: 0,
            policy_mode: bw_agent::runtime::SchedulePolicyMode::ReadOnly,
            created_at_ms: 0,
            next_run_at_ms: Some(10_000),
            last_run_at_ms: None,
            last_status: None,
            last_error: None,
        };
        let err_no_stack = rt
            .block_on(execute_scheduled_entry(
                entry.clone(),
                CancellationToken::new(),
                None,
                std::env::temp_dir(),
                std::env::temp_dir().join("guard.json"),
                std::env::temp_dir().join("audit.jsonl"),
                std::env::temp_dir().join("automations.json"),
                None,
                Vec::new(),
                Arc::new(FileReadCache::new()),
            ))
            .expect_err("must error without attached stack");
        assert!(err_no_stack.contains("EngineStack"));

        let empty_stack = Arc::new(tokio::sync::Mutex::new(
            crate::engine_stack::EngineStack::new(1),
        ));
        let err_no_engine = rt
            .block_on(execute_scheduled_entry(
                entry,
                CancellationToken::new(),
                Some(empty_stack),
                std::env::temp_dir(),
                std::env::temp_dir().join("guard.json"),
                std::env::temp_dir().join("audit.jsonl"),
                std::env::temp_dir().join("automations.json"),
                None,
                Vec::new(),
                Arc::new(FileReadCache::new()),
            ))
            .expect_err("must error without running engine");
        assert!(err_no_engine.contains("RUNNING"));
    }
}
