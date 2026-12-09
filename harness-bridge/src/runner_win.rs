//! Native Win32 command & parallel batch runner (`win_run_batch`) for the
//! embedded Codex harness.
//!
//! Capabilities:
//! - Direct `.exe` spawn when no shell operators are used (avoids ~150 ms PowerShell startup)
//! - Safe `.cmd`/`.bat` launch via `cmd.exe /d /s /c ""path" args"` (`raw_arg`)
//! - Dedicated per-command Win32 Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`)
//! - **150 ms orphan-pipe cutoff**: if a command exits while a background grandchild still holds
//!   stdout/stderr open, lingering job helpers are reaped after 150 ms instead of hanging 25-60 s
//! - Parallel execution of 1..=12 commands under a water-filling shared byte budget + optional
//!   ANSI stripping & repetitive build-log compaction
//! - Uses `std::process::Command` + `CREATE_NO_WINDOW` (safe in Windows release builds) and
//!   avoids `CREATE_SUSPENDED` / `ResumeThread` to prevent AV injector heuristics.
//!
//! Guarded at two layers:
//! 1. `src-tauri/src/harness/rpc.rs` runs every command in `cmds` through `DeleteGuard` + tamper
//!    protection (hard-blocked in `ReadOnly`, prompted/blocked on destructive matches).
//! 2. `mcp_fs.rs` refuses `win_run_batch` when `McpToolsConfig.read_only` is true.

use serde_json::{json, Value};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use crate::digest::{self, BatchEntry};

const MAX_BATCH_CMDS: usize = 12;
const DEFAULT_TIMEOUT_MS: u64 = 30_000;
const MIN_TIMEOUT_MS: u64 = 500;
const MAX_TIMEOUT_MS: u64 = 120_000;
const ORPHAN_PIPE_GRACE_MS: u64 = 150;
const MAX_CAPTURE_BYTES: usize = 2 * 1024 * 1024;
const DEFAULT_BATCH_BUDGET: usize = 12_000;
const MAX_BATCH_BUDGET: usize = 32_000;

pub fn tool_definition() -> Value {
    json!({
        "name": "win_run_batch",
        "description": "Run 1 to 12 Windows commands in parallel with native Win32 Job Object isolation, 150 ms orphan-pipe cutoff (eliminates 30-60s pipe hangs from detached children), automatic build-log compaction, and a shared byte budget. Simple commands ('git status -sb', 'cargo check --locked') spawn directly without PowerShell startup overhead; pipelines/cmdlets automatically run via pwsh/powershell. Subject to Harness Delete Guard (blocked in Read-Only mode).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "cmds": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "1 to 12 commands to execute in parallel"
                },
                "cwd": { "type": "string", "description": "Optional working directory (absolute or workspace-relative; defaults to active workspace root)" },
                "root": { "type": "string", "description": "Optional explicit workspace root for resolving relative cwd" },
                "timeout_ms": { "type": "integer", "minimum": 500, "maximum": 120000, "description": "Per-command timeout in ms (default 30000, max 120000)" },
                "compact": { "type": "boolean", "description": "Strip ANSI escapes and fold repetitive build/test lines (default true)" },
                "max_output_bytes": { "type": "integer", "minimum": 1000, "maximum": 32000, "description": "Total response byte budget shared across all commands (default 12000, cap 32000)" }
            },
            "required": ["cmds"]
        }
    })
}

// ---------------------------------------------------------------------------
// Command parsing & executable resolution (direct spawn vs shell fallback)
// ---------------------------------------------------------------------------

fn contains_shell_syntax(cmd: &str) -> bool {
    cmd.contains('\n')
        || cmd.contains('\r')
        || cmd.contains('|')
        || cmd.contains('&')
        || cmd.contains(';')
        || cmd.contains('>')
        || cmd.contains('<')
        || cmd.contains('`')
        || cmd.contains('$')
        || cmd.contains('%')
        || cmd.contains('(')
        || cmd.contains(')')
        || cmd.contains('*')
        || cmd.contains('?')
}

/// Parses a simple command string without shell operators into `[program, args...]`.
/// Returns `None` if shell features or unmatched quotes are present.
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

fn augmented_path_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let bin = dir.join("bin");
            if bin.is_dir() {
                let git_cmd = bin.join("git").join("cmd");
                dirs.push(bin);
                if git_cmd.is_dir() {
                    dirs.push(git_cmd);
                }
            }
        }
    }
    if let Some(existing) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&existing));
    }
    dirs
}

