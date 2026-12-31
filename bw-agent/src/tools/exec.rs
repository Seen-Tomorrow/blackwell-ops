//! Windows-native command & batch execution tool (`exec_batch`).
//!
//! Capabilities:
//! - Direct `.exe` spawn when no shell operators exist (avoids ~150 ms pwsh startup)
//! - Safe `.cmd`/`.bat` launch via `cmd.exe /d /s /c ""path" args"` (`raw_arg`)
//! - Uses `std::process::Command` + `CREATE_NO_WINDOW` (safe in Windows release builds)
//! - Dedicated per-command Win32 Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`)
//! - 150 ms orphan-pipe cutoff so background grandchildren holding stdout/stderr never hang
//! - Parallel (default) OR `sequential: true` (stop-on-error) execution under a water-filling budget
//! - Typed `check_policy` inspects every command in `cmds` before execution

use crate::llm::{BoxFuture, ToolSchema};
use crate::policy::{PolicyDecision, SecurityPolicy, ToolPack};
use crate::tools::digest::{self, BatchEntry};
use crate::tools::tasks::{
    SpawnOutcome, TaskManager, DEFAULT_WAIT_MS_BEFORE_ASYNC, MAX_WAIT_MS_BEFORE_ASYNC,
    MIN_WAIT_MS_BEFORE_ASYNC,
};
use crate::tools::{Tool, ToolContext, ToolOutput};
use serde_json::{json, Value};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

const MAX_BATCH_CMDS: usize = 12;
const DEFAULT_TIMEOUT_MS: u64 = 30_000;
const MIN_TIMEOUT_MS: u64 = 500;
const MAX_TIMEOUT_MS: u64 = 600_000;
const ORPHAN_PIPE_GRACE_MS: u64 = 150;
const MAX_CAPTURE_BYTES: usize = 2 * 1024 * 1024;
const DEFAULT_BATCH_BUDGET: usize = 24_000;
const MAX_BATCH_BUDGET: usize = 64_000;

pub struct ExecBatchTool;

impl Tool for ExecBatchTool {
    fn name(&self) -> &str {
        "exec_batch"
    }

    fn pack(&self) -> ToolPack {
        ToolPack::Exec
    }

