//! Engine session files — stderr/stdout + launch metadata under `config/logs/sessions/`.
//!
//! **On by default in DEV and REL.** `BLACKWELL_SESSION_LOG=0` forces off;
//! `=1` forces on (wins over the runtime toggle). IPC `set_session_log_enabled`
//! remains for tools. Last 25 sessions; each engine stream caps at 50 MiB and
//! `session.log` caps at 10 MiB.
//!
//! Path: `{exe_dir}/config/logs/sessions/session-YYYY-MM-DD_HHMMSS/`
//! (DEV → `src-tauri/target/debug/config/logs/sessions/`).

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use serde::Serialize;

const SESSION_LOG_ENV: &str = "BLACKWELL_SESSION_LOG";
/// Keep enough history through crash/restart loops (was 5 — useful engine sessions vanished).
const MAX_SESSIONS: usize = 25;
const MAX_STREAM_BYTES: u64 = 50 * 1024 * 1024;
const MAX_SESSION_LOG_BYTES: u64 = 10 * 1024 * 1024;

static RUNTIME_ENABLED: AtomicBool = AtomicBool::new(true);
static STATE: OnceLock<Mutex<SessionState>> = OnceLock::new();
/// One engine launch, remembered in memory so other subsystems (bench archive) can record
/// the exact flag set and the engine instance a measurement ran against, without reading logs.
#[derive(Clone, Debug)]
pub struct EngineLaunch {
    pub launch_cmd: String,
    /// Stable per launch: same engine process + same config → same id.
    pub id: String,
}

static LAUNCH_BY_PORT: OnceLock<Mutex<HashMap<u16, EngineLaunch>>> = OnceLock::new();

fn launch_by_port() -> &'static Mutex<HashMap<u16, EngineLaunch>> {
    LAUNCH_BY_PORT.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Exact launch command for a running engine port, if this process launched it.
pub fn launch_cmd_for_port(port: u16) -> Option<String> {
    launch_by_port()
        .lock()
        .ok()
        .and_then(|m| m.get(&port).map(|l| l.launch_cmd.clone()))
}

/// Engine instance id for a port — groups every measurement taken on that same launch.
pub fn engine_session_for_port(port: u16) -> Option<String> {
    launch_by_port()
        .lock()
        .ok()
        .and_then(|m| m.get(&port).map(|l| l.id.clone()))
}

#[derive(Default)]
struct SessionState {
    session_dir: Option<PathBuf>,
    slots: HashMap<usize, SlotWriters>,
}

struct SlotWriters {
    #[allow(dead_code)]
    alias: String,
    stderr: Option<BufWriter<File>>,
    stdout: Option<BufWriter<File>>,
    stderr_bytes: u64,
    stdout_bytes: u64,
    stderr_capped: bool,
    stdout_capped: bool,
}

#[derive(Serialize)]
pub struct SessionLogStatus {
    pub dev_build: bool,
    pub active: bool,
    pub env_forced: bool,
    pub runtime_enabled: bool,
    pub session_dir: Option<String>,
}

pub fn dev_build() -> bool {
    cfg!(debug_assertions)
}

fn env_override() -> Option<bool> {
    static CACHED: OnceLock<Option<bool>> = OnceLock::new();
    *CACHED.get_or_init(|| {
        let v = std::env::var(SESSION_LOG_ENV).ok()?;
        if matches!(v.as_str(), "0" | "false" | "FALSE" | "no" | "NO") {
            Some(false)
        } else if matches!(v.as_str(), "1" | "true" | "TRUE" | "yes" | "YES") {
            Some(true)
        } else {
            None
        }
    })
}

fn env_enabled() -> bool {
    env_override() == Some(true)
}

/// `Some(false)` env forces off, `Some(true)` forces on, else unset.
pub fn env_lock() -> Option<bool> {
    env_override()
}

fn env_disabled() -> bool {
    env_override() == Some(false)
}

