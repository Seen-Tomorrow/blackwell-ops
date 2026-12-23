use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::mpsc;
use tauri::AppHandle;
use tauri::Emitter;
use tauri::Manager;

use crate::output_console::BlackwellOutputConsoleCategory;
use crate::output_console::BlackwellOutputConsoleLineStyle;

/// A single log line emitted to the frontend.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEntry {
    pub slot: usize,
    pub alias: String,
    pub text: String,
}

/// System-level event (launch debug, errors) — separate from engine stdout.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemEvent {
    pub slot: usize,
    pub alias: String,
    pub text: String,
    pub timestamp: String,
}

/// Classified engine failure for the status bar's ATTENTION state.
///
/// Emitted only when the backend can classify a fatal load/runtime fault.
/// Raw stderr is never promoted to this event wholesale.
#[derive(Debug, Clone, Serialize)]
pub struct EngineFaultPayload {
    pub slot: usize,
    pub alias: String,
    pub kind: String,
    pub severity: String,
    pub message: String,
}

/// Batched log event emitted to frontend.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogBatch {
    pub slot: usize,
    pub alias: String,
    pub entries: Vec<LogEntry>,
}

/// Shared telemetry tick — stderr log batch flush and fusion /slots poll cadence.
/// Single knob keeps log console and fusion meters aligned (25ms ≈ 40 HTTP polls/s per
/// active engine). Override via `BLACKWELL_TELEMETRY_TICK_MS` for bisection (500 / 2000),
/// or live from CONFIG → RUNTIME (`0` = env/default).
static TELEMETRY_TICK_OVERRIDE_MS: AtomicU64 = AtomicU64::new(0);

pub fn telemetry_tick_ms() -> u64 {
    match TELEMETRY_TICK_OVERRIDE_MS.load(Ordering::Relaxed) {
        0 => crate::debug_flags::flags().telemetry_tick_ms,
        ms => ms,
    }
}

/// Clamp defensively — the RUNTIME sliders hold the product bounds.
pub fn set_telemetry_tick_ms(ms: u64) {
    TELEMETRY_TICK_OVERRIDE_MS.store(ms.clamp(10, 250), Ordering::Relaxed);
}
const MAX_BATCH_SIZE: usize = 128;
/// Bounded stderr line queue — drops on flood instead of unbounded RAM growth.
const STDERR_LINE_CHANNEL_CAP: usize = 4096;
/// Cap a single log line kept for UI/fusion/session. Still drains the full line from the pipe
/// so a giant tokenizer dump cannot OOM the reader or wedge the child on a full pipe buffer.
const MAX_ENGINE_LOG_LINE_CHARS: usize = 8 * 1024;

/// Engine pipe line — stderr feeds UI + fusion; stdout is fusion/readiness only (lv≤3 INFO slot lines).
enum EnginePipeLine {
    Stderr(String),
    Stdout(String),
}

/// Drain engine stdout/stderr forever until real EOF.
///
/// **Never** use `BufRead::lines()` here: it returns `Err(InvalidData)` on any non-UTF-8 byte and
/// our old `Err(_) => break` permanently killed capture. DS4 tokenizer token dumps include raw
/// BPE bytes that are not valid UTF-8; console capture rewrites them to U+FFFD, so CMD logs look
/// fine while the app went silent right after `tokenizer.ggml.pre`.
fn drain_engine_pipe_lines(
    pipe: impl std::io::Read,
    mut on_line: impl FnMut(String),
    stream_label: &str,
    slot_idx: usize,
    alias: &str,
) {
    use std::io::{BufRead, BufReader};

    let mut reader = BufReader::new(pipe);
    let mut buf: Vec<u8> = Vec::with_capacity(512);
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) => break, // EOF
            Ok(_) => {
                // Strip trailing \n and optional \r (Windows CRLF).
                if buf.last() == Some(&b'\n') {
                    buf.pop();
                }
                if buf.last() == Some(&b'\r') {
                    buf.pop();
                }
                if buf.is_empty() {
                    continue;
                }
                let mut line = String::from_utf8_lossy(&buf).into_owned();
                if line.chars().count() > MAX_ENGINE_LOG_LINE_CHARS {
                    line = line.chars().take(MAX_ENGINE_LOG_LINE_CHARS).collect();
                    line.push_str(" …[truncated]");
                }
                on_line(line);
                if buf.capacity() > 64 * 1024 {
                    buf.clear();
                    buf.shrink_to(4096);
                }
            }
            Err(e) => {
                // Transient IO — keep draining. Permanent failures usually surface as Ok(0).
                log::warn!(
                    "[log_hub] slot={slot_idx} ({alias}) {stream_label} read error (continuing): {e}"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    }
    log::info!("[log_hub] slot={slot_idx} ({alias}) {stream_label} pipe EOF");
}
/// MoE --fit can print dozens of memory tables; keep enough stderr for one load.
const VRAM_LEARN_BUF_CAP: usize = 4096;
pub struct LogHub {
    app_handle: AppHandle,
}

impl Clone for LogHub {
    fn clone(&self) -> Self {
        Self { app_handle: self.app_handle.clone() }
    }
}

impl LogHub {
    pub fn new(app_handle: AppHandle) -> Self {
        Self { app_handle }
    }

    /// Emit a generic event to all frontend windows.
    pub fn emit(&self, event: &str, payload: impl serde::Serialize + Clone) {
        if crate::app_lifecycle::should_suppress_ipc() {
            return;
        }
        if crate::debug_flags::flags().disable_ipc_emit {
            return;
        }
        if let Err(e) = self.app_handle.emit(event, payload) {
            log::warn!("[LOG_HUB] emit failed: {}", e);
        }
    }

    /// Emit a classified engine fault for the footer ATTENTION state.
    pub fn emit_engine_fault(&self, slot: usize, alias: &str, kind: &str, message: &str) {
        self.emit(
            "engine-fault",
            EngineFaultPayload {
                slot,
                alias: alias.to_string(),
                kind: kind.to_string(),
                severity: "error".to_string(),
                message: message.to_string(),
            },
        );
    }

    /// Emit a line to the Blackwell Output Console via the specified category.
    pub fn emit_console_line(
        &self,
        category: BlackwellOutputConsoleCategory,
        text: &str,
        style: BlackwellOutputConsoleLineStyle,
    ) {
        if let Some(ctx) = self.app_handle.try_state::<crate::engine::AppContext>() {
            ctx.blackwell_output_console_manager.emit_line_to_category(category, text.to_string(), style);
        }
    }

    pub fn clear_stderr_tail(&self, slot_idx: usize) {
        let Some(ctx) = self.app_handle.try_state::<crate::engine::AppContext>() else {
            return;
        };
        ctx.slot_stderr_tails.lock().remove(&slot_idx);
    }

    pub fn record_stderr_line(&self, slot_idx: usize, line: &str) {
        let Some(ctx) = self.app_handle.try_state::<crate::engine::AppContext>() else {
            return;
        };
        if Self::is_idle_chatter(line) || Self::is_stderr_tail_noise(line) {
            return;
        }
        let cleaned = crate::engine_utils::strip_ansi(line).trim().to_string();
        if cleaned.is_empty() {
            return;
        }
        let mut tails = ctx.slot_stderr_tails.lock();
        let ring = tails.entry(slot_idx).or_default();
        if ring.len() >= 24 {
            ring.remove(0);
        }
        ring.push(cleaned);
    }