    fn is_mutating(&self) -> bool {
        false
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.name().into(),
            description: "Execute 1 to 12 Windows commands with native Win32 Job Object isolation, 150 ms orphan-pipe cutoff, ANSI stripping, auto-structured [DIAGNOSTICS] for Cargo/Zig/tsc/Vitest/Pytest, and a water-filling output budget. Simple commands (including quoted inline scripts like python -c \"...\") spawn directly via CreateProcess; set sequential=true for build->test chains. Example: {\"cmds\":[\"cargo check\",\"cargo test\"],\"sequential\":true}.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "cmds": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "1 to 12 commands to execute"
                    },
                    "sequential": { "type": "boolean", "description": "Run commands sequentially, stopping on first non-zero exit (default false = parallel)" },
                    "cwd": { "type": "string", "description": "Optional working directory (workspace-relative or absolute)" },
                    "timeout_ms": { "type": "integer", "minimum": 500, "maximum": 600000, "description": "Per-command timeout in ms (default 30000, max 600000)" },
                    "compact": { "type": "boolean", "description": "Strip ANSI escapes and fold repetitive build/test lines (default true)" },
                    "max_output_bytes": { "type": "integer", "minimum": 1000, "maximum": 64000, "description": "Total response byte budget shared across commands (default 24000, cap 64000)" },
                    "wait_ms_before_async": { "type": "integer", "minimum": 500, "maximum": 60000, "description": "Optional wait window in ms (500..=60000) before promoting a single command to a background task" },
                    "is_daemon": { "type": "boolean", "description": "Run a single command as a persistent background daemon task (default false)" }
                },
                "required": ["cmds"]
            }),
        }
    }

    fn summarize_call(&self, args: &Value) -> String {
        let Some(cmds) = args.get("cmds").and_then(Value::as_array) else {
            return "exec_batch".into();
        };
        let list: Vec<&str> = cmds.iter().filter_map(Value::as_str).collect();
        if list.len() == 1 {
            list[0].to_string()
        } else {
            format!("{} cmds: {}", list.len(), list.join(" ; "))
        }
    }

    fn check_policy(&self, args: &Value, policy: &SecurityPolicy) -> PolicyDecision {
        if !policy.is_tool_visible(self.pack(), false) {
            return PolicyDecision::Deny {
                reason: "Tool 'exec_batch' is disabled by active security policy".into(),
            };
        }
        if let Some(cwd) = args.get("cwd").and_then(Value::as_str) {
            if let Err(reason) = policy.resolve_file_read(cwd) {
                return PolicyDecision::Deny { reason };
            }
        }
        let Some(cmds) = args.get("cmds").and_then(Value::as_array) else {
            return PolicyDecision::Allow; // Let execute return validation error.
        };
        let mut ask_reason: Option<String> = None;
        let mut flagged: Vec<String> = Vec::new();
        for item in cmds {
            let Some(cmd) = item.as_str() else {
                continue;
            };
            match policy.check_command(cmd) {
                PolicyDecision::Deny { reason } => return PolicyDecision::Deny { reason },
                PolicyDecision::Ask { reason, summary } => {
                    if ask_reason.is_none() {
                        ask_reason = Some(reason);
                    }
                    flagged.push(summary);
                }
                PolicyDecision::Allow => {}
            }
        }
        if let Some(reason) = ask_reason {
            return PolicyDecision::Ask {
                reason,
                summary: flagged.join("\n"),
            };
        }
        PolicyDecision::Allow
    }

    fn execute<'a>(
        &'a self,
        args: Value,
        ctx: &'a ToolContext,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            let cwd = match args.get("cwd").and_then(Value::as_str) {
                Some(raw) if !raw.trim().is_empty() => match ctx.policy.resolve_file_read(raw) {
                    Ok(p) => p,
                    Err(e) => return ToolOutput::err(e),
                },
                _ => ctx.workspace_root.clone(),
            };
            if let Some(ref elev) = ctx.elevated_executor {
                return elev
                    .execute(
                        "exec_batch",
                        args,
                        &ctx.workspace_root,
                        Some(&cwd),
                        ctx.bundled_bin_dir.as_deref(),
                        cancel,
                    )
                    .await;
            }
            let is_daemon = args.get("is_daemon").and_then(Value::as_bool).unwrap_or(false);
            let wait_ms_opt = args.get("wait_ms_before_async").and_then(Value::as_u64);
            if let Some(ref tasks) = ctx.tasks {
                if is_daemon || wait_ms_opt.is_some() {
                    if let Some(cmds_val) = args.get("cmds").and_then(Value::as_array) {
                        if cmds_val.len() == 1 {
                            if let Some(cmd_str) =
                                cmds_val[0].as_str().map(str::trim).filter(|s| !s.is_empty())
                            {
                                let wait_ms = wait_ms_opt
                                    .unwrap_or(DEFAULT_WAIT_MS_BEFORE_ASYNC)
                                    .clamp(MIN_WAIT_MS_BEFORE_ASYNC, MAX_WAIT_MS_BEFORE_ASYNC);
                                return execute_single_with_tasks(
                                    cmd_str.to_string(),
                                    &args,
                                    cwd,
                                    ctx.bundled_bin_dir.as_deref(),
                                    tasks.clone(),
                                    is_daemon,
                                    wait_ms,
                                    cancel,
                                )
                                .await;
                            }
                        }
                    }
                }
            }
            execute_exec_batch_local(args, cwd, ctx.bundled_bin_dir.as_deref(), cancel).await
        })
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_single_with_tasks(
    cmd_str: String,
    args: &Value,
    cwd: PathBuf,
    bundled_bin_dir: Option<&Path>,
    tasks: Arc<TaskManager>,
    is_daemon: bool,
    wait_ms: u64,
    cancel: CancellationToken,
) -> ToolOutput {
    let compact = args.get("compact").and_then(Value::as_bool).unwrap_or(true);
    let budget = args
        .get("max_output_bytes")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_BATCH_BUDGET as u64)
        .clamp(1_000, MAX_BATCH_BUDGET as u64) as usize;
    let bundled_bin = bundled_bin_dir.map(Path::to_path_buf);
    let cmd_for_task = cmd_str.clone();

    let spawn_res = tokio::task::spawn_blocking(move || {
        tasks.spawn_with_wait(
            &cmd_for_task,
            &cwd,
            is_daemon,
            wait_ms,
            bundled_bin.as_deref(),
            &cancel,
        )
    })
    .await;

    let outcome = match spawn_res {
        Ok(Ok(o)) => o,
        Ok(Err(e)) => return ToolOutput::err(e),
        Err(e) => return ToolOutput::err(format!("Task spawn panic: {e}")),
    };

    match outcome {
        SpawnOutcome::Completed {
            exit_code,
            output,
            elapsed_ms,
        } => {
            let (_, output_slice) = normalize_windows_cmd(&cmd_str);
            let compacted = if compact {
                digest::compact_build_log(&output)
            } else {
                digest::strip_ansi_and_progress(&output)
            };
            let final_output = apply_output_slice(compacted, output_slice);
            let status_str = match exit_code {
                Some(c) => format!("exit={c}"),
                None => "spawn-error".to_string(),
            };
            let header = format!("=== [0] `{cmd_str}` ({status_str}, {elapsed_ms}ms, task) ===");
            let body = if final_output.trim().is_empty() {
                "[no output]".to_string()
            } else {
                final_output
            };
            ToolOutput {
                ok: exit_code == Some(0),
                content: digest::format_batch_waterfill(vec![BatchEntry { header, body }], budget),
                exit_code,
                ..Default::default()
            }
        }
        SpawnOutcome::Backgrounded {
            snapshot,
            initial_output,
        } => {
            let payload = json!({
                "taskId": snapshot.task_id,
                "status": "running",
                "isDaemon": snapshot.is_daemon,
                "initialOutput": initial_output,
            });
            ToolOutput::ok(payload.to_string())
        }
    }
}

