//! Authenticated loopback-TCP elevated worker for Windows Admin mode.
//!
//! Keeps `SecurityPolicy`, `ApprovalGate`, workspace jail, and `AuditLog`
//! strictly inside the parent process; only the raw execution of
//! `win_diag_batch`, `win_maint`, and `exec_batch` runs in the elevated helper
//! process spawned via `gsudo`.

use crate::llm::BoxFuture;
use crate::tools::ToolOutput;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

const MAX_REQUEST_BYTES: usize = 4 * 1024 * 1024;
const REQUEST_READ_TIMEOUT: Duration = Duration::from_secs(5);

pub trait ElevatedToolExecutor: Send + Sync {
    fn execute<'a>(
        &'a self,
        tool_name: &'static str,
        args: Value,
        workspace_root: &'a Path,
        cwd: Option<&'a Path>,
        bundled_bin_dir: Option<&'a Path>,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOutput>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ElevatedRequest {
    token: String,
    op: String,
    #[serde(default)]
    tool_name: Option<String>,
    #[serde(default)]
    args: Option<Value>,
    #[serde(default)]
    workspace_root: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    bundled_bin_dir: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ElevatedResponse {
    ok: bool,
    #[serde(default)]
    elevated: Option<bool>,
    #[serde(default)]
    pid: Option<u32>,
    #[serde(default)]
    output: Option<ToolOutput>,
    #[serde(default)]
    error: Option<String>,
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Checks whether the current process token is elevated on Windows (cached).
#[cfg(windows)]
pub fn is_current_process_elevated() -> bool {
    static ELEVATED: OnceLock<bool> = OnceLock::new();
    *ELEVATED.get_or_init(|| {
        use core::ffi::c_void;
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        const TOKEN_QUERY: u32 = 0x0008;
        const TOKEN_ELEVATION_CLASS: u32 = 20;

        #[repr(C)]
        struct TokenElevation {
            token_is_elevated: u32,
        }

        #[link(name = "advapi32")]
        extern "system" {
            fn OpenProcessToken(
                process_handle: HANDLE,
                desired_access: u32,
                token_handle: *mut HANDLE,
            ) -> i32;
            fn GetTokenInformation(
                token_handle: HANDLE,
                token_information_class: u32,
                token_information: *mut c_void,
                token_information_length: u32,
                return_length: *mut u32,
            ) -> i32;
        }

        unsafe {
            let mut token: HANDLE = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return false;
            }
            let mut elev = TokenElevation {
                token_is_elevated: 0,
            };
            let mut ret_len: u32 = 0;
            let ok = GetTokenInformation(
                token,
                TOKEN_ELEVATION_CLASS,
                &mut elev as *mut _ as *mut c_void,
                std::mem::size_of::<TokenElevation>() as u32,
                &mut ret_len,
            );
            CloseHandle(token);
            ok != 0 && elev.token_is_elevated != 0
        }
    })
}

#[cfg(not(windows))]
pub fn is_current_process_elevated() -> bool {
    false
}

/// Loopback TCP client pointing at the elevated `blackwell-ops --elevated-worker` helper.
pub struct TcpElevatedExecutor {
    port: u16,
    token: String,
}

impl TcpElevatedExecutor {
    pub fn new(port: u16, token: String) -> Self {
        Self { port, token }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    fn addr(&self) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], self.port))
    }

    async fn send_once(
        &self,
        req: &ElevatedRequest,
        timeout: Option<Duration>,
    ) -> Result<ElevatedResponse, String> {
        let addr = self.addr();
        let line = serde_json::to_string(req)
            .map_err(|e| format!("serialize elevated request: {e}"))?;
        let connect_fut = TcpStream::connect(addr);
        let stream = match timeout {
            Some(dur) => tokio::time::timeout(dur, connect_fut)
                .await
                .map_err(|_| "Elevated worker connect timed out".to_string())?
                .map_err(|e| format!("Elevated worker connect failed: {e}"))?,
            None => connect_fut
                .await
                .map_err(|e| format!("Elevated worker connect failed: {e}"))?,
        };
        let _ = stream.set_nodelay(true);
        let (read_half, mut write_half) = stream.into_split();

        let write_op = async {
            write_half
                .write_all(line.as_bytes())
                .await
                .map_err(|e| format!("Elevated worker write failed: {e}"))?;
            write_half
                .write_all(b"\n")
                .await
                .map_err(|e| format!("Elevated worker write newline failed: {e}"))?;
            write_half
                .flush()
                .await
                .map_err(|e| format!("Elevated worker flush failed: {e}"))?;
            Ok::<(), String>(())
        };
        match timeout {
            Some(dur) => tokio::time::timeout(dur, write_op)
                .await
                .map_err(|_| "Elevated worker write timed out".to_string())??,
            None => write_op.await?,
        }

        let mut reader = BufReader::new(read_half);
        let mut resp_line = String::new();
        let read_op = reader.read_line(&mut resp_line);
        let n = match timeout {
            Some(dur) => tokio::time::timeout(dur, read_op)
                .await
                .map_err(|_| "Elevated worker response timed out".to_string())?
                .map_err(|e| format!("Elevated worker read failed: {e}"))?,
            None => read_op
                .await
                .map_err(|e| format!("Elevated worker read failed: {e}"))?,
        };
        if n == 0 {
            return Err("Elevated worker closed connection without response".to_string());
        }
        serde_json::from_str::<ElevatedResponse>(resp_line.trim())
            .map_err(|e| format!("Invalid elevated worker response: {e}"))
    }

    pub async fn ping(&self, timeout: Duration) -> Result<(u32, bool), String> {
        let req = ElevatedRequest {
            token: self.token.clone(),
            op: "ping".to_string(),
            tool_name: None,
            args: None,
            workspace_root: None,
            cwd: None,
            bundled_bin_dir: None,
        };
        let resp = self.send_once(&req, Some(timeout)).await?;
        if !resp.ok {
            return Err(resp
                .error
                .unwrap_or_else(|| "Elevated worker ping failed".to_string()));
        }
        Ok((resp.pid.unwrap_or(0), resp.elevated.unwrap_or(false)))
    }

    pub async fn request_shutdown(&self) {
        let req = ElevatedRequest {
            token: self.token.clone(),
            op: "shutdown".to_string(),
            tool_name: None,
            args: None,
            workspace_root: None,
            cwd: None,
            bundled_bin_dir: None,
        };
        let _ = self.send_once(&req, Some(Duration::from_millis(400))).await;
    }

    /// Best-effort synchronous shutdown for `NativeHarnessManager::shutdown`.
    pub fn request_shutdown_blocking(&self) {
        let req = ElevatedRequest {
            token: self.token.clone(),
            op: "shutdown".to_string(),
            tool_name: None,
            args: None,
            workspace_root: None,
            cwd: None,
            bundled_bin_dir: None,
        };
        let Ok(line) = serde_json::to_string(&req) else {
            return;
        };
        let Ok(mut stream) =
            std::net::TcpStream::connect_timeout(&self.addr(), Duration::from_millis(300))
        else {
            return;
        };
        let _ = stream.set_write_timeout(Some(Duration::from_millis(300)));
        let _ = stream.set_nodelay(true);
        let _ = stream.write_all(line.as_bytes());
        let _ = stream.write_all(b"\n");
        let _ = stream.flush();
    }
}