/// True when file capture should run.
/// Default ON (DEV and REL). `BLACKWELL_SESSION_LOG=0` forces off; `=1` forces on.
pub fn is_active() -> bool {
    env_override().unwrap_or_else(|| RUNTIME_ENABLED.load(Ordering::Relaxed))
}

pub fn set_runtime_enabled(enabled: bool) {
    // Env force-off still wins via is_active().
    if !enabled {
        if let Some(dir) = current_dir() {
            write_session_log_file(&dir, "[session_log] runtime disabled — file capture paused");
        }
    }
    RUNTIME_ENABLED.store(enabled, Ordering::Relaxed);
    if enabled {
        let _ = ensure_session();
    }
}

pub fn runtime_enabled() -> bool {
    RUNTIME_ENABLED.load(Ordering::Relaxed)
}

pub fn env_forced() -> bool {
    dev_build() && (env_enabled() || env_disabled())
}

pub fn status() -> SessionLogStatus {
    SessionLogStatus {
        dev_build: dev_build(),
        active: is_active(),
        env_forced: env_forced(),
        runtime_enabled: runtime_enabled(),
        session_dir: current_dir().map(|p| p.to_string_lossy().to_string()),
    }
}

fn state() -> &'static Mutex<SessionState> {
    STATE.get_or_init(|| Mutex::new(SessionState::default()))
}

fn sessions_root() -> PathBuf {
    crate::config::config_dir().join("logs").join("sessions")
}

fn prune_old_sessions(root: &std::path::Path) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut dirs: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Ok(meta) = entry.metadata().and_then(|m| m.modified()) {
                dirs.push((meta, path));
            }
        }
    }
    if dirs.len() <= MAX_SESSIONS {
        return;
    }
    dirs.sort_by_key(|d| std::cmp::Reverse(d.0));
    for (_, path) in dirs.into_iter().skip(MAX_SESSIONS) {
        let _ = fs::remove_dir_all(path);
    }
}

fn ensure_session() -> Option<PathBuf> {
    if !is_active() {
        return None;
    }
    let mut guard = state().lock().ok()?;
    if let Some(dir) = guard.session_dir.clone() {
        return Some(dir);
    }

    let root = sessions_root();
    if let Err(e) = fs::create_dir_all(&root) {
        log::warn!("[session_log] mkdir {}: {e}", root.display());
        return None;
    }
    prune_old_sessions(&root);

    let stamp = chrono::Local::now().format("%Y-%m-%d_%H%M%S");
    let dir = root.join(format!("session-{stamp}"));
    if let Err(e) = fs::create_dir_all(&dir) {
        log::warn!("[session_log] mkdir {}: {e}", dir.display());
        return None;
    }

    let meta = serde_json::json!({
        "started_at": chrono::Local::now().to_rfc3339(),
        "app_pid": std::process::id(),
        "build": if cfg!(debug_assertions) { "debug" } else { "release" },
        "session_log_env": env_enabled(),
        "runtime_enabled": runtime_enabled(),
    });
    let meta_path = dir.join("session.json");
    if let Err(e) = fs::write(&meta_path, serde_json::to_string_pretty(&meta).unwrap_or_default()) {
        log::warn!("[session_log] write {}: {e}", meta_path.display());
    }

    guard.session_dir = Some(dir.clone());
    log::info!("[session_log] session dir: {}", dir.display());
    drop(guard);
    write_session_log_file(&dir, &format!("[session_log] started → {}", dir.display()));
    Some(dir)
}

pub fn init() {
    if env_disabled() {
        RUNTIME_ENABLED.store(false, Ordering::Relaxed);
    } else if env_enabled() {
        RUNTIME_ENABLED.store(true, Ordering::Relaxed);
    }
    if is_active() {
        if let Some(dir) = ensure_session() {
            log::info!(
                "[session_log] ACTIVE → {} (dev_build={} env_on={} env_off={})",
                dir.display(),
                dev_build(),
                env_enabled(),
                env_disabled()
            );
        }
    } else {
        log::info!(
            "[session_log] inactive (dev_build={} env_on={} env_off={} runtime={})",
            dev_build(),
            env_enabled(),
            env_disabled(),
            runtime_enabled()
        );
    }
}