pub(crate) async fn execute_exec_batch_local(
    args: Value,
    cwd: PathBuf,
    bundled_bin_dir: Option<&Path>,
    cancel: CancellationToken,
) -> ToolOutput {
    let Some(cmds_val) = args.get("cmds").and_then(Value::as_array) else {
        return ToolOutput::err("Missing required array parameter 'cmds'");
    };
    if cmds_val.is_empty() {
        return ToolOutput::err("'cmds' must contain at least 1 command");
    }
    if cmds_val.len() > MAX_BATCH_CMDS {
        return ToolOutput::err(format!(
            "'cmds' exceeds maximum of {MAX_BATCH_CMDS} commands per batch"
        ));
    }
    let mut cmds = Vec::with_capacity(cmds_val.len());
    for item in cmds_val {
        match item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => cmds.push(s.to_string()),
            None => return ToolOutput::err("All entries in 'cmds' must be non-empty strings"),
        }
    }

    let sequential = args.get("sequential").and_then(Value::as_bool).unwrap_or(false);
    let compact = args.get("compact").and_then(Value::as_bool).unwrap_or(true);
    let timeout = Duration::from_millis(
        args.get("timeout_ms")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_TIMEOUT_MS)
            .clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS),
    );
    let budget = args
        .get("max_output_bytes")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_BATCH_BUDGET as u64)
        .clamp(1_000, MAX_BATCH_BUDGET as u64) as usize;
    let bundled_bin = bundled_bin_dir.map(Path::to_path_buf);

    let mut results: Vec<CmdRunResult> = Vec::with_capacity(cmds.len());
    if sequential {
        for cmd_str in cmds {
            if cancel.is_cancelled() {
                return ToolOutput::err("Command batch cancelled");
            }
            let c_cwd = cwd.clone();
            let c_bin = bundled_bin.clone();
            let c_tok = cancel.clone();
            let res = tokio::task::spawn_blocking(move || {
                run_single_command(&cmd_str, &c_cwd, c_bin.as_deref(), timeout, compact, &c_tok)
            })
            .await
            .unwrap_or_else(|e| CmdRunResult::spawn_err("cmd", format!("task panic: {e}")));
            let failed = res.exit_code != Some(0);
            results.push(res);
            if failed {
                break;
            }
        }
    } else {
        let mut handles = Vec::with_capacity(cmds.len());
        for cmd_str in cmds {
            let c_cwd = cwd.clone();
            let c_bin = bundled_bin.clone();
            let c_tok = cancel.clone();
            handles.push(tokio::task::spawn_blocking(move || {
                run_single_command(&cmd_str, &c_cwd, c_bin.as_deref(), timeout, compact, &c_tok)
            }));
        }
        for h in handles {
            let res = h
                .await
                .unwrap_or_else(|e| CmdRunResult::spawn_err("cmd", format!("task panic: {e}")));
            results.push(res);
        }
    }

    let all_ok = results.iter().all(|r| r.exit_code == Some(0));
    let last_exit = results.last().and_then(|r| r.exit_code);
    let entries: Vec<BatchEntry> = results
        .into_iter()
        .enumerate()
        .map(|(idx, r)| {
            let mode_tag = r.spawn_mode;
            let status_str = match (r.timed_out, r.cancelled, r.exit_code) {
                (true, _, _) => "TIMEOUT".to_string(),
                (_, true, _) => "CANCELLED".to_string(),
                (_, _, Some(c)) => format!("exit={c}"),
                _ => "spawn-error".to_string(),
            };
            let header = format!(
                "=== [{idx}] `{}` ({status_str}, {}ms, {mode_tag}) ===",
                r.cmd, r.duration_ms
            );
            let body = if r.output.trim().is_empty() {
                "[no output]".to_string()
            } else {
                r.output
            };
            BatchEntry { header, body }
        })
        .collect();

    ToolOutput {
        ok: all_ok,
        content: digest::format_batch_waterfill(entries, budget),
        exit_code: last_exit,
        ..Default::default()
    }
}

struct CmdRunResult {
    cmd: String,
    exit_code: Option<i32>,
    timed_out: bool,
    cancelled: bool,
    spawn_mode: &'static str,
    duration_ms: u64,
    output: String,
}

