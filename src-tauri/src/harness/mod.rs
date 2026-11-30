//! Embedded Codex (`codex-app-server`) harness + in-process Seat Router.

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
}

struct HarnessInner {
    router: Option<SeatRouterHandle>,
    rpc: Option<Arc<rpc::CodexRpcClient>>,
    last_max_threads: Option<usize>,
}

pub struct HarnessManager {
    inner: Mutex<HarnessInner>,
}

impl HarnessManager {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(HarnessInner {
                router: None,
                rpc: None,
                last_max_threads: None,
            }),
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
        }
    }

    async fn sync_seats_from_stack(
        &self,
        stack: &Arc<Mutex<crate::engine_stack::EngineStack>>,
    ) -> (Vec<SeatTarget>, usize) {
        let entries = {
            let guard = stack.lock().await;
            guard.get_status()
        };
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
            if guard.last_max_threads != Some(max_threads) {
                let _ = install::ensure_codex_home(router.port(), &default_model, max_threads);
                guard.last_max_threads = Some(max_threads);
            }
        }
        (seats, planned_max_threads)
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

    let (seats, max_threads) = mgr.sync_seats_from_stack(&ctx.stack).await;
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
            guard.router = Some(handle);
        }
        guard.last_max_threads = Some(max_threads);
        guard.router.as_ref().unwrap().port()
    };

    let codex_home = install::ensure_codex_home(router_port, &default_model, max_threads)?;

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
        let client = rpc::CodexRpcClient::spawn(&install::binary_path(), &codex_home, want_elevated, app)?;
        if let Err(e) = client.handshake().await {
            client.stop().await;
            if want_elevated && !crate::engine_utils::is_process_alive(client.pid()) {
                return Err("Elevation cancelled (UAC declined) or failed to start elevated Codex server".to_string());
            }
            return Err(format!("codex-app-server handshake failed: {e}"));
        }
        let mut guard = mgr.inner.lock().await;
        guard.rpc = Some(client);
    }

    Ok(mgr.status_snapshot().await)
}

#[tauri::command]
pub async fn harness_stop_server(mgr: State<'_, HarnessManager>) -> Result<HarnessStatus, String> {
    mgr.shutdown().await;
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
    let rpc = mgr.active_rpc().await?;
    rpc.request(
        "thread/start",
        json!({
            "cwd": cwd,
            "model": seat_id,
            "sandbox": sandbox.unwrap_or_else(|| "danger-full-access".to_string()),
            "approvalPolicy": approval_policy.unwrap_or_else(|| "never".to_string()),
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
) -> Result<(), String> {
    let rpc = mgr.active_rpc().await?;
    rpc.respond_server_request(&request_id, decision)
}
