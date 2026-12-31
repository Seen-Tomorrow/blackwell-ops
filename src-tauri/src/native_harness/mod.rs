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
use bw_agent::events::{AgentEvent, EventEnvelope, TurnMetricsPayload};
use bw_agent::llm::llama::LlamaServerClient;
use bw_agent::llm::{BoxFuture, ChatMessage, MediaAttachment, MediaKind, ModelCaps, ModelProviderKind};
use bw_agent::policy::audit::{verify_audit_chain, AuditLog};
use bw_agent::policy::{
    ApprovalGate, ApprovalOutcome, ApprovalRequest, PolicyMode, SecurityPolicy, ToolPackPolicy,
    WorkspacePolicy,
};
use bw_agent::runtime::context::compact_session_now;
use bw_agent::runtime::prompt::{build_system_prompt, PromptContext};
use bw_agent::runtime::session::SessionRecord;
use bw_agent::runtime::{
    AgentRuntime, BenchmarkCollector, BenchmarkSummary, CheckpointManager, FileLockMap,
    RevertReport, RunTurnConfig, SessionMeta, SessionStore, SteerQueue, TurnCheckpointSummary,
};
use bw_agent::swarm::coordinator::default_llama_client_factory;
use bw_agent::swarm::{SeatSpec, SlotLeasePool, SwarmCoordinator, SwarmMode};
use bw_agent::tools::cache::{FileReadCache, ReadTracker};
use bw_agent::tools::ToolRegistry;
use parking_lot::Mutex as SyncMutex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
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
pub struct NativeSessionDetail {
    pub meta: SessionMeta,
    pub messages: Vec<ChatMessage>,
    pub last_metrics: Option<TurnMetricsPayload>,
    pub checkpoints: Vec<TurnCheckpointSummary>,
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

struct ActiveTurnHandles {
    cancel: CancellationToken,
    steer_queue: SteerQueue,
    coordinator: Option<Arc<SwarmCoordinator>>,
}

struct ElevatedWorkerHandle {
    pid: u32,
    executor: Arc<bw_agent::tools::elevated::TcpElevatedExecutor>,
}

pub struct NativeHarnessManager {
    policy: Arc<SecurityPolicy>,
    swarm_mode: SyncMutex<SwarmMode>,
    audit_log: Option<Arc<AuditLog>>,
    audit_log_path: PathBuf,
    guard_rules_path: PathBuf,
    sessions_dir: PathBuf,
    session_store: Option<SessionStore>,
    registry: Arc<ToolRegistry>,
    read_cache: Arc<FileReadCache>,
    read_trackers: SyncMutex<HashMap<String, Arc<ReadTracker>>>,
    checkpoints: SyncMutex<HashMap<String, Arc<CheckpointManager>>>,
    active_turns: SyncMutex<HashMap<String, ActiveTurnHandles>>,
    benchmarks: SyncMutex<HashMap<String, Arc<BenchmarkCollector>>>,
    pending_approvals: Arc<SyncMutex<HashMap<String, oneshot::Sender<ApprovalOutcome>>>>,
    elevated_worker: SyncMutex<Option<ElevatedWorkerHandle>>,
}

impl NativeHarnessManager {
    pub fn new() -> Self {
        let base_dir = crate::config::app_root_dir()
            .join("config")
            .join("native-harness");
        let guard_rules_path = base_dir.join("native-harness-guard.json");
        let audit_log_path = base_dir.join("audit.jsonl");
        let sessions_dir = base_dir.join("sessions");

        let ws = WorkspacePolicy {
            allowed_roots: Vec::new(),
            allow_external_reads: false,
            protected_paths: vec![audit_log_path.clone(), guard_rules_path.clone()],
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

        Self {
            policy,
            swarm_mode: SyncMutex::new(SwarmMode::Tiered),
            audit_log,
            audit_log_path,
            guard_rules_path,
            sessions_dir,
            session_store,
            registry: Arc::new(ToolRegistry::with_standard_tools()),
            read_cache: Arc::new(FileReadCache::new()),
            read_trackers: SyncMutex::new(HashMap::new()),
            checkpoints: SyncMutex::new(HashMap::new()),
            active_turns: SyncMutex::new(HashMap::new()),
            benchmarks: SyncMutex::new(HashMap::new()),
            pending_approvals: Arc::new(SyncMutex::new(HashMap::new())),
            elevated_worker: SyncMutex::new(None),
        }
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
            .or_insert_with(|| Arc::new(CheckpointManager::new(cwd)))
            .clone();
        ckpt.set_workspace_root(cwd);
        ckpt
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

    pub fn shutdown(&self) {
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
        let waiters: Vec<oneshot::Sender<ApprovalOutcome>> = self
            .pending_approvals
            .lock()
            .drain()
            .map(|(_, tx)| tx)
            .collect();
        for tx in waiters {
            let _ = tx.send(ApprovalOutcome {
                approved: false,
                reason: Some("Application shutting down".to_string()),
                apply_to_turn: false,
            });
        }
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

async fn discover_live_seats(ctx: &AppContext) -> Vec<NativeSeatTarget> {
    let entries = {
        let guard = ctx.stack.lock().await;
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
) -> Result<Vec<NativeSeatTarget>, String> {
    Ok(discover_live_seats(&ctx).await)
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

    let sys_prompt = build_system_prompt(&PromptContext {
        workspace_root: &cwd_pb,
        seat_alias,
        slot_ctx,
        read_only: mgr.policy.mode() == PolicyMode::ReadOnly,
        swarm_capacity,
    });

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
    })
}

#[tauri::command]
pub async fn native_harness_session_load(
    mgr: State<'_, NativeHarnessManager>,
    session_id: String,
) -> Result<NativeSessionDetail, String> {
    let store = mgr.store()?;
    let sid = session_id.clone();
    let state = tokio::task::spawn_blocking(move || store.load(&sid))
        .await
        .map_err(|e| format!("session load panicked: {e}"))??;
    let checkpoints = mgr
        .checkpoints
        .lock()
        .get(&session_id)
        .map(|c| c.list_turns())
        .unwrap_or_default();
    Ok(NativeSessionDetail {
        meta: state.meta,
        messages: state.messages,
        last_metrics: state.last_metrics,
        checkpoints,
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
) -> Result<String, String> {
    let trimmed_text = user_text.trim().to_string();
    let att_list = attachments.unwrap_or_default();
    if trimmed_text.is_empty() && att_list.is_empty() {
        return Err("Prompt cannot be empty".to_string());
    }

    let store = mgr.store()?;
    let mut session = store.load(&session_id)?;

    let seats = discover_live_seats(&ctx).await;
    let target_seat_id = seat_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&session.meta.seat_id);
    let seat = seats
        .iter()
        .find(|s| s.seat_id == target_seat_id)
        .or_else(|| seats.first())
        .cloned()
        .ok_or_else(|| "No RUNNING llama-server engine available. Launch an engine first.".to_string())?;

    let has_video = att_list.iter().any(|a| a.kind == MediaKind::Video);
    let has_image = att_list.iter().any(|a| a.kind == MediaKind::Image);
    if has_video && !seat.video {
        if seat.vision {
            return Err("Selected seat has video disabled (modalities.video=false). Install portable FFmpeg in DOWNLOAD -> SOFTWARE and restart the vision engine seat.".to_string());
        }
        return Err("Selected seat has VISION/VIDEO disabled — enable VISION (mmproj) on a seat in OPS.".to_string());
    }
    if has_image && !seat.vision {
        return Err("Selected seat has VISION disabled — enable VISION (mmproj) on a seat in OPS or pick a vision seat.".to_string());
    }

    let ws = WorkspacePolicy::single_root(&session.meta.cwd)
        .with_protected_path(mgr.audit_log_path.clone())
        .with_protected_path(mgr.guard_rules_path.clone());
    mgr.policy.set_workspace(ws);

    let cancel = CancellationToken::new();
    let steer_queue: SteerQueue = Arc::new(tokio::sync::Mutex::new(VecDeque::new()));

    let turn_id = new_id("turn");
    let turn_id_ret = turn_id.clone();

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
    let bundled_bin = NativeHarnessManager::bundled_bin_dir();
    let brave_key = NativeHarnessManager::load_brave_api_key();
    let elevated_executor = mgr.active_elevated_executor();
    let checkpoints = mgr.checkpoints_for(&session_id, &session.meta.cwd);
    let shared_file_locks: FileLockMap = Arc::new(tokio::sync::Mutex::new(HashMap::new()));

    let swarm_mode = *mgr.swarm_mode.lock();
    let seat_specs: Vec<SeatSpec> = seats.iter().map(SeatSpec::from).collect();
    let pool = Arc::new(SlotLeasePool::new(seat_specs, swarm_mode));
    let coordinator = Arc::new(
        SwarmCoordinator::new(
            session_id.clone(),
            PathBuf::from(&session.meta.cwd),
            pool,
            default_llama_client_factory(),
            mgr.registry.clone(),
            mgr.policy.clone(),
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
    if let Some(h) = mgr.active_turns.lock().get_mut(&session_id) {
        h.coordinator = Some(coordinator.clone());
    }

    let root_registry = Arc::new(
        mgr.registry
            .with_swarm_tools(coordinator.clone())
            .with_plan_tool(),
    );

    let runtime = AgentRuntime {
        registry: root_registry,
        policy: mgr.policy.clone(),
        approval_gate,
        audit_log: mgr.audit_log.clone(),
        read_cache: mgr.read_cache.clone(),
        read_tracker: mgr.read_tracker_for(&session_id),
        session_store: Some(store),
        bundled_bin_dir: bundled_bin,
        brave_api_key: brave_key,
        elevated_executor,
        checkpoints: Some(checkpoints),
        steer_queue: Some(steer_queue),
        shared_file_locks: Some(shared_file_locks),
        event_sink,
    };

    let cfg = RunTurnConfig {
        model_name: seat.model_name.clone(),
        seat_id: seat.seat_id.clone(),
        id_slot: Some(0),
        reasoning_effort,
        reasoning_budget_tokens,
        enable_thinking,
        attachments: att_list,
        ..Default::default()
    };

    let app_cleanup = app.clone();
    let sess_id_cleanup = session_id.clone();
    tokio::spawn(async move {
        let res = runtime
            .run_turn(
                &client,
                &mut session,
                "root",
                turn_id,
                trimmed_text,
                cfg,
                cancel,
            )
            .await;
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
        let mut pending = mgr.pending_approvals.lock();
        let keys: Vec<String> = pending.keys().cloned().collect();
        for k in keys {
            if let Some(tx) = pending.remove(&k) {
                let _ = tx.send(ApprovalOutcome {
                    approved: false,
                    reason: Some("Turn cancelled".to_string()),
                    apply_to_turn: false,
                });
            }
        }
        if now_empty {
            emit_active_state(&app, false);
        }
        Ok(true)
    } else {
        Ok(false)
    }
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
        .and_then(|h| h.coordinator.clone());
    let Some(coord) = coordinator else {
        return Ok(0);
    };
    match agent_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => {
            coord.cancel_agent(id)?;
            Ok(1)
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
    ckpt.revert_turn(&turn_id, &mgr.read_cache)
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
    ckpt.revert_file(&turn_id, &path, &mgr.read_cache)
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