fn resolve_executable(program: &str, cwd: &Path, path_dirs: &[PathBuf]) -> Option<PathBuf> {
    let exts = [".exe", ".com", ".cmd", ".bat"];
    let has_sep = program.contains('\\') || program.contains('/') || program.contains(':');

    let check_candidate = |base: &Path| -> Option<PathBuf> {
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
            let with_ext = PathBuf::from(os);
            if with_ext.is_file() {
                return Some(with_ext);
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
        return check_candidate(&full);
    }

    for dir in std::iter::once(cwd).chain(path_dirs.iter().map(PathBuf::as_path)) {
        if let Some(hit) = check_candidate(&dir.join(program)) {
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

fn is_python_exe(path: &Path) -> bool {
    path.file_stem()
        .and_then(|s| s.to_str())
        .map(|s| {
            let low = s.to_ascii_lowercase();
            low == "python" || low == "python3" || low == "py"
        })
        .unwrap_or(false)
}

fn build_command(raw_cmd: &str, cwd: &Path) -> (Command, bool) {
    let path_dirs = augmented_path_dirs();
    let joined_path = std::env::join_paths(&path_dirs).ok();

    let (mut cmd, direct) = if let Some(argv) = try_parse_simple_argv(raw_cmd) {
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
                    (c, true)
                }
                #[cfg(not(windows))]
                {
                    let mut c = Command::new(&resolved);
                    c.args(&argv[1..]);
                    (c, true)
                }
            } else {
                let mut c = Command::new(&resolved);
                c.args(&argv[1..]);
                if is_python_exe(&resolved) {
                    c.env("PYTHONUTF8", "1");
                    c.env("PYTHONIOENCODING", "utf-8");
                }
                (c, true)
            }
        } else {
            (build_shell_fallback(raw_cmd, cwd, &path_dirs), false)
        }
    } else {
        (build_shell_fallback(raw_cmd, cwd, &path_dirs), false)
    };

    cmd.current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(p) = joined_path {
        cmd.env("PATH", p);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    (cmd, direct)
}

fn build_shell_fallback(raw_cmd: &str, cwd: &Path, path_dirs: &[PathBuf]) -> Command {
    #[cfg(windows)]
    {
        let shell = resolve_executable("pwsh", cwd, path_dirs)
            .or_else(|| resolve_executable("powershell", cwd, path_dirs))
            .unwrap_or_else(|| PathBuf::from("powershell.exe"));
        let mut c = Command::new(shell);
        c.args(["-NoProfile", "-NonInteractive", "-Command", raw_cmd]);
        c
    }
    #[cfg(not(windows))]
    {
        let _ = (cwd, path_dirs);
        let mut c = Command::new("sh");
        c.args(["-c", raw_cmd]);
        c
    }
}

// ---------------------------------------------------------------------------
// Win32 Job Object + WaitForSingleObject + 150 ms orphan-pipe cutoff
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod win32_job {
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    pub type Handle = *mut c_void;
    pub const WAIT_TIMEOUT: u32 = 0x0000_0102;
    const JOB_OBJECT_BASIC_PROCESS_ID_LIST: u32 = 3;
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: u32 = 9;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct JobObjectBasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct JobObjectExtendedLimitInformation {
        basic_limit_information: JobObjectBasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[repr(C)]
    struct JobObjectBasicProcessIdList {
        number_of_assigned_processes: u32,
        number_of_process_ids_in_list: u32,
        process_id_list: [usize; 32],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(lp_job_attributes: *const c_void, lp_name: *const u16) -> Handle;
        fn SetInformationJobObject(
            h_job: Handle,
            job_object_info_class: u32,
            lp_job_object_info: *const c_void,
            cb_job_object_info_length: u32,
        ) -> i32;
        fn QueryInformationJobObject(
            h_job: Handle,
            job_object_info_class: u32,
            lp_job_object_info: *mut c_void,
            cb_job_object_info_length: u32,
            lp_return_length: *mut u32,
        ) -> i32;
        fn AssignProcessToJobObject(h_job: Handle, h_process: Handle) -> i32;
        fn TerminateJobObject(h_job: Handle, u_exit_code: u32) -> i32;
        fn WaitForSingleObject(h_handle: Handle, dw_milliseconds: u32) -> u32;
        fn CloseHandle(h_object: Handle) -> i32;
        fn GetLastError() -> u32;
    }

    pub struct OwnedJob(Handle);

    unsafe impl Send for OwnedJob {}

    impl OwnedJob {
        pub fn create_kill_on_close() -> Result<Self, String> {
            let h = unsafe { CreateJobObjectW(null(), null()) };
            if h.is_null() {
                return Err(format!("CreateJobObjectW failed (err={})", unsafe {
                    GetLastError()
                }));
            }
            let job = Self(h);
            let mut info: JobObjectExtendedLimitInformation = unsafe { std::mem::zeroed() };
            info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = unsafe {
                SetInformationJobObject(
                    job.0,
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                    (&raw const info) as *const c_void,
                    std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
                )
            };
            if ok == 0 {
                return Err(format!("SetInformationJobObject failed (err={})", unsafe {
                    GetLastError()
                }));
            }
            Ok(job)
        }

        pub fn assign_process(&self, process_handle: Handle) -> bool {
            unsafe { AssignProcessToJobObject(self.0, process_handle) != 0 }
        }

        pub fn active_process_count(&self) -> usize {
            let mut list: JobObjectBasicProcessIdList = unsafe { std::mem::zeroed() };
            let mut ret_len: u32 = 0;
            let ok = unsafe {
                QueryInformationJobObject(
                    self.0,
                    JOB_OBJECT_BASIC_PROCESS_ID_LIST,
                    (&raw mut list) as *mut c_void,
                    std::mem::size_of::<JobObjectBasicProcessIdList>() as u32,
                    &mut ret_len,
                )
            };
            if ok != 0 {
                list.number_of_assigned_processes as usize
            } else {
                0
            }
        }

        pub fn terminate(&self, exit_code: u32) {
            unsafe {
                TerminateJobObject(self.0, exit_code);
            }
        }
    }

    impl Drop for OwnedJob {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    CloseHandle(self.0);
                }
                self.0 = null_mut();
            }
        }
    }

    pub fn wait_process(handle: Handle, timeout_ms: u32) -> u32 {
        unsafe { WaitForSingleObject(handle, timeout_ms) }
    }
}

