//! Thin Blackwell OPS host adapter for `bw-agent` (BW Native Harness).
//!
//! Zero business logic lives here — this module only:
//! 1. Discovers live `llama-server` seats from `EngineStack` (`/props` + `/slots`)
//! 2. Builds a live `SlotLeasePool` + `SwarmCoordinator` per turn
//! 3. Bridges `bw_agent::events::EventEnvelope` -> Tauri event `native-harness-event`
//! 4. Bridges `bw_agent::policy::ApprovalGate` -> UI approval prompt responses
//! 5. Persists sessions, guard rules, and hash-chained `audit.jsonl` under
//!    `{app_root}/config/native-harness/`

use crate::engine::AppContext;
use bw_agent::events::{AgentEvent, EventEnvelope, TurnMetricsPayload};
use bw_agent::llm::llama::LlamaServerClient;
use bw_agent::llm::{BoxFuture, ChatMessage, ModelCaps, ModelProviderKind};
use bw_agent::policy::audit::{verify_audit_chain, AuditLog};
use bw_agent::policy::{
    ApprovalGate, ApprovalOutcome, ApprovalRequest, PolicyMode, SecurityPolicy, ToolPackPolicy,
    WorkspacePolicy,
};
use bw_agent::runtime::prompt::{build_system_prompt, PromptContext};
use bw_agent::runtime::{
    AgentRuntime, BenchmarkCollector, BenchmarkSummary, RunTurnConfig, SessionMeta, SessionStore,
};
use bw_agent::swarm::coordinator::default_llama_client_factory;
use bw_agent::swarm::{SeatSpec, SlotLeasePool, SwarmCoordinator, SwarmMode};
use bw_agent::tools::cache::{FileReadCache, ReadTracker};
use bw_agent::tools::ToolRegistry;
use parking_lot::Mutex as SyncMutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

