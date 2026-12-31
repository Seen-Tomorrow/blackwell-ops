//! Stdio JSON-RPC 2.0 MCP transport client (`mcp_stdio`).
//!
//! Spawns external MCP servers strictly via `std::process::Command` with
//! `CREATE_NO_WINDOW` and a dedicated Win32 Job Object
//! (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) so child trees are always reaped on
//! shutdown, drop, timeout, or crash. NEVER uses `tokio::process` or
//! `CREATE_BREAKAWAY_FROM_JOB`.

use parking_lot::{Condvar, Mutex};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const MAX_STDERR_TAIL_BYTES: usize = 16 * 1024;
const MAX_TOOL_LIST_PAGES: usize = 16;
const GRACEFUL_EXIT_WAIT_MS: u64 = 100;
const STDERR_FLUSH_WAIT_MS: u64 = 50;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolInfo {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

#[cfg(windows)]
struct WinJobGuard {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

// SAFETY: A Job Object handle owned exclusively by this guard can be closed
// from any thread when the guard is dropped.
#[cfg(windows)]
unsafe impl Send for WinJobGuard {}
#[cfg(windows)]
unsafe impl Sync for WinJobGuard {}

#[cfg(windows)]
impl WinJobGuard {
    fn attach(child: &Child) -> Option<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };

        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                CloseHandle(job);
                return None;
            }
            let proc_handle = child.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE;
            if AssignProcessToJobObject(job, proc_handle) == 0 {
                // Still keep the job? No — closing immediately avoids holding an unused handle.
                CloseHandle(job);
                return None;
            }
            Some(Self { handle: job })
        }
    }
}

#[cfg(windows)]
impl Drop for WinJobGuard {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

struct StderrTail {
    buf: Mutex<Vec<u8>>,
    done: Mutex<bool>,
    done_cv: Condvar,
}

impl StderrTail {
    fn new() -> Self {
        Self {
            buf: Mutex::new(Vec::new()),
            done: Mutex::new(false),
            done_cv: Condvar::new(),
        }
    }

    fn push_bytes(&self, chunk: &[u8]) {
        let mut buf = self.buf.lock();
        if chunk.len() >= MAX_STDERR_TAIL_BYTES {
            buf.clear();
            buf.extend_from_slice(&chunk[chunk.len() - MAX_STDERR_TAIL_BYTES..]);
            return;
        }
        buf.extend_from_slice(chunk);
        if buf.len() > MAX_STDERR_TAIL_BYTES {
            let overflow = buf.len() - MAX_STDERR_TAIL_BYTES;
            buf.drain(..overflow);
        }
    }

    fn mark_done(&self) {
        let mut done = self.done.lock();
        *done = true;
        self.done_cv.notify_all();
    }

    fn wait_done_briefly(&self, max_wait: Duration) {
        let mut done = self.done.lock();
        if !*done {
            let _ = self.done_cv.wait_for(&mut done, max_wait);
        }
    }