impl CmdRunResult {
    fn spawn_err(cmd: &str, msg: String) -> Self {
        Self {
            cmd: cmd.to_string(),
            exit_code: None,
            timed_out: false,
            cancelled: false,
            spawn_mode: "error",
            duration_ms: 0,
            output: msg,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OutputSlice {
    None,
    Head(usize),
    Tail(usize),
}

/// Strip harmless Linux-isms from the tail of a command so Windows direct `.exe`
/// execution succeeds on the first try without spawning `cmd.exe` or failing on
/// missing Unix `tail`/`head` utilities:
/// - Trailing `2>&1` (stdout+stderr are always captured together natively)
/// - Trailing `| tail -n N` / `| tail -N` / `| head -n N` / `| head -N`
pub(crate) fn normalize_windows_cmd(raw: &str) -> (&str, OutputSlice) {
    let mut s = raw.trim();
    let mut slice = OutputSlice::None;

    // Check trailing `| tail ...` or `| head ...` (only if the RHS is strictly a tail/head filter).
    if let Some(pipe_idx) = s.rfind('|') {
        let rhs = s[pipe_idx + 1..].trim();
        let parts: Vec<&str> = rhs.split_whitespace().collect();
        let parsed = match parts.as_slice() {
            ["tail", "-n", n] => n.parse::<usize>().ok().map(OutputSlice::Tail),
            ["tail", flag] if flag.starts_with('-') => {
                flag[1..].parse::<usize>().ok().map(OutputSlice::Tail)
            }
            ["tail"] => Some(OutputSlice::Tail(10)),
            ["head", "-n", n] => n.parse::<usize>().ok().map(OutputSlice::Head),
            ["head", flag] if flag.starts_with('-') => {
                flag[1..].parse::<usize>().ok().map(OutputSlice::Head)
            }
            ["head"] => Some(OutputSlice::Head(10)),
            _ => None,
        };
        if let Some(sl) = parsed {
            s = s[..pipe_idx].trim();
            slice = sl;
        }
    }

    // Strip redundant trailing `2>&1` (stdout and stderr are already merged).
    if let Some(stripped) = s.strip_suffix("2>&1") {
        s = stripped.trim_end();
    }

    (s, slice)
}

fn apply_output_slice(text: String, slice: OutputSlice) -> String {
    match slice {
        OutputSlice::None => text,
        OutputSlice::Head(n) => {
            if n == 0 {
                return String::new();
            }
            text.lines().take(n).collect::<Vec<_>>().join("\n")
        }
        OutputSlice::Tail(n) => {
            if n == 0 {
                return String::new();
            }
            let lines: Vec<&str> = text.lines().collect();
            let start = lines.len().saturating_sub(n);
            lines[start..].join("\n")
        }
    }
}

fn run_single_command(
    raw_cmd: &str,
    cwd: &Path,
    bundled_bin: Option<&Path>,
    timeout: Duration,
    compact: bool,
    cancel: &CancellationToken,
) -> CmdRunResult {
    let t0 = Instant::now();
    let (effective_cmd, output_slice) = normalize_windows_cmd(raw_cmd);
    let (mut cmd, spawn_mode) = build_command(effective_cmd, cwd, bundled_bin);
    cmd.current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return CmdRunResult {
                cmd: raw_cmd.to_string(),
                exit_code: None,
                timed_out: false,
                cancelled: false,
                spawn_mode,
                duration_ms: t0.elapsed().as_millis() as u64,
                output: format!("Failed to spawn command: {e}"),
            };
        }
    };

    #[cfg(windows)]
    let job = WinJobGuard::attach(&child);

    let (tx_out, rx_out) = mpsc::channel::<Vec<u8>>();
    let (tx_err, rx_err) = mpsc::channel::<Vec<u8>>();

    if let Some(stdout) = child.stdout.take() {
        spawn_capped_reader(stdout, tx_out);
    } else {
        let _ = tx_out.send(Vec::new());
    }
    if let Some(stderr) = child.stderr.take() {
        spawn_capped_reader(stderr, tx_err);
    } else {
        let _ = tx_err.send(Vec::new());
    }

    let mut exit_code = None;
    let mut timed_out = false;
    let mut cancelled = false;

    loop {
        if cancel.is_cancelled() {
            cancelled = true;
            let _ = child.kill();
            break;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                exit_code = status.code();
                break;
            }
            Ok(None) => {
                if t0.elapsed() >= timeout {
                    timed_out = true;
                    let _ = child.kill();
                    break;
                }
                std::thread::sleep(Duration::from_millis(12));
            }
            Err(_) => break,
        }
    }