    pub fn stderr_tail_line(&self, slot_idx: usize) -> Option<String> {
        let ctx = self.app_handle.try_state::<crate::engine::AppContext>()?;
        let tails = ctx.slot_stderr_tails.lock();
        let ring = tails.get(&slot_idx)?;
        Self::select_stderr_tail_headline(ring)
    }

    pub(crate) fn select_stderr_tail_headline(lines: &[String]) -> Option<String> {
        // Prefer the root-cause crash/CUDA/assert line over trailing stack frames (`#00 .. #15`).
        let is_stack_frame = |s: &str| {
            let t = s.trim_start();
            t.starts_with('#')
                && t.as_bytes()
                    .get(1)
                    .is_some_and(|b| b.is_ascii_digit())
        };
        if let Some(hit) = lines.iter().rev().find(|l| {
            let lower = l.to_lowercase();
            lower.contains("cuda error:")
                || lower.contains("ggml_assert")
                || lower.contains("[crash] unhandled exception")
                || lower.contains("[crash] std::terminate")
                || lower.contains("out of memory")
        }) {
            return Some(hit.clone());
        }
        if let Some(hit) = lines.iter().rev().find(|l| l.contains("[CRASH]")) {
            return Some(hit.clone());
        }
        lines
            .iter()
            .rev()
            .find(|l| !is_stack_frame(l))
            .or_else(|| lines.last())
            .cloned()
    }

    pub(crate) fn is_stderr_tail_noise(line: &str) -> bool {
        let lower = line.to_lowercase();
        if lower.starts_with("device ")
            && (lower.contains("compute capability") || lower.contains("vram:"))
        {
            return true;
        }
        if lower.starts_with("common_init_result:") {
            return true;
        }
        false
    }

    fn is_generic_load_failure_reason(reason: &str) -> bool {
        let lower = reason.to_lowercase();
        lower.starts_with("engine process exited")
            || lower.starts_with("engine exited before")
            || lower.contains("engine stderr had no readable")
            || lower.contains("engine reported a fatal error")
            || lower.contains("engine stopped or crashed during model load")
    }

    pub fn format_reason_with_stderr_tail(base_reason: &str, tail: Option<&str>) -> String {
        let Some(last_line) = tail.map(str::trim).filter(|s| !s.is_empty()) else {
            return base_reason.to_string();
        };

        if base_reason.trim().eq_ignore_ascii_case(last_line) {
            return base_reason.to_string();
        }

        if Self::is_generic_load_failure_reason(base_reason) {
            if let Some(idx) = base_reason.find(" — this model may not support") {
                return format!("{}{}", last_line, &base_reason[idx..]);
            }
            return last_line.to_string();
        }

        base_reason.to_string()
    }

    /// Spawns the slot's log reader task.
    /// Reads stderr pipe, batches and emits "engine-log-batch" to frontend,
    /// detects readiness ("server is listening" / "all slots idle"),
    /// and routes fusion-relevant events to FusionBrain via parse_line → route_log_event.
    pub fn spawn_slot_reader(
        &self,
        slot_idx: usize,
        reservation: u64,
        alias: String,
        engine_pid: u32,
        engine_port: u16,
        stderr: std::process::ChildStderr,
        stdout: Option<std::process::ChildStdout>,
        learn_snapshot: crate::vram_learn::VramLearnSnapshot,
        model_ready: std::sync::Arc<std::sync::atomic::AtomicBool>,
        on_ready: std::sync::Arc<dyn Fn() + Send + Sync>,
    ) {
        let app_handle = self.app_handle.clone();
        self.clear_stderr_tail(slot_idx);

        // Internal channel: pipe readers → main processing loop (bounded)
        let (line_tx, line_rx) = mpsc::channel::<EnginePipeLine>(STDERR_LINE_CHANNEL_CAP);

        // blocking_send (not try_send): never drop print_timing / NewPrompt under load flood.
        // Reader thread may pause briefly; pipe backpressure is fine for llama-server.
        tokio::task::spawn_blocking({
            let tx = line_tx.clone();
            let alias = alias.clone();
            move || {
                drain_engine_pipe_lines(
                    stderr,
                    |line| {
                        // Closed channel = process_lines exited; stop forwarding.
                        let _ = tx.blocking_send(EnginePipeLine::Stderr(line));
                    },
                    "stderr",
                    slot_idx,
                    &alias,
                );
            }
        });
        if let Some(stdout) = stdout {
            tokio::task::spawn_blocking({
                let tx = line_tx;
                let alias = alias.clone();
                move || {
                    drain_engine_pipe_lines(
                        stdout,
                        |line| {
                            let _ = tx.blocking_send(EnginePipeLine::Stdout(line));
                        },
                        "stdout",
                        slot_idx,
                        &alias,
                    );
                }
            });
        }

        // Main processing loop: line pipeline + batching + readiness detection
        tokio::spawn(Self::process_lines(
            app_handle,
            slot_idx,
            reservation,
            alias,
            engine_pid,
            engine_port,
            line_rx,
            learn_snapshot,
            model_ready,
            on_ready,
        ));

        // Log hub reader started now routed to Blackwell Output Console
    }