    fn text(&self) -> String {
        let buf = self.buf.lock();
        String::from_utf8_lossy(&buf).trim().to_string()
    }
}

struct ProcessState {
    child: Child,
    #[cfg(windows)]
    _job: Option<WinJobGuard>,
}

type PendingMap = HashMap<u64, oneshot::Sender<Result<Value, String>>>;

pub struct StdioMcpClient {
    stdin: Mutex<Option<BufWriter<ChildStdin>>>,
    process: Mutex<Option<ProcessState>>,
    pending: Arc<Mutex<PendingMap>>,
    stderr: Arc<StderrTail>,
    closed: Arc<AtomicBool>,
    next_id: AtomicU64,
}

impl StdioMcpClient {
    /// Spawns the stdio MCP server and performs the `initialize` +
    /// `notifications/initialized` handshake.
    pub async fn connect(
        command: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
        timeout: Duration,
    ) -> Result<Self, String> {
        let cmd_str = command.trim().to_string();
        if cmd_str.is_empty() {
            return Err("MCP stdio command cannot be empty".to_string());
        }
        let args_owned = args.to_vec();
        let env_owned = env.clone();

        let client = tokio::task::spawn_blocking(move || {
            Self::spawn_raw(&cmd_str, &args_owned, &env_owned)
        })
        .await
        .map_err(|e| format!("MCP stdio spawn task failed: {e}"))??;

        let init_result = client
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": { "name": "bw-agent", "version": "0.1.0" }
                }),
                timeout,
                CancellationToken::new(),
            )
            .await;

        if let Err(err) = init_result {
            client.shutdown();
            return Err(format!("MCP stdio initialize failed: {err}"));
        }

        if let Err(err) = client.notify("notifications/initialized", json!({})) {
            client.shutdown();
            return Err(format!(
                "MCP stdio notifications/initialized failed: {err}"
            ));
        }

        Ok(client)
    }

    fn spawn_raw(
        command: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
    ) -> Result<Self, String> {
        let mut cmd = build_stdio_command(command, args);
        cmd.envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn MCP stdio server '{command}': {e}"))?;

        #[cfg(windows)]
        let job = WinJobGuard::attach(&child);

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "MCP stdio child stdin pipe unavailable".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "MCP stdio child stdout pipe unavailable".to_string())?;
        let stderr_pipe = child
            .stderr
            .take()
            .ok_or_else(|| "MCP stdio child stderr pipe unavailable".to_string())?;

        let pending: Arc<Mutex<PendingMap>> = Arc::new(Mutex::new(HashMap::new()));
        let stderr = Arc::new(StderrTail::new());
        let closed = Arc::new(AtomicBool::new(false));

        // Dedicated stderr reader thread capturing bounded tail bytes.
        let stderr_for_thread = stderr.clone();
        std::thread::Builder::new()
            .name("bw-mcp-stderr".into())
            .spawn(move || {
                let mut reader = BufReader::new(stderr_pipe);
                let mut chunk = [0u8; 4096];
                loop {
                    match reader.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => stderr_for_thread.push_bytes(&chunk[..n]),
                    }
                }
                stderr_for_thread.mark_done();
            })
            .map_err(|e| format!("Failed to spawn MCP stderr thread: {e}"))?;

        // Dedicated stdout reader thread routing JSON-RPC responses by `id`.
        let pending_for_thread = pending.clone();
        let stderr_for_stdout = stderr.clone();
        let closed_for_stdout = closed.clone();
        std::thread::Builder::new()
            .name("bw-mcp-stdout".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) => break,
                        Ok(_) => {
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                                continue;
                            };
                            // Skip JSON-RPC notifications and server-initiated requests.
                            if val.get("method").is_some() {
                                continue;
                            }
                            let Some(id) = extract_response_id(&val) else {
                                continue;
                            };
                            let tx = pending_for_thread.lock().remove(&id);
                            if let Some(tx) = tx {
                                let res = if let Some(err) = val.get("error") {
                                    Err(format!("MCP error: {err}"))
                                } else {
                                    Ok(val.get("result").cloned().unwrap_or(Value::Null))
                                };
                                let _ = tx.send(res);
                            }
                        }
                        Err(_) => break,
                    }
                }

                let was_closed = closed_for_stdout.swap(true, Ordering::SeqCst);
                let msg = if was_closed {
                    "MCP stdio server shut down".to_string()
                } else {
                    stderr_for_stdout.wait_done_briefly(Duration::from_millis(STDERR_FLUSH_WAIT_MS));
                    format_early_exit_error(&stderr_for_stdout.text())
                };
                drain_pending(&pending_for_thread, &msg);
            })
            .map_err(|e| format!("Failed to spawn MCP stdout thread: {e}"))?;

        Ok(Self {
            stdin: Mutex::new(Some(BufWriter::new(stdin))),
            process: Mutex::new(Some(ProcessState {
                child,
                #[cfg(windows)]
                _job: job,
            })),
            pending,
            stderr,
            closed,
            next_id: AtomicU64::new(1),
        })
    }

    pub async fn list_tools(
        &self,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> Result<Vec<McpToolInfo>, String> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;

        for _ in 0..MAX_TOOL_LIST_PAGES {
            let params = match cursor {
                Some(ref c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let result = self.request("tools/list", params, timeout, cancel.clone()).await?;
            let tools_arr = result
                .get("tools")
                .and_then(Value::as_array)
                .ok_or_else(|| "MCP tools/list missing result.tools array".to_string())?;
            for item in tools_arr {
                let Some(name) = item.get("name").and_then(Value::as_str) else {
                    continue;
                };
                let description = item
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("External MCP tool")
                    .to_string();
                let input_schema = item
                    .get("inputSchema")
                    .cloned()
                    .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                out.push(McpToolInfo {
                    name: name.to_string(),
                    description,
                    input_schema,
                });
            }
            match result
                .get("nextCursor")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                Some(next) => cursor = Some(next.to_string()),
                None => break,
            }
        }

        Ok(out)
    }

    pub async fn call_tool(
        &self,
        name: &str,
        arguments: Value,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> Result<Value, String> {
        self.request(
            "tools/call",
            json!({
                "name": name,
                "arguments": arguments,
            }),
            timeout,
            cancel,
        )
        .await
    }

    pub async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> Result<Value, String> {
        if cancel.is_cancelled() {
            return Err("External MCP call cancelled".to_string());
        }
        if self.closed.load(Ordering::SeqCst) {
            return Err(format_early_exit_error(&self.stderr_tail()));
        }

        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().insert(id, tx);

        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if let Err(err) = self.write_json_line(&payload) {
            self.pending.lock().remove(&id);
            return Err(err);
        }

        tokio::select! {
            _ = cancel.cancelled() => {
                self.pending.lock().remove(&id);
                self.try_notify_cancelled(id);
                Err("External MCP call cancelled".to_string())
            }
            _ = tokio::time::sleep(timeout) => {
                self.pending.lock().remove(&id);
                self.try_notify_cancelled(id);
                Err(format!("MCP stdio request '{method}' timed out after {} ms", timeout.as_millis()))
            }
            res = rx => match res {
                Ok(v) => v,
                Err(_) => Err(format_early_exit_error(&self.stderr_tail())),
            }
        }
    }

    pub fn notify(&self, method: &str, params: Value) -> Result<(), String> {
        let payload = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        self.write_json_line(&payload)
    }

    fn try_notify_cancelled(&self, id: u64) {
        let Some(mut guard) = self.stdin.try_lock() else {
            return;
        };
        let Some(writer) = guard.as_mut() else {
            return;
        };
        let payload = json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": { "requestId": id, "reason": "cancelled" },
        });
        if let Ok(line) = serde_json::to_string(&payload) {
            let _ = writer.write_all(line.as_bytes());
            let _ = writer.write_all(b"\n");
            let _ = writer.flush();
        }
    }

    fn write_json_line(&self, payload: &Value) -> Result<(), String> {
        let serialized = serde_json::to_string(payload)
            .map_err(|e| format!("Failed to serialize MCP JSON-RPC message: {e}"))?;
        let mut guard = self.stdin.lock();
        let Some(writer) = guard.as_mut() else {
            return Err(format_early_exit_error(&self.stderr_tail()));
        };
        if let Err(e) = writer
            .write_all(serialized.as_bytes())
            .and_then(|()| writer.write_all(b"\n"))
            .and_then(|()| writer.flush())
        {
            self.stderr
                .wait_done_briefly(Duration::from_millis(STDERR_FLUSH_WAIT_MS));
            let tail = self.stderr_tail();
            return Err(if tail.is_empty() {
                format!("MCP stdio write failed: {e}")
            } else {
                format!("MCP stdio write failed: {e}\nstderr: {tail}")
            });
        }
        Ok(())
    }

    pub fn stderr_tail(&self) -> String {
        self.stderr.text()
    }

    pub fn is_alive(&self) -> bool {
        if self.closed.load(Ordering::SeqCst) {
            return false;
        }
        let mut guard = self.process.lock();
        let Some(state) = guard.as_mut() else {
            return false;
        };
        matches!(state.child.try_wait(), Ok(None))
    }

    /// Cleanly closes stdin, terminates the child process and its Win32 Job
    /// Object tree if still running, and fails any pending requests. Idempotent.
    pub fn shutdown(&self) {
        self.closed.store(true, Ordering::SeqCst);
        // Close stdin first so cooperative servers exit cleanly on EOF.
        let _ = self.stdin.lock().take();

        if let Some(mut state) = self.process.lock().take() {
            let deadline = std::time::Instant::now() + Duration::from_millis(GRACEFUL_EXIT_WAIT_MS);
            loop {
                match state.child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    _ => {
                        let _ = state.child.kill();
                        let _ = state.child.wait();
                        break;
                    }
                }
            }
            // Dropping `state` drops `WinJobGuard` (if Windows), reaping grandchildren.
        }

        drain_pending(&self.pending, "MCP stdio server shut down");
    }
}

