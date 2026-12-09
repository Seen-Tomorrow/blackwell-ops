//! DEV-only standalone MCP hot-reload server (`npm run mcp:dev`).
//!
//! Listens on `127.0.0.1:17777` (override with `BLACKWELL_DEV_MCP_PORT`) and serves
//! the exact same `harness_bridge::mcp_fs` + `mcp_win` tools as the in-process Seat Router.
//!
//! When running in DEV, `blackwell-ops` automatically detects this port and routes
//! Codex's `[mcp_servers.blackwell]` here — so you can edit MCP tools and restart this
//! binary in ~2s without restarting Blackwell Ops or unloading GPU engines.
//! Completely compiled out in REL builds (`#[cfg(debug_assertions)]`).

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use harness_bridge::mcp_fs::{handle_mcp_with_config, McpToolsConfig};
use harness_bridge::seat_router::is_authorized_bearer;
use serde::Deserialize;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use tokio::net::TcpListener;

#[derive(Clone)]
struct DevState {
    workspace_root: Arc<RwLock<Option<PathBuf>>>,
    mcp_config: Arc<RwLock<McpToolsConfig>>,
    auth_token: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConfigPatch {
    workspace_root: Option<String>,
    mcp_fs: Option<bool>,
    mcp_win: Option<bool>,
    mcp_net: Option<bool>,
    mcp_web: Option<bool>,
    elevated: Option<bool>,
    read_only: Option<bool>,
    brave_api_key: Option<String>,
}

async fn handle_mcp(
    State(state): State<DevState>,
    headers: HeaderMap,
    Json(req): Json<Value>,
) -> Response {
    if !is_authorized_bearer(&headers, &state.auth_token) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let root = state.workspace_root.read().ok().and_then(|g| g.clone());
    let cfg = state.mcp_config.read().map(|g| g.clone()).unwrap_or_default();
    handle_mcp_with_config(req, root, cfg).await
}

async fn handle_config(
    State(state): State<DevState>,
    headers: HeaderMap,
    Json(patch): Json<ConfigPatch>,
) -> StatusCode {
    if !is_authorized_bearer(&headers, &state.auth_token) {
        return StatusCode::UNAUTHORIZED;
    }
    if let Some(root) = patch.workspace_root {
        if !root.trim().is_empty() {
            if let Ok(mut g) = state.workspace_root.write() {
                *g = Some(PathBuf::from(&root));
            }
            println!("[mcp_dev] workspace_root -> {root}");
        }
    }
    if patch.mcp_fs.is_some()
        || patch.mcp_win.is_some()
        || patch.mcp_net.is_some()
        || patch.mcp_web.is_some()
        || patch.elevated.is_some()
        || patch.read_only.is_some()
        || patch.brave_api_key.is_some()
    {
        if let Ok(mut g) = state.mcp_config.write() {
            if let Some(fs) = patch.mcp_fs {
                g.fs = fs;
            }
            if let Some(win) = patch.mcp_win {
                g.win = win;
            }
            if let Some(net) = patch.mcp_net {
                g.net = net;
            }
            if let Some(web) = patch.mcp_web {
                g.web = web;
            }
            if let Some(el) = patch.elevated {
                g.elevated = el;
            }
            if let Some(ro) = patch.read_only {
                g.read_only = ro;
            }
            if let Some(key) = patch.brave_api_key {
                g.brave_api_key = if key.trim().is_empty() { None } else { Some(key) };
            }
            println!(
                "[mcp_dev] mcp_config -> fs={}, win={}, net={}, web={}, elevated={}, read_only={}, brave_key={}",
                g.fs,
                g.win,
                g.net,
                g.web,
                g.elevated,
                g.read_only,
                g.brave_api_key.is_some()
            );
        }
    }
    StatusCode::NO_CONTENT
}

#[tokio::main]
async fn main() {
    let port: u16 = std::env::var("BLACKWELL_DEV_MCP_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(17777);

    // Ensure bundled src-tauri/bin/rg.exe is on PATH when launched via cargo run.
    let repo_bin = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(|p| p.join("src-tauri").join("bin"));
    if let Some(bin) = repo_bin.filter(|b| b.join("rg.exe").is_file()) {
        let mut paths = vec![bin];
        if let Some(existing) = std::env::var_os("PATH") {
            paths.extend(std::env::split_paths(&existing));
        }
        if let Ok(joined) = std::env::join_paths(paths) {
            std::env::set_var("PATH", joined);
        }
    }

    let auth_token = std::env::var("BLACKWELL_MCP_AUTH_TOKEN")
        .unwrap_or_default()
        .trim()
        .to_string();
    let default_root = std::env::current_dir().ok();
    let state = DevState {
        workspace_root: Arc::new(RwLock::new(default_root.clone())),
        mcp_config: Arc::new(RwLock::new(McpToolsConfig::default())),
        auth_token,
    };

    let app = Router::new()
        .route("/health", get(|| async { StatusCode::OK }))
        .route("/mcp", post(handle_mcp))
        .route("/_config", post(handle_config))
        .route(
            "/_shutdown",
            post(|State(state): State<DevState>, headers: HeaderMap| async move {
                if !is_authorized_bearer(&headers, &state.auth_token) {
                    return StatusCode::UNAUTHORIZED;
                }
                tokio::spawn(async {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    std::process::exit(0);
                });
                StatusCode::NO_CONTENT
            }),
        )
        .with_state(state);

    let addr = format!("127.0.0.1:{port}");
    let listener = TcpListener::bind(&addr)
        .await
        .unwrap_or_else(|e| panic!("mcp_dev bind {addr} failed: {e}"));
    println!("[mcp_dev] Listening on http://{addr}/mcp (default root: {:?})", default_root);
    println!("[mcp_dev] Ctrl+C to stop; restart anytime without restarting Blackwell Ops.");
    axum::serve(listener, app).await.unwrap();
}