    /// Main processing loop: consumes raw lines from pipe readers, applies pipeline, batches to frontend.
    #[allow(unused_assignments)] // load_failed / fit table counters span loop iterations
    async fn process_lines(
        app_handle: AppHandle,
        slot_idx: usize,
        reservation: u64,
        alias: String,
        engine_pid: u32,
        engine_port: u16,
        mut line_rx: mpsc::Receiver<EnginePipeLine>,
        learn_snapshot: crate::vram_learn::VramLearnSnapshot,
        model_ready: std::sync::Arc<std::sync::atomic::AtomicBool>,
        on_ready: std::sync::Arc<dyn Fn() + Send + Sync>,
    ) {
        use std::sync::atomic::Ordering;

        let fire_ready = {
            let ready_flag = model_ready.clone();
            let cb = on_ready.clone();
            move || {
                cb();
                ready_flag.store(true, Ordering::Release);
            }
        };

        let mut batch_buffer: Vec<LogEntry> = Vec::with_capacity(MAX_BATCH_SIZE);
        let mut last_emit = tokio::time::Instant::now();
        let mut batch_interval = tokio::time::Duration::from_millis(telemetry_tick_ms());

        let mut load_failed = false;
        let mut runtime_fault_reported = false;
        let mut tables_seen: usize = 0;
        let mut tables_persisted: usize = 0;
        let mut launch_snapshot_persisted = false;
        let mut vram_learn_buf: Vec<String> = Vec::with_capacity(256);
        let mut vram_learn_cap_warned = false;
        let fit_adapter =
            crate::fit_scanner::resolve_fit_adapter(&learn_snapshot.provider_id);

        let mut flush_interval = tokio::time::interval(batch_interval);

        loop {
            tokio::select! {
                biased;

                // ── Raw line from pipe reader ─────────────────────────────
                result = line_rx.recv() => {
                    let (raw_line, stdout_only) = match result {
                        Some(EnginePipeLine::Stderr(l)) => (l, false),
                        Some(EnginePipeLine::Stdout(l)) => (l, true),
                        None => {
                            crate::session_log::note_pipe_closed(
                                slot_idx,
                                &alias,
                                engine_pid,
                                model_ready.load(Ordering::Acquire),
                            );
                            // App exit: engines were taskkilled on purpose. Skip FIT persist + IPC
                            // into a dying WebView (heap corruption smoke trail after teardown DONE).
                            if crate::app_lifecycle::is_shutting_down() {
                                break;
                            }
                            if model_ready.load(Ordering::Acquire) {
                                let prev = tables_persisted;
                                if let Some((mib, total, gpu_breakdown, host_mib)) = Self::persist_pending_fit_tables(
                                    &app_handle,
                                    &alias,
                                    &learn_snapshot,
                                    &vram_learn_buf,
                                    tables_persisted,
                                    "exit",
                                    fit_adapter,
                                )
                                .await
                                {
                                    tables_persisted = total;
                                    tables_seen = total;
                                    // The plan reads this store; tell it a launch landed so it
                                    // re-reads without waiting for the ctx slider to move.
                                    let _ = app_handle.emit("learned-vram-changed", ());
                                    let added = total.saturating_sub(prev);
                                    if added > 0 {
                                        Self::emit_vram_learn_progress(
                                            &app_handle,
                                            &alias,
                                            mib,
                                            total,
                                            added,
                                            gpu_breakdown.as_deref(),
                                            host_mib,
                                        );
                                    }
                                }
                            }
                            if !load_failed {
                                Self::cleanup_slot_if_still_active(
                                    &app_handle,
                                    slot_idx,
                                    reservation,
                                    &alias,
                                    engine_pid,
                                    engine_port,
                                    model_ready.load(Ordering::Acquire),
                                    "Engine exited before model finished loading",
                                )
                                .await;
                            }
                            break;
                        }
                    };

                    if raw_line.is_empty() { continue; }

                    let cleaned = raw_line.trim().to_string();
                    if cleaned.is_empty() { continue; }

                    if !Self::is_idle_chatter(&cleaned) {
                        crate::session_log::write_engine_line(
                            slot_idx,
                            &alias,
                            stdout_only,
                            &cleaned,
                        );
                    }

                    if !stdout_only {
                        LogHub::new(app_handle.clone()).record_stderr_line(slot_idx, &cleaned);
                    }

                    // ── Readiness check (one-shot) — before fatal heuristics ──────────────
                    if !model_ready.load(Ordering::Acquire)
                        && Self::is_engine_ready_log_line(&cleaned)
                    {
                        let still_current = if let Some(ctx) =
                            app_handle.try_state::<crate::engine::AppContext>()
                        {
                            let stack = ctx.stack.lock().await;
                            stack.get_slot(slot_idx).is_some_and(|slot| {
                                slot.reservation == reservation
                                    && !matches!(slot.status, crate::engine_stack::SlotStatus::Idle)
                            })
                        } else {
                            false
                        };
                        if !still_current {
                            break;
                        }
                        let source = if stdout_only { "stdout log pattern" } else { "stderr log pattern" };
                        Self::emit_readiness_debug(&app_handle, &alias, source, &cleaned);
                        fire_ready();
                        if let Some(ctx) = app_handle.try_state::<crate::engine::AppContext>() {
                            ctx.blackwell_output_console_manager.emit_line_to_category(
                                BlackwellOutputConsoleCategory::Engines,
                                format!("[{}] Engine ready", alias),
                                BlackwellOutputConsoleLineStyle::Normal,
                            );
                        }
                        if !launch_snapshot_persisted {
                            if let Some((mib, gpu_breakdown, profile, host_mib)) =
                                Self::persist_launch_memory_snapshot(
                                    &app_handle,
                                    slot_idx,
                                    &alias,
                                    &learn_snapshot,
                                    &vram_learn_buf,
                                )
                                .await
                            {
                                launch_snapshot_persisted = true;
                                Self::emit_launch_memory_learn_progress(
                                    &app_handle,
                                    &alias,
                                    mib,
                                    profile.as_deref(),
                                    gpu_breakdown.as_deref(),
                                    host_mib,
                                );
                            }
                        }
                        if tables_seen > tables_persisted {
                            let prev = tables_persisted;
                            if let Some((mib, total, gpu_breakdown, host_mib)) = Self::persist_pending_fit_tables(
                                &app_handle,
                                &alias,
                                &learn_snapshot,
                                &vram_learn_buf,
                                tables_persisted,
                                "fit",
                                fit_adapter,
                            )
                            .await
                            {
                                tables_persisted = total;
                                let added = total.saturating_sub(prev);
                                if added > 0 {
                                    Self::emit_vram_learn_progress(
                                        &app_handle,
                                        &alias,
                                        mib,
                                        total,
                                        added,
                                        gpu_breakdown.as_deref(),
                                        host_mib,
                                    );
                                }
                            }
                        }
                    }

                    if !model_ready.load(Ordering::Acquire)
                        && !load_failed
                        // stdout is not scanned for generic fatal prose (false positives),
                        // but an engine assertion is always fatal wherever it is printed.
                        && (!stdout_only || Self::is_engine_assertion(&cleaned))
                        && Self::is_fatal_load_error(&cleaned)
                    {
                        load_failed = true;
                        let reason = Self::extract_load_error_reason(&cleaned);
                        let reason = if reason.trim().is_empty() {
                            "Model load failed — engine reported a fatal error".to_string()
                        } else {
                            reason
                        };
                        log::warn!(
                            "[log_hub] slot={} ({}) fatal stderr: {}",
                            slot_idx,
                            alias,
                            cleaned.chars().take(240).collect::<String>()
                        );
                        Self::fail_loading_from_log(&app_handle, slot_idx, reservation, &alias, &reason).await;
                        batch_buffer.push(LogEntry {
                            slot: slot_idx,
                            alias: alias.clone(),
                            text: cleaned.clone(),
                        });
                        let _ = Self::flush_batch(
                            &app_handle,
                            slot_idx,
                            &alias,
                            &mut batch_buffer,
                            &mut last_emit,
                            &batch_interval,
                        );
                        break;
                    }

                    // A running engine can still emit a fatal fault (runtime OOM,
                    // assertion, spec-decode failure, unsupported architecture).
                    // Promote one classified fault per process to ATTENTION; never
                    // scrape every stderr line into the status bar.
                    if (!stdout_only || Self::is_engine_assertion(&cleaned))
                        && model_ready.load(Ordering::Acquire)
                        && !runtime_fault_reported
                        && Self::is_runtime_fault(&cleaned)
                    {
                        runtime_fault_reported = true;
                        let still_current = if let Some(ctx) =
                            app_handle.try_state::<crate::engine::AppContext>()
                        {
                            let stack = ctx.stack.lock().await;
                            stack.get_slot(slot_idx).is_some_and(|slot| {
                                slot.reservation == reservation
                                    && !matches!(slot.status, crate::engine_stack::SlotStatus::Idle)
                            })
                        } else {
                            false
                        };
                        if !still_current {
                            break;
                        }
                        let message = cleaned.trim().chars().take(280).collect::<String>();
                        if !message.is_empty() {
                            let hub = LogHub::new(app_handle.clone());
                            hub.emit_console_line(
                                BlackwellOutputConsoleCategory::Error,
                                &format!("[{}] Engine fault: {}", alias, message),
                                BlackwellOutputConsoleLineStyle::Error,
                            );
                            hub.emit_engine_fault(
                                slot_idx,
                                &alias,
                                Self::runtime_fault_kind(&cleaned),
                                &message,
                            );
                        }
                    }

                    // Buffer provider-specific learn lines; persist only on complete samples.
                    if !stdout_only
                        && (fit_adapter.is_vram_learn_line(&cleaned, stdout_only)
                            || crate::launch_memory_parse::is_launch_memory_line(&cleaned))
                    {
                        if vram_learn_buf.len() >= VRAM_LEARN_BUF_CAP {
                            // Keep the newest lines (exit FIT tables) while capping RAM strictly.
                            let drop_n = (vram_learn_buf.len() - VRAM_LEARN_BUF_CAP) + 1;
                            vram_learn_buf.drain(..drop_n);
                            if !vram_learn_cap_warned {
                                vram_learn_cap_warned = true;
                                log::warn!(
                                    "[vram_learn] slot={} stderr learn buffer exceeded {} lines — trimming oldest entries",
                                    slot_idx,
                                    VRAM_LEARN_BUF_CAP
                                );
                            }
                        }
                        vram_learn_buf.push(cleaned.clone());
                    }
                    if fit_adapter.is_vram_learn_complete_line(&cleaned) {
                        let ready = model_ready.load(Ordering::Acquire);
                        let phase = if ready { "exit" } else { "fit" };
                        let prev_seen = tables_seen;
                        if let Some((mib, total, gpu_breakdown, host_mib)) = Self::try_record_fit_tables(
                            &app_handle,
                            slot_idx,
                            &alias,
                            &learn_snapshot,
                            &vram_learn_buf,
                            prev_seen,
                            tables_persisted,
                            phase,
                            ready,
                            fit_adapter,
                        )
                        .await
                        {
                            tables_seen = total;
                            if ready {
                                let prev_persisted = tables_persisted;
                                tables_persisted = total;
                                let added = total.saturating_sub(prev_persisted);
                                if added > 0 {
                                    Self::emit_vram_learn_progress(
                                        &app_handle,
                                        &alias,
                                        mib,
                                        total,
                                        added,
                                        gpu_breakdown.as_deref(),
                                        host_mib,
                                    );
                                }
                            }
                        }
                    }

                    // Skip idle poll chatter
                    if Self::is_idle_chatter(&cleaned) {
                        continue;
                    }
                    if stdout_only {
                        continue;
                    }

                    // ── Push to batch buffer for frontend emit ──────
                    batch_buffer.push(LogEntry {
                        slot: slot_idx,
                        alias: alias.clone(),
                        text: cleaned.clone(),
                    });

                    // Batch emit when buffer is full or interval elapsed
                    if Self::flush_batch(&app_handle, slot_idx, &alias, &mut batch_buffer, &mut last_emit, &batch_interval) {
                        // flushed
                    }
                }

                // ── Timer tick — flush stale partial buffer ──────────────
                _ = flush_interval.tick() => {
                    // Track the live tick (CONFIG → RUNTIME) without rebuilding the interval.
                    let tick_ms = telemetry_tick_ms();
                    if batch_interval.as_millis() as u64 != tick_ms {
                        batch_interval = tokio::time::Duration::from_millis(tick_ms);
                        flush_interval.reset_after(batch_interval);
                    }
                    if Self::flush_batch(&app_handle, slot_idx, &alias, &mut batch_buffer, &mut last_emit, &batch_interval) {
                        // flushed
                    }
                }
            }
        }

        // Flush remaining batch on channel close
        if !batch_buffer.is_empty()
            && !crate::app_lifecycle::should_suppress_ipc()
            && !crate::debug_flags::flags().disable_ipc_emit
        {
            let _ = app_handle.emit("engine-log-batch", &LogBatch {
                slot: slot_idx,
                alias: alias.clone(),
                entries: std::mem::take(&mut batch_buffer),
            });
        }

        // Log hub reader stopped now routed to Blackwell Output Console
    }

