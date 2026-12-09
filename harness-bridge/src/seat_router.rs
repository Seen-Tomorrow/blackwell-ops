//! In-process HTTP Seat Router for the embedded Codex harness.
//!
//! Binds `127.0.0.1:0` and exposes `/v1/models` and `/v1/responses`, routing
//! each request's `model` field (`seat:<slot_idx>`, `seat:<alias>`, `<alias>`,
//! or `"default"`) to the matching live `llama-server` port.

use axum::{
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, Request, State},
    http::{header::AUTHORIZATION, HeaderMap, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use futures_util::StreamExt;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;
use tokio::sync::oneshot;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeatTarget {
    pub seat_id: String,
    pub alias: String,
    pub port: u16,
    pub upstream_model: String,
    pub role: String,
    pub slot_idx: usize,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub parallel: usize,
}

#[derive(Clone)]
struct RouterState {
    seats: Arc<RwLock<Vec<SeatTarget>>>,
    workspace_root: Arc<RwLock<Option<std::path::PathBuf>>>,
    mcp_config: Arc<RwLock<crate::mcp_fs::McpToolsConfig>>,
    auth_token: String,
    client: reqwest::Client,
}

pub struct SeatRouterHandle {
    port: u16,
    auth_token: String,
    seats: Arc<RwLock<Vec<SeatTarget>>>,
    workspace_root: Arc<RwLock<Option<std::path::PathBuf>>>,
    mcp_config: Arc<RwLock<crate::mcp_fs::McpToolsConfig>>,
    shutdown_tx: Mutex<Option<oneshot::Sender<()>>>,
}

pub fn generate_session_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

pub fn is_authorized_bearer(headers: &HeaderMap, expected: &str) -> bool {
    if expected.is_empty() {
        return true;
    }
    let Some(raw) = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let Some(token) = raw.strip_prefix("Bearer ").or_else(|| raw.strip_prefix("bearer ")) else {
        return false;
    };
    let a = token.trim().as_bytes();
    let b = expected.as_bytes();
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

async fn require_router_auth(
    State(state): State<RouterState>,
    req: Request,
    next: Next,
) -> Response {
    if !is_authorized_bearer(req.headers(), &state.auth_token) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    next.run(req).await
}

impl SeatRouterHandle {
    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn auth_token(&self) -> &str {
        &self.auth_token
    }

    pub fn update_seats(&self, seats: Vec<SeatTarget>) {
        if let Ok(mut guard) = self.seats.write() {
            *guard = seats;
        }
    }

    pub fn set_workspace_root(&self, root: std::path::PathBuf) {
        if let Ok(mut guard) = self.workspace_root.write() {
            *guard = Some(root);
        }
    }

    pub fn set_mcp_config(&self, cfg: crate::mcp_fs::McpToolsConfig) {
        if let Ok(mut guard) = self.mcp_config.write() {
            *guard = cfg;
        }
    }

    pub fn resolve(&self, requested_model: &str) -> Option<SeatTarget> {
        let guard = self.seats.read().ok()?;
        resolve_seat(&guard, requested_model)
    }

    pub fn shutdown(&self) {
        if let Ok(mut guard) = self.shutdown_tx.lock() {
            if let Some(tx) = guard.take() {
                let _ = tx.send(());
            }
        }
    }
}

pub fn resolve_seat(seats: &[SeatTarget], requested_model: &str) -> Option<SeatTarget> {
    if seats.is_empty() {
        return None;
    }
    let req = requested_model.trim();
    if req.is_empty() || req.eq_ignore_ascii_case("default") {
        return seats
            .iter()
            .find(|s| s.role.eq_ignore_ascii_case("brain"))
            .or_else(|| seats.first())
            .cloned();
    }

    if req.eq_ignore_ascii_case("seat:worker") {
        return seats
            .iter()
            .find(|s| s.role.eq_ignore_ascii_case("worker"))
            .or_else(|| seats.first())
            .cloned();
    }

    if req.eq_ignore_ascii_case("seat:brain") {
        return seats
            .iter()
            .find(|s| s.role.eq_ignore_ascii_case("brain"))
            .or_else(|| seats.first())
            .cloned();
    }

    if let Some(found) = seats.iter().find(|s| s.seat_id.eq_ignore_ascii_case(req)) {
        return Some(found.clone());
    }

    if let Some(stripped) = req.strip_prefix("seat:").or_else(|| req.strip_prefix("SEAT:")) {
        if let Some(found) = seats.iter().find(|s| s.alias.eq_ignore_ascii_case(stripped)) {
            return Some(found.clone());
        }
    }

    if let Some(found) = seats.iter().find(|s| s.alias.eq_ignore_ascii_case(req)) {
        return Some(found.clone());
    }

    None
}

pub async fn start_seat_router() -> Result<SeatRouterHandle, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("seat router bind: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("seat router local_addr: {e}"))?
        .port();

    let seats = Arc::new(RwLock::new(Vec::new()));
    let workspace_root: Arc<RwLock<Option<std::path::PathBuf>>> = Arc::new(RwLock::new(None));
    let mcp_config = Arc::new(RwLock::new(crate::mcp_fs::McpToolsConfig::default()));
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|e| format!("seat router http client: {e}"))?;

    let auth_token = generate_session_token();
    let state = RouterState {
        seats: seats.clone(),
        workspace_root: workspace_root.clone(),
        mcp_config: mcp_config.clone(),
        auth_token: auth_token.clone(),
        client,
    };

    let app = Router::new()
        .route("/v1/models", get(handle_models))
        .route("/v1/responses", post(handle_responses))
        .route("/mcp", post(handle_mcp_route))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_router_auth,
        ))
        .layer(DefaultBodyLimit::disable())
        .with_state(state);

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

    tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await;
    });

    Ok(SeatRouterHandle {
        port,
        auth_token,
        seats,
        workspace_root,
        mcp_config,
        shutdown_tx: Mutex::new(Some(shutdown_tx)),
    })
}