    // 150 ms orphan-pipe cutoff: collect stdout/stderr quickly, then close the
    // Win32 Job Object so detached grandchildren holding pipes cannot stall us.
    let grace = Duration::from_millis(ORPHAN_PIPE_GRACE_MS);
    let out_bytes = rx_out.recv_timeout(grace).unwrap_or_default();
    let err_bytes = rx_err.recv_timeout(grace).unwrap_or_default();

    #[cfg(windows)]
    drop(job);

    let _ = child.wait();

    let mut combined = String::new();
    let out_str = decode_process_bytes(&out_bytes);
    let err_str = decode_process_bytes(&err_bytes);
    if !out_str.is_empty() {
        combined.push_str(&out_str);
    }
    if !err_str.is_empty() {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&err_str);
    }

    let compacted = if compact {
        digest::compact_build_log(&combined)
    } else {
        digest::strip_ansi_and_progress(&combined)
    };
    let final_output = apply_output_slice(compacted, output_slice);

    CmdRunResult {
        cmd: raw_cmd.to_string(),
        exit_code,
        timed_out,
        cancelled,
        spawn_mode,
        duration_ms: t0.elapsed().as_millis() as u64,
        output: final_output,
    }
}

pub(crate) fn decode_process_bytes(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Globalization::{MultiByteToWideChar, CP_OEMCP};
        // Under CREATE_NO_WINDOW (no attached UTF-8 console), cmd.exe and built-in
        // Windows tools emit OEM codepage bytes (CP437/CP850/CP1252). Decode via
        // Win32 MultiByteToWideChar(CP_OEMCP) so accents/Unicode stay intact.
        unsafe {
            let needed = MultiByteToWideChar(
                CP_OEMCP,
                0,
                bytes.as_ptr(),
                bytes.len().min(i32::MAX as usize) as i32,
                std::ptr::null_mut(),
                0,
            );
            if needed > 0 {
                let mut wide = vec![0u16; needed as usize];
                let written = MultiByteToWideChar(
                    CP_OEMCP,
                    0,
                    bytes.as_ptr(),
                    bytes.len().min(i32::MAX as usize) as i32,
                    wide.as_mut_ptr(),
                    needed,
                );
                if written > 0 {
                    wide.truncate(written as usize);
                    return String::from_utf16_lossy(&wide);
                }
            }
        }
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn spawn_capped_reader<R: Read + Send + 'static>(mut reader: R, tx: mpsc::Sender<Vec<u8>>) {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    if buf.len() < MAX_CAPTURE_BYTES {
                        let take = n.min(MAX_CAPTURE_BYTES - buf.len());
                        buf.extend_from_slice(&chunk[..take]);
                    }
                }
                Err(_) => break,
            }
        }
        let _ = tx.send(buf);
    });
}

/// Returns true only when shell metacharacters appear in UNQUOTED positions
/// (or `$var` expansion inside double quotes / newlines anywhere).
/// Keeps quoted inline scripts like `python -c "import time; print(time.time_ns())"`
/// and `git log --format="%h %s"` on the zero-overhead direct `.exe` spawn path.
fn contains_shell_syntax(cmd: &str) -> bool {
    let chars: Vec<char> = cmd.chars().collect();
    let mut quote: Option<char> = None;
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\n' || ch == '\r' {
            return true;
        }
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else if q == '"' && ch == '\\' && i + 1 < chars.len() && chars[i + 1] == '"' {
                    i += 1;
                } else if q == '"' && ch == '$' {
                    if let Some(&next) = chars.get(i + 1) {
                        if next.is_ascii_alphabetic() || next == '_' || next == '{' {
                            return true;
                        }
                    }
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                } else if matches!(
                    ch,
                    '|' | '&' | ';' | '>' | '<' | '`' | '$' | '%' | '(' | ')' | '*' | '?'
                ) {
                    return true;
                }
            }
        }
        i += 1;
    }
    quote.is_some()
}

fn try_parse_simple_argv(cmd: &str) -> Option<Vec<String>> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() || contains_shell_syntax(trimmed) {
        return None;
    }
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let chars: Vec<char> = trimmed.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else if q == '"' && ch == '\\' && i + 1 < chars.len() && chars[i + 1] == '"' {
                    cur.push('"');
                    i += 1;
                } else {
                    cur.push(ch);
                }
                in_token = true;
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                    in_token = true;
                } else if ch.is_whitespace() {
                    if in_token {
                        args.push(std::mem::take(&mut cur));
                        in_token = false;
                    }
                } else {
                    cur.push(ch);
                    in_token = true;
                }
            }
        }
        i += 1;
    }
    if quote.is_some() {
        return None;
    }
    if in_token {
        args.push(cur);
    }
    if args.is_empty() {
        None
    } else {
        Some(args)
    }
}

fn push_unique_dir(dirs: &mut Vec<PathBuf>, dir: PathBuf) {
    let key = dir.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
    if !dirs
        .iter()
        .any(|d| d.to_string_lossy().replace('/', "\\").to_ascii_lowercase() == key)
    {
        dirs.push(dir);
    }
}

