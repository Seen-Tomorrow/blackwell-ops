//! Background command/daemon manager and `manage_task` tool (Wave 1 Track 2).
//!
//! Spawns commands strictly via `std::process::Command` with explicit stdio,
//! `CREATE_NO_WINDOW` (Windows release-build safe), and a dedicated Win32 Job
//! Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) so child and grandchild trees
//! are always reaped cleanly on kill or `Drop`.

use crate::llm::{BoxFuture, ToolSchema};
use crate::policy::{PolicyDecision, PolicyMode, SecurityPolicy, ToolPack};
use crate::tools::exec;
use crate::tools::{Tool, ToolContext, ToolOutput};
use parking_lot::{Condvar, Mutex};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

pub const RING_BUFFER_BYTES: usize = 512 * 1024;
pub const DEFAULT_WAIT_MS_BEFORE_ASYNC: u64 = 5_000;
pub const MIN_WAIT_MS_BEFORE_ASYNC: u64 = 500;
pub const MAX_WAIT_MS_BEFORE_ASYNC: u64 = 60_000;

const DEFAULT_STATUS_TAIL_BYTES: usize = 16 * 1024;
const LIST_PREVIEW_TAIL_BYTES: usize = 4 * 1024;
const INITIAL_OUTPUT_TAIL_BYTES: usize = 16 * 1024;
const NOTIFICATION_TAIL_BYTES: usize = 4 * 1024;
const ORPHAN_PIPE_GRACE_MS: u64 = 150;
const INLINE_POLL_MS: u64 = 10;
const MONITOR_POLL_MS: u64 = 25;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskStatus {
    Running,
    Exited,
    Killed,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Exited => "exited",
            Self::Killed => "killed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskSnapshot {
    pub task_id: String,
    pub cmd: String,
    pub cwd: String,
    pub is_daemon: bool,
    pub status: TaskStatus,
    pub exit_code: Option<i32>,
    pub elapsed_ms: u64,
    pub output_tail: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskNotification {
    pub task_id: String,
    pub cmd: String,
    pub status: TaskStatus,
    pub is_daemon: bool,
    pub exit_code: Option<i32>,
    pub elapsed_ms: u64,
    pub output_tail: String,
}

#[derive(Debug, Clone)]
pub enum SpawnOutcome {
    Completed {
        exit_code: Option<i32>,
        output: String,
        elapsed_ms: u64,
    },
    Backgrounded {
        snapshot: TaskSnapshot,
        initial_output: String,
    },
}

struct RingBuffer {
    data: VecDeque<u8>,
    capacity: usize,
    truncated: bool,
}

impl RingBuffer {
    fn new(capacity: usize) -> Self {
        Self {
            data: VecDeque::new(),
            capacity,
            truncated: false,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        if self.capacity == 0 || bytes.is_empty() {
            return;
        }
        if bytes.len() >= self.capacity {
            let start = bytes.len() - self.capacity;
            self.data.clear();
            self.data.extend(&bytes[start..]);
            self.truncated = true;
            return;
        }
        if self.data.len() + bytes.len() > self.capacity {
            let excess = self.data.len() + bytes.len() - self.capacity;
            self.data.drain(..excess);
            self.truncated = true;
        }
        self.data.extend(bytes);
    }

    fn tail(&self, max_bytes: usize) -> (String, bool) {
        let total = self.data.len();
        let take = max_bytes.min(total);
        let start = total - take;
        let slice_truncated = self.truncated || start > 0;
        if take == 0 {
            return (String::new(), slice_truncated);
        }

        let (first, second) = self.data.as_slices();
        let mut raw = Vec::with_capacity(take);
        if start < first.len() {
            let from_first = (first.len() - start).min(take);
            raw.extend_from_slice(&first[start..start + from_first]);
            let rem = take - from_first;
            if rem > 0 {
                raw.extend_from_slice(&second[..rem]);
            }
        } else {
            let sec_start = start - first.len();
            raw.extend_from_slice(&second[sec_start..sec_start + take]);
        }

        // Avoid splitting a leading multi-byte UTF-8 sequence when sliced mid-stream.
        let mut offset = 0usize;
        if slice_truncated {
            while offset < raw.len() && offset < 3 && (raw[offset] & 0b1100_0000) == 0b1000_0000 {
                offset += 1;
            }
        }
        (exec::decode_process_bytes(&raw[offset..]), slice_truncated)
    }

    fn read_all(&self) -> String {
        self.tail(self.capacity).0
    }
}

struct ReaderTracker {
    remaining: Mutex<usize>,
    done: Condvar,
}

impl ReaderTracker {
    fn new(count: usize) -> Arc<Self> {
        Arc::new(Self {
            remaining: Mutex::new(count),
            done: Condvar::new(),
        })
    }

    fn mark_done(&self) {
        let mut rem = self.remaining.lock();
        if *rem > 0 {
            *rem -= 1;
        }
        if *rem == 0 {
            self.done.notify_all();
        }
    }

    fn wait_timeout(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let mut rem = self.remaining.lock();
        while *rem > 0 {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            if self.done.wait_for(&mut rem, left).timed_out() {
                break;
            }
        }
    }
}

fn spawn_ring_reader<R: Read + Send + 'static>(
    mut reader: R,
    ring: Arc<Mutex<RingBuffer>>,
    tracker: Arc<ReaderTracker>,
) {
    let _ = std::thread::Builder::new()
        .name("bw-task-io".to_string())
        .spawn(move || {
            let mut chunk = [0u8; 8192];
            loop {
                match reader.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        ring.lock().push(&chunk[..n]);
                    }
                }
            }
            tracker.mark_done();
        });
}