#[derive(Clone)]
struct LoopbackMcpState {
    workspace_root: Arc<RwLock<Option<std::path::PathBuf>>>,
    mcp_config: Arc<RwLock<crate::mcp_fs::McpToolsConfig>>,
    auth_token: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoopbackMcpConfigPatch {
    workspace_root: Option<String>,
    mcp_fs: Option<bool>,
    mcp_win: Option<bool>,
    mcp_net: Option<bool>,
    mcp_web: Option<bool>,
    elevated: Option<bool>,
    read_only: Option<bool>,
    brave_api_key: Option<String>,
}

async fn loopback_mcp_handle(
    State(state): State<LoopbackMcpState>,
    headers: HeaderMap,
    Json(req): Json<Value>,
) -> Response {
    if !is_authorized_bearer(&headers, &state.auth_token) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let root = state.workspace_root.read().ok().and_then(|g| g.clone());
    let cfg = state.mcp_config.read().map(|g| g.clone()).unwrap_or_default();
    crate::mcp_fs::handle_mcp_with_config(req, root, cfg).await
}

async fn loopback_mcp_config(
    State(state): State<LoopbackMcpState>,
    headers: HeaderMap,
    Json(patch): Json<LoopbackMcpConfigPatch>,
) -> StatusCode {
    if !is_authorized_bearer(&headers, &state.auth_token) {
        return StatusCode::UNAUTHORIZED;
    }
    if let Some(root) = patch.workspace_root {
        if !root.trim().is_empty() {
            if let Ok(mut g) = state.workspace_root.write() {
                *g = Some(std::path::PathBuf::from(&root));
            }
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
        }
    }
    StatusCode::NO_CONTENT
}

async fn loopback_mcp_shutdown(
    State(state): State<LoopbackMcpState>,
    headers: HeaderMap,
) -> StatusCode {
    if !is_authorized_bearer(&headers, &state.auth_token) {
        return StatusCode::UNAUTHORIZED;
    }
    tokio::spawn(async {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        std::process::exit(0);
    });
    StatusCode::NO_CONTENT
}

/// Serve the authenticated MCP endpoint on `127.0.0.1:<port>` (used by elevated REL MCP sidecar).
pub async fn serve_mcp_loopback(
    port: u16,
    auth_token: String,
    default_root: Option<std::path::PathBuf>,
) -> Result<(), String> {
    let state = LoopbackMcpState {
        workspace_root: Arc::new(RwLock::new(default_root)),
        mcp_config: Arc::new(RwLock::new(crate::mcp_fs::McpToolsConfig::default())),
        auth_token,
    };
    let app = Router::new()
        .route("/health", get(|| async { StatusCode::OK }))
        .route("/mcp", post(loopback_mcp_handle))
        .route("/_config", post(loopback_mcp_config))
        .route("/_shutdown", post(loopback_mcp_shutdown))
        .with_state(state);

    let addr = format!("127.0.0.1:{port}");
    let listener = TcpListener::bind(&addr)
        .await
        .map_err(|e| format!("mcp loopback bind {addr}: {e}"))?;
    axum::serve(listener, app)
        .await
        .map_err(|e| format!("mcp loopback serve: {e}"))
}

async fn handle_mcp_route(
    State(state): State<RouterState>,
    Json(req): Json<Value>,
) -> Response {
    let default_root = state.workspace_root.read().ok().and_then(|g| g.clone());
    let mcp_cfg = state
        .mcp_config
        .read()
        .map(|g| g.clone())
        .unwrap_or_default();
    crate::mcp_fs::handle_mcp_with_config(req, default_root, mcp_cfg).await
}

async fn handle_models(State(state): State<RouterState>) -> Json<Value> {
    let list: Vec<Value> = state
        .seats
        .read()
        .map(|s| {
            s.iter()
                .map(|seat| {
                    json!({
                        "id": seat.seat_id,
                        "object": "model",
                        "owned_by": "blackwell-ops",
                        "alias": seat.alias,
                        "role": seat.role,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    Json(json!({
        "object": "list",
        "data": list,
    }))
}

fn value_has_image(v: &Value) -> bool {
    match v {
        Value::Array(arr) => arr.iter().any(value_has_image),
        Value::Object(map) => {
            if let Some(t) = map.get("type").and_then(|x| x.as_str()) {
                if matches!(t, "input_image" | "image" | "image_url") {
                    return true;
                }
            }
            map.values().any(value_has_image)
        }
        _ => false,
    }
}

pub fn request_contains_image(body: &Value) -> bool {
    body.get("input").is_some_and(value_has_image)
}

fn normalize_user_content_parts(obj: &mut serde_json::Map<String, Value>) {
    let is_user = obj
        .get("role")
        .and_then(|r| r.as_str())
        .is_some_and(|r| r.eq_ignore_ascii_case("user"));
    if !is_user {
        return;
    }
    if let Some(parts) = obj.get_mut("content").and_then(|c| c.as_array_mut()) {
        let mut out: Vec<Value> = Vec::with_capacity(parts.len());
        for part in parts.drain(..) {
            let Some(p_obj) = part.as_object() else {
                continue;
            };
            let p_type = p_obj.get("type").and_then(|t| t.as_str()).unwrap_or("");
            if matches!(p_type, "input_image" | "input_file") {
                out.push(part);
                continue;
            }
            let text_val = p_obj
                .get("text")
                .or_else(|| p_obj.get("encrypted_content"))
                .or_else(|| p_obj.get("refusal"))
                .or_else(|| p_obj.get("summary"))
                .or_else(|| p_obj.get("message"))
                .or_else(|| p_obj.get("content"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(t) = text_val {
                out.push(json!({ "type": "input_text", "text": t }));
            }
        }
        if out.is_empty() {
            obj.insert("content".to_string(), Value::String(String::new()));
        } else {
            *parts = out;
        }
    }
}

/// Rewrite any non-initial `system` / `developer` message in `input[]` to `user`
/// so strict Jinja chat templates ("System message must be at the beginning")
/// never throw HTTP 500 on mid-conversation developer/environment injections,
/// and flatten `type: "namespace"` tool groups (e.g. `collaboration` with
/// `spawn_agent`, `wait_agent`, etc.) into top-level `function` tools that
/// `llama-server` understands.
pub fn normalize_responses_input(body: &mut Value) -> HashMap<String, String> {
    let mut ns_map = HashMap::new();
    if let Some(items) = body.get_mut("input").and_then(|v| v.as_array_mut()) {
        let mut sanitized: Vec<Value> = Vec::with_capacity(items.len());
        for (idx, mut item) in items.drain(..).enumerate() {
            if let Some(obj) = item.as_object_mut() {
                obj.remove("namespace");

                if !obj.contains_key("type") {
                    if obj.contains_key("role") {
                        obj.insert("type".to_string(), Value::String("message".to_string()));
                    } else if obj.contains_key("call_id") && obj.contains_key("output") {
                        obj.insert(
                            "type".to_string(),
                            Value::String("function_call_output".to_string()),
                        );
                    } else if obj.contains_key("call_id") && obj.contains_key("arguments") {
                        obj.insert("type".to_string(), Value::String("function_call".to_string()));
                    }
                }

                let item_type = obj.get("type").and_then(|t| t.as_str()).unwrap_or("");
                if !matches!(
                    item_type,
                    "message" | "function_call" | "function_call_output" | "reasoning"
                ) {
                    let payload = obj
                        .get("content")
                        .or_else(|| obj.get("text"))
                        .or_else(|| obj.get("message"))
                        .or_else(|| obj.get("summary"))
                        .cloned();
                    let has_payload = match &payload {
                        Some(Value::String(s)) => !s.trim().is_empty(),
                        Some(Value::Array(a)) => !a.is_empty(),
                        _ => false,
                    };
                    if has_payload {
                        if item_type != "agent_message" {
                            log::debug!(
                                "[seat-router] Converting custom input item type='{item_type}' to user message"
                            );
                        }
                        let content_val = match payload.unwrap() {
                            Value::String(s) => Value::String(s),
                            Value::Array(a) => Value::Array(a),
                            other => Value::String(other.to_string()),
                        };
                        let mut msg = json!({
                            "type": "message",
                            "role": "user",
                            "content": content_val,
                        });
                        if let Some(m_obj) = msg.as_object_mut() {
                            normalize_user_content_parts(m_obj);
                        }
                        sanitized.push(msg);
                    } else {
                        log::debug!("[seat-router] Dropping empty unsupported input item type='{item_type}'");
                    }
                    continue;
                }

                if idx > 0 {
                    let is_sys = obj
                        .get("role")
                        .and_then(|r| r.as_str())
                        .is_some_and(|r| {
                            r.eq_ignore_ascii_case("system")
                                || r.eq_ignore_ascii_case("developer")
                        });
                    if is_sys {
                        obj.insert("role".to_string(), Value::String("user".to_string()));
                    }
                }
                normalize_user_content_parts(obj);
            }
            sanitized.push(item);
        }
        *items = sanitized;
    }

    if let Some(tools) = body.get_mut("tools").and_then(|v| v.as_array_mut()) {
        let mut flat: Vec<Value> = Vec::with_capacity(tools.len() + 6);
        for tool in tools.drain(..) {
            let t_type = tool.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if t_type == "namespace" {
                let ns_name = tool
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if let Some(inner) = tool.get("tools").and_then(|v| v.as_array()) {
                    for item in inner {
                        if !ns_name.is_empty() {
                            if let Some(fn_name) = item.get("name").and_then(|v| v.as_str()) {
                                ns_map.insert(fn_name.to_string(), ns_name.clone());
                            }
                        }
                        flat.push(item.clone());
                    }
                }
            } else if t_type == "web_search" {
                continue;
            } else {
                flat.push(tool);
            }
        }
        *tools = flat;
    }
    ns_map
}

fn inject_namespaces_in_value(v: &mut Value, ns_map: &HashMap<String, String>) -> bool {
    let mut changed = false;
    match v {
        Value::Array(arr) => {
            for item in arr {
                if inject_namespaces_in_value(item, ns_map) {
                    changed = true;
                }
            }
        }
        Value::Object(map) => {
            let is_fn_call = map
                .get("type")
                .and_then(|t| t.as_str())
                .is_some_and(|t| t == "function_call");
            if is_fn_call && !map.contains_key("namespace") {
                if let Some(name) = map.get("name").and_then(|n| n.as_str()) {
                    if let Some(ns) = ns_map.get(name) {
                        map.insert("namespace".to_string(), Value::String(ns.clone()));
                        changed = true;
                    }
                }
            }
            for val in map.values_mut() {
                if inject_namespaces_in_value(val, ns_map) {
                    changed = true;
                }
            }
        }
        _ => {}
    }
    changed
}

pub fn rewrite_sse_line_namespaces(line: &str, ns_map: &HashMap<String, String>) -> String {
    if !line.starts_with("data:") || !line.contains("function_call") {
        return line.to_string();
    }
    let rest = line[5..].trim_start();
    if rest.is_empty() || rest == "[DONE]" {
        return line.to_string();
    }
    let Ok(mut val) = serde_json::from_str::<Value>(rest) else {
        return line.to_string();
    };
    if inject_namespaces_in_value(&mut val, ns_map) {
        if let Ok(serialized) = serde_json::to_string(&val) {
            return format!("data: {serialized}");
        }
    }
    line.to_string()
}

async fn handle_responses(
    State(state): State<RouterState>,
    Json(mut body): Json<Value>,
) -> Response {
    let requested = body
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("default")
        .to_string();

    let target = {
        let guard = match state.seats.read() {
            Ok(g) => g,
            Err(_) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": { "message": "seat table lock poisoned" } })),
                )
                    .into_response();
            }
        };
        resolve_seat(&guard, &requested)
    };

    let Some(seat) = target else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "error": {
                    "message": format!("No running ENDPOINT seat matches '{requested}'"),
                    "type": "seat_unavailable",
                }
            })),
        )
            .into_response();
    };

    if request_contains_image(&body) && !seat.vision {
        log::warn!(
            "[seat-router] Rejected image request on non-vision seat '{}' (port {})",
            seat.alias,
            seat.port
        );
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": {
                    "message": format!(
                        "Vision is not enabled on seat '{}' — enable VISION (mmproj) on this engine in OPS.",
                        seat.alias
                    ),
                    "type": "invalid_request_error",
                    "code": "vision_not_enabled",
                }
            })),
        )
            .into_response();
    }

    if let Some(obj) = body.as_object_mut() {
        obj.insert("model".to_string(), Value::String(seat.upstream_model.clone()));
    }
    let ns_map = normalize_responses_input(&mut body);

    let url = format!("http://127.0.0.1:{}/v1/responses", seat.port);
    let upstream = match state.client.post(&url).json(&body).send().await {
        Ok(r) => r,
        Err(e) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({
                    "error": {
                        "message": format!("Upstream seat {} (port {}) error: {e}", seat.seat_id, seat.port),
                        "type": "upstream_error",
                    }
                })),
            )
                .into_response();
        }
    };

    let status = StatusCode::from_u16(upstream.status().as_u16())
        .unwrap_or(StatusCode::BAD_GATEWAY);

    if !status.is_success() {
        let err_text = upstream.text().await.unwrap_or_default();
        let lower = err_text.to_ascii_lowercase();
        let is_transient = status == StatusCode::SERVICE_UNAVAILABLE
            || lower.contains("loading model")
            || lower.contains("unavailable");
        if status == StatusCode::INTERNAL_SERVER_ERROR && !is_transient {
            let parsed_msg = serde_json::from_str::<Value>(&err_text)
                .ok()
                .and_then(|v| v.get("error")?.get("message")?.as_str().map(|s| s.to_string()))
                .unwrap_or_else(|| err_text.chars().take(300).collect());
            log::warn!(
                "[seat-router] Converting upstream 500 on '{}' (port {}) to 400: {}",
                seat.alias,
                seat.port,
                parsed_msg
            );
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": {
                        "message": parsed_msg,
                        "type": "invalid_request_error",
                    }
                })),
            )
                .into_response();
        }
        let mut resp = Response::new(Body::from(err_text));
        *resp.status_mut() = status;
        return resp;
    }

    let content_type = upstream
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| HeaderValue::from_str(s).ok());

    let is_sse = content_type
        .as_ref()
        .and_then(|ct| ct.to_str().ok())
        .is_some_and(|s| s.to_ascii_lowercase().contains("text/event-stream"));

    let body = if !ns_map.is_empty() && is_sse {
        let ns_arc = Arc::new(ns_map);
        let byte_stream = upstream.bytes_stream();
        let rewritten = futures_util::stream::unfold(
            (byte_stream, Vec::<u8>::new(), ns_arc, false),
            |(mut stream, mut buf, ns, done)| async move {
                if done {
                    return None;
                }
                loop {
                    if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                        let line_bytes: Vec<u8> = buf.drain(..=pos).collect();
                        let raw_str = String::from_utf8_lossy(&line_bytes[..line_bytes.len() - 1]);
                        let raw_line = raw_str.trim_end_matches('\r');
                        let out_line = rewrite_sse_line_namespaces(raw_line, &ns);
                        let chunk = Bytes::from(format!("{out_line}\n"));
                        return Some((Ok::<Bytes, std::io::Error>(chunk), (stream, buf, ns, false)));
                    }
                    match stream.next().await {
                        Some(Ok(bytes)) => {
                            buf.extend_from_slice(&bytes);
                        }
                        Some(Err(e)) => {
                            return Some((
                                Err(std::io::Error::other(e.to_string())),
                                (stream, buf, ns, true),
                            ));
                        }
                        None => {
                            if buf.is_empty() {
                                return None;
                            }
                            let raw_str = String::from_utf8_lossy(&buf);
                            let raw_line = raw_str.trim_end_matches('\r');
                            let out_line = rewrite_sse_line_namespaces(raw_line, &ns);
                            buf.clear();
                            let chunk = Bytes::from(out_line);
                            return Some((Ok(chunk), (stream, buf, ns, true)));
                        }
                    }
                }
            },
        );
        Body::from_stream(rewritten)
    } else {
        Body::from_stream(upstream.bytes_stream())
    };

    let mut resp = Response::new(body);
    *resp.status_mut() = status;
    if let Some(ct) = content_type {
        resp.headers_mut().insert(axum::http::header::CONTENT_TYPE, ct);
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_seats() -> Vec<SeatTarget> {
        vec![
            SeatTarget {
                seat_id: "seat:0".into(),
                alias: "BRAIN".into(),
                port: 8888,
                upstream_model: "BRAIN".into(),
                role: "brain".into(),
                slot_idx: 0,
                vision: false,
                parallel: 1,
            },
            SeatTarget {
                seat_id: "seat:1".into(),
                alias: "WORKER".into(),
                port: 8889,
                upstream_model: "WORKER".into(),
                role: "worker".into(),
                slot_idx: 1,
                vision: true,
                parallel: 4,
            },
        ]
    }

    #[test]
    fn resolve_by_seat_id_alias_and_default() {
        let seats = sample_seats();
        assert_eq!(resolve_seat(&seats, "seat:1").unwrap().port, 8889);
        assert_eq!(resolve_seat(&seats, "seat:WORKER").unwrap().port, 8889);
        assert_eq!(resolve_seat(&seats, "worker").unwrap().port, 8889);
        assert_eq!(resolve_seat(&seats, "default").unwrap().port, 8888);
        assert!(resolve_seat(&seats, "seat:99").is_none());
    }

    #[test]
    fn detects_image_inputs_in_responses_body() {
        let text_only = json!({
            "model": "seat:0",
            "input": [{ "role": "user", "content": [{ "type": "input_text", "text": "hi" }] }]
        });
        assert!(!request_contains_image(&text_only));

        let with_img = json!({
            "model": "seat:0",
            "input": [{ "role": "user", "content": [{ "type": "input_image", "image_url": "data:image/png;base64,abc" }] }]
        });
        assert!(request_contains_image(&with_img));
    }

    #[test]
    fn rewrites_non_initial_system_and_developer_roles_to_user() {
        let mut body = json!({
            "input": [
                { "role": "developer", "content": "sys" },
                { "role": "user", "content": "hi" },
                { "role": "developer", "content": "mid-turn ctx" },
                { "role": "system", "content": "another" }
            ]
        });
        normalize_responses_input(&mut body);
        let arr = body["input"].as_array().unwrap();
        assert_eq!(arr[0]["role"], "developer");
        assert_eq!(arr[1]["role"], "user");
        assert_eq!(arr[2]["role"], "user");
        assert_eq!(arr[3]["role"], "user");
    }

    #[test]
    fn flattens_namespace_tools_and_strips_web_search() {
        let mut body = json!({
            "tools": [
                { "type": "function", "name": "exec_command" },
                {
                    "type": "namespace",
                    "name": "collaboration",
                    "tools": [
                        { "type": "function", "name": "spawn_agent" },
                        { "type": "function", "name": "wait_agent" }
                    ]
                },
                { "type": "web_search" }
            ]
        });
        let ns_map = normalize_responses_input(&mut body);
        let names: Vec<&str> = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert_eq!(names, vec!["exec_command", "spawn_agent", "wait_agent"]);
        assert_eq!(ns_map.get("spawn_agent").map(String::as_str), Some("collaboration"));

        let sse = r#"data: {"type":"response.output_item.done","item":{"type":"function_call","name":"spawn_agent","arguments":"{}"}}"#;
        let rewritten = rewrite_sse_line_namespaces(sse, &ns_map);
        assert!(rewritten.contains(r#""namespace":"collaboration""#));

        let delta = r#"data: {"type":"response.output_text.delta","delta":"hi"}"#;
        assert_eq!(rewrite_sse_line_namespaces(delta, &ns_map), delta);
    }

    #[test]
    fn sanitizes_input_items_and_drops_unsupported_types() {
        let mut body = json!({
            "input": [
                { "role": "developer", "content": "sys" },
                { "type": "function_call", "name": "spawn_agent", "namespace": "collaboration", "call_id": "c1", "arguments": "{}" },
                { "type": "ghost_snapshot", "data": {} },
                { "type": "subagent_notification", "content": [{ "type": "text", "text": "Analyze files" }, { "type": "summary_text", "summary": "hi" }, { "type": "unknown_meta" }, { "type": "input_image", "image_url": "data:image/png;base64,a" }] },
                { "type": "function_call_output", "call_id": "c1", "output": "ok" }
            ]
        });
        normalize_responses_input(&mut body);
        let arr = body["input"].as_array().unwrap();
        assert_eq!(arr.len(), 4);
        assert_eq!(arr[0]["type"], "message");
        assert!(arr[1].get("namespace").is_none());
        assert_eq!(arr[2]["type"], "message");
        assert_eq!(arr[2]["role"], "user");
        assert_eq!(arr[2]["content"][0]["type"], "input_text");
        assert_eq!(arr[2]["content"][1]["type"], "input_text");
        assert_eq!(arr[2]["content"][1]["text"], "hi");
        assert_eq!(arr[2]["content"][2]["type"], "input_image");
        assert_eq!(arr[3]["type"], "function_call_output");

        let mut spawn_body = json!({
            "input": [{
                "type": "agent_message",
                "author": "/root",
                "recipient": "/root/w1",
                "content": [
                    { "type": "input_text", "text": "Message Type: NEW_TASK\nPayload:\n" },
                    { "type": "encrypted_content", "encrypted_content": "ECHO_SECRET_NONCE_42" }
                ]
            }]
        });
        normalize_responses_input(&mut spawn_body);
        let parts = spawn_body["input"][0]["content"].as_array().unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[1]["type"], "input_text");
        assert_eq!(parts[1]["text"], "ECHO_SECRET_NONCE_42");
    }

    #[test]
    fn sse_byte_buffer_preserves_split_multibyte_utf8() {
        let mut buf: Vec<u8> = Vec::new();
        let line = "data: {\"delta\":\"🔥\"}\n".as_bytes();
        // Split right inside the 4-byte UTF-8 emoji sequence.
        let split = line.len() - 4;
        buf.extend_from_slice(&line[..split]);
        assert!(buf.iter().position(|&b| b == b'\n').is_none());
        buf.extend_from_slice(&line[split..]);
        let pos = buf.iter().position(|&b| b == b'\n').unwrap();
        let line_bytes: Vec<u8> = buf.drain(..=pos).collect();
        let decoded = String::from_utf8_lossy(&line_bytes[..line_bytes.len() - 1]).into_owned();
        assert!(!decoded.contains('\u{FFFD}'));
        assert!(decoded.contains("🔥"));
    }
}