fn augmented_path_dirs(bundled_bin: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(bin) = bundled_bin {
        if bin.is_dir() {
            push_unique_dir(&mut dirs, bin.to_path_buf());
            let git_cmd = bin.join("git").join("cmd");
            if git_cmd.is_dir() {
                push_unique_dir(&mut dirs, git_cmd);
            }
        }
        if let Some(root) = bin.parent() {
            let ffmpeg_bin = root.join("sdk").join("ffmpeg").join("bin");
            if ffmpeg_bin.is_dir() {
                push_unique_dir(&mut dirs, ffmpeg_bin);
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let bin = dir.join("bin");
            if bin.is_dir() {
                push_unique_dir(&mut dirs, bin.clone());
                let git_cmd = bin.join("git").join("cmd");
                if git_cmd.is_dir() {
                    push_unique_dir(&mut dirs, git_cmd);
                }
            }
            let ffmpeg_bin = dir.join("sdk").join("ffmpeg").join("bin");
            if ffmpeg_bin.is_dir() {
                push_unique_dir(&mut dirs, ffmpeg_bin);
            }
        }
    }
    if let Some(existing) = std::env::var_os("PATH") {
        for p in std::env::split_paths(&existing) {
            push_unique_dir(&mut dirs, p);
        }
    }
    dirs
}

fn resolve_executable(program: &str, cwd: &Path, path_dirs: &[PathBuf]) -> Option<PathBuf> {
    let exts = [".exe", ".com", ".cmd", ".bat"];
    let has_sep = program.contains('\\') || program.contains('/') || program.contains(':');

    let check = |base: &Path| -> Option<PathBuf> {
        let ext_low = base
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{}", e.to_ascii_lowercase()));
        if let Some(ref ext) = ext_low {
            if exts.contains(&ext.as_str()) && base.is_file() {
                return Some(base.to_path_buf());
            }
        }
        for ext in exts {
            let mut os = base.as_os_str().to_os_string();
            os.push(ext);
            let candidate = PathBuf::from(os);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        if ext_low.is_none() && base.is_file() {
            return Some(base.to_path_buf());
        }
        None
    };

    if has_sep {
        let p = PathBuf::from(program);
        let full = if p.is_absolute() { p } else { cwd.join(p) };
        return check(&full);
    }

    for dir in std::iter::once(cwd).chain(path_dirs.iter().map(PathBuf::as_path)) {
        if let Some(hit) = check(&dir.join(program)) {
            return Some(hit);
        }
    }
    None
}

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

fn needs_powershell(cmd: &str) -> bool {
    // Check quote-aware PowerShell sigils/operators (ignore `;` inside quoted inline scripts
    // like `echo START && python -c "import time; print(1)"` so they take the fast cmd.exe path).
    let chars: Vec<char> = cmd.chars().collect();
    let mut quote: Option<char> = None;
    let mut unquoted = String::with_capacity(cmd.len());
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\n' || ch == '\r' {
            return true;
        }
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else if q == '"' && ch == '\\' && i + 1 < chars.len() && chars[i + 1] == '"' {
                    i += 1;
                } else if q == '"' && ch == '$' {
                    if let Some(&next) = chars.get(i + 1) {
                        if next.is_ascii_alphabetic() || next == '_' || next == '{' {
                            return true;
                        }
                    }
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                    unquoted.push(' ');
                } else {
                    if matches!(ch, '$' | '`' | ';') {
                        return true;
                    }
                    if ch == '@' && matches!(chars.get(i + 1), Some('(' | '{')) {
                        return true;
                    }
                    unquoted.push(ch);
                }
            }
        }
        i += 1;
    }

    let low = unquoted.to_ascii_lowercase();
    // PowerShell comparison operators or common verb-noun cmdlets (in unquoted command positions)
    const PS_MARKERS: &[&str] = &[
        " -eq ",
        " -ne ",
        " -gt ",
        " -lt ",
        " -ge ",
        " -le ",
        " -match ",
        " -replace ",
        "get-",
        "set-",
        "new-",
        "remove-",
        "test-",
        "invoke-",
        "select-",
        "where-",
        "foreach-",
        "measure-",
        "sort-",
        "format-",
        "out-",
        "write-",
        "stop-",
        "start-",
        "import-",
        "export-",
        "convertfrom-",
        "convertto-",
        "resolve-",
        "join-path",
        "split-path",
        "copy-item",
        "move-item",
    ];
    PS_MARKERS.iter().any(|m| low.contains(m))
}