struct CaptureBuf {
    bytes: Vec<u8>,
    truncated: bool,
}

fn spawn_pipe_drainer<R: Read + Send + 'static>(
    mut reader: R,
    eof_tx: mpsc::Sender<()>,
) -> Arc<Mutex<CaptureBuf>> {
    let shared = Arc::new(Mutex::new(CaptureBuf {
        bytes: Vec::new(),
        truncated: false,
    }));
    let out = shared.clone();
    std::thread::spawn(move || {
        let mut chunk = [0u8; 16 * 1024];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if let Ok(mut guard) = out.lock() {
                        if guard.bytes.len() < MAX_CAPTURE_BYTES {
                            let avail = MAX_CAPTURE_BYTES - guard.bytes.len();
                            let take = n.min(avail);
                            guard.bytes.extend_from_slice(&chunk[..take]);
                            if take < n {
                                guard.truncated = true;
                            }
                        } else {
                            guard.truncated = true;
                        }
                    }
                }
            }
        }
        let _ = eof_tx.send(());
    });
    shared
}

pub struct RunOneOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
    pub timed_out: bool,
    pub reaped_helpers: usize,
    pub direct_spawn: bool,
    pub elapsed_ms: u128,
}

pub fn run_one_command(raw_cmd: &str, cwd: &Path, timeout_ms: u64) -> Result<RunOneOutput, String> {
    let t0 = Instant::now();
    let (mut cmd, direct_spawn) = build_command(raw_cmd, cwd);

    #[cfg(windows)]
    let job = win32_job::OwnedJob::create_kill_on_close().ok();

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn command '{raw_cmd}': {e}"))?;

    #[cfg(windows)]
    let job_attached = {
        use std::os::windows::io::AsRawHandle;
        job.as_ref()
            .is_some_and(|j| j.assign_process(child.as_raw_handle() as win32_job::Handle))
    };

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "child stdout pipe missing".to_string())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "child stderr pipe missing".to_string())?;

    let (eof_tx, eof_rx) = mpsc::channel::<()>();
    let out_buf = spawn_pipe_drainer(stdout, eof_tx.clone());
    let err_buf = spawn_pipe_drainer(stderr, eof_tx);

    let mut timed_out = false;
    let mut reaped_helpers = 0usize;

    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        let wait_ms = timeout_ms.min(u32::MAX as u64) as u32;
        let wait_res = win32_job::wait_process(child.as_raw_handle() as win32_job::Handle, wait_ms);
        if wait_res == win32_job::WAIT_TIMEOUT {
            timed_out = true;
            if let Some(ref j) = job {
                if job_attached {
                    j.terminate(1);
                }
            }
            let _ = child.kill();
        }
    }

    #[cfg(not(windows))]
    {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        timed_out = true;
                        let _ = child.kill();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    }

    let exit_code = match child.wait() {
        Ok(status) => status.code().unwrap_or(if timed_out { 124 } else { 1 }),
        Err(_) => {
            if timed_out {
                124
            } else {
                1
            }
        }
    };

    // Wait up to ORPHAN_PIPE_GRACE_MS (150 ms) for both stdout and stderr to hit EOF naturally.
    let mut eof_count = 0usize;
    let grace_deadline = Instant::now() + Duration::from_millis(ORPHAN_PIPE_GRACE_MS);
    while eof_count < 2 {
        let rem = grace_deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            break;
        }
        match eof_rx.recv_timeout(rem) {
            Ok(()) => eof_count += 1,
            Err(_) => break,
        }
    }

    // If a detached grandchild still holds stdout/stderr open past 150 ms, terminate the job tree
    // so pipe handles close immediately instead of stalling the agent for 25-60 seconds.
    if eof_count < 2 {
        #[cfg(windows)]
        if let Some(ref j) = job {
            if job_attached {
                let alive = j.active_process_count();
                reaped_helpers = alive.max(1);
                j.terminate(0);
            }
        }
        // Brief flush window for reader threads to observe EOF after job termination.
        let flush_deadline = Instant::now() + Duration::from_millis(200);
        while eof_count < 2 {
            let rem = flush_deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                break;
            }
            match eof_rx.recv_timeout(rem) {
                Ok(()) => eof_count += 1,
                Err(_) => break,
            }
        }
    }

    let stdout_str = out_buf
        .lock()
        .map(|g| String::from_utf8_lossy(&g.bytes).into_owned())
        .unwrap_or_default();
    let stderr_str = err_buf
        .lock()
        .map(|g| String::from_utf8_lossy(&g.bytes).into_owned())
        .unwrap_or_default();

    Ok(RunOneOutput {
        stdout: stdout_str,
        stderr: stderr_str,
        exit_code: if timed_out { 124 } else { exit_code },
        timed_out,
        reaped_helpers,
        direct_spawn,
        elapsed_ms: t0.elapsed().as_millis(),
    })
}