impl ElevatedToolExecutor for TcpElevatedExecutor {
    fn execute<'a>(
        &'a self,
        tool_name: &'static str,
        args: Value,
        workspace_root: &'a Path,
        cwd: Option<&'a Path>,
        bundled_bin_dir: Option<&'a Path>,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOutput> {
        let req = ElevatedRequest {
            token: self.token.clone(),
            op: "execute".to_string(),
            tool_name: Some(tool_name.to_string()),
            args: Some(args),
            workspace_root: Some(workspace_root.display().to_string()),
            cwd: cwd.map(|p| p.display().to_string()),
            bundled_bin_dir: bundled_bin_dir.map(|p| p.display().to_string()),
        };
        Box::pin(async move {
            let addr = self.addr();
            let line = match serde_json::to_string(&req) {
                Ok(s) => s,
                Err(e) => return ToolOutput::err(format!("serialize elevated request: {e}")),
            };
            let stream = tokio::select! {
                _ = cancel.cancelled() => return ToolOutput::err("Elevated tool execution cancelled"),
                res = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(addr)) => {
                    match res {
                        Ok(Ok(s)) => s,
                        Ok(Err(e)) => return ToolOutput::err(format!("Admin worker unavailable: {e}")),
                        Err(_) => return ToolOutput::err("Admin worker connect timed out"),
                    }
                }
            };
            let _ = stream.set_nodelay(true);
            let (read_half, mut write_half) = stream.into_split();

            let write_res = tokio::select! {
                _ = cancel.cancelled() => return ToolOutput::err("Elevated tool execution cancelled"),
                res = async {
                    write_half.write_all(line.as_bytes()).await?;
                    write_half.write_all(b"\n").await?;
                    write_half.flush().await
                } => res,
            };
            if let Err(e) = write_res {
                return ToolOutput::err(format!("Elevated worker write failed: {e}"));
            }

            let mut reader = BufReader::new(read_half);
            let mut resp_line = String::new();
            let read_res = tokio::select! {
                _ = cancel.cancelled() => {
                    // Dropping `reader` and `write_half` immediately closes the TCP socket,
                    // which signals EOF to the elevated worker so its child Job Object dies too.
                    return ToolOutput::err("Elevated tool execution cancelled");
                }
                res = reader.read_line(&mut resp_line) => res,
            };
            match read_res {
                Ok(0) => ToolOutput::err("Elevated worker closed connection without response"),
                Ok(_) => match serde_json::from_str::<ElevatedResponse>(resp_line.trim()) {
                    Ok(resp) if resp.ok => resp
                        .output
                        .unwrap_or_else(|| ToolOutput::err("Elevated worker returned empty output")),
                    Ok(resp) => ToolOutput::err(
                        resp.error
                            .unwrap_or_else(|| "Elevated tool execution failed".to_string()),
                    ),
                    Err(e) => ToolOutput::err(format!("Invalid elevated worker response: {e}")),
                },
                Err(e) => ToolOutput::err(format!("Elevated worker read failed: {e}")),
            }
        })
    }
}