pub(crate) fn build_command(raw_cmd: &str, cwd: &Path, bundled_bin: Option<&Path>) -> (Command, &'static str) {
    let path_dirs = augmented_path_dirs(bundled_bin);
    let joined_path = std::env::join_paths(&path_dirs).ok();

    let (mut cmd, spawn_mode) = if let Some(argv) = try_parse_simple_argv(raw_cmd) {
        if let Some(resolved) = resolve_executable(&argv[0], cwd, &path_dirs) {
            let ext = resolved
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if ext == "cmd" || ext == "bat" {
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    let mut c = Command::new("cmd.exe");
                    let mut inner = format!("\"{}\"", resolved.display());
                    for a in &argv[1..] {
                        inner.push(' ');
                        inner.push_str(&quote_win_token(a));
                    }
                    c.raw_arg(format!("/d /s /c \"{inner}\""));
                    (c, "cmd")
                }
                #[cfg(not(windows))]
                {
                    let mut c = Command::new(&resolved);
                    c.args(&argv[1..]);
                    (c, "direct")
                }
            } else {
                let mut c = Command::new(&resolved);
                c.args(&argv[1..]);
                (c, "direct")
            }
        } else {
            build_shell_fallback(raw_cmd, cwd, &path_dirs)
        }
    } else {
        build_shell_fallback(raw_cmd, cwd, &path_dirs)
    };

    if let Some(p) = joined_path {
        cmd.env("PATH", p);
    }
    // Ensure Python children always emit UTF-8 even under CREATE_NO_WINDOW.
    cmd.env("PYTHONUTF8", "1").env("PYTHONIOENCODING", "utf-8");
    (cmd, spawn_mode)
}

fn build_shell_fallback(raw_cmd: &str, cwd: &Path, path_dirs: &[PathBuf]) -> (Command, &'static str) {
    #[cfg(windows)]
    {
        if !needs_powershell(raw_cmd) {
            // Fast path: cmd.exe starts in ~15-25ms vs ~280ms for pwsh.exe.
            use std::os::windows::process::CommandExt;
            let mut c = Command::new("cmd.exe");
            c.raw_arg(format!("/d /s /c \"{raw_cmd}\""));
            return (c, "cmd");
        }
        let shell = resolve_executable("pwsh", cwd, path_dirs)
            .or_else(|| resolve_executable("powershell", cwd, path_dirs))
            .unwrap_or_else(|| PathBuf::from("powershell.exe"));
        let mut c = Command::new(shell);
        c.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", raw_cmd]);
        (c, "pwsh")
    }
    #[cfg(not(windows))]
    {
        let _ = (cwd, path_dirs);
        let mut c = Command::new("sh");
        c.args(["-c", raw_cmd]);
        (c, "sh")
    }
}

#[cfg(windows)]
pub(crate) struct WinJobGuard {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
unsafe impl Send for WinJobGuard {}
#[cfg(windows)]
unsafe impl Sync for WinJobGuard {}

#[cfg(windows)]
impl WinJobGuard {
    pub(crate) fn attach(child: &std::process::Child) -> Option<Self> {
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
            let _ = AssignProcessToJobObject(job, proc_handle);
            Some(Self { handle: job })
        }
    }