fn format_single_run(res: Result<RunOneOutput, String>, compact: bool) -> (bool, String, u128) {
    match res {
        Ok(out) => {
            let ok = out.exit_code == 0 && !out.timed_out;
            let stdout_clean = if compact {
                digest::compact_log(&out.stdout)
            } else {
                digest::strip_ansi(&out.stdout).trim_end().to_string()
            };
            let stderr_clean = if compact {
                digest::compact_log(&out.stderr)
            } else {
                digest::strip_ansi(&out.stderr).trim_end().to_string()
            };

            let mut parts = Vec::new();
            if !stdout_clean.trim().is_empty() {
                parts.push(stdout_clean);
            }
            if !stderr_clean.trim().is_empty() {
                parts.push(format!("[stderr]\n{stderr_clean}"));
            }
            if parts.is_empty() {
                parts.push("[no output]".to_string());
            }

            let mut meta = vec![format!("exit={}", out.exit_code)];
            if out.direct_spawn {
                meta.push("direct".to_string());
            } else {
                meta.push("shell".to_string());
            }
            if out.timed_out {
                meta.push("TIMED OUT".to_string());
            }
            if out.reaped_helpers > 0 {
                meta.push(format!("reaped {} orphan pipe helper(s)", out.reaped_helpers));
            }
            parts.push(format!("[{}]", meta.join(" · ")));

            (ok, parts.join("\n"), out.elapsed_ms)
        }
        Err(e) => (false, e, 0),
    }
}

