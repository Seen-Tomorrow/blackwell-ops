//! Embedded Codex (`codex-app-server`) harness + in-process Seat Router.

pub mod guard;
pub mod install;
pub mod rpc;
pub mod wire_log;

use crate::engine::AppContext;
use oym_gateway::seat_router::{start_seat_router, SeatRouterHandle, SeatTarget};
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
}

struct HarnessInner {
    router: Option<SeatRouterHandle>,
    rpc: Option<Arc<rpc::CodexRpcClient>>,
    last_max_threads: Option<usize>,
    last_context_window: Option<u64>,
    mcp_config: oym_gateway::mcp_fs::McpToolsConfig,
    dev_mcp_pid: Option<u32>,
    dev_mcp_elevated: bool,
    last_workspace_root: Option<String>,
}

pub struct HarnessManager {
    inner: Mutex<HarnessInner>,
    delete_guard: Arc<guard::DeleteGuard>,
}

impl HarnessManager {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(HarnessInner {
                router: None,
                rpc: None,
                last_max_threads: None,
                last_context_window: None,
                mcp_config: oym_gateway::mcp_fs::McpToolsConfig::default(),
                dev_mcp_pid: None,
                dev_mcp_elevated: false,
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
        if let Some(pid) = guard.dev_mcp_pid.take() {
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

    let router_port = {
        let mut guard = mgr.inner.lock().await;
        if guard.router.is_none() {
            let handle = start_seat_router().await?;
            handle.update_seats(seats);
            handle.set_mcp_config(guard.mcp_config.clone());
            guard.router = Some(handle);
        }
        guard.last_max_threads = Some(max_threads);
        guard.last_context_window = context_window;
        guard.router.as_ref().unwrap().port()
    };

    let codex_home =
        install::ensure_codex_home(router_port, &default_model, max_threads, context_window)?;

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
fn find_gateway_manifest() -> Result<std::path::PathBuf, String> {
    let mut dir = crate::config::app_root_dir();
    for _ in 0..6 {
        let candidate = dir.join("gateway").join("Cargo.toml");
        if candidate.is_file() {
            return Ok(candidate);
        }
        if let Some(parent) = dir.parent() {
            dir = parent.to_path_buf();
        } else {
            break;
        }
    }
    Err("Could not locate gateway/Cargo.toml from app_root_dir".to_string())
}

#[cfg(debug_assertions)]
async fn launch_dev_mcp_binary(
    app: &AppHandle,
    mgr: &HarnessManager,
    rebuild: bool,
    elevated: bool,
) -> Result<(), String> {
    let manifest = find_gateway_manifest()?;
    let gateway_dir = manifest
        .parent()
        .ok_or_else(|| "invalid gateway manifest path".to_string())?
        .to_path_buf();
    let mcp_exe = gateway_dir.join("target").join("debug").join("mcp_dev.exe");

    // Gracefully ask any running mcp_dev (even elevated!) to exit via POST /_shutdown
    // so non-elevated blackwell-ops doesn't hit ERROR_ACCESS_DENIED trying to kill it.
    let port: u16 = std::env::var("BLACKWELL_DEV_MCP_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(17777);
    let _ = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/_shutdown"))
        .timeout(std::time::Duration::from_millis(400))
        .send()
        .await;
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

    let mut cmd = if elevated {
        let gsudo = crate::sidecar_elevate::stage_gsudo(app)?;
        let mut c = std::process::Command::new(&gsudo);
        c.args(["--direct", "-w", "--loglevel", "Error"]).arg(&mcp_exe);
        c
    } else {
        std::process::Command::new(&mcp_exe)
    };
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
        guard.mcp_config.elevated = elevated;
        (guard.last_workspace_root.clone(), guard.mcp_config.clone())
    };
    sync_dev_mcp_sidecar(
        ws_root,
        Some(cfg.fs),
        Some(cfg.win),
        Some(cfg.net),
        Some(cfg.web),
        Some(elevated),
        cfg.brave_api_key.clone(),
    );
    crate::external_agents::emit_dbg(&format!(
        "[harness] DEV mcp_dev.exe started (pid={pid}, port={port}, elevated={elevated})"
    ));
    Ok(())
}

#[cfg(debug_assertions)]
fn sync_dev_mcp_sidecar(
    workspace_root: Option<String>,
    mcp_fs: Option<bool>,
    mcp_win: Option<bool>,
    mcp_net: Option<bool>,
    mcp_web: Option<bool>,
    elevated: Option<bool>,
    brave_api_key: Option<String>,
) {
    if let Some(base) = install::dev_mcp_base_url() {
        let body = json!({
            "workspaceRoot": workspace_root,
            "mcpFs": mcp_fs,
            "mcpWin": mcp_win,
            "mcpNet": mcp_net,
            "mcpWeb": mcp_web,
            "elevated": elevated,
            "braveApiKey": brave_api_key,
        });
        tokio::spawn(async move {
            let client = reqwest::Client::new();
            let _ = client.post(format!("{base}/_config")).json(&body).send().await;
        });
    }
}

#[cfg(not(debug_assertions))]
fn sync_dev_mcp_sidecar(
    _workspace_root: Option<String>,
    _mcp_fs: Option<bool>,
    _mcp_win: Option<bool>,
    _mcp_net: Option<bool>,
    _mcp_web: Option<bool>,
    _elevated: Option<bool>,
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
    brave_api_key: Option<String>,
) -> Result<HarnessStatus, String> {
    let web = mcp_web.unwrap_or(true);
    let clean_key = brave_api_key
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let elevated = {
        let mut guard = mgr.inner.lock().await;
        let cfg = oym_gateway::mcp_fs::McpToolsConfig {
            fs: mcp_fs,
            win: mcp_win,
            net: mcp_net,
            web,
            elevated: guard.mcp_config.elevated,
            brave_api_key: clean_key.clone(),
        };
        guard.mcp_config = cfg.clone();
        if let Some(router) = guard.router.as_ref() {
            router.set_mcp_config(cfg);
        }
        guard.mcp_config.elevated
    };
    sync_dev_mcp_sidecar(
        None,
        Some(mcp_fs),
        Some(mcp_win),
        Some(mcp_net),
        Some(web),
        Some(elevated),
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
            sync_dev_mcp_sidecar(Some(cwd.clone()), None, None, None, None, None, None);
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
    let allow = decision
        .get("action")
        .or_else(|| decision.get("decision"))
        .and_then(|v| v.as_str())
        == Some("accept");
    // Sticky decline: declining a destructive prompt locks further destructive retries for this turn.
    // Approving with `apply_to_turn = true` approves remaining Recycle Bin calls in this turn.
    if let Some(tid) = turn_id.as_deref() {
        if !allow || apply_to_turn == Some(true) {
            rpc.set_turn_recycle_override(tid, allow);
        }
    }
    rpc.respond_server_request(&request_id, decision)
}