pub const NATIVE_HARNESS_EVENT: &str = "native-harness-event";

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
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeHarnessStatus {
    pub policy_mode: String,
    pub swarm_mode: String,
    pub packs: ToolPackPolicy,
    pub brave_key_configured: bool,
    pub guard_rules_path: String,
    pub audit_log_path: String,
    pub sessions_dir: String,
    pub active_turns: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeSessionDetail {
    pub meta: SessionMeta,
    pub messages: Vec<ChatMessage>,
    pub last_metrics: Option<TurnMetricsPayload>,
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
                },
            }
        })
    }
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
    active_cancels: SyncMutex<HashMap<String, CancellationToken>>,
    benchmarks: SyncMutex<HashMap<String, Arc<BenchmarkCollector>>>,
    pending_approvals: Arc<SyncMutex<HashMap<String, oneshot::Sender<ApprovalOutcome>>>>,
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
            active_cancels: SyncMutex::new(HashMap::new()),
            benchmarks: SyncMutex::new(HashMap::new()),
            pending_approvals: Arc::new(SyncMutex::new(HashMap::new())),
        }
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

        if let Some(ref client) = probe_client {
            let (probed_ctx, probed_reasoning) = tokio::join!(
                crate::bench_prompts::probe_min_slot_n_ctx(client, entry.port),
                crate::engine_props::probe_reasoning_effort_levels(client, entry.port)
            );
            if probed_ctx >= 4096 {
                slot_ctx = probed_ctx as u64;
                if parallel > 1 && entry.n_ctx > 0 && slot_ctx >= entry.n_ctx as u64 {
                    slot_ctx = (entry.n_ctx as u64 / parallel as u64).max(4096);
                }
            }
            if let Some(levels) = probed_reasoning {
                reasoning_levels = levels;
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
            vision: entry.vision,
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
        brave_key_configured: NativeHarnessManager::load_brave_api_key().is_some(),
        guard_rules_path: mgr.guard_rules_path.display().to_string(),
        audit_log_path: mgr.audit_log_path.display().to_string(),
        sessions_dir: mgr.sessions_dir.display().to_string(),
        active_turns: mgr.active_cancels.lock().len(),
    })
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
) -> Result<NativeHarnessStatus, String> {
    if let Some(m) = mode {
        mgr.policy.set_mode(PolicyMode::parse(&m));
    }
    if let Some(p) = packs {
        mgr.policy.set_packs(p);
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
    // Hide internal subagent transcripts (`<parent>__sub-...`) from top-level sidebar list.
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
    let _ = app.emit(NATIVE_HARNESS_EVENT, env);

    Ok(NativeSessionDetail {
        meta: session.meta,
        messages: session.messages,
        last_metrics: session.last_metrics,
    })
}

#[tauri::command]
pub async fn native_harness_session_load(
    mgr: State<'_, NativeHarnessManager>,
    session_id: String,
) -> Result<NativeSessionDetail, String> {
    let store = mgr.store()?;
    let state = store.load(&session_id)?;
    Ok(NativeSessionDetail {
        meta: state.meta,
        messages: state.messages,
        last_metrics: state.last_metrics,
    })
}

#[tauri::command]
pub async fn native_harness_session_delete(
    mgr: State<'_, NativeHarnessManager>,
    session_id: String,
) -> Result<(), String> {
    if let Some(tok) = mgr.active_cancels.lock().remove(&session_id) {
        tok.cancel();
    }
    let store = mgr.store()?;
    store.delete(&session_id)
}

#[tauri::command]
pub async fn native_harness_turn_start(
    app: AppHandle,
    ctx: State<'_, AppContext>,
    mgr: State<'_, NativeHarnessManager>,
    session_id: String,
    user_text: String,
    seat_id: Option<String>,
    reasoning_effort: Option<String>,
    enable_thinking: Option<bool>,
) -> Result<String, String> {
    let trimmed_text = user_text.trim().to_string();
    if trimmed_text.is_empty() {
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

    let ws = WorkspacePolicy::single_root(&session.meta.cwd)
        .with_protected_path(mgr.audit_log_path.clone())
        .with_protected_path(mgr.guard_rules_path.clone());
    mgr.policy.set_workspace(ws);

    let cancel = CancellationToken::new();
    {
        let mut active = mgr.active_cancels.lock();
        if active.contains_key(&session_id) {
            return Err("A turn is already running in this session".to_string());
        }
        active.insert(session_id.clone(), cancel.clone());
    }

    let turn_id = new_id("turn");
    let turn_id_ret = turn_id.clone();

    let caps = ModelCaps {
        max_ctx: seat.slot_ctx,
        supports_slot_pinning: true,
        supports_cache_prompt: true,
        reasoning_levels: seat.reasoning_levels.clone(),
        supports_thinking_toggle: true,
        vision: seat.vision,
        kind: ModelProviderKind::LocalLlama,
    };
    let client = LlamaServerClient::from_port(seat.port, caps).map_err(|e| e.message)?;

    let collector = BenchmarkCollector::new(&session_id);
    mgr.benchmarks.lock().insert(session_id.clone(), collector.clone());

    let raw_sink: bw_agent::events::EventSink = {
        let app_emit = app.clone();
        Arc::new(move |env| {
            let _ = app_emit.emit(NATIVE_HARNESS_EVENT, env);
        })
    };
    let event_sink = collector.wrap_sink(raw_sink);
    let approval_gate: Arc<dyn ApprovalGate> = Arc::new(TauriApprovalGate {
        pending: mgr.pending_approvals.clone(),
    });
    let bundled_bin = NativeHarnessManager::bundled_bin_dir();
    let brave_key = NativeHarnessManager::load_brave_api_key();

    // Wire native SwarmCoordinator backed by live physical EngineStack seats.
    let swarm_mode = *mgr.swarm_mode.lock();
    let seat_specs: Vec<SeatSpec> = seats.iter().map(SeatSpec::from).collect();
    let pool = Arc::new(SlotLeasePool::new(seat_specs, swarm_mode));
    let coordinator = Arc::new(SwarmCoordinator::new(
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
        event_sink.clone(),
        cancel.clone(),
    ));

    let root_registry = Arc::new(mgr.registry.with_swarm_tools(coordinator.clone()));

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
        event_sink,
    };

    let cfg = RunTurnConfig {
        model_name: seat.model_name.clone(),
        seat_id: seat.seat_id.clone(),
        id_slot: Some(0), // Root always owns physical S0
        reasoning_effort,
        enable_thinking,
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
        if let Err(err) = res {
            log::warn!("[native-harness] turn error in {sess_id_cleanup}: {err}");
        }
        if let Some(mgr_state) = app_cleanup.try_state::<NativeHarnessManager>() {
            mgr_state.active_cancels.lock().remove(&sess_id_cleanup);
        }
    });

    Ok(turn_id_ret)
}

#[tauri::command]
pub async fn native_harness_turn_cancel(
    mgr: State<'_, NativeHarnessManager>,
    session_id: String,
) -> Result<bool, String> {
    let tok = mgr.active_cancels.lock().remove(&session_id);
    if let Some(t) = tok {
        t.cancel();
        let mut pending = mgr.pending_approvals.lock();
        let keys: Vec<String> = pending.keys().cloned().collect();
        for k in keys {
            if let Some(tx) = pending.remove(&k) {
                let _ = tx.send(ApprovalOutcome {
                    approved: false,
                    reason: Some("Turn cancelled".to_string()),
                });
            }
        }
        Ok(true)
    } else {
        Ok(false)
    }
}

#[tauri::command]
pub async fn native_harness_respond_approval(
    mgr: State<'_, NativeHarnessManager>,
    request_id: String,
    approved: bool,
    reason: Option<String>,
) -> Result<bool, String> {
    let tx = mgr.pending_approvals.lock().remove(&request_id);
    if let Some(sender) = tx {
        let _ = sender.send(ApprovalOutcome { approved, reason });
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