struct TaskMutable {
    status: TaskStatus,
    exit_code: Option<i32>,
    ended_at: Option<Instant>,
    child: Option<Child>,
    #[cfg(windows)]
    job: Option<exec::WinJobGuard>,
    kill_requested: bool,
}

struct TaskEntry {
    task_id: String,
    cmd: String,
    cwd: String,
    is_daemon: bool,
    started_at: Instant,
    ring: Arc<Mutex<RingBuffer>>,
    readers: Arc<ReaderTracker>,
    /// Separate mutex so `kill()` can terminate the Job Object immediately
    /// without deadlocking against a `send_input()` blocked on a full pipe.
    stdin: Mutex<Option<ChildStdin>>,
    state: Mutex<TaskMutable>,
    wake: Condvar,
    monitor: Mutex<Option<JoinHandle<()>>>,
}

impl TaskEntry {
    fn snapshot(&self, tail_bytes: usize) -> TaskSnapshot {
        let (status, exit_code, ended_at) = {
            let st = self.state.lock();
            (st.status, st.exit_code, st.ended_at)
        };
        let elapsed_ms = ended_at
            .unwrap_or_else(Instant::now)
            .saturating_duration_since(self.started_at)
            .as_millis() as u64;
        let (output_tail, truncated) = self.ring.lock().tail(tail_bytes);
        TaskSnapshot {
            task_id: self.task_id.clone(),
            cmd: self.cmd.clone(),
            cwd: self.cwd.clone(),
            is_daemon: self.is_daemon,
            status,
            exit_code,
            elapsed_ms,
            output_tail,
            truncated,
        }
    }
}

pub struct TaskManager {
    next_id: AtomicU64,
    tasks: Mutex<Vec<Arc<TaskEntry>>>,
    notifications: Arc<Mutex<VecDeque<TaskNotification>>>,
    shutting_down: AtomicBool,
}