    pub(crate) fn terminate(&self) {
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        unsafe {
            let _ = TerminateJobObject(self.handle, 1);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::WorkspacePolicy;
    use crate::tools::cache::{FileReadCache, ReadTracker};
    use std::sync::Arc;

    #[tokio::test]
    async fn exec_batch_runs_parallel_and_sequential_and_policy_blocks_destructive() {
        let dir = std::env::temp_dir().join(format!("bw-agent-exec-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&dir), None));
        let ctx = ToolContext {
            workspace_root: dir.clone(),
            policy: policy.clone(),
            read_cache: Arc::new(FileReadCache::new()),
            read_tracker: Arc::new(ReadTracker::new()),
            symbol_index: Arc::new(crate::tools::symbols::SymbolIndex::new()),
            bundled_bin_dir: None,
            brave_api_key: None,
            elevated_executor: None,
            artifacts_dir: None,
            tasks: None,
            interaction_gate: None,
        };

        let tool = ExecBatchTool;
        assert!(matches!(
            tool.check_policy(&json!({ "cmds": ["rm -rf dist"] }), &policy),
            PolicyDecision::Ask { .. }
        ));

        let out = tool
            .execute(
                json!({ "cmds": ["cmd /c echo hello-native", "cmd /c echo second-cmd"] }),
                &ctx,
                CancellationToken::new(),
            )
            .await;
        assert!(out.ok, "expected ok: {}", out.content);
        assert!(out.content.contains("hello-native"));
        assert!(out.content.contains("second-cmd"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows_cmd_normalizer_strips_redundant_stderr_and_tail_head_pipes() {
        assert_eq!(
            normalize_windows_cmd("cargo test --quiet stats 2>&1 | tail -30"),
            ("cargo test --quiet stats", OutputSlice::Tail(30))
        );
        assert_eq!(
            normalize_windows_cmd("git log --oneline | head -n 5"),
            ("git log --oneline", OutputSlice::Head(5))
        );
        assert_eq!(
            normalize_windows_cmd("cargo test 2>&1"),
            ("cargo test", OutputSlice::None)
        );
        assert!(try_parse_simple_argv("cargo test --quiet stats").is_some());
        assert_eq!(
            apply_output_slice("a\nb\nc\nd".into(), OutputSlice::Tail(2)),
            "c\nd"
        );
        assert_eq!(
            apply_output_slice("a\nb\nc\nd".into(), OutputSlice::Head(2)),
            "a\nb"
        );
        assert!(!needs_powershell("echo hello && dir /b"));
        assert!(!needs_powershell("cargo test && cargo clippy"));
        assert!(!needs_powershell(
            r#"echo START && python -c "import time; print(int(time.time()*1000))""#
        ));
        assert!(needs_powershell("Get-Process | Select-Object -First 5"));
        assert!(needs_powershell("echo $env:PATH"));
        assert!(needs_powershell(r#"echo "hello $env:USERNAME""#));

        // Quote-aware direct `.exe` argv parsing: inline python/node/git quoted scripts stay direct!
        assert_eq!(
            try_parse_simple_argv(r#"python -c "import time; print(time.time_ns())""#),
            Some(vec![
                "python".to_string(),
                "-c".to_string(),
                "import time; print(time.time_ns())".to_string()
            ])
        );
        assert_eq!(
            try_parse_simple_argv(r#"git log --format="%h %s" -n 5"#),
            Some(vec![
                "git".to_string(),
                "log".to_string(),
                "--format=%h %s".to_string(),
                "-n".to_string(),
                "5".to_string()
            ])
        );
        assert!(try_parse_simple_argv(r#"echo "hello $env:USERNAME""#).is_none());
        assert_eq!(decode_process_bytes("éèê".as_bytes()), "éèê");
        // Non-UTF-8 OEM bytes must decode cleanly without replacement chars on Windows.
        let non_utf8 = decode_process_bytes(&[0x82, 0x8A, 0x88]);
        assert!(!non_utf8.contains('\u{FFFD}'), "got replacement char: {non_utf8}");
    }

    #[tokio::test]
    async fn exec_batch_delegates_single_async_and_daemon_calls_to_task_manager() {
        let dir = std::env::temp_dir().join(format!("bw-agent-exec-async-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&dir), None));
        let tasks = Arc::new(TaskManager::new());
        let ctx = ToolContext {
            workspace_root: dir.clone(),
            policy,
            read_cache: Arc::new(FileReadCache::new()),
            read_tracker: Arc::new(ReadTracker::new()),
            symbol_index: Arc::new(crate::tools::symbols::SymbolIndex::new()),
            bundled_bin_dir: None,
            brave_api_key: None,
            elevated_executor: None,
            artifacts_dir: None,
            tasks: Some(tasks.clone()),
            interaction_gate: None,
        };
        let tool = ExecBatchTool;

        // Schema reflects 600_000 ms timeout cap and async/daemon params.
        let schema = tool.schema();
        assert_eq!(schema.parameters["properties"]["timeout_ms"]["maximum"], 600000);
        assert_eq!(schema.parameters["properties"]["wait_ms_before_async"]["minimum"], 500);
        assert_eq!(schema.parameters["properties"]["wait_ms_before_async"]["maximum"], 60000);
        assert_eq!(schema.parameters["properties"]["is_daemon"]["type"], "boolean");

        // Fast single command with wait_ms_before_async returns inline output identically.
        let fast = tool
            .execute(
                json!({ "cmds": ["cmd /c echo fast-inline"], "wait_ms_before_async": 5000 }),
                &ctx,
                CancellationToken::new(),
            )
            .await;
        assert!(fast.ok, "fast failed: {}", fast.content);
        assert_eq!(fast.exit_code, Some(0));
        assert!(fast.content.contains("fast-inline"));
        assert!(tasks.list().is_empty());

        // Daemon mode returns JSON { taskId, status: "running", isDaemon: true, initialOutput }.
        let daemon = tool
            .execute(
                json!({ "cmds": [r#"python -c "import time; time.sleep(30)""#], "is_daemon": true }),
                &ctx,
                CancellationToken::new(),
            )
            .await;
        assert!(daemon.ok, "daemon failed: {}", daemon.content);
        let parsed: Value = serde_json::from_str(&daemon.content).expect("daemon json");
        let task_id = parsed["taskId"].as_str().expect("taskId").to_string();
        assert_eq!(parsed["status"], "running");
        assert_eq!(parsed["isDaemon"], true);
        assert!(parsed["initialOutput"].is_string());

        tasks.kill(&task_id).expect("kill daemon");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