pub fn current_dir() -> Option<PathBuf> {
    let guard = state().lock().ok()?;
    guard.session_dir.clone()
}

fn open_append(path: &std::path::Path) -> Option<BufWriter<File>> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .ok()
        .map(BufWriter::new)
}

/// Full stderr for a slot of the current session, when session logging is on.
///
/// The rolling buffer in `log_hub` is a window: by the time a snapshot is built, early lines
/// (the per-device fit placements) may already have scrolled out. The file has everything.
pub fn slot_stderr_text(slot_idx: usize, alias: &str) -> Option<String> {
    let dir = current_dir()?;
    let path = slot_dir(&dir, slot_idx, alias).join("stderr.log");
    let text = std::fs::read_to_string(path).ok()?;
    (!text.trim().is_empty()).then_some(text)
}

fn slot_dir(session_dir: &std::path::Path, slot_idx: usize, alias: &str) -> PathBuf {
    let safe_alias: String = alias
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    session_dir.join(format!("slot-{slot_idx}_{safe_alias}"))
}

/// Close this slot's streams and move them aside before a new launch opens them again.
///
/// The writers are keyed by slot index and dropped on stop, so a relaunch reopens the same
/// `stderr.log` in append mode — the file then holds two launches. The learned launch snapshot
/// is parsed FROM that file (`launch_memory_parse`), and it stops at the first "model loaded",
/// so the second launch inherited the first one's buffers: measured 2026-11-05, ctx 65536 and
/// 262144 produced the same 39,926 MiB row (KV 960 MiB at both, where 262144 really holds
/// 3,840), which flattened the learned curve and froze the glass at one number for every ctx.
fn rotate_slot_streams(
    guard: &mut SessionState,
    session_dir: &std::path::Path,
    slot_idx: usize,
    alias: &str,
) {
    if let Some(mut writers) = guard.slots.remove(&slot_idx) {
        if let Some(w) = writers.stderr.as_mut() {
            let _ = w.flush();
        }
        if let Some(w) = writers.stdout.as_mut() {
            let _ = w.flush();
        }
    }
    let dir = slot_dir(session_dir, slot_idx, alias);
    for (current, previous) in [
        ("stderr.log", "stderr.prev.log"),
        ("stdout.log", "stdout.prev.log"),
    ] {
        let from = dir.join(current);
        if from.exists() {
            let _ = fs::rename(&from, dir.join(previous));
        }
    }
}

fn ensure_slot_writers(guard: &mut SessionState, session_dir: &std::path::Path, slot_idx: usize, alias: &str) {
    if guard.slots.contains_key(&slot_idx) {
        return;
    }
    let dir = slot_dir(session_dir, slot_idx, alias);
    let _ = fs::create_dir_all(&dir);
    guard.slots.insert(
        slot_idx,
        SlotWriters {
            alias: alias.to_string(),
            stderr: open_append(&dir.join("stderr.log")),
            stdout: open_append(&dir.join("stdout.log")),
            stderr_bytes: 0,
            stdout_bytes: 0,
            stderr_capped: false,
            stdout_capped: false,
        },
    );
}

fn write_stream(
    writers: &mut SlotWriters,
    stdout: bool,
    line: &str,
) {
    let plain = crate::engine_utils::strip_ansi(line);
    let payload = format!("{plain}\n");
    let bytes = payload.len() as u64;

    if stdout {
        if writers.stdout_capped {
            return;
        }
        if writers.stdout_bytes + bytes > MAX_STREAM_BYTES {
            writers.stdout_capped = true;
            if let Some(w) = writers.stdout.as_mut() {
                let _ = writeln!(w, "[session_log] stdout.log capped at {MAX_STREAM_BYTES} bytes");
                let _ = w.flush();
            }
            return;
        }
        writers.stdout_bytes += bytes;
        if let Some(w) = writers.stdout.as_mut() {
            let _ = w.write_all(payload.as_bytes());
            // Flush every line — heap crash / hard kill must not lose buffered stderr.
            let _ = w.flush();
        }
    } else {
        if writers.stderr_capped {
            return;
        }
        if writers.stderr_bytes + bytes > MAX_STREAM_BYTES {
            writers.stderr_capped = true;
            if let Some(w) = writers.stderr.as_mut() {
                let _ = writeln!(w, "[session_log] stderr.log capped at {MAX_STREAM_BYTES} bytes");
                let _ = w.flush();
            }
            return;
        }
        writers.stderr_bytes += bytes;
        if let Some(w) = writers.stderr.as_mut() {
            let _ = w.write_all(payload.as_bytes());
            let _ = w.flush();
        }
    }
}