impl TaskManager {
    pub fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            tasks: Mutex::new(Vec::new()),
            notifications: Arc::new(Mutex::new(VecDeque::new())),
            shutting_down: AtomicBool::new(false),
        }
    }

    pub fn spawn_with_wait(
        &self,
        cmd: &str,
        cwd: &Path,
        is_daemon: bool,
        wait_ms: u64,
        env_bin_dir: Option<&Path>,
        cancel: &CancellationToken,
    ) -> Result<SpawnOutcome, String> {
        if self.shutting_down.load(Ordering::SeqCst) {
            return Err("TaskManager is shutting down".to_string());
        }
        let started_at = Instant::now();
        let (effective_cmd, _) = exec::normalize_windows_cmd(cmd);
        let (mut command, _) = exec::build_command(effective_cmd, cwd, env_bin_dir);
        command
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = command
            .spawn()
            .map_err(|e| format!("Failed to spawn command: {e}"))?;

        #[cfg(windows)]
        let job = exec::WinJobGuard::attach(&child);

        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let ring = Arc::new(Mutex::new(RingBuffer::new(RING_BUFFER_BYTES)));
        let reader_count = usize::from(stdout.is_some()) + usize::from(stderr.is_some());
        let readers = ReaderTracker::new(reader_count);

        if let Some(out) = stdout {
            spawn_ring_reader(out, ring.clone(), readers.clone());
        }
        if let Some(err) = stderr {
            spawn_ring_reader(err, ring.clone(), readers.clone());
        }

        let wait_limit = Duration::from_millis(
            wait_ms.clamp(MIN_WAIT_MS_BEFORE_ASYNC, MAX_WAIT_MS_BEFORE_ASYNC),
        );

        if !is_daemon {
            loop {
                if cancel.is_cancelled() {
                    drop(stdin);
                    #[cfg(windows)]
                    if let Some(j) = job {
                        j.terminate();
                        drop(j);
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("Command cancelled".to_string());
                }
                match child.try_wait() {
                    Ok(Some(status)) => {
                        readers.wait_timeout(Duration::from_millis(ORPHAN_PIPE_GRACE_MS));
                        drop(stdin);
                        #[cfg(windows)]
                        drop(job);
                        let _ = child.wait();
                        let output = ring.lock().read_all();
                        let elapsed_ms = started_at.elapsed().as_millis() as u64;
                        return Ok(SpawnOutcome::Completed {
                            exit_code: status.code(),
                            output,
                            elapsed_ms,
                        });
                    }
                    Ok(None) => {
                        if started_at.elapsed() >= wait_limit {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(INLINE_POLL_MS));
                    }
                    Err(e) => {
                        readers.wait_timeout(Duration::from_millis(ORPHAN_PIPE_GRACE_MS));
                        drop(stdin);
                        #[cfg(windows)]
                        drop(job);
                        let _ = child.wait();
                        return Err(format!("Failed while waiting for command: {e}"));
                    }
                }
            }
        }

        let id_num = self.next_id.fetch_add(1, Ordering::Relaxed);
        let task_id = format!("task-{id_num}");
        let entry = Arc::new(TaskEntry {
            task_id: task_id.clone(),
            cmd: cmd.to_string(),
            cwd: cwd.to_string_lossy().into_owned(),
            is_daemon,
            started_at,
            ring,
            readers,
            stdin: Mutex::new(stdin),
            state: Mutex::new(TaskMutable {
                status: TaskStatus::Running,
                exit_code: None,
                ended_at: None,
                child: Some(child),
                #[cfg(windows)]
                job,
                kill_requested: false,
            }),
            wake: Condvar::new(),
            monitor: Mutex::new(None),
        });

        self.tasks.lock().push(entry.clone());

        let mon_entry = entry.clone();
        let notifications = self.notifications.clone();
        let handle = std::thread::Builder::new()
            .name(format!("bw-task-mon-{task_id}"))
            .spawn(move || monitor_task(mon_entry, notifications))
            .ok();
        *entry.monitor.lock() = handle;

        let snapshot = entry.snapshot(INITIAL_OUTPUT_TAIL_BYTES);
        let initial_output = snapshot.output_tail.clone();
        Ok(SpawnOutcome::Backgrounded {
            snapshot,
            initial_output,
        })
    }

    pub fn list(&self) -> Vec<TaskSnapshot> {
        let entries: Vec<Arc<TaskEntry>> = self.tasks.lock().clone();
        entries
            .into_iter()
            .map(|e| e.snapshot(LIST_PREVIEW_TAIL_BYTES))
            .collect()
    }

    pub fn status(&self, task_id: &str, tail_bytes: Option<usize>) -> Option<TaskSnapshot> {
        let entry = self.find(task_id)?;
        let limit = tail_bytes
            .unwrap_or(RING_BUFFER_BYTES)
            .min(RING_BUFFER_BYTES);
        Some(entry.snapshot(limit))
    }

    pub fn send_input(&self, task_id: &str, input: &str) -> Result<(), String> {
        let entry = self
            .find(task_id)
            .ok_or_else(|| format!("Unknown task_id: {task_id}"))?;
        let status = entry.state.lock().status;
        if status != TaskStatus::Running {
            return Err(format!(
                "Task '{task_id}' is not running (status: {})",
                status.as_str()
            ));
        }
        let mut stdin_guard = entry.stdin.lock();
        let Some(stdin) = stdin_guard.as_mut() else {
            return Err(format!("Task '{task_id}' stdin is closed"));
        };
        stdin
            .write_all(input.as_bytes())
            .and_then(|()| stdin.flush())
            .map_err(|e| format!("Failed to write to task '{task_id}' stdin: {e}"))
    }

    pub fn kill(&self, task_id: &str) -> Result<TaskSnapshot, String> {
        let entry = self
            .find(task_id)
            .ok_or_else(|| format!("Unknown task_id: {task_id}"))?;
        kill_entry(&entry);
        Ok(entry.snapshot(DEFAULT_STATUS_TAIL_BYTES))
    }

    pub fn drain_notifications(&self) -> Vec<TaskNotification> {
        let mut q = self.notifications.lock();
        q.drain(..).collect()
    }

    pub fn shutdown_all(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        let entries: Vec<Arc<TaskEntry>> = self.tasks.lock().clone();
        // Phase 1: signal every task and terminate all Job Objects so trees begin dying together.
        for entry in &entries {
            kill_entry(entry);
        }
        // Phase 2: join monitor threads once all children are terminated.
        for entry in &entries {
            let handle = entry.monitor.lock().take();
            if let Some(h) = handle {
                if h.thread().id() != std::thread::current().id() {
                    let _ = h.join();
                }
            }
        }
    }

    fn find(&self, task_id: &str) -> Option<Arc<TaskEntry>> {
        self.tasks
            .lock()
            .iter()
            .find(|e| e.task_id == task_id)
            .cloned()
    }
}