#[cfg(windows)]
fn spawn_parent_watchdog(parent_pid: u32, shutdown: CancellationToken) {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, GetLastError, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, INFINITE};

    const SYNCHRONIZE: u32 = 0x0010_0000;

    std::thread::spawn(move || unsafe {
        let handle = OpenProcess(SYNCHRONIZE, 0, parent_pid);
        if handle.is_null() {
            if GetLastError() == ERROR_INVALID_PARAMETER {
                shutdown.cancel();
                std::thread::sleep(Duration::from_millis(50));
                std::process::exit(0);
            }
            return;
        }
        let wait = WaitForSingleObject(handle, INFINITE);
        CloseHandle(handle);
        if wait == WAIT_OBJECT_0 {
            shutdown.cancel();
            std::thread::sleep(Duration::from_millis(50));
            std::process::exit(0);
        }
    });
}

#[cfg(not(windows))]
fn spawn_parent_watchdog(_parent_pid: u32, _shutdown: CancellationToken) {}

async fn read_capped_line(
    reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
    max_bytes: usize,
) -> Result<Option<String>, String> {
    let mut buf = Vec::new();
    loop {
        let available = reader
            .fill_buf()
            .await
            .map_err(|e| format!("read error: {e}"))?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            if buf.len() + pos > max_bytes {
                return Err("request exceeded 4 MiB limit".to_string());
            }
            buf.extend_from_slice(&available[..pos]);
            reader.consume(pos + 1);
            break;
        }
        let chunk_len = available.len();
        if buf.len() + chunk_len > max_bytes {
            return Err("request exceeded 4 MiB limit".to_string());
        }
        buf.extend_from_slice(available);
        reader.consume(chunk_len);
    }
    String::from_utf8(buf)
        .map(Some)
        .map_err(|e| format!("invalid UTF-8 request: {e}"))
}