    /// Parse stderr buffer, append any new complete breakdown tables.
    /// Returns (total_gpu_self_mib, table_count, per_gpu_self_mib).
    fn emit_learned_vram_changed(
        app_handle: &AppHandle,
        learn_snapshot: &crate::vram_learn::VramLearnSnapshot,
    ) {
        LogHub::new(app_handle.clone()).emit(
            "learned-vram-changed",
            &serde_json::json!({
                "model_path": learn_snapshot.model_path,
                "provider_id": learn_snapshot.provider_id,
            }),
        );
    }

    async fn persist_pending_fit_tables(
        app_handle: &AppHandle,
        alias: &str,
        learn_snapshot: &crate::vram_learn::VramLearnSnapshot,
        line_buf: &[String],
        already_persisted: usize,
        phase: &str,
        fit_adapter: crate::fit_adapters::FitAdapterId,
    ) -> Option<(f64, usize, Option<Vec<f64>>, Option<f64>)> {
        let combined = line_buf.join("\n");
        let tables = fit_adapter.parse_vram_learn_tables(&combined);
        if tables.len() <= already_persisted {
            return None;
        }

        let table = tables.last()?;
        let latest_mib = table.total_gpu_self_mib();
        if latest_mib <= 0.0 {
            return None;
        }
        let gpu_breakdown = Some(table.gpu_self_mib.clone());
        let host_mib = table.host_mib;
        let total = tables.len();
        let learn_snap_owned = learn_snapshot.clone();
        let phase_owned = phase.to_string();
        let append_res = tokio::task::spawn_blocking(move || {
            crate::vram_learn::append_fit_breakdown_tables(
                &learn_snap_owned,
                &tables,
                already_persisted,
                &phase_owned,
            )
        })
        .await
        .map_err(|e| format!("vram_learn persist task panicked: {e}"))
        .and_then(|r| r);
        match append_res {
            Ok(Some(_)) => {
                log::info!(
                    "[vram_learn] persisted {} table(s) for {} → {:.1} MiB GPU host={:?} (phase={})",
                    total.saturating_sub(already_persisted),
                    alias,
                    latest_mib,
                    host_mib,
                    phase
                );
                Self::emit_learned_vram_changed(app_handle, learn_snapshot);
                Some((latest_mib, total, gpu_breakdown, host_mib))
            }
            Ok(None) => None,
            Err(e) => {
                log::warn!("[vram_learn] persist failed for {alias}: {e}");
                None
            }
        }
    }

