//! JSON-RPC 2.0 stdio client for `codex-app-server`.
//!
//! Uses `std::process::Command` + `CREATE_NO_WINDOW` + `Stdio::piped()` with OS
//! threads for stdin/stdout/stderr (never `tokio::process` + `CREATE_NO_WINDOW`).

use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use tauri::{AppHandle, Emitter};
use tokio::sync::oneshot;

pub struct CodexRpcClient {
    pid: u32,
    elevated: bool,
    stopping: Arc<AtomicBool>,
    stdin_tx: Mutex<Option<mpsc::Sender<String>>>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>,
    pending_server_requests: Arc<Mutex<HashMap<String, (Value, Option<String>)>>>,
    turn_recycle_override: Arc<Mutex<HashMap<String, bool>>>,
    active_turns: Arc<Mutex<HashSet<String>>>,
    next_id: AtomicU64,
}

impl CodexRpcClient {
    pub fn spawn(
        binary: &Path,
        codex_home: &Path,
        elevated: bool,
        router_token: &str,
        mcp_token: &str,
        guard: Arc<super::guard::DeleteGuard>,
        app_handle: AppHandle,
    ) -> Result<Arc<Self>, String> {
        let mut cmd = if elevated {
            let gsudo = crate::sidecar_elevate::stage_gsudo(&app_handle)?;
            let mut c = Command::new(&gsudo);
            c.args(["--direct", "-w", "--loglevel", "Error"]).arg(binary);
            c
        } else {
            Command::new(binary)
        };
        crate::engine_utils::apply_create_no_window(&mut cmd);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env_remove("OPENAI_API_KEY")
            .env_remove("CODEX_API_KEY")
            .env("CODEX_HOME", codex_home)
            .env("LOCAL_LLAMA_API_KEY", router_token)
            .env("BLACKWELL_MCP_TOKEN", mcp_token);

        // Prepend bundled {app_root}/bin (rg.exe, 7z.exe, gsudo.exe) and git/cmd to PATH
        // so Codex's shell always has fast ripgrep + git even on bare Windows boxes.
        let bin_dir = crate::config::app_root_dir().join("bin");
        let mut path_parts: Vec<std::path::PathBuf> = Vec::new();
        if bin_dir.is_dir() {
            path_parts.push(bin_dir.clone());
            let git_cmd = bin_dir.join("git").join("cmd");
            if git_cmd.is_dir() {
                path_parts.push(git_cmd);
            }
        }
        if !path_parts.is_empty() {
            if let Some(existing) = std::env::var_os("PATH") {
                path_parts.extend(std::env::split_paths(&existing));
            }
            if let Ok(joined) = std::env::join_paths(path_parts) {
                cmd.env("PATH", joined);
            }
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("spawn codex-app-server: {e}"))?;
        let pid = child.id();
        crate::engine_job::assign_harness_pid_to_job(pid, "codex-app-server");

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "codex-app-server stdin missing".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "codex-app-server stdout missing".to_string())?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| "codex-app-server stderr missing".to_string())?;

        let (stdin_tx, stdin_rx) = mpsc::channel::<String>();
        let pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let pending_server_requests: Arc<Mutex<HashMap<String, (Value, Option<String>)>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let turn_recycle_override: Arc<Mutex<HashMap<String, bool>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let active_turns: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));
        let stopping = Arc::new(AtomicBool::new(false));

        std::thread::Builder::new()
            .name("codex-rpc-stdin".into())
            .spawn(move || {
                let mut writer = BufWriter::new(stdin);
                while let Ok(line) = stdin_rx.recv() {
                    if writer.write_all(line.as_bytes()).is_err() {
                        break;
                    }
                    if writer.write_all(b"\n").is_err() {
                        break;
                    }
                    if writer.flush().is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| format!("spawn stdin thread: {e}"))?;

        let pending_out = pending.clone();
        let server_reqs_out = pending_server_requests.clone();
        let turn_override_out = turn_recycle_override.clone();
        let active_turns_out = active_turns.clone();
        let stopping_out = stopping.clone();
        let auto_tx = stdin_tx.clone();
        let app_out = app_handle.clone();
        std::thread::Builder::new()
            .name("codex-rpc-stdout".into())
            .spawn(move || {
                let reader = BufReader::new(stdout);
                let mut req_seq: u64 = 0;
                for line in reader.lines() {
                    let Ok(line) = line else { break };
                    if line.trim().is_empty() {
                        continue;
                    }
                    super::wire_log::log_line("rpc-out", &line);
                    let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                        crate::external_agents::emit_dbg(&format!(
                            "[harness] non-json stdout: {line}"
                        ));
                        continue;
                    };

                    let has_result_or_err =
                        msg.get("result").is_some() || msg.get("error").is_some();
                    if let Some(id_val) = msg.get("id") {
                        if has_result_or_err {
                            if let Some(id_num) = id_val.as_u64() {
                                if let Some(tx) = pending_out.lock().remove(&id_num) {
                                    let _ = tx.send(msg);
                                }
                            }
                            continue;
                        }
                        if let Some(method_str) = msg.get("method").and_then(|m| m.as_str()) {
                            let mut params_val =
                                msg.get("params").cloned().unwrap_or_else(|| json!({}));

                            if method_str == "mcpServer/elicitation/request" {
                                let meta = params_val.get("_meta");
                                let tool_name = meta
                                    .and_then(|m| m.get("tool_name"))
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                if tool_name == "win_run_batch" {
                                    let tp_val = meta
                                        .and_then(|m| m.get("tool_params"))
                                        .cloned()
                                        .unwrap_or_else(|| json!({}));
                                    let mode = guard.mode();
                                    let turn_id = params_val
                                        .get("turnId")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("");
                                    let turn_declined = !turn_id.is_empty()
                                        && turn_override_out.lock().get(turn_id) == Some(&false);
                                    let tamper = guard.check_win_run_batch_tamper(&tp_val);
                                    let destructive = guard.check_win_run_batch_cmds(&tp_val);

                                    let hard_block: Option<(String, String)> =
                                        if let Some(r) = tamper {
                                            let preview = tp_val
                                                .get("cmds")
                                                .and_then(|v| v.as_array())
                                                .map(|a| {
                                                    a.iter()
                                                        .filter_map(|v| v.as_str())
                                                        .collect::<Vec<_>>()
                                                        .join(" ; ")
                                                })
                                                .filter(|s| !s.is_empty())
                                                .unwrap_or_else(|| {
                                                    "blackwell.win_run_batch".to_string()
                                                });
                                            Some((r, preview))
                                        } else if mode == super::guard::DeleteGuardMode::ReadOnly {
                                            Some((
                                                "Read-Only mode (win_run_batch disabled)"
                                                    .to_string(),
                                                "blackwell.win_run_batch".to_string(),
                                            ))
                                        } else if let Some((ref r, ref cmds_str)) = destructive {
                                            if mode == super::guard::DeleteGuardMode::Block {
                                                Some((r.clone(), cmds_str.clone()))
                                            } else if mode != super::guard::DeleteGuardMode::Allow
                                                && turn_declined
                                            {
                                                Some((
                                                    format!(
                                                        "{r} (locked after decline in this turn)"
                                                    ),
                                                    cmds_str.clone(),
                                                ))
                                            } else {
                                                None
                                            }
                                        } else {
                                            None
                                        };

                                    if let Some((reason, cmd_desc)) = hard_block {
                                        crate::external_agents::emit_dbg(&format!(
                                            "[harness-guard] BLOCKED ({reason}): {cmd_desc}"
                                        ));
                                        let _ = app_out.emit(
                                            "harness-rpc-event",
                                            &json!({
                                                "kind": "notification",
                                                "method": "blackwell/guardFlag",
                                                "params": {
                                                    "threadId": params_val.get("threadId").cloned().unwrap_or(Value::Null),
                                                    "command": cmd_desc,
                                                    "reason": reason,
                                                    "action": "blocked",
                                                },
                                            }),
                                        );
                                        let payload = json!({
                                            "jsonrpc": "2.0",
                                            "id": id_val,
                                            "result": { "action": "decline" },
                                        });
                                        if let Ok(s) = serde_json::to_string(&payload) {
                                            super::wire_log::log_line("rpc-in", &s);
                                            let _ = auto_tx.send(s);
                                        }
                                        continue;
                                    }

                                    match (mode, destructive) {
                                        (super::guard::DeleteGuardMode::Allow, _) | (_, None) => {
                                            let payload = json!({
                                                "jsonrpc": "2.0",
                                                "id": id_val,
                                                "result": { "action": "accept" },
                                            });
                                            if let Ok(s) = serde_json::to_string(&payload) {
                                                super::wire_log::log_line("rpc-in", &s);
                                                let _ = auto_tx.send(s);
                                            }
                                            continue;
                                        }
                                        (_, Some((reason, cmds_str))) => {
                                            let _ = app_out.emit(
                                                "harness-rpc-event",
                                                &json!({
                                                    "kind": "notification",
                                                    "method": "blackwell/guardFlag",
                                                    "params": {
                                                        "threadId": params_val.get("threadId").cloned().unwrap_or(Value::Null),
                                                        "command": cmds_str,
                                                        "reason": reason,
                                                        "action": "prompted",
                                                    },
                                                }),
                                            );
                                            if let Some(obj) = params_val.as_object_mut() {
                                                obj.insert(
                                                    "guardReason".to_string(),
                                                    Value::String(reason),
                                                );
                                                obj.insert(
                                                    "command".to_string(),
                                                    Value::String(cmds_str),
                                                );
                                            }
                                        }
                                    }
                                } else {
                                let mut tool_paths: Vec<&str> = Vec::new();
                                if let Some(tp) = meta.and_then(|m| m.get("tool_params")) {
                                    if let Some(p) = tp.get("path").and_then(|v| v.as_str()) {
                                        tool_paths.push(p);
                                    }
                                    if let Some(arr) = tp.get("paths").and_then(|v| v.as_array()) {
                                        for item in arr {
                                            if let Some(p) = item.as_str() {
                                                tool_paths.push(p);
                                            }
                                        }
                                    }
                                }
                                let target_path = tool_paths.first().copied().unwrap_or("");
                                if let Some(tamper_reason) = guard.check_tamper_paths(&tool_paths) {
                                    let cmd_desc = if target_path.is_empty() {
                                        format!("blackwell.{tool_name}")
                                    } else {
                                        format!("blackwell.{tool_name} · {target_path}")
                                    };
                                    crate::external_agents::emit_dbg(&format!(
                                        "[harness-guard] BLOCKED ({tamper_reason}): {cmd_desc}"
                                    ));
                                    let _ = app_out.emit(
                                        "harness-rpc-event",
                                        &json!({
                                            "kind": "notification",
                                            "method": "blackwell/guardFlag",
                                            "params": {
                                                "threadId": params_val.get("threadId").cloned().unwrap_or(Value::Null),
                                                "command": cmd_desc,
                                                "reason": tamper_reason,
                                                "action": "blocked",
                                            },
                                        }),
                                    );
                                    let payload = json!({
                                        "jsonrpc": "2.0",
                                        "id": id_val,
                                        "result": { "action": "decline" },
                                    });
                                    if let Ok(s) = serde_json::to_string(&payload) {
                                        super::wire_log::log_line("rpc-in", &s);
                                        let _ = auto_tx.send(s);
                                    }
                                    continue;
                                }
                                let is_mutating_mcp =
                                    tool_name == "win_recycle" || tool_name == "win_reg_snapshot";
                                let mode = guard.mode();
                                let turn_id = params_val
                                    .get("turnId")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                let turn_decision = if is_mutating_mcp && !turn_id.is_empty() {
                                    let scope_key = format!("{turn_id}:{tool_name}");
                                    turn_override_out.lock().get(&scope_key).copied()
                                } else {
                                    None
                                };

                                if !is_mutating_mcp
                                    || mode == super::guard::DeleteGuardMode::Allow
                                    || (mode != super::guard::DeleteGuardMode::ReadOnly
                                        && turn_decision == Some(true))
                                {
                                    let payload = json!({
                                        "jsonrpc": "2.0",
                                        "id": id_val,
                                        "result": { "action": "accept" },
                                    });
                                    if let Ok(s) = serde_json::to_string(&payload) {
                                        super::wire_log::log_line("rpc-in", &s);
                                        let _ = auto_tx.send(s);
                                    }
                                    continue;
                                }

                                if turn_decision == Some(false) {
                                    let payload = json!({
                                        "jsonrpc": "2.0",
                                        "id": id_val,
                                        "result": { "action": "decline" },
                                    });
                                    if let Ok(s) = serde_json::to_string(&payload) {
                                        super::wire_log::log_line("rpc-in", &s);
                                        let _ = auto_tx.send(s);
                                    }
                                    continue;
                                }

                                let reason = if mode == super::guard::DeleteGuardMode::ReadOnly {
                                    format!("Read-Only mode ({tool_name} blocked)")
                                } else if tool_name == "win_recycle" {
                                    "MCP win_recycle (Recycle Bin)".to_string()
                                } else {
                                    format!("MCP {tool_name}")
                                };
                                let cmd_desc = if target_path.is_empty() {
                                    format!("blackwell.{tool_name}")
                                } else {
                                    format!("blackwell.{tool_name} · {target_path}")
                                };

                                if mode == super::guard::DeleteGuardMode::Block
                                    || mode == super::guard::DeleteGuardMode::ReadOnly
                                {
                                    crate::external_agents::emit_dbg(&format!(
                                        "[harness-guard] BLOCKED ({reason}): {cmd_desc}"
                                    ));
                                    let _ = app_out.emit(
                                        "harness-rpc-event",
                                        &json!({
                                            "kind": "notification",
                                            "method": "blackwell/guardFlag",
                                            "params": {
                                                "threadId": params_val.get("threadId").cloned().unwrap_or(Value::Null),
                                                "command": cmd_desc,
                                                "reason": reason,
                                                "action": "blocked",
                                            },
                                        }),
                                    );
                                    let payload = json!({
                                        "jsonrpc": "2.0",
                                        "id": id_val,
                                        "result": { "action": "decline" },
                                    });
                                    if let Ok(s) = serde_json::to_string(&payload) {
                                        super::wire_log::log_line("rpc-in", &s);
                                        let _ = auto_tx.send(s);
                                    }
                                    continue;
                                }

                                // Ask mode: attach human-readable guardReason and forward to UI.
                                if let Some(obj) = params_val.as_object_mut() {
                                    obj.insert("guardReason".to_string(), Value::String(reason));
                                }
                                }
                            } else if method_str.ends_with("requestApproval") {
                                let mode = guard.mode();
                                let turn_id = params_val
                                    .get("turnId")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                let turn_declined = !turn_id.is_empty()
                                    && turn_override_out.lock().get(turn_id) == Some(&false);
                                let tamper = guard.check_tamper(method_str, &params_val);
                                let matched = tamper
                                    .clone()
                                    .or_else(|| guard.check_approval(method_str, &params_val));

                                let hard_block_reason: Option<String> = if let Some(r) = tamper {
                                    Some(r)
                                } else if mode == super::guard::DeleteGuardMode::ReadOnly {
                                    Some("Read-Only mode (shell & file writes disabled)".to_string())
                                } else if let Some(ref r) = matched {
                                    if mode == super::guard::DeleteGuardMode::Block {
                                        Some(r.clone())
                                    } else if turn_declined {
                                        Some(format!("{r} (locked after decline in this turn)"))
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                };

                                if let Some(reason) = hard_block_reason {
                                    let cmd_str = params_val
                                        .get("command")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or(method_str)
                                        .to_string();
                                    crate::external_agents::emit_dbg(&format!(
                                        "[harness-guard] BLOCKED ({reason}): {cmd_str}"
                                    ));
                                    let _ = app_out.emit(
                                        "harness-rpc-event",
                                        &json!({
                                            "kind": "notification",
                                            "method": "blackwell/guardFlag",
                                            "params": {
                                                "threadId": params_val.get("threadId").cloned().unwrap_or(Value::Null),
                                                "itemId": params_val.get("itemId").cloned().unwrap_or(Value::Null),
                                                "command": cmd_str,
                                                "reason": reason,
                                                "action": "blocked",
                                            },
                                        }),
                                    );
                                    let payload = json!({
                                        "jsonrpc": "2.0",
                                        "id": id_val,
                                        "result": { "decision": "decline" },
                                    });
                                    if let Ok(s) = serde_json::to_string(&payload) {
                                        super::wire_log::log_line("rpc-in", &s);
                                        let _ = auto_tx.send(s);
                                    }
                                    continue;
                                }

                                match (mode, matched) {
                                    (super::guard::DeleteGuardMode::Allow, _) | (_, None) => {
                                        let payload = json!({
                                            "jsonrpc": "2.0",
                                            "id": id_val,
                                            "result": { "decision": "accept" },
                                        });
                                        if let Ok(s) = serde_json::to_string(&payload) {
                                            super::wire_log::log_line("rpc-in", &s);
                                            let _ = auto_tx.send(s);
                                        }
                                        continue;
                                    }
                                    (_, Some(reason)) => {
                                        let cmd_str = params_val
                                            .get("command")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or(method_str)
                                            .to_string();
                                        let _ = app_out.emit(
                                            "harness-rpc-event",
                                            &json!({
                                                "kind": "notification",
                                                "method": "blackwell/guardFlag",
                                                "params": {
                                                    "threadId": params_val.get("threadId").cloned().unwrap_or(Value::Null),
                                                    "itemId": params_val.get("itemId").cloned().unwrap_or(Value::Null),
                                                    "command": cmd_str,
                                                    "reason": reason,
                                                    "action": "prompted",
                                                },
                                            }),
                                        );
                                        if let Some(obj) = params_val.as_object_mut() {
                                            obj.insert(
                                                "guardReason".to_string(),
                                                Value::String(reason),
                                            );
                                        }
                                    }
                                }
                            }

                            req_seq += 1;
                            let key = format!("srv-{req_seq}");
                            let tool_scope = if method_str == "mcpServer/elicitation/request" {
                                params_val
                                    .get("_meta")
                                    .and_then(|m| m.get("tool_name"))
                                    .and_then(|v| v.as_str())
                                    .filter(|&name| name != "win_run_batch")
                                    .map(|s| s.to_string())
                            } else {
                                None
                            };
                            server_reqs_out
                                .lock()
                                .insert(key.clone(), (id_val.clone(), tool_scope));
                            crate::ipc_emit::emit_guarded(
                                &app_out,
                                "harness-rpc-event",
                                &json!({
                                    "kind": "request",
                                    "requestId": key,
                                    "method": method_str,
                                    "params": params_val,
                                }),
                            );
                            continue;
                        }
                    }

                    if let Some(method) = msg.get("method").and_then(|m| m.as_str()) {
                        let turn_id = msg
                            .get("params")
                            .and_then(|p| {
                                p.get("turn")
                                    .and_then(|t| t.get("id"))
                                    .or_else(|| p.get("turnId"))
                            })
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        if method == "turn/started" {
                            if let Some(tid) = turn_id {
                                active_turns_out.lock().insert(tid.to_string());
                            }
                        } else if matches!(
                            method,
                            "turn/completed" | "turn/failed" | "turn/interrupted" | "turn/cancelled"
                        ) {
                            if let Some(tid) = turn_id {
                                active_turns_out.lock().remove(tid);
                                let prefix = format!("{tid}:");
                                turn_override_out
                                    .lock()
                                    .retain(|k, _| k != tid && !k.starts_with(&prefix));
                            }
                        }
                        crate::ipc_emit::emit_guarded(
                            &app_out,
                            "harness-rpc-event",
                            &json!({
                                "kind": "notification",
                                "method": method,
                                "params": msg.get("params").cloned().unwrap_or(Value::Null),
                            }),
                        );
                    }
                }
                let _ = child.wait();
                server_reqs_out.lock().clear();
                active_turns_out.lock().clear();
                turn_override_out.lock().clear();
                if !stopping_out.load(Ordering::SeqCst) {
                    crate::ipc_emit::emit_guarded(
                        &app_out,
                        "harness-running",
                        &json!({ "running": false }),
                    );
                }
            })
            .map_err(|e| format!("spawn stdout thread: {e}"))?;

        std::thread::Builder::new()
            .name("codex-rpc-stderr".into())
            .spawn(move || {
                let reader = BufReader::new(stderr);
                for line in reader.lines() {
                    let Ok(line) = line else { break };
                    if !line.trim().is_empty() {
                        crate::external_agents::emit_dbg(&format!("[harness] {line}"));
                    }
                }
            })
            .map_err(|e| format!("spawn stderr thread: {e}"))?;

        Ok(Arc::new(Self {
            pid,
            elevated,
            stopping,
            stdin_tx: Mutex::new(Some(stdin_tx)),
            pending,
            pending_server_requests,
            turn_recycle_override,
            active_turns,
            next_id: AtomicU64::new(1),
        }))
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn is_elevated(&self) -> bool {
        self.elevated
    }

    pub fn has_active_work(&self) -> bool {
        !self.active_turns.lock().is_empty()
            || !self.pending_server_requests.lock().is_empty()
            || !self.pending.lock().is_empty()
    }

    fn send_json(&self, val: &Value) -> Result<(), String> {
        let s = serde_json::to_string(val).map_err(|e| format!("serialize rpc: {e}"))?;
        super::wire_log::log_line("rpc-in", &s);
        let guard = self.stdin_tx.lock();
        let tx = guard
            .as_ref()
            .ok_or_else(|| "codex-app-server stdin closed".to_string())?;
        tx.send(s)
            .map_err(|_| "codex-app-server stdin channel closed".to_string())
    }

    pub async fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().insert(id, tx);

        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if let Err(e) = self.send_json(&payload) {
            self.pending.lock().remove(&id);
            return Err(e);
        }

        let resp = match tokio::time::timeout(std::time::Duration::from_secs(30), rx).await {
            Ok(Ok(val)) => val,
            Ok(Err(_)) => {
                self.pending.lock().remove(&id);
                return Err(format!("RPC channel dropped for {method}"));
            }
            Err(_) => {
                self.pending.lock().remove(&id);
                return Err(format!("RPC timeout waiting for {method}"));
            }
        };

        if let Some(err) = resp.get("error") {
            return Err(format!("RPC {method} error: {err}"));
        }
        Ok(resp.get("result").cloned().unwrap_or(Value::Null))
    }

    pub fn notify(&self, method: &str, params: Option<Value>) -> Result<(), String> {
        let mut payload = json!({
            "jsonrpc": "2.0",
            "method": method,
        });
        if let Some(p) = params {
            payload["params"] = p;
        }
        self.send_json(&payload)
    }

    pub fn respond_server_request(
        &self,
        request_id: &str,
        result: Value,
        turn_id: Option<&str>,
        apply_to_turn: bool,
    ) -> Result<(), String> {
        let (raw_id, tool_scope) = self
            .pending_server_requests
            .lock()
            .remove(request_id)
            .ok_or_else(|| format!("Unknown pending approval request: {request_id}"))?;
        let allow = result
            .get("action")
            .or_else(|| result.get("decision"))
            .and_then(|v| v.as_str())
            == Some("accept");
        if let Some(tid) = turn_id.map(str::trim).filter(|s| !s.is_empty()) {
            if !allow || apply_to_turn {
                let key = match tool_scope.as_deref() {
                    Some(tool) if !tool.is_empty() => format!("{tid}:{tool}"),
                    _ => tid.to_string(),
                };
                self.turn_recycle_override.lock().insert(key, allow);
            }
        }
        self.send_json(&json!({
            "jsonrpc": "2.0",
            "id": raw_id,
            "result": result,
        }))
    }

    pub async fn handshake(&self) -> Result<Value, String> {
        let res = self
            .request(
                "initialize",
                json!({
                    "clientInfo": {
                        "name": "blackwell-ops",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "capabilities": {
                        "experimentalApi": true,
                    },
                }),
            )
            .await?;
        self.notify("initialized", None)?;
        Ok(res)
    }

    pub async fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        self.stdin_tx.lock().take();
        let _ = crate::engine_utils::kill_process_by_pid(self.pid).await;
    }
}
