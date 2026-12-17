//! Embedded Codex (`codex-app-server`) harness + in-process Seat Router.

pub mod guard;
pub mod install;
pub mod rpc;
pub mod wire_log;

use crate::engine::AppContext;
use harness_bridge::seat_router::{start_seat_router, SeatRouterHandle, SeatTarget, SwarmMode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use tauri::{AppHandle, State};
use tokio::sync::Mutex;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessStatus {
    pub installed: bool,
    pub installed_version: Option<String>,
    pub pinned_version: String,
    pub running: bool,
    pub router_port: Option<u16>,
    pub pid: Option<u32>,
    pub elevated: bool,
    pub mcp_fs: bool,
    pub mcp_win: bool,
    pub mcp_net: bool,
    pub mcp_web: bool,
    pub dev_mcp_running: bool,
    pub dev_mcp_elevated: bool,
    pub delete_guard: String,
    pub delete_guard_rules_path: String,
    pub swarm_mode: String,
    pub brave_key_configured: bool,
    pub config_stale: bool,
}

struct ElevatedMcpSidecar {
    port: u16,
    pid: u32,
    token: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SeatProbeKey {
    port: u16,
    n_ctx: usize,
    parallel: i64,
    model_path: String,
    model_name: String,
}

#[derive(Debug, Clone, Default)]
struct SeatProbeData {
    slot_ctx: Option<u64>,
    reasoning_levels: Option<Vec<String>>,
}

struct HarnessInner {
    router: Option<SeatRouterHandle>,
    rpc: Option<Arc<rpc::CodexRpcClient>>,
    last_max_threads: Option<usize>,
    last_seat_models: Option<Vec<install::SeatModelMeta>>,
    last_swarm_mode: Option<SwarmMode>,
    seat_probe_cache: std::collections::HashMap<SeatProbeKey, SeatProbeData>,
    swarm_mode: SwarmMode,
    mcp_config: harness_bridge::mcp_fs::McpToolsConfig,
    elevated_mcp: Option<ElevatedMcpSidecar>,
    dev_mcp_pid: Option<u32>,
    dev_mcp_elevated: bool,
    dev_mcp_token: Option<String>,
    last_workspace_root: Option<String>,
    config_stale: bool,
}

fn load_brave_api_key_from_keyring() -> Option<String> {
    crate::secrets::get_secret("brave_api_key")
        .ok()
        .flatten()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// CLI entrypoint for elevated REL MCP sidecar (`blackwell-ops.exe --mcp-serve --port <P>`).
pub async fn run_mcp_serve_cli() -> Option<i32> {
    let args: Vec<String> = std::env::args().collect();
    if !args.iter().any(|a| a == "--mcp-serve") {
        return None;
    }
    let port = args
        .windows(2)
        .find(|w| w[0] == "--port")
        .and_then(|w| w[1].parse::<u16>().ok())
        .filter(|&p| p > 0);
    let Some(port) = port else {
        eprintln!("[mcp-serve] missing or invalid --port");
        return Some(2);
    };
    let token = std::env::var("BLACKWELL_MCP_AUTH_TOKEN")
        .unwrap_or_default()
        .trim()
        .to_string();
    if token.is_empty() {
        eprintln!("[mcp-serve] missing BLACKWELL_MCP_AUTH_TOKEN");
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
    if let Err(e) = harness_bridge::seat_router::serve_mcp_loopback(port, token, None).await {
        eprintln!("[mcp-serve] error: {e}");
        return Some(1);
    }
    Some(0)
}

pub struct HarnessManager {
    inner: Mutex<HarnessInner>,
    /// Serialize rpc spawn/stop transitions (always acquire before `inner`).
    rpc_lifecycle: Mutex<()>,
    delete_guard: Arc<guard::DeleteGuard>,
}

struct SyncSeatsResult {
    seats: Vec<SeatTarget>,
    max_threads: usize,
    seat_models: Vec<install::SeatModelMeta>,
    has_loading: bool,
}

impl HarnessManager {
    pub fn new() -> Self {
        let mut mcp_config = harness_bridge::mcp_fs::McpToolsConfig::default();
        mcp_config.brave_api_key = load_brave_api_key_from_keyring();
        Self {
            inner: Mutex::new(HarnessInner {
                router: None,
                rpc: None,
                last_max_threads: None,
                last_seat_models: None,
                last_swarm_mode: None,
                seat_probe_cache: std::collections::HashMap::new(),
                swarm_mode: SwarmMode::default(),
                mcp_config,
                elevated_mcp: None,
                dev_mcp_pid: None,
                dev_mcp_elevated: false,
                dev_mcp_token: None,
                last_workspace_root: None,
                config_stale: false,
            }),
            rpc_lifecycle: Mutex::new(()),
            delete_guard: Arc::new(guard::DeleteGuard::new(guard::default_rules_path())),
        }
    }

    async fn status_snapshot(&self) -> HarnessStatus {
        let guard = self.inner.lock().await;
        let running = guard
            .rpc
            .as_ref()
            .is_some_and(|r| crate::engine_utils::is_process_alive(r.pid()));
        HarnessStatus {
            installed: install::is_installed(),
            installed_version: install::installed_version(),
            pinned_version: install::PINNED_VERSION.trim().to_string(),
            running,
            router_port: guard.router.as_ref().map(|r| r.port()),
            pid: if running {
                guard.rpc.as_ref().map(|r| r.pid())
            } else {
                None
            },
            elevated: running && guard.rpc.as_ref().is_some_and(|r| r.is_elevated()),
            mcp_fs: guard.mcp_config.fs,
            mcp_win: guard.mcp_config.win,
            mcp_net: guard.mcp_config.net,
            mcp_web: guard.mcp_config.web,
            dev_mcp_running: guard
                .dev_mcp_pid
                .is_some_and(crate::engine_utils::is_process_alive)
                || install::dev_mcp_base_url().is_some(),
            dev_mcp_elevated: guard.dev_mcp_elevated
                && guard
                    .dev_mcp_pid
                    .is_some_and(crate::engine_utils::is_process_alive),
            delete_guard: self.delete_guard.mode().as_str().to_string(),
            delete_guard_rules_path: self.delete_guard.rules_path().display().to_string(),
            swarm_mode: guard.swarm_mode.as_str().to_string(),
            brave_key_configured: guard.mcp_config.brave_api_key.is_some(),
            config_stale: running && guard.config_stale,
        }
    }

    async fn sync_seats_from_stack(
        &self,
        stack: &Arc<Mutex<crate::engine_stack::EngineStack>>,
        probe_timeout: std::time::Duration,
    ) -> SyncSeatsResult {
        let entries = {
            let guard = stack.lock().await;
            guard.get_status()
        };
        let has_loading = entries.iter().any(|e| e.status == "LOADING");
        let (active_swarm_mode, cached_probes) = {
            let guard = self.inner.lock().await;
            (guard.swarm_mode, guard.seat_probe_cache.clone())
        };
        let brain_parallel = entries
            .iter()
            .filter(|e| e.status == "RUNNING" || e.status == "LOADING")
            .find(|e| derive_role(&e.alias) == "brain")
            .map(|e| e.parallel.max(1) as usize);
        let worker_parallel = entries
            .iter()
            .filter(|e| e.status == "RUNNING" || e.status == "LOADING")
            .find(|e| derive_role(&e.alias) == "worker")
            .map(|e| e.parallel.max(1) as usize);
        let any_parallel = entries
            .iter()
            .find(|e| e.status == "RUNNING" || e.status == "LOADING")
            .map(|e| e.parallel.max(1) as usize);
        let planned_max_threads = compute_max_subagent_threads(
            active_swarm_mode,
            brain_parallel,
            worker_parallel,
            any_parallel,
        );

        let mut updated_probes: Vec<(SeatProbeKey, SeatProbeData)> = Vec::new();
        let probe_client = reqwest::Client::builder()
            .connect_timeout(probe_timeout.min(std::time::Duration::from_millis(500)))
            .timeout(probe_timeout)
            .build()
            .ok();

        let mut seat_models: Vec<install::SeatModelMeta> = Vec::new();
        for e in entries
            .iter()
            .filter(|e| e.status == "RUNNING" || e.status == "LOADING")
        {
            let par = e.parallel.max(1) as usize;
            let key = SeatProbeKey {
                port: e.port,
                n_ctx: e.n_ctx,
                parallel: e.parallel,
                model_path: e.model_path.clone(),
                model_name: e.model_name.clone(),
            };
            let mut probe_data = cached_probes.get(&key).cloned().unwrap_or_default();
            let mut probe_changed = false;

            if e.status == "RUNNING" && e.port > 0 {
                if let Some(ref client) = probe_client {
                    let need_ctx = probe_data.slot_ctx.is_none();
                    let need_reasoning = probe_data.reasoning_levels.is_none();
                    if need_ctx || need_reasoning {
                        let (probed_ctx, probed_reasoning) = tokio::join!(
                            async {
                                if need_ctx {
                                    crate::bench_prompts::probe_min_slot_n_ctx(client, e.port).await
                                } else {
                                    0
                                }
                            },
                            async {
                                if need_reasoning {
                                    crate::engine_props::probe_reasoning_effort_levels(
                                        client, e.port,
                                    )
                                    .await
                                } else {
                                    None
                                }
                            }
                        );
                        if need_ctx && probed_ctx >= 4096 {
                            probe_data.slot_ctx = Some(probed_ctx as u64);
                            probe_changed = true;
                        }
                        if let Some(levels) = probed_reasoning {
                            probe_data.reasoning_levels = Some(levels);
                            probe_changed = true;
                        }
                    }
                }
            }

            let (slot_ctx, unified_pool) = effective_slot_ctx(probe_data.slot_ctx, e.n_ctx, par);
            let has_no_cache_idle_slots = crate::session_log::launch_cmd_for_port(e.port)
                .is_some_and(|cmd| cmd.contains("--no-cache-idle-slots"));
            if probe_changed
                && unified_pool
                && !has_no_cache_idle_slots
                && derive_role(&e.alias) == "brain"
            {
                crate::output_console::emit_blackwell_output_console_utils_line(
                    &format!(
                        "[harness] {} shares one unified KV pool across {par} slots: llama-server's idle-slot cache \
                         clears S1 (root) on each specialist turn unless --no-cache-idle-slots is set. Relaunch \
                         with UNIFIED-KV off (or add --no-cache-idle-slots and --kv-unified-per-slot). Codex \
                         windows capped to n_ctx/{par} = {slot_ctx}.",
                        if e.alias.trim().is_empty() { "BRAIN" } else { e.alias.trim() }
                    ),
                    crate::output_console::BlackwellOutputConsoleLineStyle::Warning,
                );
            }
            let reasoning_levels = probe_data.reasoning_levels.clone().unwrap_or_default();
            if probe_changed {
                updated_probes.push((key, probe_data));
            }
            seat_models.push(install::SeatModelMeta {
                seat_id: format!("seat:{}", e.idx),
                alias: if !e.alias.trim().is_empty() {
                    e.alias.clone()
                } else {
                    e.model_name.clone()
                },
                role: derive_role(&e.alias),
                slot_context_window: slot_ctx,
                vision: e.vision,
                reasoning_levels,
            });
        }

        let seats: Vec<SeatTarget> = entries
            .into_iter()
            .filter(|e| e.status == "RUNNING" && e.port > 0)
            .map(|e| {
                let role = derive_role(&e.alias);
                let upstream_model = if !e.alias.trim().is_empty() {
                    e.alias.clone()
                } else {
                    e.model_name.clone()
                };
                let seat_id = format!("seat:{}", e.idx);
                let seat_meta = seat_models.iter().find(|m| m.seat_id == seat_id);
                let slot_ctx = seat_meta.map(|m| m.slot_context_window).unwrap_or(0);
                let reasoning_levels = seat_meta
                    .map(|m| m.reasoning_levels.clone())
                    .unwrap_or_default();
                SeatTarget {
                    seat_id,
                    alias: e.alias,
                    port: e.port,
                    upstream_model,
                    role,
                    slot_idx: e.idx,
                    vision: e.vision,
                    parallel: e.parallel.max(1) as usize,
                    slot_ctx,
                    reasoning_levels,
                }
            })
            .collect();

        let max_threads = planned_max_threads;
        let default_model = seats
            .iter()
            .find(|s| s.role == "brain")
            .or_else(|| seats.first())
            .map(|s| s.seat_id.clone())
            .unwrap_or_else(|| "default".to_string());

        let mut guard = self.inner.lock().await;
        for (k, v) in updated_probes {
            guard.seat_probe_cache.insert(k, v);
        }
        let swarm_mode = guard.swarm_mode;
        if let Some(router) = guard.router.as_ref() {
            router.update_seats(seats.clone());
            router.set_swarm_mode(swarm_mode);
            if guard.last_max_threads != Some(max_threads)
                || guard.last_seat_models.as_ref() != Some(&seat_models)
                || guard.last_swarm_mode != Some(swarm_mode)
            {
                let _ = install::ensure_codex_home(
                    router.port(),
                    &default_model,
                    max_threads,
                    &seat_models,
                    guard
                        .elevated_mcp
                        .as_ref()
                        .map(|s| format!("http://127.0.0.1:{}/mcp", s.port))
                        .as_deref(),
                    swarm_mode,
                );
                guard.last_max_threads = Some(max_threads);
                guard.last_seat_models = Some(seat_models.clone());
                guard.last_swarm_mode = Some(swarm_mode);
                if guard
                    .rpc
                    .as_ref()
                    .is_some_and(|r| crate::engine_utils::is_process_alive(r.pid()))
                {
                    guard.config_stale = true;
                }
            }
        }
        SyncSeatsResult {
            seats,
            max_threads,
            seat_models,
            has_loading,
        }
    }

    async fn maybe_auto_restart_rpc(&self, app: &AppHandle, skip_if_loading: bool) {
        enum CheckState {
            Skip,
            Deferred,
            Ready,
        }

        let check = {
            let guard = self.inner.lock().await;
            let Some(rpc) = guard.rpc.as_ref() else {
                return;
            };
            if !guard.config_stale || !crate::engine_utils::is_process_alive(rpc.pid()) {
                CheckState::Skip
            } else if skip_if_loading
                || rpc.is_elevated()
                || rpc.has_active_work()
                || guard
                    .router
                    .as_ref()
                    .is_some_and(|r| r.in_flight_requests() > 0)
            {
                CheckState::Deferred
            } else {
                CheckState::Ready
            }
        };

        match check {
            CheckState::Skip => return,
            CheckState::Deferred => {
                let snapshot = self.status_snapshot().await;
                let _ = tauri::Emitter::emit(app, "harness-status-changed", &snapshot);
                return;
            }
            CheckState::Ready => {}
        }

        let _life = self.rpc_lifecycle.lock().await;
        let prep = {
            let mut guard = self.inner.lock().await;
            let alive = guard
                .rpc
                .as_ref()
                .is_some_and(|r| crate::engine_utils::is_process_alive(r.pid()));
            let blocked = skip_if_loading
                || guard.rpc.as_ref().is_some_and(|r| r.is_elevated() || r.has_active_work())
                || guard
                    .router
                    .as_ref()
                    .is_some_and(|r| r.in_flight_requests() > 0);
            if !guard.config_stale || !alive || blocked {
                None
            } else {
                let router_token = guard
                    .router
                    .as_ref()
                    .map(|r| r.auth_token().to_string())
                    .unwrap_or_default();
                let mcp_token = if install::dev_mcp_base_url().is_some() {
                    guard.dev_mcp_token.clone().unwrap_or_else(|| router_token.clone())
                } else {
                    router_token.clone()
                };
                guard.rpc.take().map(|old_rpc| (old_rpc, router_token, mcp_token))
            }
        };

        let Some((old_rpc, router_token, mcp_token)) = prep else {
            return;
        };

        old_rpc.stop().await;
        let codex_home = install::home_dir();
        let spawn_res = rpc::CodexRpcClient::spawn(
            &install::binary_path(),
            &codex_home,
            false,
            &router_token,
            &mcp_token,
            self.delete_guard.clone(),
            app.clone(),
        );
        match spawn_res {
            Ok(client) => match client.handshake().await {
                Ok(_) => {
                    {
                        let mut guard = self.inner.lock().await;
                        guard.rpc = Some(client);
                        guard.config_stale = false;
                    }
                    wire_log::log_line(
                        "harness",
                        "{\"event\":\"auto_restart\",\"reason\":\"config_changed\"}",
                    );
                    crate::external_agents::emit_dbg(
                        "[harness] Auto-restarted codex-app-server (config updated)",
                    );
                    let snapshot = self.status_snapshot().await;
                    let _ = tauri::Emitter::emit(app, "harness-status-changed", &snapshot);
                }
                Err(e) => {
                    client.stop().await;
                    {
                        let mut guard = self.inner.lock().await;
                        guard.config_stale = false;
                    }
                    crate::external_agents::emit_dbg(&format!(
                        "[harness] Auto-restart codex-app-server handshake failed: {e}"
                    ));
                    let _ = tauri::Emitter::emit(app, "harness-running", &json!({ "running": false }));
                    let snapshot = self.status_snapshot().await;
                    let _ = tauri::Emitter::emit(app, "harness-status-changed", &snapshot);
                }
            },
            Err(e) => {
                {
                    let mut guard = self.inner.lock().await;
                    guard.config_stale = false;
                }
                crate::external_agents::emit_dbg(&format!(
                    "[harness] Auto-restart codex-app-server spawn failed: {e}"
                ));
                let _ = tauri::Emitter::emit(app, "harness-running", &json!({ "running": false }));
                let snapshot = self.status_snapshot().await;
                let _ = tauri::Emitter::emit(app, "harness-status-changed", &snapshot);
            }
        }
    }

    async fn active_rpc(&self) -> Result<Arc<rpc::CodexRpcClient>, String> {
        let guard = self.inner.lock().await;
        let rpc = guard
            .rpc
            .as_ref()
            .ok_or_else(|| "Harness server is not running".to_string())?;
        if !crate::engine_utils::is_process_alive(rpc.pid()) {
            return Err("Harness server process exited unexpectedly".to_string());
        }
        Ok(rpc.clone())
    }

    pub async fn shutdown(&self) {
        let mut guard = self.inner.lock().await;
        guard.config_stale = false;
        if let Some(rpc) = guard.rpc.take() {
            rpc.stop().await;
        }
        if let Some(sidecar) = guard.elevated_mcp.take() {
            let client = reqwest::Client::new();
            let _ = client
                .post(format!("http://127.0.0.1:{}/_shutdown", sidecar.port))
                .bearer_auth(&sidecar.token)
                .timeout(std::time::Duration::from_millis(400))
                .send()
                .await;
            let _ = crate::engine_utils::kill_process_by_pid(sidecar.pid).await;
        }
        if let Some(pid) = guard.dev_mcp_pid.take() {
            let token = guard.dev_mcp_token.take();
            if let Some(tok) = token {
                let port: u16 = std::env::var("BLACKWELL_DEV_MCP_PORT")
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(17777);
                let _ = reqwest::Client::new()
                    .post(format!("http://127.0.0.1:{port}/_shutdown"))
                    .bearer_auth(tok)
                    .timeout(std::time::Duration::from_millis(400))
                    .send()
                    .await;
            }
            let _ = crate::engine_utils::kill_process_by_pid(pid).await;
            guard.dev_mcp_elevated = false;
        }
        if let Some(router) = guard.router.take() {
            router.shutdown();
        }
    }
}

fn derive_role(alias: &str) -> String {
    let lower = alias.trim().to_ascii_lowercase();
    if lower == "brain" || lower.starts_with("brain-") || lower.starts_with("brain_") {
        "brain".to_string()
    } else if lower == "worker" || lower.starts_with("worker-") || lower.starts_with("worker_") {
        "worker".to_string()
    } else {
        "engine".to_string()
    }
}

/// One slot's usable window for Codex (`context_window` / UI gauge) and whether the
/// engine shares a unified KV pool. On a unified pool every slot's `/slots` `n_ctx` is
/// the whole pool, which no two slots can fill at once, so cap at `n_ctx / parallel`.
/// A split cache reports its real per-slot size (`n_ctx / parallel`, rounded up).
fn effective_slot_ctx(probed: Option<u64>, n_ctx: usize, parallel: usize) -> (u64, bool) {
    let par = parallel.max(1);
    let share = ((n_ctx / par) as u64).max(4096);
    match probed {
        Some(p) if par >= 2 && n_ctx > 0 && p * 4 >= (n_ctx as u64) * 3 => (share, true),
        Some(p) => (p, false),
        None => (share, false),
    }
}

/// Codex's `[agents] max_threads` counts spawned child subagents only (excluding root).
/// Map it 1:1 to non-root physical engine slots so subagents never over-subscribe the
/// live engines and thrash KV slots:
/// - `WorkerPool`: `worker.parallel` (root stays on BRAIN).
/// - `Tiered` / `BrainFirst`: `(brain.parallel - 1) + worker.parallel` (S1 reserved for root).
fn compute_max_subagent_threads(
    mode: SwarmMode,
    brain_parallel: Option<usize>,
    worker_parallel: Option<usize>,
    any_parallel: Option<usize>,
) -> usize {
    let raw = match mode {
        SwarmMode::WorkerPool => worker_parallel
            .or_else(|| brain_parallel.map(|bp| bp.saturating_sub(1).max(1)))
            .or(any_parallel)
            .unwrap_or(4),
        SwarmMode::Tiered | SwarmMode::BrainFirst => match (brain_parallel, worker_parallel) {
            (Some(bp), Some(wp)) => bp.saturating_sub(1) + wp,
            (Some(bp), None) => bp.saturating_sub(1).max(1),
            (None, Some(wp)) => wp,
            (None, None) => any_parallel.unwrap_or(4),
        },
    };
    raw.clamp(1, 16)
}

#[tauri::command]
pub async fn harness_status(mgr: State<'_, HarnessManager>) -> Result<HarnessStatus, String> {
    Ok(mgr.status_snapshot().await)
}

#[tauri::command]
pub async fn harness_install(
    app: AppHandle,
    mgr: State<'_, HarnessManager>,
) -> Result<HarnessStatus, String> {
    let _life = mgr.rpc_lifecycle.lock().await;
    let running_rpc = {
        let mut guard = mgr.inner.lock().await;
        guard.config_stale = false;
        guard.rpc.take()
    };
    if let Some(old) = running_rpc {
        old.stop().await;
        let _ = tauri::Emitter::emit(&app, "harness-running", &json!({ "running": false }));
    }
    if let Err(e) = install::install_pinned(&app).await {
        let _ = tauri::Emitter::emit(
            &app,
            "harness-install-progress",
            &json!({ "stage": "error", "message": e }),
        );
        return Err(e);
    }
    let snapshot = mgr.status_snapshot().await;
    let _ = tauri::Emitter::emit(&app, "harness-status-changed", &snapshot);
    Ok(snapshot)
}

#[tauri::command]
pub async fn harness_uninstall(
    app: AppHandle,
    mgr: State<'_, HarnessManager>,
) -> Result<HarnessStatus, String> {
    let _life = mgr.rpc_lifecycle.lock().await;
    mgr.shutdown().await;
    let _ = tauri::Emitter::emit(&app, "harness-running", &json!({ "running": false }));
    install::uninstall()?;
    let snapshot = mgr.status_snapshot().await;
    let _ = tauri::Emitter::emit(&app, "harness-status-changed", &snapshot);
    Ok(snapshot)
}

#[tauri::command]
pub async fn harness_start_server(
    app: AppHandle,
    ctx: State<'_, AppContext>,
    mgr: State<'_, HarnessManager>,
    elevated: Option<bool>,
    swarm_mode: Option<SwarmMode>,
    force_restart: Option<bool>,
) -> Result<HarnessStatus, String> {
    if !install::is_installed() {
        return Err("codex-app-server is not installed".to_string());
    }
    let _life = mgr.rpc_lifecycle.lock().await;
    let want_elevated = elevated.unwrap_or(false);
    let want_force_restart = force_restart.unwrap_or(false);
    if let Some(mode) = swarm_mode {
        let mut guard = mgr.inner.lock().await;
        guard.swarm_mode = mode;
        if let Some(router) = guard.router.as_ref() {
            router.set_swarm_mode(mode);
        }
    }

    let SyncSeatsResult {
        seats,
        max_threads,
        seat_models,
        ..
    } = mgr
        .sync_seats_from_stack(&ctx.stack, std::time::Duration::from_millis(2500))
        .await;
    let default_model = seats
        .iter()
        .find(|s| s.role == "brain")
        .or_else(|| seats.first())
        .map(|s| s.seat_id.clone())
        .unwrap_or_else(|| "default".to_string());

    let (router_port, router_token, swarm_mode_snapshot, mcp_cfg_snapshot, workspace_snapshot, old_elevated_mcp) = {
        let mut guard = mgr.inner.lock().await;
        guard.mcp_config.brave_api_key = load_brave_api_key_from_keyring();
        guard.mcp_config.elevated = want_elevated;
        guard.mcp_config.read_only =
            mgr.delete_guard.mode() == guard::DeleteGuardMode::ReadOnly;
        let current_swarm_mode = guard.swarm_mode;
        if guard.router.is_none() {
            let handle = start_seat_router().await?;
            handle.update_seats(seats);
            handle.set_swarm_mode(current_swarm_mode);
            handle.set_mcp_config(guard.mcp_config.clone());
            let app_for_router = app.clone();
            handle.set_notice_callback(Arc::new(move |notice| {
                let line = format!("[seat-router] {}", notice.message);
                if notice.kind == "spawn_normalized" || notice.kind == "brain_subagent_cap" {
                    crate::external_agents::emit_dbg(&line);
                } else {
                    crate::output_console::emit_blackwell_output_console_utils_line(
                        &line,
                        crate::output_console::BlackwellOutputConsoleLineStyle::Warning,
                    );
                }
                wire_log::log_line(
                    "seat-router",
                    &serde_json::to_string(&notice).unwrap_or(line),
                );
                let _ = tauri::Emitter::emit(
                    &app_for_router,
                    "harness-rpc-event",
                    &json!({
                        "kind": "notification",
                        "method": "blackwell/routerNotice",
                        "params": notice,
                    }),
                );
            }));
            guard.router = Some(handle);
        } else if let Some(router) = guard.router.as_ref() {
            router.set_swarm_mode(current_swarm_mode);
            router.set_mcp_config(guard.mcp_config.clone());
        }
        guard.last_max_threads = Some(max_threads);
        guard.last_seat_models = Some(seat_models.clone());
        guard.last_swarm_mode = Some(current_swarm_mode);
        let (r_port, r_tok) = {
            let router = guard.router.as_ref().unwrap();
            (router.port(), router.auth_token().to_string())
        };
        let old_sidecar = if !want_elevated {
            guard.elevated_mcp.take()
        } else {
            None
        };
        (
            r_port,
            r_tok,
            current_swarm_mode,
            guard.mcp_config.clone(),
            guard.last_workspace_root.clone(),
            old_sidecar,
        )
    };

    if let Some(sidecar) = old_elevated_mcp {
        let _ = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{}/_shutdown", sidecar.port))
            .bearer_auth(&sidecar.token)
            .timeout(std::time::Duration::from_millis(400))
            .send()
            .await;
        let _ = crate::engine_utils::kill_process_by_pid(sidecar.pid).await;
    }

    // In REL builds (or DEV when mcp_dev is not running), elevated Admin mode spawns an elevated
    // `--mcp-serve` sidecar so all 18 MCP tools actually run with Admin privileges too.
    let mut mcp_url_override: Option<String> = None;
    let mut mcp_token = router_token.clone();
    if let Some(_dev_base) = install::dev_mcp_base_url() {
        let dev_tok = {
            let guard = mgr.inner.lock().await;
            guard.dev_mcp_token.clone()
        };
        if let Some(t) = dev_tok {
            mcp_token = t;
        }
    } else if want_elevated {
        let existing_sidecar = {
            let mut guard = mgr.inner.lock().await;
            if let Some(s) = guard.elevated_mcp.as_ref() {
                if crate::engine_utils::is_process_alive(s.pid) {
                    Some((s.port, s.token.clone()))
                } else {
                    guard.elevated_mcp = None;
                    None
                }
            } else {
                None
            }
        };
        let (sidecar_port, sidecar_token) = if let Some(pair) = existing_sidecar {
            pair
        } else {
            let listener = std::net::TcpListener::bind("127.0.0.1:0")
                .map_err(|e| format!("allocate elevated MCP port: {e}"))?;
            let port = listener
                .local_addr()
                .map_err(|e| format!("elevated MCP local_addr: {e}"))?
                .port();
            drop(listener);
            let token = harness_bridge::seat_router::generate_session_token();
            let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
            let gsudo = crate::sidecar_elevate::stage_gsudo(&app)?;
            let mut cmd = std::process::Command::new(&gsudo);
            cmd.args(["--direct", "-w", "--loglevel", "Error"])
                .arg(&exe)
                .args(["--mcp-serve", "--port", &port.to_string()])
                .env("BLACKWELL_MCP_AUTH_TOKEN", &token)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            crate::engine_utils::apply_create_no_window(&mut cmd);
            let child = cmd
                .spawn()
                .map_err(|e| format!("spawn elevated MCP sidecar: {e}"))?;
            let pid = child.id();

            let client = reqwest::Client::new();
            let health_url = format!("http://127.0.0.1:{port}/health");
            let mut ready = false;
            for _ in 0..60 {
                if client
                    .get(&health_url)
                    .timeout(std::time::Duration::from_millis(100))
                    .send()
                    .await
                    .is_ok_and(|r| r.status().is_success())
                {
                    ready = true;
                    break;
                }
                if !crate::engine_utils::is_process_alive(pid) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            if !ready {
                let _ = crate::engine_utils::kill_process_by_pid(pid).await;
                return Err(
                    "Elevation cancelled (UAC declined) or elevated MCP sidecar failed to start"
                        .to_string(),
                );
            }
            {
                let mut guard = mgr.inner.lock().await;
                guard.elevated_mcp = Some(ElevatedMcpSidecar {
                    port,
                    pid,
                    token: token.clone(),
                });
            }
            (port, token)
        };
        sync_mcp_sidecar_http(
            &format!("http://127.0.0.1:{sidecar_port}"),
            Some(&sidecar_token),
            workspace_snapshot,
            Some(mcp_cfg_snapshot.fs),
            Some(mcp_cfg_snapshot.win),
            Some(mcp_cfg_snapshot.net),
            Some(mcp_cfg_snapshot.web),
            Some(true),
            Some(mcp_cfg_snapshot.read_only),
            Some(mcp_cfg_snapshot.brave_api_key.unwrap_or_default()),
        );
        mcp_url_override = Some(format!("http://127.0.0.1:{sidecar_port}/mcp"));
        mcp_token = sidecar_token;
    }

    let codex_home = install::ensure_codex_home(
        router_port,
        &default_model,
        max_threads,
        &seat_models,
        mcp_url_override.as_deref(),
        swarm_mode_snapshot,
    )?;

    let (already_running, old_rpc) = {
        let mut guard = mgr.inner.lock().await;
        let alive = guard
            .rpc
            .as_ref()
            .is_some_and(|r| crate::engine_utils::is_process_alive(r.pid()));
        if alive {
            let same_mode = !want_force_restart
                && guard
                    .rpc
                    .as_ref()
                    .is_some_and(|r| r.is_elevated() == want_elevated);
            if same_mode {
                (true, None)
            } else {
                (false, guard.rpc.take())
            }
        } else {
            (false, None)
        }
    };

    if let Some(old) = old_rpc {
        old.stop().await;
    }

    if !already_running {
        wire_log::reset();
        crate::external_agents::emit_dbg(&format!(
            "[harness] Starting codex-app-server (router_port={router_port}, max_threads={max_threads}, elevated={want_elevated})"
        ));
        let client = rpc::CodexRpcClient::spawn(
            &install::binary_path(),
            &codex_home,
            want_elevated,
            &router_token,
            &mcp_token,
            mgr.delete_guard.clone(),
            app.clone(),
        )?;
        if let Err(e) = client.handshake().await {
            client.stop().await;
            if want_elevated && !crate::engine_utils::is_process_alive(client.pid()) {
                return Err("Elevation cancelled (UAC declined) or failed to start elevated Codex server".to_string());
            }
            return Err(format!("codex-app-server handshake failed: {e}"));
        }
        let mut guard = mgr.inner.lock().await;
        guard.mcp_config.elevated = want_elevated;
        if let Some(router) = guard.router.as_ref() {
            router.set_mcp_config(guard.mcp_config.clone());
        }
        guard.rpc = Some(client);
        guard.config_stale = false;
    }

    #[cfg(debug_assertions)]
    {
        let need_dev_mcp_restart = {
            let guard = mgr.inner.lock().await;
            guard
                .dev_mcp_pid
                .is_some_and(crate::engine_utils::is_process_alive)
                && guard.dev_mcp_elevated != want_elevated
        };
        if need_dev_mcp_restart {
            let _ = launch_dev_mcp_binary(&app, &mgr, false, want_elevated).await;
        }
    }

    let snapshot = mgr.status_snapshot().await;
    if snapshot.running {
        let _ = tauri::Emitter::emit(&app, "harness-running", &json!({ "running": true }));
    }
    let _ = tauri::Emitter::emit(&app, "harness-status-changed", &snapshot);
    Ok(snapshot)
}

#[tauri::command]
pub async fn harness_stop_server(
    app: AppHandle,
    mgr: State<'_, HarnessManager>,
) -> Result<HarnessStatus, String> {
    let _life = mgr.rpc_lifecycle.lock().await;
    mgr.shutdown().await;
    let _ = tauri::Emitter::emit(&app, "harness-running", &json!({ "running": false }));
    let snapshot = mgr.status_snapshot().await;
    let _ = tauri::Emitter::emit(&app, "harness-status-changed", &snapshot);
    Ok(snapshot)
}

#[cfg(debug_assertions)]
fn find_harness_bridge_manifest() -> Result<std::path::PathBuf, String> {
    let mut dir = crate::config::app_root_dir();
    for _ in 0..6 {
        let candidate = dir.join("harness-bridge").join("Cargo.toml");
        if candidate.is_file() {
            return Ok(candidate);
        }
        if let Some(parent) = dir.parent() {
            dir = parent.to_path_buf();
        } else {
            break;
        }
    }
    Err("Could not locate harness-bridge/Cargo.toml from app_root_dir".to_string())
}

#[cfg(debug_assertions)]
async fn launch_dev_mcp_binary(
    app: &AppHandle,
    mgr: &HarnessManager,
    rebuild: bool,
    elevated: bool,
) -> Result<(), String> {
    let manifest = find_harness_bridge_manifest()?;
    let bridge_dir = manifest
        .parent()
        .ok_or_else(|| "invalid harness-bridge manifest path".to_string())?
        .to_path_buf();
    let mcp_exe = bridge_dir.join("target").join("debug").join("mcp_dev.exe");

    // Gracefully ask any running mcp_dev (even elevated!) to exit via POST /_shutdown
    // so non-elevated blackwell-ops doesn't hit ERROR_ACCESS_DENIED trying to kill it.
    let port: u16 = std::env::var("BLACKWELL_DEV_MCP_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(17777);
    let dev_tok = {
        let guard = mgr.inner.lock().await;
        guard.dev_mcp_token.clone()
    };
    let mut req = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/_shutdown"))
        .timeout(std::time::Duration::from_millis(400));
    if let Some(tok) = dev_tok {
        req = req.bearer_auth(tok);
    }
    let _ = req.send().await;
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;

    // Fallback: kill any prior managed mcp_dev process if still alive.
    let prior_pid = {
        let mut guard = mgr.inner.lock().await;
        guard.dev_mcp_elevated = false;
        guard.dev_mcp_pid.take()
    };
    if let Some(pid) = prior_pid {
        let _ = crate::engine_utils::kill_process_by_pid(pid).await;
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    }

    if rebuild || !mcp_exe.is_file() {
        let manifest_clone = manifest.clone();
        let build_out = tokio::task::spawn_blocking(move || {
            let mut cmd = std::process::Command::new("cargo");
            crate::engine_utils::apply_create_no_window(&mut cmd);
            cmd.args(["build", "--locked", "--manifest-path"])
                .arg(&manifest_clone)
                .args(["--bin", "mcp_dev"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            cmd.output()
        })
        .await
        .map_err(|e| format!("mcp_dev build task failed: {e}"))?
        .map_err(|e| format!("failed to run cargo build mcp_dev: {e}"))?;

        if !build_out.status.success() {
            let stderr = String::from_utf8_lossy(&build_out.stderr);
            return Err(format!("cargo build mcp_dev failed:\n{}", stderr.trim()));
        }
    }

    let dev_token = harness_bridge::seat_router::generate_session_token();
    let mut cmd = if elevated {
        let gsudo = crate::sidecar_elevate::stage_gsudo(app)?;
        let mut c = std::process::Command::new(&gsudo);
        c.args(["--direct", "-w", "--loglevel", "Error"]).arg(&mcp_exe);
        c
    } else {
        std::process::Command::new(&mcp_exe)
    };
    cmd.env("BLACKWELL_MCP_AUTH_TOKEN", &dev_token);
    crate::engine_utils::apply_create_no_window(&mut cmd);
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());

    let child = cmd
        .spawn()
        .map_err(|e| format!("spawn mcp_dev.exe (elevated={elevated}): {e}"))?;
    let pid = child.id();
    crate::engine_job::assign_harness_pid_to_job(pid, "mcp_dev");

    // Wait up to 2.5s for /health on :17777.
    let port: u16 = std::env::var("BLACKWELL_DEV_MCP_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(17777);
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let mut ready = false;
    for _ in 0..25 {
        if std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(50)).is_ok() {
            ready = true;
            break;
        }
        if !crate::engine_utils::is_process_alive(pid) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    if !ready {
        let _ = crate::engine_utils::kill_process_by_pid(pid).await;
        return Err(if elevated {
            "mcp_dev failed to start elevated (UAC declined or port busy)".to_string()
        } else {
            format!("mcp_dev did not bind 127.0.0.1:{port} within 2.5s")
        });
    }

    let (ws_root, cfg) = {
        let mut guard = mgr.inner.lock().await;
        guard.dev_mcp_pid = Some(pid);
        guard.dev_mcp_elevated = elevated;
        guard.dev_mcp_token = Some(dev_token.clone());
        guard.mcp_config.elevated = elevated;
        (guard.last_workspace_root.clone(), guard.mcp_config.clone())
    };
    sync_dev_mcp_sidecar(
        Some(&dev_token),
        ws_root,
        Some(cfg.fs),
        Some(cfg.win),
        Some(cfg.net),
        Some(cfg.web),
        Some(elevated),
        Some(cfg.read_only),
        cfg.brave_api_key.clone(),
    );
    crate::external_agents::emit_dbg(&format!(
        "[harness] DEV mcp_dev.exe started (pid={pid}, port={port}, elevated={elevated})"
    ));
    Ok(())
}

fn sync_mcp_sidecar_http(
    base_url: &str,
    auth_token: Option<&str>,
    workspace_root: Option<String>,
    mcp_fs: Option<bool>,
    mcp_win: Option<bool>,
    mcp_net: Option<bool>,
    mcp_web: Option<bool>,
    elevated: Option<bool>,
    read_only: Option<bool>,
    brave_api_key: Option<String>,
) {
    let body = json!({
        "workspaceRoot": workspace_root,
        "mcpFs": mcp_fs,
        "mcpWin": mcp_win,
        "mcpNet": mcp_net,
        "mcpWeb": mcp_web,
        "elevated": elevated,
        "readOnly": read_only,
        "braveApiKey": brave_api_key,
    });
    let url = format!("{base_url}/_config");
    let token = auth_token.map(|s| s.to_string());
    static SIDECAR_HTTP: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let client = SIDECAR_HTTP
        .get_or_init(|| {
            reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(5))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new())
        })
        .clone();
    tokio::spawn(async move {
        let mut req = client.post(&url).json(&body);
        if let Some(tok) = token {
            req = req.bearer_auth(tok);
        }
        let _ = req.send().await;
    });
}

#[cfg(debug_assertions)]
fn sync_dev_mcp_sidecar(
    auth_token: Option<&str>,
    workspace_root: Option<String>,
    mcp_fs: Option<bool>,
    mcp_win: Option<bool>,
    mcp_net: Option<bool>,
    mcp_web: Option<bool>,
    elevated: Option<bool>,
    read_only: Option<bool>,
    brave_api_key: Option<String>,
) {
    if let Some(base) = install::dev_mcp_base_url() {
        sync_mcp_sidecar_http(
            &base,
            auth_token,
            workspace_root,
            mcp_fs,
            mcp_win,
            mcp_net,
            mcp_web,
            elevated,
            read_only,
            brave_api_key,
        );
    }
}

#[cfg(not(debug_assertions))]
fn sync_dev_mcp_sidecar(
    _auth_token: Option<&str>,
    _workspace_root: Option<String>,
    _mcp_fs: Option<bool>,
    _mcp_win: Option<bool>,
    _mcp_net: Option<bool>,
    _mcp_web: Option<bool>,
    _elevated: Option<bool>,
    _read_only: Option<bool>,
    _brave_api_key: Option<String>,
) {
}

#[tauri::command]
pub async fn harness_dev_restart_mcp(
    app: AppHandle,
    mgr: State<'_, HarnessManager>,
) -> Result<HarnessStatus, String> {
    #[cfg(debug_assertions)]
    {
        let elevated = {
            let guard = mgr.inner.lock().await;
            guard
                .rpc
                .as_ref()
                .is_some_and(|r| r.is_elevated() && crate::engine_utils::is_process_alive(r.pid()))
        };
        launch_dev_mcp_binary(&app, &mgr, true, elevated).await?;
        Ok(mgr.status_snapshot().await)
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = (app, mgr);
        Err("harness_dev_restart_mcp is DEV-only".to_string())
    }
}

#[tauri::command]
pub async fn harness_set_mcp_config(
    app: AppHandle,
    mgr: State<'_, HarnessManager>,
    mcp_fs: bool,
    mcp_win: bool,
    mcp_net: bool,
    mcp_web: Option<bool>,
) -> Result<HarnessStatus, String> {
    let web = mcp_web.unwrap_or(true);
    let clean_key = load_brave_api_key_from_keyring();
    let (elevated, read_only, dev_token, elevated_sidecar) = {
        let mut guard = mgr.inner.lock().await;
        let ro = mgr.delete_guard.mode() == guard::DeleteGuardMode::ReadOnly;
        let cfg = harness_bridge::mcp_fs::McpToolsConfig {
            fs: mcp_fs,
            win: mcp_win,
            net: mcp_net,
            web,
            elevated: guard.mcp_config.elevated,
            read_only: ro,
            brave_api_key: clean_key.clone(),
        };
        let tools_changed = (guard.mcp_config.fs, guard.mcp_config.win, guard.mcp_config.net, guard.mcp_config.web)
            != (cfg.fs, cfg.win, cfg.net, cfg.web);
        guard.mcp_config = cfg.clone();
        if let Some(router) = guard.router.as_ref() {
            router.set_mcp_config(cfg);
        }
        if tools_changed
            && guard
                .rpc
                .as_ref()
                .is_some_and(|r| crate::engine_utils::is_process_alive(r.pid()))
        {
            guard.config_stale = true;
        }
        (
            guard.mcp_config.elevated,
            ro,
            guard.dev_mcp_token.clone(),
            guard
                .elevated_mcp
                .as_ref()
                .map(|s| (s.port, s.token.clone())),
        )
    };
    if let Some((port, tok)) = elevated_sidecar {
        sync_mcp_sidecar_http(
            &format!("http://127.0.0.1:{port}"),
            Some(&tok),
            None,
            Some(mcp_fs),
            Some(mcp_win),
            Some(mcp_net),
            Some(web),
            Some(elevated),
            Some(read_only),
            Some(clean_key.clone().unwrap_or_default()),
        );
    }
    sync_dev_mcp_sidecar(
        dev_token.as_deref(),
        None,
        Some(mcp_fs),
        Some(mcp_win),
        Some(mcp_net),
        Some(web),
        Some(elevated),
        Some(read_only),
        Some(clean_key.unwrap_or_default()),
    );
    mgr.maybe_auto_restart_rpc(&app, false).await;
    Ok(mgr.status_snapshot().await)
}

#[tauri::command]
pub async fn harness_set_delete_guard(
    mgr: State<'_, HarnessManager>,
    mode: String,
) -> Result<HarnessStatus, String> {
    let parsed = guard::DeleteGuardMode::parse(&mode);
    mgr.delete_guard.set_mode(parsed);
    let read_only = parsed == guard::DeleteGuardMode::ReadOnly;
    let (dev_token, elevated_sidecar) = {
        let mut guard = mgr.inner.lock().await;
        guard.mcp_config.read_only = read_only;
        if let Some(router) = guard.router.as_ref() {
            router.set_mcp_config(guard.mcp_config.clone());
        }
        (
            guard.dev_mcp_token.clone(),
            guard
                .elevated_mcp
                .as_ref()
                .map(|s| (s.port, s.token.clone())),
        )
    };
    if let Some((port, tok)) = elevated_sidecar {
        sync_mcp_sidecar_http(
            &format!("http://127.0.0.1:{port}"),
            Some(&tok),
            None,
            None,
            None,
            None,
            None,
            None,
            Some(read_only),
            None,
        );
    }
    sync_dev_mcp_sidecar(
        dev_token.as_deref(),
        None,
        None,
        None,
        None,
        None,
        None,
        Some(read_only),
        None,
    );
    crate::external_agents::emit_dbg(&format!(
        "[harness-guard] mode -> {}",
        parsed.as_str()
    ));
    Ok(mgr.status_snapshot().await)
}

#[tauri::command]
pub async fn harness_set_swarm_mode(
    app: AppHandle,
    ctx: State<'_, AppContext>,
    mgr: State<'_, HarnessManager>,
    mode: SwarmMode,
) -> Result<HarnessStatus, String> {
    {
        let mut guard = mgr.inner.lock().await;
        guard.swarm_mode = mode;
        if let Some(router) = guard.router.as_ref() {
            router.set_swarm_mode(mode);
        }
    }
    // Re-sync seats + refresh codex-home config.toml & AGENTS.md if router is live.
    let sync = mgr
        .sync_seats_from_stack(&ctx.stack, std::time::Duration::from_millis(450))
        .await;
    mgr.maybe_auto_restart_rpc(&app, sync.has_loading).await;
    crate::external_agents::emit_dbg(&format!(
        "[harness] swarm routing mode -> {}",
        mode.as_str()
    ));
    Ok(mgr.status_snapshot().await)
}

#[tauri::command]
pub async fn harness_list_seats(
    app: AppHandle,
    ctx: State<'_, AppContext>,
    mgr: State<'_, HarnessManager>,
) -> Result<Vec<SeatTarget>, String> {
    let sync = mgr
        .sync_seats_from_stack(&ctx.stack, std::time::Duration::from_millis(450))
        .await;
    mgr.maybe_auto_restart_rpc(&app, sync.has_loading).await;
    Ok(sync.seats)
}

#[tauri::command]
pub async fn harness_thread_start(
    app: AppHandle,
    ctx: State<'_, AppContext>,
    mgr: State<'_, HarnessManager>,
    cwd: String,
    seat_id: String,
    sandbox: Option<String>,
    approval_policy: Option<String>,
) -> Result<Value, String> {
    let sync = mgr
        .sync_seats_from_stack(&ctx.stack, std::time::Duration::from_millis(450))
        .await;
    mgr.maybe_auto_restart_rpc(&app, sync.has_loading).await;
    {
        let mut guard = mgr.inner.lock().await;
        if !cwd.trim().is_empty() {
            guard.last_workspace_root = Some(cwd.clone());
            if let Some(router) = guard.router.as_ref() {
                router.set_workspace_root(std::path::PathBuf::from(&cwd));
            }
            if let Some(sidecar) = guard.elevated_mcp.as_ref() {
                sync_mcp_sidecar_http(
                    &format!("http://127.0.0.1:{}", sidecar.port),
                    Some(&sidecar.token),
                    Some(cwd.clone()),
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                );
            }
            let dev_tok = guard.dev_mcp_token.clone();
            sync_dev_mcp_sidecar(
                dev_tok.as_deref(),
                Some(cwd.clone()),
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            );
        }
    }
    let rpc = mgr.active_rpc().await?;
    rpc.request(
        "thread/start",
        json!({
            "cwd": cwd,
            "model": seat_id,
            "sandbox": sandbox.unwrap_or_else(|| "danger-full-access".to_string()),
            "approvalPolicy": approval_policy.unwrap_or_else(|| "on-request".to_string()),
        }),
    )
    .await
}

async fn request_with_thread_resume(
    rpc: &rpc::CodexRpcClient,
    thread_id: &str,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    match rpc.request(method, params.clone()).await {
        Ok(v) => Ok(v),
        Err(e) if e.contains("thread not found") => {
            rpc.request("thread/resume", json!({ "threadId": thread_id }))
                .await?;
            rpc.request(method, params).await
        }
        Err(e) => Err(e),
    }
}

#[tauri::command]
pub async fn harness_thread_fork(
    mgr: State<'_, HarnessManager>,
    thread_id: String,
    cwd: Option<String>,
) -> Result<Value, String> {
    let rpc = mgr.active_rpc().await?;
    let mut params = json!({ "threadId": thread_id });
    if let Some(dir) = cwd {
        if !dir.trim().is_empty() {
            let guard = mgr.inner.lock().await;
            if let Some(router) = guard.router.as_ref() {
                router.set_workspace_root(std::path::PathBuf::from(&dir));
            }
        }
        params["cwd"] = Value::String(dir);
    }
    request_with_thread_resume(&rpc, &thread_id, "thread/fork", params).await
}

#[tauri::command]
pub async fn harness_thread_list(mgr: State<'_, HarnessManager>) -> Result<Value, String> {
    let rpc = mgr.active_rpc().await?;
    rpc.request("thread/list", json!({})).await
}

#[tauri::command]
pub async fn harness_thread_resume(
    app: AppHandle,
    ctx: State<'_, AppContext>,
    mgr: State<'_, HarnessManager>,
    thread_id: String,
) -> Result<Value, String> {
    let sync = mgr
        .sync_seats_from_stack(&ctx.stack, std::time::Duration::from_millis(450))
        .await;
    mgr.maybe_auto_restart_rpc(&app, sync.has_loading).await;
    let rpc = mgr.active_rpc().await?;
    rpc.request("thread/resume", json!({ "threadId": thread_id }))
        .await
}

#[tauri::command]
pub async fn harness_thread_archive(
    mgr: State<'_, HarnessManager>,
    thread_id: String,
) -> Result<Value, String> {
    let rpc = mgr.active_rpc().await?;
    request_with_thread_resume(
        &rpc,
        &thread_id,
        "thread/archive",
        json!({ "threadId": thread_id }),
    )
    .await
}

#[tauri::command]
pub async fn harness_thread_compact(
    mgr: State<'_, HarnessManager>,
    thread_id: String,
) -> Result<Value, String> {
    let rpc = mgr.active_rpc().await?;
    request_with_thread_resume(
        &rpc,
        &thread_id,
        "thread/compact/start",
        json!({ "threadId": thread_id }),
    )
    .await
}

#[tauri::command]
pub async fn harness_turn_start(
    app: AppHandle,
    ctx: State<'_, AppContext>,
    mgr: State<'_, HarnessManager>,
    thread_id: String,
    prompt: String,
    seat_id: Option<String>,
    effort: Option<String>,
    images: Option<Vec<String>>,
) -> Result<Value, String> {
    let sync = mgr
        .sync_seats_from_stack(&ctx.stack, std::time::Duration::from_millis(450))
        .await;
    mgr.maybe_auto_restart_rpc(&app, sync.has_loading).await;
    let rpc = mgr.active_rpc().await?;
    let imgs = images.unwrap_or_default();
    let mut input: Vec<Value> = Vec::new();
    if !prompt.trim().is_empty() || imgs.is_empty() {
        input.push(json!({ "type": "text", "text": prompt }));
    }
    for url in imgs {
        if !url.trim().is_empty() {
            input.push(json!({ "type": "image", "url": url }));
        }
    }
    let mut params = json!({
        "threadId": thread_id,
        "input": input,
    });
    if let Some(model) = seat_id {
        if !model.trim().is_empty() {
            params["model"] = Value::String(model);
        }
    }
    if let Some(eff) = effort {
        if !eff.trim().is_empty() {
            params["effort"] = Value::String(eff.trim().to_string());
        }
    }
    request_with_thread_resume(&rpc, &thread_id, "turn/start", params).await
}

#[tauri::command]
pub async fn harness_turn_steer(
    mgr: State<'_, HarnessManager>,
    thread_id: String,
    turn_id: String,
    prompt: String,
) -> Result<Value, String> {
    let rpc = mgr.active_rpc().await?;
    rpc.request(
        "turn/steer",
        json!({
            "threadId": thread_id,
            "expectedTurnId": turn_id,
            "input": [{ "type": "text", "text": prompt }],
        }),
    )
    .await
}

#[tauri::command]
pub async fn harness_turn_interrupt(
    mgr: State<'_, HarnessManager>,
    thread_id: String,
    turn_id: String,
) -> Result<Value, String> {
    let rpc = mgr.active_rpc().await?;
    rpc.request(
        "turn/interrupt",
        json!({
            "threadId": thread_id,
            "turnId": turn_id,
        }),
    )
    .await
}

#[tauri::command]
pub async fn harness_respond_approval(
    mgr: State<'_, HarnessManager>,
    request_id: String,
    decision: Value,
    turn_id: Option<String>,
    apply_to_turn: Option<bool>,
) -> Result<(), String> {
    let rpc = mgr.active_rpc().await?;
    rpc.respond_server_request(
        &request_id,
        decision,
        turn_id.as_deref(),
        apply_to_turn == Some(true),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_ctx_caps_unified_pool_and_keeps_split_cache() {
        // Split cache: llama rounds the per-slot size up (262144 / 3 -> 87552).
        assert_eq!(effective_slot_ctx(Some(87_552), 262_144, 3), (87_552, false));
        // Unified pool: every slot reports the whole pool -> concurrent-safe share.
        assert_eq!(effective_slot_ctx(Some(262_144), 262_144, 3), (87_381, true));
        // Single slot owns the whole window.
        assert_eq!(effective_slot_ctx(Some(131_072), 131_072, 1), (131_072, false));
        // No probe yet -> share.
        assert_eq!(effective_slot_ctx(None, 131_072, 2), (65_536, false));
    }

    #[test]
    fn max_subagent_threads_matches_non_root_physical_slots_1_to_1() {
        // 2+4 config -> 1 root + 1 specialist + 4 workers = 5 subagents (6 total).
        assert_eq!(
            compute_max_subagent_threads(SwarmMode::Tiered, Some(2), Some(4), Some(2)),
            5
        );
        assert_eq!(
            compute_max_subagent_threads(SwarmMode::BrainFirst, Some(2), Some(4), Some(2)),
            5
        );
        // Workers Only on 2+4 -> 4 worker subagents (+ 1 root on BRAIN).
        assert_eq!(
            compute_max_subagent_threads(SwarmMode::WorkerPool, Some(2), Some(4), Some(2)),
            4
        );
        // 3+4 Tiered -> 2 specialists + 4 workers = 6 subagents (+ 1 root = 7 total).
        assert_eq!(
            compute_max_subagent_threads(SwarmMode::Tiered, Some(3), Some(4), Some(3)),
            6
        );
        // 1+4 Tiered -> 0 specialists + 4 workers = 4 subagents (+ 1 root = 5 total).
        assert_eq!(
            compute_max_subagent_threads(SwarmMode::Tiered, Some(1), Some(4), Some(1)),
            4
        );
        // 3+0 single-engine BRAIN -> 2 subagents (+ 1 root = 3 total).
        assert_eq!(
            compute_max_subagent_threads(SwarmMode::BrainFirst, Some(3), None, Some(3)),
            2
        );
    }
}