    async fn try_record_fit_tables(
        app_handle: &AppHandle,
        slot_idx: usize,
        alias: &str,
        learn_snapshot: &crate::vram_learn::VramLearnSnapshot,
        line_buf: &[String],
        already_seen: usize,
        already_persisted: usize,
        phase: &str,
        persist: bool,
        fit_adapter: crate::fit_adapters::FitAdapterId,
    ) -> Option<(f64, usize, Option<Vec<f64>>, Option<f64>)> {
        let combined = line_buf.join("\n");
        let tables = fit_adapter.parse_vram_learn_tables(&combined);
        if tables.len() <= already_seen {
            return None;
        }

        let ctx = app_handle.try_state::<crate::engine::AppContext>()?;
        let table = tables.last()?;
        let latest_mib = table.total_gpu_self_mib();
        if latest_mib <= 0.0 {
            return None;
        }
        let gpu_breakdown = Some(table.gpu_self_mib.clone());
        let host_mib = table.host_mib;
        let total = tables.len();

        {
            let stack = ctx.stack.lock().await;
            stack.update_slot_vram(slot_idx, latest_mib, gpu_breakdown.clone());
        }
        // VRAM updates land on every fit-print line — emitting while holding the stack
        // lock let a slow frontend stall the very engine being measured.
        crate::engine_stack::EngineStack::emit_stack_changed_unlocked(&ctx.stack).await;

        if persist && tables.len() > already_persisted {
            let learn_snap_owned = learn_snapshot.clone();
            let phase_owned = phase.to_string();
            let append_res = tokio::task::spawn_blocking(move || {
                crate::vram_learn::append_fit_breakdown_tables(
                    &learn_snap_owned,
                    &tables,
                    already_persisted,
                    &phase_owned,
                )
            })
            .await
            .map_err(|e| format!("vram_learn persist task panicked: {e}"))
            .and_then(|r| r);
            match append_res {
                Ok(Some(_)) => {
                    log::info!(
                        "[vram_learn] slot={} provider={} model={} → {:.1} MiB GPU host={:?} ({} tables, phase={})",
                        slot_idx,
                        learn_snapshot.provider_id,
                        learn_snapshot.model_path,
                        latest_mib,
                        host_mib,
                        total,
                        phase
                    );
                    Self::emit_learned_vram_changed(app_handle, learn_snapshot);
                }
                Ok(None) => {}
                Err(e) => {
                    log::warn!("[vram_learn] persist failed for {alias}: {e}");
                }
            }
        } else {
            log::info!(
                "[vram_learn] slot={} reserved {:.1} MiB GPU host={:?} (table {}, phase={}) — persist deferred until ready",
                slot_idx,
                latest_mib,
                host_mib,
                total,
                phase
            );
        }

        Some((latest_mib, total, gpu_breakdown, host_mib))
    }

    fn format_gpu_self_breakdown(gpus: Option<&[f64]>) -> String {
        match gpus {
            Some(list) if list.len() > 1 => list
                .iter()
                .enumerate()
                .map(|(i, v)| format!("GPU{i}:{:.0}", v))
                .collect::<Vec<_>>()
                .join(" + "),
            Some(list) if !list.is_empty() => format!("{:.0}", list[0]),
            _ => String::new(),
        }
    }