/// Serializes appends to `session.log`.
///
/// Each append opened its own handle with nothing locking the open-write-flush triple,
/// so two threads logging in the same millisecond could interleave. Observed in a real
/// session log during a concurrent two-slot teardown:
///
/// ```text
/// [[11:12:22.304] [pipe_eof] slot=4 alias=ENGINE_3 ...
///  11:12:22.304] [pipe_eof] slot=5 alias=ENGINE_3_2 ...
/// ```
///
/// An extra `[` on one line and a missing one on the other. Harmless in itself, but it
/// is the fingerprint of unsynchronized concurrent writes — and the crash log is the
/// one artifact you consult *after* something already went wrong.
struct SessionLogFileState {
    session_dir: Option<PathBuf>,
    bytes: u64,
    capped: bool,
}

static SESSION_LOG_APPEND: Mutex<SessionLogFileState> = Mutex::new(SessionLogFileState {
    session_dir: None,
    bytes: 0,
    capped: false,
});

fn write_session_log_file(session_dir: &std::path::Path, line: &str) -> bool {
    let path = session_dir.join("session.log");
    // Poison-tolerant: a panic in one writer must not silence the log for the rest of
    // the session, which is exactly when it is needed.
    let mut state = SESSION_LOG_APPEND
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if state.session_dir.as_deref() != Some(session_dir) {
        let existing_bytes = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        state.session_dir = Some(session_dir.to_path_buf());
        state.bytes = existing_bytes;
        state.capped = existing_bytes >= MAX_SESSION_LOG_BYTES;
    }
    if state.capped {
        return false;
    }
    let ts = chrono::Local::now().format("%H:%M:%S%.3f");
    let payload = format!("[{ts}] {line}\n");
    let payload_len = payload.len() as u64;
    if state.bytes.saturating_add(payload_len) > MAX_SESSION_LOG_BYTES {
        state.capped = true;
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
            let _ = writeln!(
                f,
                "[{ts}] [session_log] session.log capped at {MAX_SESSION_LOG_BYTES} bytes"
            );
            let _ = f.flush();
        }
        return false;
    }
    match OpenOptions::new().create(true).append(true).open(&path) {
        Ok(mut f) => {
            let _ = f.write_all(payload.as_bytes());
            let _ = f.flush();
            state.bytes = state.bytes.saturating_add(payload_len);
            true
        }
        Err(e) => {
            log::warn!("[session_log] append session.log: {e}");
            false
        }
    }
}

pub fn append_session_line(line: &str) -> bool {
    if !is_active() {
        return false;
    }
    let Some(session_dir) = ensure_session() else {
        return false;
    };
    write_session_log_file(&session_dir, line)
}

pub fn append_crash_line(line: &str) {
    if !is_active() {
        return;
    }
    let Some(session_dir) = ensure_session() else {
        return;
    };
    // Best-effort mirror to session.log; always write app-crash.log even if session.log hit its cap.
    let _ = write_session_log_file(&session_dir, line);
    let path = session_dir.join("app-crash.log");
    let _append_guard = SESSION_LOG_APPEND
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{line}");
        let _ = f.flush();
    }
}