pub fn run_win_run_batch(args: &Value, default_root: Option<&Path>) -> Result<String, String> {
    let raw_cmds = args
        .get("cmds")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "missing required array argument 'cmds'".to_string())?;
    if raw_cmds.is_empty() {
        return Err("argument 'cmds' must contain at least 1 command".to_string());
    }
    if raw_cmds.len() > MAX_BATCH_CMDS {
        return Err(format!(
            "win_run_batch accepts at most {MAX_BATCH_CMDS} commands per call (got {})",
            raw_cmds.len()
        ));
    }
    let mut cmds = Vec::with_capacity(raw_cmds.len());
    for (idx, item) in raw_cmds.iter().enumerate() {
        let s = item
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("cmds[{idx}] must be a non-empty string"))?;
        cmds.push(s.to_string());
    }

    let root = crate::mcp_fs::resolve_root_for_win(args, default_root)?;
    let cwd = match args.get("cwd").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw_cwd) => crate::mcp_fs::resolve_path_for_win(raw_cwd, &root)?,
        None => root,
    };
    if !cwd.is_dir() {
        return Err(format!("working directory does not exist: {}", cwd.display()));
    }

    let timeout_ms = args
        .get("timeout_ms")
        .and_then(|v| v.as_u64())
        .unwrap_or(DEFAULT_TIMEOUT_MS)
        .clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS);
    let compact = args
        .get("compact")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let budget = args
        .get("max_output_bytes")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(1_000, MAX_BATCH_BUDGET))
        .unwrap_or(DEFAULT_BATCH_BUDGET);

    let cwd_ref = cwd.as_path();
    let entries: Vec<BatchEntry> = std::thread::scope(|scope| {
        let handles: Vec<_> = cmds
            .iter()
            .map(|c| {
                scope.spawn(move || {
                    let res = run_one_command(c, cwd_ref, timeout_ms);
                    let (ok, body, elapsed_ms) = format_single_run(res, compact);
                    BatchEntry {
                        label: c.clone(),
                        ok,
                        body,
                        elapsed_ms,
                    }
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join().unwrap_or_else(|_| BatchEntry {
                    label: "cmd".into(),
                    ok: false,
                    body: "runner thread panicked".into(),
                    elapsed_ms: 0,
                })
            })
            .collect()
    });

    Ok(digest::format_budgeted_batch(&entries, budget))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn job_object_abi_and_parallel_batch_work() {
        let job = win32_job::OwnedJob::create_kill_on_close();
        assert!(job.is_ok(), "Job Object ABI failed: {:?}", job.err());

        let cwd = std::env::current_dir().unwrap();
        let out = run_win_run_batch(
            &json!({
                "cmds": [
                    "cmd /c echo alpha_one",
                    "cmd /c echo beta_two"
                ]
            }),
            Some(&cwd),
        )
        .unwrap();
        assert!(out.contains("alpha_one"), "got: {out}");
        assert!(out.contains("beta_two"), "got: {out}");
    }

    #[test]
    fn orphan_pipe_holder_is_reaped_after_150ms_instead_of_hanging() {
        let cwd = std::env::current_dir().unwrap();
        let t0 = Instant::now();
        // Spawns a detached child (`ping -n 15 127.0.0.1`) inheriting stdout/stderr while the
        // primary PowerShell process exits immediately. Without 150ms cutoff this would stall ~14s.
        let res = run_one_command(
            "Write-Output fast_done; Start-Process -NoNewWindow ping.exe -ArgumentList '-n','15','127.0.0.1'",
            &cwd,
            10_000,
        )
        .unwrap();
        let elapsed = t0.elapsed();
        assert!(
            elapsed < Duration::from_secs(3),
            "orphan pipe stalled for {:?} (expected <3s)",
            elapsed
        );
        assert!(res.stdout.contains("fast_done"), "stdout: {:?}", res.stdout);
        assert!(!res.timed_out);
    }

    #[test]
    fn simple_argv_parser_distinguishes_direct_and_shell_cmds() {
        assert_eq!(
            try_parse_simple_argv(r#"git commit -m "hello world""#),
            Some(vec![
                "git".to_string(),
                "commit".to_string(),
                "-m".to_string(),
                "hello world".to_string()
            ])
        );
        assert_eq!(try_parse_simple_argv("cargo test | findstr ok"), None);
        assert_eq!(try_parse_simple_argv("Get-ChildItem | Select -First 5"), None);
    }
}