async fn write_response(
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    resp: &ElevatedResponse,
) -> Result<(), String> {
    let line = serde_json::to_string(resp).map_err(|e| format!("serialize response: {e}"))?;
    writer
        .write_all(line.as_bytes())
        .await
        .map_err(|e| format!("write response: {e}"))?;
    writer
        .write_all(b"\n")
        .await
        .map_err(|e| format!("write newline: {e}"))?;
    writer.flush().await.map_err(|e| format!("flush: {e}"))?;
    Ok(())
}

async fn handle_client(
    stream: TcpStream,
    expected_token: String,
    shutdown: CancellationToken,
) {
    let _ = stream.set_nodelay(true);
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    let line = match tokio::time::timeout(
        REQUEST_READ_TIMEOUT,
        read_capped_line(&mut reader, MAX_REQUEST_BYTES),
    )
    .await
    {
        Ok(Ok(Some(l))) => l,
        _ => return,
    };

    let req: ElevatedRequest = match serde_json::from_str(line.trim()) {
        Ok(r) => r,
        Err(_) => return,
    };

    if !constant_time_eq(req.token.as_bytes(), expected_token.as_bytes()) {
        // Silent close on auth mismatch.
        return;
    }

    match req.op.as_str() {
        "ping" => {
            let _ = write_response(
                &mut write_half,
                &ElevatedResponse {
                    ok: true,
                    elevated: Some(is_current_process_elevated()),
                    pid: Some(std::process::id()),
                    output: None,
                    error: None,
                },
            )
            .await;
        }
        "shutdown" => {
            let _ = write_response(
                &mut write_half,
                &ElevatedResponse {
                    ok: true,
                    elevated: None,
                    pid: Some(std::process::id()),
                    output: None,
                    error: None,
                },
            )
            .await;
            shutdown.cancel();
        }
        "execute" => {
            let tool_name = req.tool_name.unwrap_or_default();
            let args = req.args.unwrap_or(Value::Null);
            let ws_root = req
                .workspace_root
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            let cwd = req.cwd.map(PathBuf::from).unwrap_or_else(|| ws_root.clone());
            let bundled_bin = req.bundled_bin_dir.map(PathBuf::from);

            let call_cancel = shutdown.child_token();
            let eof_cancel = call_cancel.clone();
            let eof_task = tokio::spawn(async move {
                let mut drain = [0u8; 64];
                loop {
                    match reader.read(&mut drain).await {
                        Ok(0) | Err(_) => {
                            eof_cancel.cancel();
                            break;
                        }
                        Ok(_) => continue,
                    }
                }
            });

            let resp = match tool_name.as_str() {
                "win_diag_batch" => {
                    let output = crate::tools::win_diag::execute_win_diag_batch_local(args, &ws_root).await;
                    ElevatedResponse {
                        ok: true,
                        elevated: None,
                        pid: None,
                        output: Some(output),
                        error: None,
                    }
                }
                "win_maint" => {
                    let output = crate::tools::win_maint::execute_win_maint_local(args, &ws_root).await;
                    ElevatedResponse {
                        ok: true,
                        elevated: None,
                        pid: None,
                        output: Some(output),
                        error: None,
                    }
                }
                "exec_batch" => {
                    let output = crate::tools::exec::execute_exec_batch_local(
                        args,
                        cwd,
                        bundled_bin.as_deref(),
                        call_cancel.clone(),
                    )
                    .await;
                    ElevatedResponse {
                        ok: true,
                        elevated: None,
                        pid: None,
                        output: Some(output),
                        error: None,
                    }
                }
                _ => ElevatedResponse {
                    ok: false,
                    elevated: None,
                    pid: None,
                    output: None,
                    error: Some(format!("Unsupported elevated tool '{tool_name}'")),
                },
            };

            eof_task.abort();
            let _ = write_response(&mut write_half, &resp).await;
        }
        other => {
            let _ = write_response(
                &mut write_half,
                &ElevatedResponse {
                    ok: false,
                    elevated: None,
                    pid: None,
                    output: None,
                    error: Some(format!("Unsupported elevated op '{other}'")),
                },
            )
            .await;
        }
    }
}