impl Drop for StdioMcpClient {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn drain_pending(pending: &Arc<Mutex<PendingMap>>, reason: &str) {
    let waiters: Vec<_> = pending.lock().drain().collect();
    for (_, tx) in waiters {
        let _ = tx.send(Err(reason.to_string()));
    }
}

fn extract_response_id(val: &Value) -> Option<u64> {
    let id = val.get("id")?;
    id.as_u64()
        .or_else(|| id.as_str().and_then(|s| s.parse::<u64>().ok()))
}

fn format_early_exit_error(stderr_tail: &str) -> String {
    if stderr_tail.is_empty() {
        "MCP stdio server exited early".to_string()
    } else {
        format!("MCP stdio server exited early\nstderr: {stderr_tail}")
    }
}

fn build_stdio_command(command: &str, args: &[String]) -> Command {
    #[cfg(windows)]
    {
        let resolved = resolve_windows_command(command);
        let ext = resolved
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if ext == "cmd" || ext == "bat" {
            use std::os::windows::process::CommandExt;
            let mut c = Command::new("cmd.exe");
            let mut inner = quote_win_token(&resolved.to_string_lossy());
            for a in args {
                inner.push(' ');
                inner.push_str(&quote_win_token(a));
            }
            c.raw_arg(format!("/d /s /c \"{inner}\""));
            return c;
        }
        let mut c = Command::new(resolved);
        c.args(args);
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = Command::new(command);
        c.args(args);
        c
    }
}

#[cfg(windows)]
fn resolve_windows_command(command: &str) -> PathBuf {
    let path = Path::new(command);
    if path.components().count() > 1 || path.extension().is_some() {
        return path.to_path_buf();
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for ext in [".exe", ".com", ".cmd", ".bat"] {
                let candidate = dir.join(format!("{command}{ext}"));
                if candidate.is_file() {
                    return candidate;
                }
            }
        }
    }
    path.to_path_buf()
}