pub fn record_launch(slot_idx: usize, alias: &str, pid: u32, port: u16, launch_cmd: &str) {    // Remember the launch even when session logging is off — the bench archive depends on it.
    {
        use std::hash::{Hash, Hasher};
        let started_unix = chrono::Utc::now().timestamp();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        port.hash(&mut h);
        pid.hash(&mut h);
        started_unix.hash(&mut h);
        launch_cmd.hash(&mut h);
        let id = format!("{port}-{pid}-{:08x}", (h.finish() & 0xffff_ffff) as u32);
        if let Ok(mut map) = launch_by_port().lock() {
            map.insert(
                port,
                EngineLaunch { launch_cmd: launch_cmd.to_string(), id },
            );
        }
    }
    if !is_active() {
        return;
    }
    let Some(session_dir) = ensure_session() else {
        return;
    };
    let mut guard = match state().lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    // A relaunch into the same slot reuses the alias, so the writers come back and the files
    // would be appended to. Start this launch with clean streams; the previous launch is kept
    // as `<stream>.prev.log`.
    rotate_slot_streams(&mut guard, &session_dir, slot_idx, alias);
    ensure_slot_writers(&mut guard, &session_dir, slot_idx, alias);
    drop(guard);

    let dir = slot_dir(&session_dir, slot_idx, alias);
    let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
    let cmd_body = format!(
        "# slot={slot_idx} alias={alias} pid={pid} port={port}\n# recorded {ts}\n{launch_cmd}\n"
    );
    if let Err(e) = fs::write(dir.join("launch.cmd.txt"), cmd_body) {
        log::warn!("[session_log] launch.cmd.txt: {e}");
    }
    append_session_line(&format!(
        "[launch] slot={slot_idx} alias={alias} pid={pid} port={port}"
    ));
}

pub fn write_engine_line(slot_idx: usize, alias: &str, stdout: bool, line: &str) {
    if !is_active() || line.is_empty() {
        return;
    }
    let Some(session_dir) = ensure_session() else {
        return;
    };
    let mut guard = match state().lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    ensure_slot_writers(&mut guard, &session_dir, slot_idx, alias);
    if let Some(writers) = guard.slots.get_mut(&slot_idx) {
        write_stream(writers, stdout, line);
    }
}

pub fn note_pipe_closed(slot_idx: usize, alias: &str, pid: u32, model_ready: bool) {
    append_session_line(&format!(
        "[pipe_eof] slot={slot_idx} alias={alias} pid={pid} ready={model_ready}"
    ));
    if !is_active() {
        return;
    }
    let mut guard = match state().lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    if let Some(writers) = guard.slots.get_mut(&slot_idx) {
        let trailer = format!(
            "[session_log] pipe closed slot={slot_idx} pid={pid} ready={model_ready}\n"
        );
        if let Some(w) = writers.stderr.as_mut() {
            let _ = w.write_all(trailer.as_bytes());
            let _ = w.flush();
        }
        if let Some(w) = writers.stdout.as_mut() {
            let _ = w.write_all(trailer.as_bytes());
            let _ = w.flush();
        }
    }
}

pub fn note_slot_cleared(slot_idx: usize, alias: &str) {
    append_session_line(&format!("[slot_cleared] slot={slot_idx} alias={alias}"));
    let mut guard = match state().lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    if let Some(mut writers) = guard.slots.remove(&slot_idx) {
        if let Some(w) = writers.stderr.as_mut() {
            let _ = writeln!(w, "[session_log] slot cleared");
            let _ = w.flush();
        }
        if let Some(w) = writers.stdout.as_mut() {
            let _ = writeln!(w, "[session_log] slot cleared");
            let _ = w.flush();
        }
    }
}

#[tauri::command]
pub fn get_session_log_status() -> SessionLogStatus {
    status()
}

#[tauri::command]
pub async fn set_session_log_enabled(enabled: bool) -> Result<SessionLogStatus, String> {
    tokio::task::spawn_blocking(move || {
        set_runtime_enabled(enabled);
        status()
    })
    .await
    .map_err(|e| format!("set_session_log_enabled task panicked: {e}"))
}