    async fn persist_launch_memory_snapshot(
        app_handle: &AppHandle,
        slot_idx: usize,
        alias: &str,
        learn_snapshot: &crate::vram_learn::VramLearnSnapshot,
        line_buf: &[String],
    ) -> Option<(f64, Option<Vec<f64>>, Option<String>, f64)> {
        // Prefer the complete stderr file: the rolling buffer is a window and the per-device
        // fit placements can already have scrolled out of it by the time we build the snapshot.
        let alias_owned = alias.to_string();
        let fallback_lines = line_buf.to_vec();
        let parsed = tokio::task::spawn_blocking(move || {
            let combined = crate::session_log::slot_stderr_text(slot_idx, &alias_owned)
                .unwrap_or_else(|| fallback_lines.join("\n"));
            crate::launch_memory_parse::parse_launch_memory_snapshot(&combined)
        })
        .await
        .ok()
        .flatten();

        // A patched engine reported its own allocation through /memory: prefer that, but keep the
        // stderr parse as the fallback and log where the two disagree (see engine_memory_view).
        let port = {
            let ctx = app_handle.try_state::<crate::engine::AppContext>()?;
            let stack = ctx.stack.lock().await;
            stack.get_slot(slot_idx).map(|slot| slot.port)
        };
        // Ask the engine for its own ledger. Model is loaded at this point, so the answer is the
        // complete allocation; fall back to the stderr parse when the endpoint is absent.
        let core = match port {
            Some(port) => crate::engine_memory_view::fetch_core_snapshot(port).await,
            None => None,
        };
        let snapshot = match (core, parsed) {
            (Some(core), Some(parsed)) => {
                // A spec launch loads another model/context. The engine ledger keys buffers by
                // (device, kind, tag), so the draft overwrites the main model and `/memory`
                // reports a partial total. The stderr parse sees every section; use it whenever
                // it is larger than the endpoint for a spec launch.
                let spec_ledger_partial = learn_snapshot.spec_key != "none"
                    && parsed.vram_mib > core.vram_mib + 1.0;
                let agrees = crate::engine_memory_view::log_source_comparison(slot_idx, &core, &parsed);
                if spec_ledger_partial {
                    log::warn!(
                        "[memory] slot={} ledger reports {:.0} MiB, stderr has {:.0} MiB - using stderr for the spec launch",
                        slot_idx,
                        core.vram_mib,
                        parsed.vram_mib
                    );
                    crate::engine_memory_view::emit_source(
                        slot_idx,
                        crate::engine_memory_view::MemorySource::Stderr,
                        true,
                    );
                    parsed
                } else {
                    crate::engine_memory_view::emit_source(
                        slot_idx,
                        crate::engine_memory_view::MemorySource::Core,
                        agrees,
                    );
                    let mut merged = core;
                    if merged.engram_mib.is_none() {
                        merged.engram_mib = parsed.engram_mib;
                    }
                    if merged.moe_borrow_mib.is_none() {
                        merged.moe_borrow_mib = parsed.moe_borrow_mib;
                    }
                    merged
                }
            }
            (Some(core), None) => {
                crate::engine_memory_view::emit_source(
                    slot_idx,
                    crate::engine_memory_view::MemorySource::Core,
                    true,
                );
                core
            }
            (None, Some(parsed)) => {
                crate::engine_memory_view::emit_source(
                    slot_idx,
                    crate::engine_memory_view::MemorySource::Stderr,
                    true,
                );
                parsed
            }
            (None, None) => return None,
        };
        let mib = snapshot.vram_mib;
        let host_mib = snapshot.host_mib;
        let gpu_breakdown = Some(snapshot.gpu_breakdown_mib.clone());
        let profile = snapshot.reference_profile.clone();
        // A `-cmoe` or DIRECT `-ncmoe` cache launch parks the expert cache outside base buffers:
        // `used - buffers` includes the cache, not CUDA context/graph slack. Sampling it once
        // pushed the per-device residual median to 20 GiB. The runtime overhead is a device
        // property; an uncached launch trains it.
        let cache_launch = learn_snapshot.skips_gpu_calibration();
        // Sample the per-device runtime cost while the allocation is fresh (see gpu_calibration).
        if !cache_launch {
            let model_path = learn_snapshot.model_path.clone();
            let snap_clone = snapshot.clone();
            let cap_res = tokio::task::spawn_blocking(move || {
                crate::gpu_calibration::capture(&model_path, slot_idx, &snap_clone)
            })
            .await;
            if let Ok(Err(e)) = cap_res {
                log::debug!("[gpu_calibration] capture skipped: {}", e);
            }
        }
        // Second sample once the engine has settled: the first is taken as the buffers are
        // parsed, before CUDA graph pools and allocator slack appear, so it under-reads what
        // the card loses (the median picks up the steady state).
        if !cache_launch {
            let model_path = learn_snapshot.model_path.clone();
            let settled = snapshot.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(8)).await;
                let cap_res = tokio::task::spawn_blocking(move || {
                    crate::gpu_calibration::capture(&model_path, slot_idx, &settled)
                })
                .await;
                if let Ok(Err(e)) = cap_res {
                    log::debug!("[gpu_calibration] settled capture skipped: {}", e);
                }
            });
        }

        if let Some(ctx) = app_handle.try_state::<crate::engine::AppContext>() {
            {
                let stack = ctx.stack.lock().await;
                stack.update_slot_vram(slot_idx, mib, gpu_breakdown.clone());
            }
            crate::engine_stack::EngineStack::emit_stack_changed_unlocked(&ctx.stack).await;
        }

        let learn_snap_owned = learn_snapshot.clone();
        let record_res = tokio::task::spawn_blocking(move || {
            crate::vram_learn::record_launch_memory_snapshot(&learn_snap_owned, snapshot)
        })
        .await
        .map_err(|e| format!("record task panicked: {e}"))
        .and_then(|r| r);
        match record_res {
            Ok(()) => {
                // The engine is up and its own buffer inventory is parsed: this is the `ready`
                // snapshot. Paired with `pre_launch` it answers what the launch actually cost,
                // per device, without a later second guess.
                crate::nvram_snapshot::capture_at("ready", 400);
                log::info!(
                    "[vram_learn] launch snapshot slot={} provider={} → {:.1} MiB GPU + {:.1} MiB host ({})",
                    slot_idx,
                    learn_snapshot.provider_id,
                    mib,
                    host_mib,
                    profile.as_deref().unwrap_or("generic"),
                );
                Self::emit_learned_vram_changed(app_handle, learn_snapshot);
                Some((mib, gpu_breakdown, profile, host_mib))
            }
            Err(e) => {
                log::warn!("[vram_learn] launch snapshot persist failed for {alias}: {e}");
                None
            }
        }
    }

    fn format_host_need(host_mib: Option<f64>) -> String {
        match host_mib {
            Some(h) if h > 0.5 => format!(" + {:.0} MiB RAM", h),
            _ => String::new(),
        }
    }

    fn emit_launch_memory_learn_progress(
        app_handle: &AppHandle,
        alias: &str,
        mib: f64,
        profile: Option<&str>,
        gpu_breakdown: Option<&[f64]>,
        host_mib: f64,
    ) {
        let per_gpu = Self::format_gpu_self_breakdown(gpu_breakdown);
        let gpu_detail = if per_gpu.is_empty() {
            String::new()
        } else {
            format!(" ({per_gpu})")
        };
        let host_detail = Self::format_host_need(Some(host_mib));
        let profile_tag = profile
            .map(|p| format!(" · {p}"))
            .unwrap_or_default();
        if let Some(ctx) = app_handle.try_state::<crate::engine::AppContext>() {
            ctx.blackwell_output_console_manager.emit_line_to_category(
                BlackwellOutputConsoleCategory::Engines,
                format!(
                    "[{alias}] Learned launch memory: {mib:.0} MiB GPU{host_detail}{gpu_detail}{profile_tag} — buffer inventory saved"
                ),
                BlackwellOutputConsoleLineStyle::Normal,
            );
        }
        Self::emit_readiness_debug(
            app_handle,
            alias,
            "learned VRAM",
            &format!("{mib:.0} MiB GPU{host_detail}{gpu_detail} — buffer inventory"),
        );
    }

    fn emit_vram_learn_progress(
        app_handle: &AppHandle,
        alias: &str,
        mib: f64,
        total_tables: usize,
        added: usize,
        gpu_breakdown: Option<&[f64]>,
        host_mib: Option<f64>,
    ) {
        let per_gpu = Self::format_gpu_self_breakdown(gpu_breakdown);
        let gpu_detail = if per_gpu.is_empty() {
            String::new()
        } else {
            format!(" ({per_gpu})")
        };
        let host_detail = Self::format_host_need(host_mib);

        if let Some(ctx) = app_handle.try_state::<crate::engine::AppContext>() {
            let msg = if total_tables <= 1 {
                format!("[{alias}] Learned VRAM: {mib:.0} MiB GPU{host_detail}{gpu_detail} — saved for next launch forecast")
            } else if added > 1 {
                format!(
                    "[{alias}] Learned VRAM: {mib:.0} MiB GPU{host_detail}{gpu_detail} — {total_tables} FIT tables recorded (+{added} new)"
                )
            } else {
                format!(
                    "[{alias}] Learned VRAM: {mib:.0} MiB GPU{host_detail}{gpu_detail} — FIT table {total_tables} recorded"
                )
            };
            ctx.blackwell_output_console_manager.emit_line_to_category(
                BlackwellOutputConsoleCategory::Engines,
                msg,
                BlackwellOutputConsoleLineStyle::Normal,
            );
        }
        Self::emit_readiness_debug(
            app_handle,
            alias,
            "learned VRAM",
            &format!("{mib:.0} MiB GPU{host_detail}{gpu_detail} — {total_tables} table(s)"),
        );
    }

    fn emit_readiness_debug(app_handle: &AppHandle, alias: &str, source: &str, detail: &str) {
        if let Some(ctx) = app_handle.try_state::<crate::engine::AppContext>() {
            let snippet: String = detail.chars().take(120).collect();
            ctx.blackwell_output_console_manager.emit_line_to_category(
                BlackwellOutputConsoleCategory::Debug,
                format!("[{alias}] readiness={source} | {snippet}"),
                BlackwellOutputConsoleLineStyle::Normal,
            );
        }
    }

    /// Model finished loading — NOT merely "HTTP listening" (GGML starts HTTP before weights).
    fn is_engine_ready_log_line(line: &str) -> bool {
        let lower = line.to_lowercase();
        lower.contains("all slots are idle")
            || (lower.contains("update_slots") && lower.contains("idle"))
            || lower.contains("model loaded")
    }

    /// FIT probe gave up on this split mode — engine continues load; must not fail the slot.
    fn is_fit_abort_warning(line: &str) -> bool {
        let lower = line.to_lowercase();
        (lower.contains("common_fit_params") || lower.contains("llama_params_fit"))
            && (lower.contains("failed to fit params") || lower.contains("not implemented"))
            && lower.contains("abort")
    }

    /// Engine assertion abort — fatal on either pipe (llama.cpp prints these to stderr,
    /// but some builds/log paths can surface them on stdout).
    fn is_engine_assertion(line: &str) -> bool {
        let lower = line.to_lowercase();
        lower.contains("ggml_assert") || lower.contains("assertion failed")
    }

    /// True only for explicit engine-reported failures — not normal CUDA_Host buffer info lines.
    fn is_fatal_load_error(line: &str) -> bool {
        let lower = line.to_lowercase();

        if Self::is_fit_abort_warning(line) {
            return false;
        }

        if lower.contains("exiting due to") || lower.contains("model loading error") {
            return true;
        }

        if lower.contains("invalid parameter") || lower.contains("invalid argument") {
            return true;
        }

        // Normal load info: `allocated 'CUDA_Host' buffer` — must not match `unable to allocate`.
        if lower.contains("unable to allocate") && !lower.contains("allocated '") {
            return true;
        }

        if lower.contains("failed to load model")
            || lower.contains("error loading model")
            || lower.contains("unable to load model")
        {
            return true;
        }

        // Engine assertions abort the process mid-load. Treat the assertion itself as
        // the fatal line so the reason is captured before exit, not a later benign line.
        if Self::is_engine_assertion(line) {
            return true;
        }

        if lower.contains("out of memory")
            || lower.contains("cuda error")
            || lower.contains("cudamalloc failed")
            || lower.contains("ggml_cuda error")
        {
            return true;
        }

        if lower.contains("not implemented") || lower.starts_with("error:") {
            return true;
        }

        false
    }

    /// Fatal faults that can surface *after* the model is ready. Deliberately narrower
    /// than `is_fatal_load_error`: a running server logs plenty of recoverable `error:`
    /// request noise that must not turn the footer red.
    fn is_runtime_fault(line: &str) -> bool {
        let lower = line.to_lowercase();

        if Self::is_fit_abort_warning(line) {
            return false;
        }
        if Self::is_engine_assertion(line) {
            return true;
        }

        if lower.contains("out of memory")
            || lower.contains("cudamalloc failed")
            || lower.contains("cuda error")
            || lower.contains("ggml_cuda error")
            || lower.contains("std::bad_alloc")
            || lower.contains("terminate called after throwing")
            || (lower.contains("unable to allocate") && !lower.contains("allocated '"))
        {
            return true;
        }

        let spec_topic = lower.contains("speculative")
            || lower.contains("spec decode")
            || lower.contains("draft model")
            || lower.contains("draft sequence");
        if spec_topic
            && (lower.contains("error")
                || lower.contains("fail")
                || lower.contains("invalid")
                || lower.contains("not supported")
                || lower.contains("unsupported"))
        {
            return true;
        }

        let arch_topic = lower.contains("model") || lower.contains("architecture");
        if arch_topic
            && (lower.contains("unsupported")
                || lower.contains("not supported")
                || lower.contains("not implemented"))
        {
            return true;
        }

        if lower.contains("failed to decode")
            || lower.contains("decode error")
            || lower.contains("error decoding")
        {
            return true;
        }

        false
    }

    fn runtime_fault_kind(line: &str) -> &'static str {
        let lower = line.to_lowercase();
        if lower.contains("out of memory")
            || lower.contains("cudamalloc failed")
            || lower.contains("cuda error")
            || lower.contains("ggml_cuda error")
            || lower.contains("std::bad_alloc")
            || (lower.contains("unable to allocate") && !lower.contains("allocated '"))
        {
            "engine_oom"
        } else if Self::is_engine_assertion(line) {
            "engine_assertion"
        } else if lower.contains("speculative")
            || lower.contains("spec decode")
            || lower.contains("draft model")
            || lower.contains("draft sequence")
        {
            "engine_spec_decode"
        } else if lower.contains("unsupported")
            || lower.contains("not supported")
            || lower.contains("not implemented")
        {
            "engine_unsupported"
        } else {
            "engine_runtime_fault"
        }
    }

    fn extract_load_error_reason(line: &str) -> String {
        let lower = line.to_ascii_lowercase();
        if let Some(idx) = lower.find("exiting due to") {
            let tail = line.get(idx..).unwrap_or("").trim();
            let reason = tail
                .strip_prefix("exiting due to")
                .or_else(|| tail.strip_prefix("Exiting due to"))
                .unwrap_or(tail)
                .trim()
                .trim_start_matches(':')
                .trim();
            if !reason.is_empty() {
                return reason.to_string();
            }
        }
        if lower.contains("model loading error") {
            return "Model loading error — check VRAM, ctx size, and launch flags".to_string();
        }
        // GGML_ASSERT(...) failed — preserve quoted explanation or the assertion expression itself.
        if lower.contains("ggml_assert") || lower.contains("assertion failed") {
            if let Some(detail) = crate::engine_faults::extract_ggml_assert_detail(line) {
                return detail;
            }
            return "Engine assertion (GGML_ASSERT)".to_string();
        }
        let stripped = crate::engine_utils::strip_ansi(line)
            .chars()
            .take(200)
            .collect::<String>()
            .trim()
            .to_string();
        if stripped.is_empty() {
            "Model load failed — engine stderr had no readable error text".to_string()
        } else {
            stripped
        }
    }

    async fn cleanup_slot_if_still_active(
        app_handle: &AppHandle,
        slot_idx: usize,
        reservation: u64,
        alias: &str,
        engine_pid: u32,
        engine_port: u16,
        model_ready: bool,
        reason: &str,
    ) {
        if model_ready {
            return;
        }

        // Stderr pipe EOF ≠ process exit. Quiet/new models often stop writing to stderr
        // while mmap/GPU load continues — defer readiness to the HTTP probe.
        if crate::engine_utils::is_process_alive(engine_pid) {
            log::info!(
                "[log_hub] slot={} ({}) stderr ended but engine PID {engine_pid} still alive on port {engine_port} — waiting on HTTP readiness",
                slot_idx,
                alias
            );
            if let Some(ctx) = app_handle.try_state::<crate::engine::AppContext>() {
                ctx.blackwell_output_console_manager.emit_line_to_category(
                    BlackwellOutputConsoleCategory::Engines,
                    format!(
                        "[{alias}] Stderr quiet — model still loading (readiness via HTTP on port {engine_port})"
                    ),
                    BlackwellOutputConsoleLineStyle::Normal,
                );
            }
            return;
        }

        let Some(ctx) = app_handle.try_state::<crate::engine::AppContext>() else {
            return;
        };
        let still_active = {
            let stack = ctx.stack.lock().await;
            stack.get_slot(slot_idx).is_some_and(|s| {
                s.reservation == reservation
                    && !matches!(s.status, crate::engine_stack::SlotStatus::Idle)
            })
        };
        if !still_active {
            return;
        }

        crate::engine_stack::EngineStack::fail_loading_slot(
            slot_idx,
            reservation,
            &ctx.stack,
            ctx.log_hub.clone(),
            reason,
        )
        .await;
    }

    async fn fail_loading_from_log(
        app_handle: &AppHandle,
        slot_idx: usize,
        reservation: u64,
        alias: &str,
        reason: &str,
    ) {
        let Some(ctx) = app_handle.try_state::<crate::engine::AppContext>() else {
            log::warn!(
                "[log_hub] load failure for slot {} ({}) — no AppContext: {}",
                slot_idx,
                alias,
                reason
            );
            return;
        };
        let stack_ref = ctx.stack.clone();
        crate::engine_stack::EngineStack::fail_loading_slot(
            slot_idx,
            reservation,
            &stack_ref,
            ctx.log_hub.clone(),
            reason,
        )
        .await;
    }

    /// Check if a line is idle poll chatter with no informational value.
    fn is_idle_chatter(line: &str) -> bool {
        line.contains("update_slots: all slots are idle")
            || (line.contains("log_server_r:") && line.contains("done request"))
    }

    /// Flush batch buffer if full or interval elapsed. Returns true if flushed.
    fn flush_batch(
        app_handle: &AppHandle,
        slot_idx: usize,
        alias: &str,
        batch_buffer: &mut Vec<LogEntry>,
        last_emit: &mut tokio::time::Instant,
        batch_interval: &tokio::time::Duration,
    ) -> bool {
        if batch_buffer.len() >= MAX_BATCH_SIZE || last_emit.elapsed() >= *batch_interval {
            let entries = std::mem::take(batch_buffer);
            if !entries.is_empty()
                && !crate::app_lifecycle::should_suppress_ipc()
                && !crate::debug_flags::flags().disable_ipc_emit
            {
                let batch = LogBatch { slot: slot_idx, alias: alias.to_string(), entries };
                if let Err(_e) = app_handle.emit_to("main", "engine-log-batch", &batch) {
                    // Log hub emit_to failed now routed to Blackwell Output Console
                    let _ = app_handle.emit("engine-log-batch", &batch);
                }
            }
            *last_emit = tokio::time::Instant::now();
            true
        } else {
            false
        }
    }

    /// Emit a system-level event (launch debug, errors) visible in the frontend.
    pub async fn emit_system_event(&self, slot: usize, alias: &str, text: &str) {
        if crate::app_lifecycle::should_suppress_ipc() {
            return;
        }
        let event = SystemEvent {
            slot,
            alias: alias.to_string(),
            text: format!("[SYSTEM] {}", text),
            timestamp: chrono::Local::now().format("%H:%M:%S%.3f").to_string(),
        };

        if crate::debug_flags::flags().disable_ipc_emit {
            return;
        }
        if let Err(e) = self.app_handle.emit("engine-system", &event) {
            log::warn!("Failed to emit engine-system event: {}", e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{drain_engine_pipe_lines, LogHub};

    #[test]
    fn drain_engine_pipe_survives_invalid_utf8() {
        // DS4-class: tokenizer dump may include raw BPE bytes (not valid UTF-8).
        // Old BufRead::lines() + Err=>break died here and never saw print_timing.
        let mut data = b"line before\n".to_vec();
        data.extend_from_slice(b"tok: \xff\xfe bad\n");
        data.extend_from_slice(b"print_timing: n_decoded = 100\n");
        let mut out = Vec::new();
        drain_engine_pipe_lines(
            std::io::Cursor::new(data),
            |line| out.push(line),
            "test",
            0,
            "t",
        );
        assert_eq!(out.len(), 3);
        assert_eq!(out[0], "line before");
        assert!(out[1].contains("tok:"));
        assert!(out[1].contains("bad"));
        assert_eq!(out[2], "print_timing: n_decoded = 100");
    }

    #[test]
    fn drain_engine_pipe_handles_crlf_and_truncates_huge_lines() {
        let huge = "x".repeat(super::MAX_ENGINE_LOG_LINE_CHARS + 500);
        let data = format!("ok\r\n{huge}\ntrail\n");
        let mut out = Vec::new();
        drain_engine_pipe_lines(
            std::io::Cursor::new(data.into_bytes()),
            |line| out.push(line),
            "test",
            0,
            "t",
        );
        assert_eq!(out[0], "ok");
        assert!(out[1].ends_with(" …[truncated]"));
        assert!(out[1].chars().count() <= super::MAX_ENGINE_LOG_LINE_CHARS + 20);
        assert_eq!(out[2], "trail");
    }

    #[test]
    fn format_reason_with_stderr_tail_replaces_generic_reason() {
        let msg = LogHub::format_reason_with_stderr_tail(
            "Engine process exited during model load",
            Some("error: invalid argument: --foo"),
        );
        assert_eq!(msg, "error: invalid argument: --foo");
    }

    #[test]
    fn format_reason_with_stderr_tail_keeps_tensor_hint() {
        let msg = LogHub::format_reason_with_stderr_tail(
            "Engine exited before model finished loading — this model may not support TENSOR split; try LAYER or NONE in MULTI-GPU settings",
            Some("llama_init_from_model: simultaneous use of SPLIT_MODE_TENSOR and KV cache quantization not implemented"),
        );
        assert!(msg.starts_with("llama_init_from_model:"));
        assert!(msg.contains("TENSOR split"));
    }

    #[test]
    fn format_reason_with_stderr_tail_skips_duplicate_fatal_reason() {
        let msg = LogHub::format_reason_with_stderr_tail(
            "error: invalid argument: --sex",
            Some("error: invalid argument: --sex"),
        );
        assert_eq!(msg, "error: invalid argument: --sex");
    }

    #[test]
    fn format_reason_with_stderr_tail_empty_passthrough() {
        let msg = LogHub::format_reason_with_stderr_tail("load timed out", None);
        assert_eq!(msg, "load timed out");
    }

    #[test]
    fn idle_chatter_matches_steady_state_slots_poll() {
        assert!(LogHub::is_idle_chatter(
            "14.24.080.725 I srv  update_slots: all slots are idle"
        ));
    }

    #[test]
    fn stderr_tail_noise_skips_gpu_enumeration() {
        assert!(LogHub::is_stderr_tail_noise(
            "Device 0: NVIDIA RTX PRO 6000 Blackwell Workstation Edition, compute capability 12.0, VMM: yes, VRAM: 97886 MiB"
        ));
        assert!(LogHub::is_stderr_tail_noise(
            "common_init_result: added <|repo_name|> logit bias = -inf"
        ));
    }

    #[test]
    fn fit_tensor_abort_warning_is_not_fatal() {
        let line = "common_fit_params: failed to fit params to free device memory: llama_params_fit is not implemented for SPLIT_MODE_TENSOR, abort";
        assert!(LogHub::is_fit_abort_warning(line));
        assert!(!LogHub::is_fatal_load_error(line));
    }

    #[test]
    fn stderr_tail_headline_prefers_crash_root_over_stack_frames() {
        let lines = vec![
            "1.05.998.591 E CUDA error: an illegal memory access was encountered".to_string(),
            "[CRASH] SIGABRT received tid=38296".to_string(),
            "#00 llama-server-impl.dll+0x222F4".to_string(),
            "#15 llama-server-impl.dll+0xF8822".to_string(),
        ];
        let picked = LogHub::select_stderr_tail_headline(&lines).unwrap();
        assert!(picked.contains("CUDA error:"));

        let av_lines = vec![
            "normal info line".to_string(),
            "[CRASH] unhandled exception 0xC0000005 (ACCESS_VIOLATION) at ggml-cuda.dll+0x1234".to_string(),
            "#00 ggml-cuda.dll+0x1234".to_string(),
        ];
        let picked_av = LogHub::select_stderr_tail_headline(&av_lines).unwrap();
        assert!(picked_av.contains("ACCESS_VIOLATION"));
    }

    #[test]
    fn tensor_not_implemented_without_fit_abort_stays_fatal() {
        let line = "llama_init_from_model: simultaneous use of SPLIT_MODE_TENSOR and KV cache quantization not implemented";
        assert!(!LogHub::is_fit_abort_warning(line));
        assert!(LogHub::is_fatal_load_error(line));
    }

    #[test]
    fn runtime_fault_classifier_only_promotes_fatal_engine_lines() {
        assert!(LogHub::is_runtime_fault("CUDA error: out of memory"));
        assert!(LogHub::is_runtime_fault(
            "speculative decoding failed: draft model rejected the batch"
        ));
        assert!(LogHub::is_runtime_fault(
            "error: unsupported model architecture 'future-arch'"
        ));
        assert!(LogHub::is_runtime_fault("GGML_ASSERT(row_width == n_embd) failed"));
        assert_eq!(
            LogHub::runtime_fault_kind("CUDA error: out of memory"),
            "engine_oom"
        );
        assert_eq!(
            LogHub::runtime_fault_kind("speculative decoding failed"),
            "engine_spec_decode"
        );

        assert!(!LogHub::is_runtime_fault("allocated 'CUDA_Host' buffer"));
        assert!(!LogHub::is_runtime_fault("print_timing: n_decoded = 100"));
        assert!(!LogHub::is_runtime_fault(
            "14.24.080.725 I srv  update_slots: all slots are idle"
        ));
        assert!(!LogHub::is_runtime_fault(
            "common_fit_params: failed to fit params to free device memory: llama_params_fit is not implemented for SPLIT_MODE_TENSOR, abort"
        ));
    }
}