impl Default for TaskManager {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for TaskManager {
    fn drop(&mut self) {
        self.shutdown_all();
    }
}

fn kill_entry(entry: &TaskEntry) {
    let (child, job) = {
        let mut st = entry.state.lock();
        if st.status != TaskStatus::Running {
            return;
        }
        st.kill_requested = true;
        st.status = TaskStatus::Killed;
        st.ended_at = Some(Instant::now());
        let child = st.child.take();
        #[cfg(windows)]
        let job = st.job.take();
        #[cfg(not(windows))]
        let job: Option<()> = None;
        (child, job)
    };
    entry.wake.notify_all();

    // Terminate the Win32 Job Object FIRST so grandchildren die and any blocked
    // stdin writer unblocks immediately before we drop the stdin handle.
    #[cfg(windows)]
    if let Some(j) = job {
        j.terminate();
        drop(j);
    }
    #[cfg(not(windows))]
    let _ = job;

    if let Some(mut c) = child {
        let _ = c.kill();
        let _ = c.wait();
    }
    if let Some(mut guard) = entry.stdin.try_lock() {
        *guard = None;
    }
    entry
        .readers
        .wait_timeout(Duration::from_millis(ORPHAN_PIPE_GRACE_MS));
}

fn monitor_task(entry: Arc<TaskEntry>, notifications: Arc<Mutex<VecDeque<TaskNotification>>>) {
    loop {
        let exit_outcome: Option<Option<i32>> = {
            let mut st = entry.state.lock();
            if st.kill_requested || st.status != TaskStatus::Running {
                return;
            }
            match st.child.as_mut() {
                Some(child) => match child.try_wait() {
                    Ok(Some(status)) => Some(status.code()),
                    Ok(None) => {
                        entry
                            .wake
                            .wait_for(&mut st, Duration::from_millis(MONITOR_POLL_MS));
                        None
                    }
                    Err(_) => Some(None),
                },
                None => return,
            }
        };

        if let Some(exit_code) = exit_outcome {
            entry
                .readers
                .wait_timeout(Duration::from_millis(ORPHAN_PIPE_GRACE_MS));

            let (should_notify, child, job, elapsed_ms) = {
                let mut st = entry.state.lock();
                if st.kill_requested || st.status != TaskStatus::Running {
                    return;
                }
                let now = Instant::now();
                st.status = TaskStatus::Exited;
                st.exit_code = exit_code;
                st.ended_at = Some(now);
                let child = st.child.take();
                #[cfg(windows)]
                let job = st.job.take();
                #[cfg(not(windows))]
                let job: Option<()> = None;
                let elapsed_ms = now.saturating_duration_since(entry.started_at).as_millis() as u64;
                (!entry.is_daemon, child, job, elapsed_ms)
            };

            #[cfg(windows)]
            drop(job);
            #[cfg(not(windows))]
            let _ = job;

            if let Some(mut c) = child {
                let _ = c.wait();
            }
            if let Some(mut guard) = entry.stdin.try_lock() {
                *guard = None;
            }

            if should_notify {
                let (output_tail, _) = entry.ring.lock().tail(NOTIFICATION_TAIL_BYTES);
                notifications.lock().push_back(TaskNotification {
                    task_id: entry.task_id.clone(),
                    cmd: entry.cmd.clone(),
                    status: TaskStatus::Exited,
                    is_daemon: entry.is_daemon,
                    exit_code,
                    elapsed_ms,
                    output_tail,
                });
            }
            return;
        }
    }
}

/// Manages background commands and daemons spawned by `exec_batch`.
pub struct ManageTaskTool;

impl Tool for ManageTaskTool {
    fn name(&self) -> &str {
        "manage_task"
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
            description: "Inspect or control background tasks and daemons started via exec_batch (wait_ms_before_async / is_daemon). Actions: list, status, send_input, kill.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["list", "status", "send_input", "kill"],
                        "description": "Action to perform"
                    },
                    "task_id": {
                        "type": "string",
                        "description": "Target task ID (required for status, send_input, kill)"
                    },
                    "input": {
                        "type": "string",
                        "description": "Text to write to stdin (required for send_input)"
                    },
                    "tail_bytes": {
                        "type": "integer",
                        "minimum": 256,
                        "maximum": 524288,
                        "description": "Optional trailing output byte limit for status (default 16384, max 524288)"
                    }
                },
                "required": ["action"]
            }),
        }
    }

    fn summarize_call(&self, args: &Value) -> String {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("?");
        match args.get("task_id").and_then(Value::as_str) {
            Some(id) => format!("manage_task {action} {id}"),
            None => format!("manage_task {action}"),
        }
    }

    fn check_policy(&self, args: &Value, policy: &SecurityPolicy) -> PolicyDecision {
        if !policy.packs().is_enabled(self.pack()) {
            return PolicyDecision::Deny {
                reason: "Tool 'manage_task' is disabled by active security policy".into(),
            };
        }
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if matches!(action.as_str(), "list" | "status") {
            return PolicyDecision::Allow;
        }
        if policy.is_planning_read_only() {
            return PolicyDecision::Deny {
                reason: format!(
                    "manage_task action '{action}' is disabled while in read-only Plan Mode"
                ),
            };
        }
        if policy.mode() == PolicyMode::ReadOnly {
            return PolicyDecision::Deny {
                reason: format!("manage_task action '{action}' is disabled in Read-Only mode"),
            };
        }
        PolicyDecision::Allow
    }

    fn execute<'a>(
        &'a self,
        args: Value,
        ctx: &'a ToolContext,
        _cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            let Some(ref tasks) = ctx.tasks else {
                return ToolOutput::err("Background task manager is not available in this context");
            };
            let action = args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();

            match action.as_str() {
                "list" => {
                    let list = tasks.list();
                    match serde_json::to_string(&json!({ "tasks": list })) {
                        Ok(s) => ToolOutput::ok(s),
                        Err(e) => ToolOutput::err(format!("Failed to serialize tasks: {e}")),
                    }
                }
                "status" => {
                    let Some(task_id) = args
                        .get("task_id")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        return ToolOutput::err("Missing required parameter 'task_id' for status");
                    };
                    let tail_bytes = args
                        .get("tail_bytes")
                        .and_then(Value::as_u64)
                        .map(|v| (v as usize).clamp(256, RING_BUFFER_BYTES))
                        .unwrap_or(DEFAULT_STATUS_TAIL_BYTES);
                    match tasks.status(task_id, Some(tail_bytes)) {
                        Some(snap) => match serde_json::to_string(&snap) {
                            Ok(s) => ToolOutput::ok(s),
                            Err(e) => ToolOutput::err(format!("Failed to serialize status: {e}")),
                        },
                        None => ToolOutput::err(format!("Unknown task_id: {task_id}")),
                    }
                }
                "send_input" => {
                    let Some(task_id) = args
                        .get("task_id")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        return ToolOutput::err(
                            "Missing required parameter 'task_id' for send_input",
                        );
                    };
                    let Some(input) = args.get("input").and_then(Value::as_str) else {
                        return ToolOutput::err(
                            "Missing required parameter 'input' for send_input",
                        );
                    };
                    match tasks.send_input(task_id, input) {
                        Ok(()) => ToolOutput::ok(
                            json!({
                                "taskId": task_id,
                                "ok": true,
                                "bytesWritten": input.len()
                            })
                            .to_string(),
                        ),
                        Err(e) => ToolOutput::err(e),
                    }
                }
                "kill" => {
                    let Some(task_id) = args
                        .get("task_id")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        return ToolOutput::err("Missing required parameter 'task_id' for kill");
                    };
                    match tasks.kill(task_id) {
                        Ok(snap) => match serde_json::to_string(&snap) {
                            Ok(s) => ToolOutput::ok(s),
                            Err(e) => ToolOutput::err(format!("Failed to serialize snapshot: {e}")),
                        },
                        Err(e) => ToolOutput::err(e),
                    }
                }
                _ => ToolOutput::err(format!(
                    "Invalid action '{action}': expected one of list, status, send_input, kill"
                )),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::WorkspacePolicy;
    use crate::tools::cache::{FileReadCache, ReadTracker};

    fn test_temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("bw-agent-tasks-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    fn wait_until<F: Fn() -> bool>(timeout: Duration, pred: F) -> bool {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if pred() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[cfg(windows)]
    fn is_pid_alive(pid: u32) -> bool {
        use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, GetLastError};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_INFORMATION,
        };
        const STILL_ACTIVE: u32 = 259;
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_INFORMATION, 0, pid);
            if handle.is_null() {
                return GetLastError() == ERROR_ACCESS_DENIED;
            }
            let mut exit_code: u32 = 0;
            let ok = GetExitCodeProcess(handle, &mut exit_code);
            CloseHandle(handle);
            ok != 0 && exit_code == STILL_ACTIVE
        }
    }

    #[test]
    fn fast_command_completes_inline_without_backgrounding() {
        let dir = test_temp_dir("fast");
        let mgr = TaskManager::new();
        let outcome = mgr
            .spawn_with_wait(
                "cmd /c echo inline-ok",
                &dir,
                false,
                DEFAULT_WAIT_MS_BEFORE_ASYNC,
                None,
                &CancellationToken::new(),
            )
            .expect("spawn fast");
        match outcome {
            SpawnOutcome::Completed {
                exit_code, output, ..
            } => {
                assert_eq!(exit_code, Some(0));
                assert!(output.contains("inline-ok"), "output={output:?}");
            }
            SpawnOutcome::Backgrounded { .. } => panic!("fast command should complete inline"),
        }
        assert!(mgr.list().is_empty());
        assert!(mgr.drain_notifications().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn slow_command_backgrounds_and_emits_notification_once() {
        let dir = test_temp_dir("slow");
        let mgr = TaskManager::new();
        let outcome = mgr
            .spawn_with_wait(
                r#"python -c "import time; print('start', flush=True); time.sleep(0.9); print('done-bg', flush=True)""#,
                &dir,
                false,
                MIN_WAIT_MS_BEFORE_ASYNC,
                None,
                &CancellationToken::new(),
            )
            .expect("spawn slow");
        let task_id = match outcome {
            SpawnOutcome::Backgrounded { snapshot, .. } => {
                assert_eq!(snapshot.status, TaskStatus::Running);
                assert!(!snapshot.is_daemon);
                snapshot.task_id
            }
            SpawnOutcome::Completed { .. } => panic!("slow command should promote to background"),
        };

        assert!(wait_until(Duration::from_secs(5), || {
            mgr.status(&task_id, Some(4096))
                .is_some_and(|s| s.status == TaskStatus::Exited)
        }));

        let snap = mgr.status(&task_id, Some(4096)).expect("status");
        assert_eq!(snap.exit_code, Some(0));
        assert!(snap.output_tail.contains("done-bg"), "tail={}", snap.output_tail);

        let notes = mgr.drain_notifications();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].task_id, task_id);
        assert_eq!(notes[0].status, TaskStatus::Exited);
        assert_eq!(notes[0].exit_code, Some(0));
        assert!(notes[0].output_tail.contains("done-bg"));

        // Notifications are drained strictly once.
        assert!(mgr.drain_notifications().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn status_tails_ring_buffer_accurately_over_512kib() {
        let dir = test_temp_dir("ring");
        let mgr = TaskManager::new();
        let outcome = mgr
            .spawn_with_wait(
                r#"python -c "import sys, time; time.sleep(0.6); sys.stdout.write('A' * 600000 + 'TAIL_MARKER_END\n'); sys.stdout.flush()""#,
                &dir,
                false,
                MIN_WAIT_MS_BEFORE_ASYNC,
                None,
                &CancellationToken::new(),
            )
            .expect("spawn ring");
        let task_id = match outcome {
            SpawnOutcome::Backgrounded { snapshot, .. } => snapshot.task_id,
            SpawnOutcome::Completed { .. } => panic!("expected backgrounded task"),
        };

        assert!(wait_until(Duration::from_secs(8), || {
            mgr.status(&task_id, Some(1024))
                .is_some_and(|s| s.status == TaskStatus::Exited)
        }));

        let snap = mgr.status(&task_id, Some(1024)).expect("status");
        assert!(snap.truncated, "expected truncated=true for >512 KiB output");
        assert!(
            snap.output_tail.contains("TAIL_MARKER_END"),
            "tail missing marker: {:?}",
            snap.output_tail
        );
        assert!(snap.output_tail.len() <= 1024);

        let full = mgr.status(&task_id, None).expect("full status");
        assert!(full.truncated);
        assert!(full.output_tail.contains("TAIL_MARKER_END"));
        assert!(full.output_tail.len() <= RING_BUFFER_BYTES);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn send_input_round_trips_through_stdin_echo_process() {
        let dir = test_temp_dir("stdin");
        let mgr = TaskManager::new();
        let outcome = mgr
            .spawn_with_wait(
                r#"python -u -c "import sys; line = sys.stdin.readline(); print('ECHO:' + line.strip(), flush=True)""#,
                &dir,
                false,
                MIN_WAIT_MS_BEFORE_ASYNC,
                None,
                &CancellationToken::new(),
            )
            .expect("spawn stdin echo");
        let task_id = match outcome {
            SpawnOutcome::Backgrounded { snapshot, .. } => snapshot.task_id,
            SpawnOutcome::Completed { .. } => panic!("expected running stdin waiter"),
        };

        mgr.send_input(&task_id, "ping-from-test\n")
            .expect("send_input");

        assert!(wait_until(Duration::from_secs(5), || {
            mgr.status(&task_id, Some(4096))
                .is_some_and(|s| s.status == TaskStatus::Exited)
        }));
        let snap = mgr.status(&task_id, Some(4096)).expect("status");
        assert!(
            snap.output_tail.contains("ECHO:ping-from-test"),
            "tail={:?}",
            snap.output_tail
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn kill_terminates_child_and_grandchild_tree_via_job_object() {
        let dir = test_temp_dir("kill-tree");
        let pid_file = dir.join("grandchild.pid");
        let script = format!(
            "import subprocess, sys, time; \
             p = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)']); \
             open(r'{}', 'w').write(str(p.pid)); \
             print('READY', flush=True); \
             time.sleep(60)",
            pid_file.display()
        );
        let cmd = format!(r#"python -c "{script}""#);

        let mgr = TaskManager::new();
        let outcome = mgr
            .spawn_with_wait(&cmd, &dir, true, MIN_WAIT_MS_BEFORE_ASYNC, None, &CancellationToken::new())
            .expect("spawn tree");
        let task_id = match outcome {
            SpawnOutcome::Backgrounded { snapshot, .. } => snapshot.task_id,
            SpawnOutcome::Completed { .. } => panic!("expected daemon"),
        };

        assert!(wait_until(Duration::from_secs(5), || pid_file.exists()));
        let grandchild_pid: u32 = std::fs::read_to_string(&pid_file)
            .expect("read pid")
            .trim()
            .parse()
            .expect("parse pid");
        assert!(is_pid_alive(grandchild_pid), "grandchild should be alive before kill");

        let killed = mgr.kill(&task_id).expect("kill");
        assert_eq!(killed.status, TaskStatus::Killed);

        assert!(
            wait_until(Duration::from_secs(5), || !is_pid_alive(grandchild_pid)),
            "grandchild pid {grandchild_pid} should be dead after Job Object kill"
        );
        // Daemon must not emit completion notifications.
        assert!(mgr.drain_notifications().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn drop_reaps_running_daemon_cleanly() {
        let dir = test_temp_dir("drop-daemon");
        let pid_file = dir.join("daemon.pid");
        let script = format!(
            "import os, time; open(r'{}', 'w').write(str(os.getpid())); time.sleep(60)",
            pid_file.display()
        );
        let cmd = format!(r#"python -c "{script}""#);

        let daemon_pid: u32;
        {
            let mgr = TaskManager::new();
            let outcome = mgr
                .spawn_with_wait(
                    &cmd,
                    &dir,
                    true,
                    MIN_WAIT_MS_BEFORE_ASYNC,
                    None,
                    &CancellationToken::new(),
                )
                .expect("spawn daemon");
            assert!(matches!(outcome, SpawnOutcome::Backgrounded { .. }));
            assert!(wait_until(Duration::from_secs(5), || pid_file.exists()));
            daemon_pid = std::fs::read_to_string(&pid_file)
                .expect("read pid")
                .trim()
                .parse()
                .expect("parse pid");
            assert!(is_pid_alive(daemon_pid), "daemon should be running before drop");
        }

        assert!(
            wait_until(Duration::from_secs(5), || !is_pid_alive(daemon_pid)),
            "daemon pid {daemon_pid} should be reaped on TaskManager Drop"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn manage_task_tool_policy_allows_read_only_inspect_and_blocks_mutations() {
        let dir = test_temp_dir("policy");
        let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&dir), None));
        let tasks = Arc::new(TaskManager::new());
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
            tasks: Some(tasks),
            interaction_gate: None,
        };
        let tool = ManageTaskTool;

        policy.set_planning_read_only(true);
        assert_eq!(tool.check_policy(&json!({ "action": "list" }), &policy), PolicyDecision::Allow);
        assert_eq!(
            tool.check_policy(&json!({ "action": "status", "task_id": "task-1" }), &policy),
            PolicyDecision::Allow
        );
        assert!(matches!(
            tool.check_policy(&json!({ "action": "send_input", "task_id": "task-1", "input": "x" }), &policy),
            PolicyDecision::Deny { .. }
        ));
        assert!(matches!(
            tool.check_policy(&json!({ "action": "kill", "task_id": "task-1" }), &policy),
            PolicyDecision::Deny { .. }
        ));

        policy.set_planning_read_only(false);
        policy.set_mode(PolicyMode::ReadOnly);
        assert_eq!(tool.check_policy(&json!({ "action": "list" }), &policy), PolicyDecision::Allow);
        assert!(matches!(
            tool.check_policy(&json!({ "action": "kill", "task_id": "task-1" }), &policy),
            PolicyDecision::Deny { .. }
        ));

        let listed = tool
            .execute(json!({ "action": "list" }), &ctx, CancellationToken::new())
            .await;
        assert!(listed.ok);
        let parsed: Value = serde_json::from_str(&listed.content).expect("json");
        assert_eq!(parsed["tasks"], json!([]));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
