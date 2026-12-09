//! Embedded Codex (`codex-app-server`) harness + in-process Seat Router.

pub mod guard;
pub mod install;
pub mod rpc;
pub mod wire_log;

use crate::engine::AppContext;
use harness_bridge::seat_router::{start_seat_router, SeatRouterHandle, SeatTarget};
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
    pub brave_key_configured: bool,
}

struct ElevatedMcpSidecar {
    port: u16,
    pid: u32,
    token: String,
}

struct HarnessInner {
    router: Option<SeatRouterHandle>,
    rpc: Option<Arc<rpc::CodexRpcClient>>,
    last_max_threads: Option<usize>,
    last_context_window: Option<u64>,
    mcp_config: harness_bridge::mcp_fs::McpToolsConfig,
    elevated_mcp: Option<ElevatedMcpSidecar>,
    dev_mcp_pid: Option<u32>,
    dev_mcp_elevated: bool,
    dev_mcp_token: Option<String>,
    last_workspace_root: Option<String>,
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
    delete_guard: Arc<guard::DeleteGuard>,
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
                last_context_window: None,
                mcp_config,
                elevated_mcp: None,
                dev_mcp_pid: None,
                dev_mcp_elevated: false,
                dev_mcp_token: None,
                last_workspace_root: None,
            }),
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
            brave_key_configured: guard.mcp_config.brave_api_key.is_some(),
        }
    }

    async fn sync_seats_from_stack(
        &self,
        stack: &Arc<Mutex<crate::engine_stack::EngineStack>>,
    ) -> (Vec<SeatTarget>, usize, Option<u64>) {
        let entries = {
            let guard = stack.lock().await;
            guard.get_status()
        };
        let planned_context_window = entries
            .iter()
            .filter(|e| e.status == "RUNNING" || e.status == "LOADING")
            .find(|e| derive_role(&e.alias) == "brain")
            .or_else(|| {
                entries
                    .iter()
                    .find(|e| e.status == "RUNNING" || e.status == "LOADING")
            })
            .map(|e| e.n_ctx as u64)
            .filter(|&c| c > 0);
        let planned_max_threads = entries
            .iter()
            .filter(|e| e.status == "RUNNING" || e.status == "LOADING")
            .find(|e| derive_role(&e.alias) == "worker")
            .or_else(|| {
                entries
                    .iter()
                    .find(|e| e.status == "RUNNING" || e.status == "LOADING")
            })
            .map(|e| (e.parallel.max(1) as usize + 1).clamp(2, 17))
            .unwrap_or(5);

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
                SeatTarget {
                    seat_id: format!("seat:{}", e.idx),
                    alias: e.alias,
                    port: e.port,
                    upstream_model,
                    role,
                    slot_idx: e.idx,
                    vision: e.vision,
                    parallel: e.parallel.max(1) as usize,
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
        if let Some(router) = guard.router.as_ref() {
            router.update_seats(seats.clone());
            if guard.last_max_threads != Some(max_threads)
                || guard.last_context_window != planned_context_window
            {
                let _ = install::ensure_codex_home(
                    router.port(),
                    &default_model,
                    max_threads,
                    planned_context_window,
                    guard
                        .elevated_mcp
                        .as_ref()
                        .map(|s| format!("http://127.0.0.1:{}/mcp", s.port))
                        .as_deref(),
                );
                guard.last_max_threads = Some(max_threads);
                guard.last_context_window = planned_context_window;
            }
        }
        (seats, planned_max_threads, planned_context_window)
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

#[tauri::command]
pub async fn harness_status(mgr: State<'_, HarnessManager>) -> Result<HarnessStatus, String> {
    Ok(mgr.status_snapshot().await)
}

#[tauri::command]
pub async fn harness_install(
    app: AppHandle,
    mgr: State<'_, HarnessManager>,
) -> Result<HarnessStatus, String> {
    if let Err(e) = install::install_pinned(&app).await {
        let _ = tauri::Emitter::emit(
            &app,
            "harness-install-progress",
            &json!({ "stage": "error", "message": e }),
        );
        return Err(e);
    }
    Ok(mgr.status_snapshot().await)
}

#[tauri::command]
pub async fn harness_uninstall(mgr: State<'_, HarnessManager>) -> Result<HarnessStatus, String> {
    mgr.shutdown().await;
    install::uninstall()?;
    Ok(mgr.status_snapshot().await)
}

#[tauri::command]
pub async fn harness_start_server(
    app: AppHandle,
    ctx: State<'_, AppContext>,
    mgr: State<'_, HarnessManager>,
    elevated: Option<bool>,
) -> Result<HarnessStatus, String> {
    if !install::is_installed() {
        return Err("codex-app-server is not installed".to_string());
    }
    let want_elevated = elevated.unwrap_or(false);

    let (seats, max_threads, context_window) = mgr.sync_seats_from_stack(&ctx.stack).await;
    let default_model = seats
        .iter()
        .find(|s| s.role == "brain")
        .or_else(|| seats.first())
        .map(|s| s.seat_id.clone())
        .unwrap_or_else(|| "default".to_string());

    let (router_port, router_token, mcp_cfg_snapshot, workspace_snapshot, old_elevated_mcp) = {
        let mut guard = mgr.inner.lock().await;
        guard.mcp_config.brave_api_key = load_brave_api_key_from_keyring();
        guard.mcp_config.elevated = want_elevated;
        guard.mcp_config.read_only =
            mgr.delete_guard.mode() == guard::DeleteGuardMode::ReadOnly;
        if guard.router.is_none() {
            let handle = start_seat_router().await?;
            handle.update_seats(seats);
            handle.set_mcp_config(guard.mcp_config.clone());
            guard.router = Some(handle);
        } else if let Some(router) = guard.router.as_ref() {
            router.set_mcp_config(guard.mcp_config.clone());
        }
        guard.last_max_threads = Some(max_threads);
        guard.last_context_window = context_window;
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
        context_window,
        mcp_url_override.as_deref(),
    )?;

    let (already_running, old_rpc) = {
        let mut guard = mgr.inner.lock().await;
        let alive = guard
            .rpc
            .as_ref()
            .is_some_and(|r| crate::engine_utils::is_process_alive(r.pid()));
        if alive {
            let same_mode = guard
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

    Ok(mgr.status_snapshot().await)
}

#[tauri::command]
pub async fn harness_stop_server(mgr: State<'_, HarnessManager>) -> Result<HarnessStatus, String> {
    mgr.shutdown().await;
    Ok(mgr.status_snapshot().await)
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
    tokio::spawn(async move {
        let mut req = reqwest::Client::new().post(&url).json(&body);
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
        guard.mcp_config = cfg.clone();
        if let Some(router) = guard.router.as_ref() {
            router.set_mcp_config(cfg);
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
pub async fn harness_list_seats(
    ctx: State<'_, AppContext>,
    mgr: State<'_, HarnessManager>,
) -> Result<Vec<SeatTarget>, String> {
    Ok(mgr.sync_seats_from_stack(&ctx.stack).await.0)
}

#[tauri::command]
pub async fn harness_thread_start(
    ctx: State<'_, AppContext>,
    mgr: State<'_, HarnessManager>,
    cwd: String,
    seat_id: String,
    sandbox: Option<String>,
    approval_policy: Option<String>,
) -> Result<Value, String> {
    mgr.sync_seats_from_stack(&ctx.stack).await;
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
    rpc.request("thread/fork", params).await
}

#[tauri::command]
pub async fn harness_thread_list(mgr: State<'_, HarnessManager>) -> Result<Value, String> {
    let rpc = mgr.active_rpc().await?;
    rpc.request("thread/list", json!({})).await
}

#[tauri::command]
pub async fn harness_thread_resume(
    ctx: State<'_, AppContext>,
    mgr: State<'_, HarnessManager>,
    thread_id: String,
) -> Result<Value, String> {
    mgr.sync_seats_from_stack(&ctx.stack).await;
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
    rpc.request("thread/archive", json!({ "threadId": thread_id }))
        .await
}

#[tauri::command]
pub async fn harness_thread_compact(
    mgr: State<'_, HarnessManager>,
    thread_id: String,
) -> Result<Value, String> {
    let rpc = mgr.active_rpc().await?;
    rpc.request("thread/compact/start", json!({ "threadId": thread_id }))
        .await
}

#[tauri::command]
pub async fn harness_turn_start(
    ctx: State<'_, AppContext>,
    mgr: State<'_, HarnessManager>,
    thread_id: String,
    prompt: String,
    seat_id: Option<String>,
    effort: Option<String>,
    images: Option<Vec<String>>,
) -> Result<Value, String> {
    mgr.sync_seats_from_stack(&ctx.stack).await;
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
    match rpc.request("turn/start", params.clone()).await {
        Ok(v) => Ok(v),
        Err(e) if e.contains("thread not found") => {
            rpc.request("thread/resume", json!({ "threadId": thread_id }))
                .await?;
            rpc.request("turn/start", params).await
        }
        Err(e) => Err(e),
    }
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