#[cfg(windows)]
fn quote_win_token(s: &str) -> String {
    if !s.is_empty() && !s.chars().any(|c| matches!(c, ' ' | '\t' | '"')) {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in s.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            for _ in 0..(backslashes * 2 + 1) {
                out.push('\\');
            }
            out.push('"');
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                out.push('\\');
            }
            backslashes = 0;
            out.push(ch);
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    fn write_mock_mcp_script(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bw-mcp-stdio-test-{tag}-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("mock_mcp.ps1");
        let content = r#"[Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
while ($null -ne ($line = [Console]::In.ReadLine())) {
    if ([string]::IsNullOrWhiteSpace($line)) { continue }
    $msg = $line | ConvertFrom-Json
    $method = $msg.method
    if ($method -eq 'initialize') {
        $resp = @{ jsonrpc = '2.0'; id = $msg.id; result = @{ protocolVersion = '2025-03-26'; capabilities = @{ tools = @{} }; serverInfo = @{ name = 'mock'; version = '1.0' } } } | ConvertTo-Json -Compress -Depth 6
        [Console]::Out.WriteLine($resp)
        [Console]::Out.Flush()
    } elseif ($method -eq 'notifications/initialized') {
        # Emit a server notification to confirm reader skips notifications cleanly.
        $notif = @{ jsonrpc = '2.0'; method = 'notifications/message'; params = @{ level = 'info'; data = 'ready' } } | ConvertTo-Json -Compress -Depth 4
        [Console]::Out.WriteLine($notif)
        [Console]::Out.Flush()
    } elseif ($method -eq 'tools/list') {
        $resp = @{ jsonrpc = '2.0'; id = $msg.id; result = @{ tools = @(@{ name = 'echo'; description = 'Echoes text'; inputSchema = @{ type = 'object'; properties = @{ text = @{ type = 'string' } } } }) } } | ConvertTo-Json -Compress -Depth 8
        [Console]::Out.WriteLine($resp)
        [Console]::Out.Flush()
    } elseif ($method -eq 'tools/call') {
        $text = $msg.params.arguments.text
        if ($text -eq 'SLEEP') {
            Start-Sleep -Seconds 10
            continue
        }
        $resp = @{ jsonrpc = '2.0'; id = $msg.id; result = @{ content = @(@{ type = 'text'; text = "echo:$text" }); isError = $false } } | ConvertTo-Json -Compress -Depth 8
        [Console]::Out.WriteLine($resp)
        [Console]::Out.Flush()
    }
}
"#;
        std::fs::write(&script, content).unwrap();
        script
    }

    #[cfg(windows)]
    fn write_early_exit_script(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bw-mcp-stdio-fail-{tag}-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fail_mcp.ps1");
        let content = r#"[Console]::Error.WriteLine('fatal boom diagnostic')
[Console]::Error.Flush()
exit 1
"#;
        std::fs::write(&script, content).unwrap();
        script
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn stdio_mcp_handshake_list_call_cancel_and_shutdown() {
        let script = write_mock_mcp_script("roundtrip");
        let args = vec![
            "-NoLogo".to_string(),
            "-NoProfile".to_string(),
            "-NonInteractive".to_string(),
            "-ExecutionPolicy".to_string(),
            "Bypass".to_string(),
            "-File".to_string(),
            script.to_string_lossy().to_string(),
        ];
        let env = BTreeMap::new();

        let client = StdioMcpClient::connect(
            "powershell.exe",
            &args,
            &env,
            Duration::from_secs(10),
        )
        .await
        .expect("stdio connect should succeed");

        assert!(client.is_alive());

        let tools = client
            .list_tools(Duration::from_secs(10), CancellationToken::new())
            .await
            .expect("tools/list should succeed");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "echo");

        let res = client
            .call_tool(
                "echo",
                json!({ "text": "hello-mcp" }),
                Duration::from_secs(10),
                CancellationToken::new(),
            )
            .await
            .expect("tools/call should succeed");
        assert_eq!(res["content"][0]["text"], "echo:hello-mcp");

        // Cancel in-flight request.
        let cancel = CancellationToken::new();
        let cancel_trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(120)).await;
            cancel_trigger.cancel();
        });
        let cancelled = client
            .call_tool(
                "echo",
                json!({ "text": "SLEEP" }),
                Duration::from_secs(10),
                cancel,
            )
            .await;
        assert!(cancelled.is_err());
        assert!(cancelled.unwrap_err().contains("cancelled"));

        client.shutdown();
        assert!(!client.is_alive());
        let _ = std::fs::remove_dir_all(script.parent().unwrap());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn stdio_mcp_early_exit_includes_stderr_tail() {
        let script = write_early_exit_script("early-exit");
        let args = vec![
            "-NoLogo".to_string(),
            "-NoProfile".to_string(),
            "-NonInteractive".to_string(),
            "-ExecutionPolicy".to_string(),
            "Bypass".to_string(),
            "-File".to_string(),
            script.to_string_lossy().to_string(),
        ];

        let err = StdioMcpClient::connect(
            "powershell.exe",
            &args,
            &BTreeMap::new(),
            Duration::from_secs(5),
        )
        .await
        .err()
        .expect("early exit should return error");
        assert!(
            err.contains("fatal boom diagnostic"),
            "expected stderr tail in error, got: {err}"
        );
        let _ = std::fs::remove_dir_all(script.parent().unwrap());
    }

    #[test]
    fn stderr_tail_is_bounded() {
        let tail = StderrTail::new();
        let big = vec![b'x'; MAX_STDERR_TAIL_BYTES + 1234];
        tail.push_bytes(&big);
        assert_eq!(tail.text().len(), MAX_STDERR_TAIL_BYTES);

        tail.push_bytes(b"END");
        let text = tail.text();
        assert_eq!(text.len(), MAX_STDERR_TAIL_BYTES);
        assert!(text.ends_with("END"));
    }
}