pub(crate) async fn serve_elevated_listener(
    listener: TcpListener,
    token: String,
    parent_pid: Option<u32>,
) -> Result<(), String> {
    if token.trim().is_empty() {
        return Err("elevated worker token cannot be empty".to_string());
    }
    let shutdown = CancellationToken::new();
    if let Some(pid) = parent_pid {
        spawn_parent_watchdog(pid, shutdown.clone());
    }
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => break,
            accept = listener.accept() => {
                let (stream, _) = accept.map_err(|e| format!("elevated accept: {e}"))?;
                let tok = token.clone();
                let sd = shutdown.clone();
                tokio::spawn(async move {
                    handle_client(stream, tok, sd).await;
                });
            }
        }
    }
    Ok(())
}

pub async fn serve_elevated_worker(
    port: u16,
    token: String,
    parent_pid: Option<u32>,
) -> Result<(), String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = TcpListener::bind(addr)
        .await
        .map_err(|e| format!("bind elevated worker {addr}: {e}"))?;
    serve_elevated_listener(listener, token, parent_pid).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Instant;

    async fn spawn_test_worker(token: &str) -> (u16, tokio::task::JoinHandle<Result<(), String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let tok = token.to_string();
        let handle = tokio::spawn(async move { serve_elevated_listener(listener, tok, None).await });
        (port, handle)
    }

    #[tokio::test]
    async fn rejects_invalid_token_and_unsupported_tools() {
        let (port, handle) = spawn_test_worker("good-secret").await;
        let bad = TcpElevatedExecutor::new(port, "wrong-secret".into());
        assert!(bad.ping(Duration::from_secs(2)).await.is_err());

        let good = TcpElevatedExecutor::new(port, "good-secret".into());
        let ws = std::env::temp_dir();
        let out = good
            .execute("edit_file", json!({}), &ws, None, None, CancellationToken::new())
            .await;
        assert!(!out.ok);
        assert!(out.content.contains("Unsupported elevated tool"));

        good.request_shutdown().await;
        handle.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn ping_exec_batch_win_diag_and_shutdown_round_trip() {
        let (port, handle) = spawn_test_worker("tok-roundtrip").await;
        let client = TcpElevatedExecutor::new(port, "tok-roundtrip".into());

        let (pid, _elev) = client.ping(Duration::from_secs(2)).await.unwrap();
        assert_eq!(pid, std::process::id());

        let ws = std::env::temp_dir();
        let exec_out = client
            .execute(
                "exec_batch",
                json!({ "cmds": ["cmd /c echo ELEV_OK"] }),
                &ws,
                Some(&ws),
                None,
                CancellationToken::new(),
            )
            .await;
        assert!(exec_out.ok, "exec_batch failed: {}", exec_out.content);
        assert!(exec_out.content.contains("ELEV_OK"), "got: {}", exec_out.content);

        #[cfg(windows)]
        {
            let diag_out = client
                .execute(
                    "win_diag_batch",
                    json!({
                        "ops": [{
                            "op": "reg_read",
                            "key": "HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion",
                            "value": "ProductName"
                        }]
                    }),
                    &ws,
                    None,
                    None,
                    CancellationToken::new(),
                )
                .await;
            assert!(diag_out.ok, "win_diag_batch failed: {}", diag_out.content);
            assert!(diag_out.content.contains("Windows"), "got: {}", diag_out.content);
        }

        client.request_shutdown().await;
        handle.await.unwrap().unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn cancelling_client_aborts_long_running_elevated_exec_promptly() {
        let (port, handle) = spawn_test_worker("tok-cancel").await;
        let client = TcpElevatedExecutor::new(port, "tok-cancel".into());
        let cancel = CancellationToken::new();
        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(250)).await;
            trigger.cancel();
        });

        let ws = std::env::temp_dir();
        let t0 = Instant::now();
        let out = client
            .execute(
                "exec_batch",
                json!({ "cmds": ["ping -n 10 127.0.0.1"] }),
                &ws,
                Some(&ws),
                None,
                cancel,
            )
            .await;
        let elapsed = t0.elapsed();
        assert!(!out.ok);
        assert!(out.content.to_lowercase().contains("cancelled"));
        assert!(
            elapsed < Duration::from_secs(3),
            "expected prompt cancellation, took {elapsed:?}"
        );

        client.request_shutdown().await;
        handle.await.unwrap().unwrap();
    }
}
