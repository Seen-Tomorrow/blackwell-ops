//! Engine telemetry SSE client (`/events/sse`).
//!
//! The engine broadcasts the events its per-request stream already carries, so an observer that
//! does not own the request (fusion) can meter PP and TG without polling `/slots`, scraping
//! `/metrics` or parsing stderr. One reader task per port keeps a per-lane snapshot; the SSE
//! brain (`fusion/sse.rs`) reads it as its whole source. `request_epoch()` gives stream-only
//! callers request boundaries that do not depend on catching a transient idle tick.
//!
//! `BLACKWELL_ENGINE_SSE=0|false|off|no` disables the reader (legacy escape hatch); otherwise it is
//! on and an engine without `/events/sse` answers one 404 and stops the reader cleanly.
//!
//! Event shapes are defined by the engine patch `foundry/patches/ggml-master-telemetry-sse.patch`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use futures_util::StreamExt;
use serde::Deserialize;
use tokio::sync::Notify;

/// Desired engine `gen_progress` throttle in ms (`0` = MIN / end-of-run only; default `100` ms = 10 Hz).
static SSE_GEN_INTERVAL_MS: AtomicU64 = AtomicU64::new(100);

fn cadence_notify() -> &'static Notify {
    static N: OnceLock<Notify> = OnceLock::new();
    N.get_or_init(Notify::new)
}

pub fn sse_gen_interval_ms() -> u64 {
    SSE_GEN_INTERVAL_MS.load(Ordering::Relaxed)
}

/// Update the engine-side `/events/sse?gen_ms=` cadence and reconnect active readers live
/// without dropping accumulated slot snapshots or requiring an engine restart.
pub fn set_sse_gen_interval_ms(ms: u64) {
    let clamped = if ms == 0 { 0 } else { ms.clamp(20, 1000) };
    let prev = SSE_GEN_INTERVAL_MS.swap(clamped, Ordering::Relaxed);
    if prev != clamped {
        cadence_notify().notify_waiters();
    }
}

/// One frame of `/events/sse`, tagged by the SSE `type` field.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EngineEvent {
    State {
        slot: i32,
        phase: String,
        busy: i32,
        peak: i32,
        n_ctx: i64,
        n_ctx_used: i64,
        seq: u64,
    },
    PromptProgress {
        slot: i32,
        total: i64,
        cache: i64,
        processed: i64,
        time_ms: f64,
        seq: u64,
    },
    GenProgress {
        slot: i32,
        decoded: u64,
        gen_ms: f64,
        tps: f64,
        #[serde(default)]
        spec_accepted: u64,
        #[serde(default)]
        spec_draft: u64,
        seq: u64,
    },
    RequestEnd {
        slot: i32,
        task: i64,
        prompt_ms: f64,
        predicted_ms: f64,
        tokens_evaluated: u64,
        tokens_predicted: u64,
        cache_hit_tokens: u64,
        spec_accepted: u64,
        spec_draft: u64,
        lib_prompt_ms: f64,
        lib_tokens_evaluated: i64,
        seq: u64,
    },
}

/// Completed-request summary, kept until the next request lands.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RequestSummary {
    pub prompt_ms: f64,
    /// Library prefill counter (`t_p_eval_ms`) for the same request.
    pub lib_prompt_ms: f64,
    pub tokens_evaluated: u64,
    pub predicted_ms: f64,
    pub tokens_predicted: u64,
    pub cache_hit_tokens: u64,
    pub spec_accepted: u64,
    pub spec_draft: u64,
}

/// Latest values for one engine slot.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SlotTelemetry {
    pub slot: i32,
    pub phase: String,
    pub n_ctx: i64,
    pub n_ctx_used: i64,
    pub pp_processed: i64,
    pub pp_cache: i64,
    pub pp_total: i64,
    pub pp_time_ms: f64,
    /// First mid-prefill (`processed < total`) `(evaluated, time_ms)` sample for this request.
    /// Subtracting this anchor on subsequent async progress frames cancels the constant GPU
    /// pipeline lag so large ubatches (4k/8k) do not flash 2x inflated rates mid-prefill.
    pub pp_anchor: Option<(i64, f64)>,
    pub gen_decoded: u64,
    pub gen_tps: f64,
    /// Recent `(arrival, decoded)` samples: a trailing-window rate instead of a two-sample delta.
    pub gen_samples: Vec<(std::time::Instant, u64)>,
    pub last_request: Option<RequestSummary>,
    /// Monotonic frame counter, useful to detect a stalled stream.
    pub seq: u64,
    /// SSE `seq` of the latest `request_end` frame recorded on this lane.
    pub last_request_seq: u64,
    /// Wall clock at the PP transition of the current request.
    pub t_request_start: Option<std::time::Instant>,
    /// Wall clock at the PP -> TG transition (prompt finished).
    pub t_prefill_end: Option<std::time::Instant>,
    /// Wall clock of the first generated token of the current request.
    pub t_first_token: Option<std::time::Instant>,
    /// Session totals accumulated from `request_end`, since the stream attached.
    pub spec_accepted_total: u64,
    pub spec_draft_total: u64,
    /// Live speculative counters for the currently in-flight request on this lane
    /// (from `gen_progress`; cleared on `PP`, `IDLE`, and `request_end` to avoid double-counting).
    pub live_spec_accepted: u64,
    pub live_spec_draft: u64,
    /// True between `request_end` and the next request's PP transition.
    pub request_closed: bool,
    /// Aggregate-only: summed lane prefill rate (not derivable from summed counters).
    pub aggregate_pp_tps: f64,
    /// Aggregate-only: earliest lane TTFT.
    pub aggregate_ttft_ms: Option<f64>,
    /// Aggregate-only: the *last* busy lane's first token — the clock the SSE brain's TG
    /// average starts from ("AVG starts when the last lane decodes").
    pub t_wave_start: Option<Instant>,
    /// Aggregate-only: every busy lane has produced its first token (wave clock may start).
    pub wave_ready: bool,
}

const LIVE_GEN_WINDOW: std::time::Duration = std::time::Duration::from_millis(1500);

impl SlotTelemetry {
    /// Time from request start to the first generated token (aggregate: earliest lane).
    pub fn ttft_ms(&self) -> Option<f64> {
        if self.aggregate_ttft_ms.is_some() {
            return self.aggregate_ttft_ms;
        }
        let (start, first) = (self.t_request_start?, self.t_first_token?);
        Some(first.saturating_duration_since(start).as_secs_f64() * 1000.0)
    }

    /// Time from prompt end to the first generated token.
    pub fn decode_ttft_ms(&self) -> Option<f64> {
        let (end, first) = (self.t_prefill_end?, self.t_first_token?);
        Some(first.saturating_duration_since(end).as_secs_f64() * 1000.0)
    }

    /// Prefill TPS from the slot clock. `prompt_progress` counts the cached prefix in `processed`,
    /// so the newly evaluated tokens are `processed - cache`.
    ///
    /// Non-final batches (`processed < total`) emit `prompt_progress` right after async
    /// `llama_process()` enqueue, before `llama_synchronize()`. On large ubatches (4k/8k) the
    /// first frame leads the GPU by 400–880 ms and reads ~2× too high. Subtracting `pp_anchor`
    /// cancels that pipeline depth on subsequent mid-prefill frames; the final frame
    /// (`processed >= total`) runs after `llama_synchronize()`, so raw totals are exact.
    ///
    /// An aggregate carries the summed lane rate explicitly: summing tokens but taking the
    /// longest window would understate a parallel engine's throughput.
    pub fn prefill_tps(&self) -> f64 {
        if self.aggregate_pp_tps > 0.0 {
            return self.aggregate_pp_tps;
        }
        if self.pp_time_ms <= 0.0 {
            return 0.0;
        }
        let evaluated = (self.pp_processed - self.pp_cache).max(0);
        if evaluated <= 0 {
            return 0.0;
        }
        if self.pp_total > 0 && self.pp_processed < self.pp_total {
            if let Some((a_eval, a_ms)) = self.pp_anchor {
                let d_eval = evaluated - a_eval;
                let d_ms = self.pp_time_ms - a_ms;
                if d_eval > 0 && d_ms > 1.0 {
                    return (d_eval as f64 / d_ms) * 1000.0;
                }
                return 0.0;
            }
        }
        (evaluated as f64 / self.pp_time_ms) * 1000.0
    }

    /// Decode rate over the trailing `window`, from the samples actually received.
    ///
    /// A two-sample delta aliases badly when a whole ubatch lands between ticks (a 1024-token
    /// step at 25 ms reads as ~40k tok/s for one frame). A trailing window smooths that without
    /// inventing data, and returns 0 until the span is long enough to mean anything.
    pub fn gen_tps_window(&self, window: std::time::Duration) -> f64 {
        window_rate(&self.gen_samples, window)
    }

    /// Live decode rate: prefers the trailing 1.5s sample window, falling back to
    /// the engine's cumulative `gen_tps` when fewer than 2 samples are in the window.
    pub fn live_gen_tps(&self) -> f64 {
        let windowed = self.gen_tps_window(LIVE_GEN_WINDOW);
        if windowed > 0.0 {
            windowed
        } else {
            self.gen_tps
        }
    }
}

/// Rate over the trailing window of `samples` (sorted oldest→newest, `(arrival, count)`).
///
/// Returns 0 when there are fewer than two samples inside the window, or when their span is
/// under 50 ms — below that the divisor is noise, not a measurement.
pub fn window_rate(
    samples: &[(std::time::Instant, u64)],
    window: std::time::Duration,
) -> f64 {
    let Some(&(end_t, end_n)) = samples.last() else {
        return 0.0;
    };
    let Some(&(start_t, start_n)) = samples
        .iter()
        .find(|(t, _)| end_t.saturating_duration_since(*t) <= window)
    else {
        return 0.0;
    };
    let span = end_t.saturating_duration_since(start_t);
    if span < std::time::Duration::from_millis(50) || end_n <= start_n {
        return 0.0;
    }
    (end_n - start_n) as f64 / span.as_secs_f64()
}

/// True when the SSE path is enabled for this process.
///
/// SSE is the primary path: it is on unless `BLACKWELL_ENGINE_SSE=0|false|off` disables it. A
/// missing endpoint costs a failed connect per backoff tick, logged at debug only — the poll
/// path keeps working, and a stopped engine is the normal reason for the reconnect.
pub fn enabled() -> bool {
    !matches!(
        std::env::var("BLACKWELL_ENGINE_SSE")
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str(),
        "0" | "false" | "off" | "no"
    )
}

fn sse_http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(reqwest::Client::new)
}

fn port_versions() -> &'static Mutex<HashMap<u16, u64>> {
    static VERSIONS: OnceLock<Mutex<HashMap<u16, u64>>> = OnceLock::new();
    VERSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Monotonic per-port mutation counter, bumped whenever SSE frames or connection state change.
pub fn port_version(port: u16) -> u64 {
    port_versions()
        .lock()
        .ok()
        .and_then(|m| m.get(&port).copied())
        .unwrap_or(0)
}

fn bump_port_version(port: u16) {
    if let Ok(mut m) = port_versions().lock() {
        let v = m.entry(port).or_insert(0);
        *v = v.wrapping_add(1);
    }
}

fn live_ports() -> &'static Mutex<HashSet<u16>> {
    static LIVE: OnceLock<Mutex<HashSet<u16>>> = OnceLock::new();
    LIVE.get_or_init(|| Mutex::new(HashSet::new()))
}

fn snapshots() -> &'static Mutex<HashMap<(u16, i32), SlotTelemetry>> {
    static SNAPSHOTS: OnceLock<Mutex<HashMap<(u16, i32), SlotTelemetry>>> = OnceLock::new();
    SNAPSHOTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn started() -> &'static Mutex<HashMap<u16, tokio::task::AbortHandle>> {
    static STARTED: OnceLock<Mutex<HashMap<u16, tokio::task::AbortHandle>>> = OnceLock::new();
    STARTED.get_or_init(|| Mutex::new(HashMap::new()))
}

fn request_epochs() -> &'static Mutex<HashMap<u16, u64>> {
    static EPOCHS: OnceLock<Mutex<HashMap<u16, u64>>> = OnceLock::new();
    EPOCHS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Monotonic per-port request counter, bumped on every `state: PP` transition.
///
/// A brain that renders only from the stream needs request boundaries that do not depend on
/// catching a transient `IDLE` between two back-to-back requests (bench reps, agent turns):
/// comparing this counter is a hard "a new request started" edge.
pub fn request_epoch(port: u16) -> u64 {
    request_epochs()
        .lock()
        .ok()
        .and_then(|m| m.get(&port).copied())
        .unwrap_or(0)
}

fn bump_request_epoch(port: u16) {
    if let Ok(mut m) = request_epochs().lock() {
        *m.entry(port).or_insert(0) += 1;
    }
}

/// Telemetry for the port's active engine slot.
///
/// A single-slot engine (`--parallel 1`) has exactly one record. Ports that have seen several
/// slots return the busy one; if two slots are busy at the same time (true parallel lanes) this
/// returns `None` on purpose — the poller still owns the aggregate for that case.
pub fn snapshot(port: u16) -> Option<SlotTelemetry> {
    let map = snapshots().lock().ok()?;
    let mut entries: Vec<&SlotTelemetry> = map
        .iter()
        .filter(|((p, _), _)| *p == port)
        .map(|(_, v)| v)
        .collect();
    if entries.is_empty() {
        return None;
    }
    entries.sort_by_key(|e| e.seq);
    let busy: Vec<&&SlotTelemetry> = entries.iter().filter(|e| e.phase != "IDLE").collect();
    match busy.len() {
        1 => Some((**busy[0]).clone()),
        0 => entries.last().map(|e| (*e).clone()),
        _ => None,
    }
}

/// Per-slot view used by the parser tests (production reads `snapshot`/`lanes`).
#[cfg(test)]
pub fn slot_snapshot(port: u16, slot: i32) -> Option<SlotTelemetry> {
    snapshots().lock().ok()?.get(&(port, slot)).cloned()
}

/// Per-lane telemetry for a port, sorted by engine slot id.
///
/// Callers that need per-slot data (ctx bars) read this instead of re-parsing the stream.
pub fn lanes(port: u16) -> Vec<SlotTelemetry> {
    let Ok(map) = snapshots().lock() else {
        return Vec::new();
    };
    let mut out: Vec<SlotTelemetry> = map
        .iter()
        .filter(|((p, _), _)| *p == port)
        .map(|(_, v)| v.clone())
        .collect();
    out.sort_by_key(|s| s.slot);
    out
}

/// Engine-wide view across every lane of a parallel engine.
///
/// Fusion tracks one brain per *engine*, so a `--parallel N` engine needs system numbers, not
/// one lane's. Aggregation rules:
/// - `phase`: PP if any lane is prefilling, else TG if any lane is generating, else IDLE;
/// - prefill: token counts summed, and the rate is the **sum of per-lane rates** (system
///   throughput), with the time window taken as the longest-running lane;
/// - generation: `gen_decoded` and `gen_tps` summed (system throughput);
/// - context: `n_ctx` / `n_ctx_used` summed;
/// - timings: TTFT is the earliest lane's, `request_closed` only when every lane is closed;
/// - spec totals summed; `last_request` is the most recently updated lane's.
pub fn aggregate(port: u16) -> Option<SlotTelemetry> {
    let map = snapshots().lock().ok()?;
    let lanes: Vec<&SlotTelemetry> = map
        .iter()
        .filter(|((p, _), _)| *p == port)
        .map(|(_, v)| v)
        .collect();
    if lanes.is_empty() {
        return None;
    }

    let mut out = SlotTelemetry {
        slot: -1,
        phase: "IDLE".to_string(),
        ..Default::default()
    };
    let mut pp_rate = 0.0;
    let mut ttft: Option<f64> = None;
    let mut latest: Option<&SlotTelemetry> = None;
    // Wave clock: the last busy lane's first token, only once every busy lane has decoded.
    let mut busy_lanes = 0usize;
    let mut all_busy_decoded = true;
    let mut wave_start: Option<Instant> = None;
    let mut earliest_start: Option<Instant> = None;
    let mut latest_prefill_end: Option<Instant> = None;

    for lane in &lanes {
        out.n_ctx += lane.n_ctx;
        out.n_ctx_used += lane.n_ctx_used;
        if lane.phase == "PP" {
            out.pp_processed += lane.pp_processed;
            out.pp_cache += lane.pp_cache;
            out.pp_total += lane.pp_total;
            out.pp_time_ms = out.pp_time_ms.max(lane.pp_time_ms);
            pp_rate += lane.prefill_tps();
        }
        out.gen_decoded += lane.gen_decoded;
        if lane.phase == "TG" {
            out.gen_tps += lane.live_gen_tps();
        }
        out.spec_accepted_total += lane.spec_accepted_total;
        out.spec_draft_total += lane.spec_draft_total;
        out.live_spec_accepted += lane.live_spec_accepted;
        out.live_spec_draft += lane.live_spec_draft;
        out.seq = out.seq.max(lane.seq);
        if let Some(t) = lane.ttft_ms() {
            ttft = Some(ttft.map_or(t, |cur: f64| cur.min(t)));
        }
        if lane.phase == "PP" || lane.phase == "TG" {
            busy_lanes += 1;
            if let Some(t) = lane.t_request_start {
                earliest_start = Some(earliest_start.map_or(t, |cur: Instant| cur.min(t)));
            }
            if let Some(t) = lane.t_prefill_end {
                latest_prefill_end = Some(latest_prefill_end.map_or(t, |cur: Instant| cur.max(t)));
            }
            match lane.t_first_token {
                Some(t) => wave_start = Some(wave_start.map_or(t, |cur: Instant| cur.max(t))),
                None => all_busy_decoded = false,
            }
        }
        if lane.phase == "PP" {
            out.phase = "PP".to_string();
        } else if lane.phase == "TG" && out.phase != "PP" {
            out.phase = "TG".to_string();
        }
        if latest.is_none_or(|l| lane.seq >= l.seq) {
            latest = Some(lane);
        }
    }

    out.request_closed = lanes.iter().all(|l| l.request_closed);
    out.last_request = latest.and_then(|l| l.last_request.clone());
    // `pp_rate` is what prefill_tps() would recompute from summed tokens/time, so stash it in a
    // way that survives the summed counters: the summed rate is not derivable, keep it explicit.
    out.aggregate_pp_tps = pp_rate;
    out.aggregate_ttft_ms = ttft;
    // Only a wave where every busy lane produced a token may start the TG average; a queued or
    // still-prefilling lane means the clock has not started yet.
    out.wave_ready = busy_lanes > 0 && all_busy_decoded;
    out.t_wave_start = if out.wave_ready { wave_start } else { None };
    if out.phase == "TG" {
        out.t_request_start = earliest_start;
        out.t_prefill_end = latest_prefill_end;
        out.t_first_token = out.t_wave_start;
    }
    Some(out)
}

/// Start the reader for a port. Idempotent; no-op unless `BLACKWELL_ENGINE_SSE=1`.
pub fn ensure(port: u16) {
    if !enabled() {
        return;
    }
    let mut map = match started().lock() {
        Ok(m) => m,
        Err(_) => return,
    };
    if map.contains_key(&port) {
        return;
    }
    let handle = tokio::spawn(async move { run(port).await });
    map.insert(port, handle.abort_handle());
}

/// A new engine launch on this port: abort the previous reader and attach a fresh one now.
///
/// `ensure` alone is not enough. When an engine stops, the reader's reconnect loop keeps
/// sleeping with a backoff that grows to 30 s; a relaunch on the same port inherits that
/// sleep, so the new brain renders `raw=-` for up to half a minute while the first bench
/// runs into the gap. The new process deserves a new reader.
pub fn restart(port: u16) {
    if let Ok(mut map) = started().lock() {
        if let Some(old) = map.remove(&port) {
            old.abort();
        }
    }
    forget_port(port);
    ensure(port);
}

/// Stop and abort the SSE reader for a stopped engine port and release its per-port state.
pub fn stop(port: u16) {
    if let Ok(mut map) = started().lock() {
        if let Some(old) = map.remove(&port) {
            old.abort();
        }
    }
    forget_port(port);
    if let Ok(mut m) = request_epochs().lock() {
        m.remove(&port);
    }
    if let Ok(mut m) = port_versions().lock() {
        m.remove(&port);
    }
}

/// Abort all running SSE readers and clear all per-port telemetry state (app shutdown).
pub fn stop_all() {
    if let Ok(mut map) = started().lock() {
        for (_, handle) in map.drain() {
            handle.abort();
        }
    }
    if let Ok(mut map) = snapshots().lock() {
        map.clear();
    }
    if let Ok(mut live) = live_ports().lock() {
        live.clear();
    }
    if let Ok(mut m) = request_epochs().lock() {
        m.clear();
    }
    if let Ok(mut m) = port_versions().lock() {
        m.clear();
    }
}

enum StreamOutcome {
    Closed,
    CadenceChanged,
    NotFound,
    Retryable(String),
}

async fn run(port: u16) {
    let mut connected_once = false;
    let mut preserve_state = false;
    let mut failures: u32 = 0;
    loop {
        if !enabled() {
            return;
        }
        let gen_ms = sse_gen_interval_ms();
        let url = format!("http://127.0.0.1:{port}/events/sse?gen_ms={gen_ms}");
        match stream_once(port, &url, &mut connected_once, preserve_state).await {
            StreamOutcome::CadenceChanged => {
                failures = 0;
                preserve_state = true;
                log::debug!("[engine-events] reconnecting port={port} with gen_ms={}", sse_gen_interval_ms());
            }
            StreamOutcome::Closed => {
                failures = 0;
                preserve_state = false;
                // clean close = engine gone; its numbers must not outlive it
                forget_port(port);
                log::debug!("[engine-events] stream closed port={port}");
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
            StreamOutcome::NotFound => {
                forget_port(port);
                log::debug!(
                    "[engine-events] port={port} returned 404 — /events/sse unsupported; stopping reader"
                );
                if let Ok(mut map) = started().lock() {
                    map.remove(&port);
                }
                return;
            }
            StreamOutcome::Retryable(e) => {
                failures = failures.saturating_add(1);
                preserve_state = false;
                forget_port(port);
                log::debug!("[engine-events] port={port} disconnected: {e}");
                let delay = if !connected_once && failures <= 20 {
                    std::time::Duration::from_millis(250)
                } else {
                    std::time::Duration::from_secs(u64::from(failures.clamp(1, 5)))
                };
                tokio::time::sleep(delay).await;
            }
        }
    }
}

/// Drop everything remembered about a port: slot telemetry and the live flag.
fn forget_port(port: u16) {
    if let Ok(mut map) = snapshots().lock() {
        map.retain(|(p, _), _| *p != port);
    }
    if let Ok(mut live) = live_ports().lock() {
        live.remove(&port);
    }
    bump_port_version(port);
}

const MAX_SSE_BUF_BYTES: usize = 256 * 1024;

async fn stream_once(
    port: u16,
    url: &str,
    connected_once: &mut bool,
    preserve_state: bool,
) -> StreamOutcome {
    let notify = cadence_notify();
    let cadence_fut = notify.notified();
    tokio::pin!(cadence_fut);

    let resp = match sse_http_client().get(url).send().await {
        Ok(r) => r,
        Err(e) => return StreamOutcome::Retryable(e.to_string()),
    };
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return StreamOutcome::NotFound;
    }
    if !resp.status().is_success() {
        return StreamOutcome::Retryable(format!("HTTP {}", resp.status()));
    }
    *connected_once = true;
    log::debug!("[engine-events] attached port={port} ({url})");
    if let Ok(mut live) = live_ports().lock() {
        live.insert(port);
    }
    // A fresh connection means a fresh engine (or a restarted one): drop stale slot state so
    // accumulated session counters do not carry across processes. Cadence-only reconnects keep
    // the same engine's live counters intact.
    if !preserve_state {
        if let Ok(mut map) = snapshots().lock() {
            map.retain(|(p, _), _| *p != port);
        }
    }
    bump_port_version(port);

    let mut buf = String::new();
    let mut stream = resp.bytes_stream();
    loop {
        tokio::select! {
            _ = &mut cadence_fut => {
                return StreamOutcome::CadenceChanged;
            }
            next = stream.next() => match next {
                Some(Ok(chunk)) => {
                    buf.push_str(&String::from_utf8_lossy(&chunk));
                    for evt in take_frames(&mut buf) {
                        apply(port, &evt);
                    }
                    if buf.len() > MAX_SSE_BUF_BYTES {
                        log::warn!(
                            "[engine-events] port={port} SSE buffer exceeded {} bytes without delimiter; resetting buffer",
                            MAX_SSE_BUF_BYTES
                        );
                        buf.clear();
                        buf.shrink_to(4096);
                    }
                }
                Some(Err(e)) => {
                    if let Ok(mut live) = live_ports().lock() {
                        live.remove(&port);
                    }
                    return StreamOutcome::Retryable(e.to_string());
                }
                None => break,
            }
        }
    }
    if let Ok(mut live) = live_ports().lock() {
        live.remove(&port);
    }
    StreamOutcome::Closed
}

/// Split complete SSE records out of `buf`, leaving the trailing partial record in place.
///
/// Records are separated by a blank line. `:` comment lines (keep-alives) and `event:` lines are
/// ignored; only `data:` payloads are parsed. Malformed payloads are skipped rather than killing
/// the stream.
pub fn take_frames(buf: &mut String) -> Vec<EngineEvent> {
    let mut out = Vec::new();
    while let Some(idx) = buf.find("\n\n") {
        let record: String = buf.drain(..idx + 2).collect();
        let mut data = String::new();
        for line in record.lines() {
            if let Some(rest) = line.strip_prefix("data:") {
                if !data.is_empty() {
                    data.push('\n');
                }
                data.push_str(rest.trim_start());
            }
        }
        if data.is_empty() {
            continue;
        }
        match serde_json::from_str::<EngineEvent>(&data) {
            Ok(evt) => out.push(evt),
            Err(e) => log::debug!("[engine-events] bad frame: {e}: {data}"),
        }
    }
    out
}

fn apply(port: u16, evt: &EngineEvent) {    let slot = match evt {
        EngineEvent::State { slot, .. }
        | EngineEvent::PromptProgress { slot, .. }
        | EngineEvent::GenProgress { slot, .. }
        | EngineEvent::RequestEnd { slot, .. } => *slot,
    };
    let Ok(mut map) = snapshots().lock() else {
        return;
    };
    let entry = map.entry((port, slot)).or_default();
    entry.slot = slot;
    let now = std::time::Instant::now();
    let mut opened_wave = false;
    match evt {
        EngineEvent::State {
            phase,
            n_ctx,
            n_ctx_used,
            seq,
            ..
        } => {
            let was_pp = entry.phase == "PP";
            entry.phase = phase.clone();
            entry.n_ctx = *n_ctx;
            entry.n_ctx_used = *n_ctx_used;
            entry.seq = *seq;
            if phase == "PP" && !was_pp {
                // new request: timestamps and counters belong to this one
                entry.t_request_start = Some(now);
                entry.t_prefill_end = None;
                entry.t_first_token = None;
                entry.request_closed = false;
                entry.pp_processed = 0;
                entry.pp_cache = 0;
                entry.pp_total = 0;
                entry.pp_time_ms = 0.0;
                entry.pp_anchor = None;
                entry.gen_decoded = 0;
                entry.gen_tps = 0.0;
                entry.live_spec_accepted = 0;
                entry.live_spec_draft = 0;
                // a two-request-old decode sample must not leak into this request's window
                entry.gen_samples.clear();
                opened_wave = true;
            } else if phase == "TG" && entry.t_prefill_end.is_none() {
                entry.t_prefill_end = Some(now);
            }
            if phase == "IDLE" {
                entry.pp_processed = 0;
                entry.pp_cache = 0;
                entry.pp_total = 0;
                entry.pp_time_ms = 0.0;
                entry.pp_anchor = None;
                entry.gen_decoded = 0;
                entry.gen_tps = 0.0;
                entry.live_spec_accepted = 0;
                entry.live_spec_draft = 0;
                entry.gen_samples.clear();
            }
        }
        EngineEvent::PromptProgress {
            total,
            cache,
            processed,
            time_ms,
            seq,
            ..
        } => {
            entry.pp_total = *total;
            entry.pp_cache = *cache;
            entry.pp_processed = *processed;
            entry.pp_time_ms = *time_ms;
            let evaluated = (*processed - *cache).max(0);
            if evaluated > 0 && *processed < *total && *time_ms > 0.0 && entry.pp_anchor.is_none() {
                entry.pp_anchor = Some((evaluated, *time_ms));
            }
            entry.seq = *seq;
        }
        EngineEvent::GenProgress {
            decoded,
            tps,
            spec_accepted,
            spec_draft,
            seq,
            ..
        } => {
            if *decoded > 0 && entry.t_first_token.is_none() {
                entry.t_first_token = Some(now);
            }
            entry.gen_decoded = *decoded;
            entry.gen_tps = *tps;
            if *spec_draft > 0 {
                entry.live_spec_accepted = *spec_accepted;
                entry.live_spec_draft = *spec_draft;
            }
            entry.seq = *seq;
            entry.gen_samples.push((now, *decoded));
            const KEEP: std::time::Duration = std::time::Duration::from_secs(4);
            const MAX_GEN_SAMPLES: usize = 512;
            let expired = entry
                .gen_samples
                .iter()
                .take_while(|(t, _)| now.saturating_duration_since(*t) > KEEP)
                .count();
            let cap_excess = entry.gen_samples.len().saturating_sub(MAX_GEN_SAMPLES);
            let drop_n = expired.max(cap_excess);
            if drop_n > 0 {
                entry.gen_samples.drain(..drop_n);
            }
        }
        EngineEvent::RequestEnd {
            prompt_ms,
            predicted_ms,
            tokens_evaluated,
            tokens_predicted,
            cache_hit_tokens,
            spec_accepted,
            spec_draft,
            lib_prompt_ms,
            seq,
            ..
        } => {
            entry.last_request = Some(RequestSummary {
                prompt_ms: *prompt_ms,
                lib_prompt_ms: *lib_prompt_ms,
                tokens_evaluated: *tokens_evaluated,
                predicted_ms: *predicted_ms,
                tokens_predicted: *tokens_predicted,
                cache_hit_tokens: *cache_hit_tokens,
                spec_accepted: *spec_accepted,
                spec_draft: *spec_draft,
            });
            entry.seq = *seq;
            entry.last_request_seq = *seq;
            // Session totals: `request_end` carries per-request counters, the update wants
            // cumulative ones, so accumulate here (reset when the stream reconnects).
            entry.spec_accepted_total += *spec_accepted;
            entry.spec_draft_total += *spec_draft;
            entry.live_spec_accepted = 0;
            entry.live_spec_draft = 0;
            entry.request_closed = true;
        }
    }

    // One request boundary per *wave*, not per lane: a parallel engine emits a PP state per lane,
    // and only the first busy lane of the wave may advance the epoch.
    if opened_wave {
        let busy_now = map
            .iter()
            .filter(|((p, _), e)| *p == port && (e.phase == "PP" || e.phase == "TG"))
            .count();
        if busy_now == 1 {
            bump_request_epoch(port);
        }
    }
    drop(map);
    bump_port_version(port);
}

/// Feed raw SSE text into the per-port snapshot. Test-only; the real path is `stream_once`.
#[cfg(test)]
pub(crate) fn ingest_for_test(port: u16, text: &str) {
    let mut buf = text.to_string();
    for evt in take_frames(&mut buf) {
        apply(port, &evt);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal HTTP endpoint that answers one request with `status` and closes.
    async fn fake_http(status: &'static str) -> u16 {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let body = if status.starts_with("200") { ":ok\n\n" } else { "" };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(head.as_bytes()).await;
                let _ = sock.flush().await;
            }
        });
        port
    }

    #[tokio::test]
    async fn stream_once_stops_on_404_and_retries_when_unready() {
        let port_404 = fake_http("404 Not Found").await;
        let mut connected = false;
        let out = stream_once(
            port_404,
            &format!("http://127.0.0.1:{port_404}/events/sse"),
            &mut connected,
            false,
        )
        .await;
        assert!(matches!(out, StreamOutcome::NotFound));
        assert!(!connected);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_port = listener.local_addr().unwrap().port();
        drop(listener);
        let out = stream_once(
            closed_port,
            &format!("http://127.0.0.1:{closed_port}/events/sse"),
            &mut connected,
            false,
        )
        .await;
        assert!(matches!(out, StreamOutcome::Retryable(_)));
        assert!(!connected);
    }

    #[test]
    fn parses_records_and_keeps_partial() {
        let mut buf = String::from(
            "event: state\ndata: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":1,\"peak\":1,\"n_ctx\":8192,\"n_ctx_used\":0,\"seq\":1}\n\n\
             :\n\n\
             event: prompt_progress\ndata: {\"type\":\"prompt_progress\",\"slot\":0,\"total\":8",
        );
        let frames = take_frames(&mut buf);
        assert_eq!(frames.len(), 1, "keep-alive must be skipped, partial kept");
        assert!(matches!(frames[0], EngineEvent::State { .. }));
        assert!(buf.starts_with("event: prompt_progress"));

        buf.push_str("192,\"cache\":0,\"processed\":128,\"time_ms\":40.5,\"seq\":2}\n\n");
        let frames = take_frames(&mut buf);
        assert_eq!(frames.len(), 1);
        match &frames[0] {
            EngineEvent::PromptProgress {
                processed,
                total,
                time_ms,
                ..
            } => {
                assert_eq!((*processed, *total), (128, 8192));
                assert!((time_ms - 40.5).abs() < 1e-9);
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(buf.is_empty());
    }

    #[test]
    fn malformed_frame_is_skipped() {
        let mut buf = String::from("data: {not json}\n\ndata: {\"type\":\"gen_progress\",\"slot\":0,\"decoded\":3,\"gen_ms\":30.0,\"tps\":100.0,\"seq\":7}\n\n");
        let frames = take_frames(&mut buf);
        assert_eq!(frames.len(), 1);
        assert!(matches!(frames[0], EngineEvent::GenProgress { decoded: 3, .. }));
    }

    #[test]
    fn applies_snapshot_and_resets_on_idle() {
        let mut buf = String::from(concat!(
            "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":1,\"peak\":1,\"n_ctx\":4096,\"n_ctx_used\":0,\"seq\":1}\n\n",
            "data: {\"type\":\"prompt_progress\",\"slot\":0,\"total\":2048,\"cache\":0,\"processed\":1024,\"time_ms\":100.0,\"seq\":2}\n\n",
            "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"IDLE\",\"busy\":0,\"peak\":1,\"n_ctx\":4096,\"n_ctx_used\":0,\"seq\":3}\n\n"
        ));
        for evt in take_frames(&mut buf) {
            apply(9001, &evt);
        }
        let snap = snapshot(9001).expect("snapshot");
        assert_eq!(snap.phase, "IDLE");
        assert_eq!(snap.pp_processed, 0, "idle clears the live prefill window");
        assert_eq!(snap.n_ctx, 4096);
    }

    #[test]
    fn prefill_tps_uses_processed_over_time() {
        let t = SlotTelemetry {
            pp_processed: 512,
            pp_total: 512,
            pp_time_ms: 128.0,
            ..Default::default()
        };
        assert!((t.prefill_tps() - 4000.0).abs() < 1e-6);
    }

    #[test]
    fn window_rate_smooths_a_burst() {
        let d = std::time::Duration::from_secs;
        let t0 = std::time::Instant::now();
        // one ubatch landing between two samples: a two-sample delta would read 20k/s
        let samples = vec![(t0, 0u64), (t0 + d(1), 1000)];
        assert!((window_rate(&samples, d(2)) - 1000.0).abs() < 1.0);

        // only the samples inside the window count
        let samples = vec![(t0, 0u64), (t0 + d(1), 500), (t0 + d(2), 1000)];
        assert!((window_rate(&samples, d(1)) - 500.0).abs() < 1.0);

        // too short a span is noise, not a measurement
        let samples = vec![(t0, 0u64), (t0 + std::time::Duration::from_millis(10), 500)];
        assert_eq!(window_rate(&samples, d(1)), 0.0);

        assert_eq!(window_rate(&[], d(1)), 0.0);
        assert_eq!(window_rate(&[(t0, 5u64)], d(1)), 0.0);
    }

    #[test]
    fn decode_window_resets_between_requests() {
        let mut buf = String::from(concat!(
            "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"TG\",\"busy\":1,\"peak\":1,\"n_ctx\":4096,\"n_ctx_used\":0,\"seq\":1}\n\n",
            "data: {\"type\":\"gen_progress\",\"slot\":0,\"decoded\":10,\"gen_ms\":100.0,\"tps\":100.0,\"seq\":2}\n\n"
        ));
        for evt in take_frames(&mut buf) {
            apply(9300, &evt);
        }
        assert_eq!(slot_snapshot(9300, 0).unwrap().gen_samples.len(), 1);

        let mut buf = String::from("data: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":1,\"peak\":1,\"n_ctx\":4096,\"n_ctx_used\":0,\"seq\":3}\n\n");
        for evt in take_frames(&mut buf) {
            apply(9300, &evt);
        }
        assert!(slot_snapshot(9300, 0).unwrap().gen_samples.is_empty());
    }

    #[test]
    fn aggregate_sums_lanes_for_a_parallel_engine() {
        let mut buf = String::from(concat!(
            "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"TG\",\"busy\":2,\"peak\":2,\"n_ctx\":4096,\"n_ctx_used\":100,\"seq\":1}\n\n",
            "data: {\"type\":\"gen_progress\",\"slot\":0,\"decoded\":10,\"gen_ms\":100.0,\"tps\":100.0,\"seq\":2}\n\n",
            "data: {\"type\":\"state\",\"slot\":1,\"phase\":\"TG\",\"busy\":2,\"peak\":2,\"n_ctx\":4096,\"n_ctx_used\":50,\"seq\":3}\n\n",
            "data: {\"type\":\"gen_progress\",\"slot\":1,\"decoded\":20,\"gen_ms\":100.0,\"tps\":200.0,\"seq\":4}\n\n"
        ));
        for evt in take_frames(&mut buf) {
            apply(9200, &evt);
        }
        let agg = aggregate(9200).expect("aggregate");
        assert_eq!(agg.phase, "TG");
        assert_eq!(agg.gen_tps, 300.0, "system throughput is the sum of lanes");
        assert_eq!(agg.gen_decoded, 30);
        assert_eq!(agg.n_ctx_used, 150);
        assert!(snapshot(9200).is_none(), "two busy lanes have no single answer");
    }

    #[test]
    fn prefill_tps_cancels_async_pipeline_offset_mid_prefill_and_uses_exact_total_at_end() {
        let port = 9002;
        // Real shape from b=8192/ub=8192: first async frame returns early (~2x inflated),
        // subsequent frames advance at true GPU cadence, final frame is synced.
        let mut buf = String::from(concat!(
            "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":1,\"peak\":1,\"n_ctx\":32768,\"n_ctx_used\":0,\"seq\":1}\n\n",
            "data: {\"type\":\"prompt_progress\",\"slot\":0,\"total\":26418,\"cache\":0,\"processed\":8192,\"time_ms\":514.6,\"seq\":2}\n\n"
        ));
        for evt in take_frames(&mut buf) {
            apply(port, &evt);
        }
        assert_eq!(
            slot_snapshot(port, 0).unwrap().prefill_tps(),
            0.0,
            "first async mid-prefill frame must not emit a 2x pipeline-priming spike"
        );

        let mut buf2 = String::from(
            "data: {\"type\":\"prompt_progress\",\"slot\":0,\"total\":26418,\"cache\":0,\"processed\":16384,\"time_ms\":1484.6,\"seq\":3}\n\n",
        );
        for evt in take_frames(&mut buf2) {
            apply(port, &evt);
        }
        // Delta: 8192 / (1484.6 - 514.6) * 1000 = 8445.36 t/s (instead of raw 11036 t/s).
        let mid = slot_snapshot(port, 0).unwrap().prefill_tps();
        assert!((mid - 8445.36).abs() < 1.0, "got {mid}");

        let mut buf3 = String::from(
            "data: {\"type\":\"prompt_progress\",\"slot\":0,\"total\":26418,\"cache\":0,\"processed\":26418,\"time_ms\":3543.3,\"seq\":4}\n\n",
        );
        for evt in take_frames(&mut buf3) {
            apply(port, &evt);
        }
        // Final synced frame uses exact total/time_ms.
        let synced = slot_snapshot(port, 0).unwrap().prefill_tps();
        assert!((synced - (26418.0 / 3543.3 * 1000.0)).abs() < 1.0, "got {synced}");
    }

    #[test]
    fn aggregate_prefers_prefill_phase_and_sums_rate() {
        let mut buf = String::from(concat!(
            "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":2,\"peak\":2,\"n_ctx\":4096,\"n_ctx_used\":0,\"seq\":1}\n\n",
            "data: {\"type\":\"prompt_progress\",\"slot\":0,\"total\":2048,\"cache\":0,\"processed\":512,\"time_ms\":100.0,\"seq\":2}\n\n",
            "data: {\"type\":\"prompt_progress\",\"slot\":0,\"total\":2048,\"cache\":0,\"processed\":1024,\"time_ms\":200.0,\"seq\":3}\n\n",
            "data: {\"type\":\"state\",\"slot\":1,\"phase\":\"PP\",\"busy\":2,\"peak\":2,\"n_ctx\":4096,\"n_ctx_used\":0,\"seq\":4}\n\n",
            "data: {\"type\":\"prompt_progress\",\"slot\":1,\"total\":2048,\"cache\":0,\"processed\":512,\"time_ms\":100.0,\"seq\":5}\n\n",
            "data: {\"type\":\"prompt_progress\",\"slot\":1,\"total\":2048,\"cache\":0,\"processed\":1024,\"time_ms\":200.0,\"seq\":6}\n\n"
        ));
        for evt in take_frames(&mut buf) {
            apply(9201, &evt);
        }
        let agg = aggregate(9201).expect("aggregate");
        assert_eq!(agg.phase, "PP");
        assert_eq!(agg.pp_processed, 2048);
        assert!((agg.prefill_tps() - 10_240.0).abs() < 1.0, "got {}", agg.prefill_tps());
    }

    #[test]
    fn request_epoch_bumps_only_on_a_new_pp() {
        let port = 9500;
        let before = request_epoch(port);
        let mut buf = String::from(concat!(
            "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":1,\"peak\":1,\"n_ctx\":4096,\"n_ctx_used\":0,\"seq\":1}\n\n",
            "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"TG\",\"busy\":1,\"peak\":1,\"n_ctx\":4096,\"n_ctx_used\":100,\"seq\":2}\n\n"
        ));
        for evt in take_frames(&mut buf) {
            apply(port, &evt);
        }
        assert_eq!(request_epoch(port), before + 1, "one PP transition, one request");

        let mut buf = String::from(concat!(
            "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"IDLE\",\"busy\":0,\"peak\":1,\"n_ctx\":4096,\"n_ctx_used\":0,\"seq\":3}\n\n",
            "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":1,\"peak\":1,\"n_ctx\":4096,\"n_ctx_used\":0,\"seq\":4}\n\n"
        ));
        for evt in take_frames(&mut buf) {
            apply(port, &evt);
        }
        assert_eq!(request_epoch(port), before + 2, "the next request is a new epoch");
    }

    #[test]
    fn request_epoch_is_one_per_wave_not_per_lane() {
        let port = 9501;
        let before = request_epoch(port);
        let mut buf = String::from(concat!(
            "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":1,\"peak\":2,\"n_ctx\":4096,\"n_ctx_used\":0,\"seq\":1}\n\n",
            "data: {\"type\":\"state\",\"slot\":1,\"phase\":\"PP\",\"busy\":2,\"peak\":2,\"n_ctx\":4096,\"n_ctx_used\":0,\"seq\":2}\n\n",
            "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"TG\",\"busy\":2,\"peak\":2,\"n_ctx\":4096,\"n_ctx_used\":50,\"seq\":3}\n\n",
            "data: {\"type\":\"state\",\"slot\":1,\"phase\":\"TG\",\"busy\":2,\"peak\":2,\"n_ctx\":4096,\"n_ctx_used\":60,\"seq\":4}\n\n"
        ));
        for evt in take_frames(&mut buf) {
            apply(port, &evt);
        }
        assert_eq!(
            request_epoch(port),
            before + 1,
            "a 2-lane wave is one request, not two"
        );
    }

    #[test]
    fn aggregate_wave_start_waits_for_every_busy_lane() {
        let mut buf = String::from(concat!(
            "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"TG\",\"busy\":2,\"peak\":2,\"n_ctx\":4096,\"n_ctx_used\":10,\"seq\":1}\n\n",
            "data: {\"type\":\"gen_progress\",\"slot\":0,\"decoded\":5,\"gen_ms\":100.0,\"tps\":50.0,\"seq\":2}\n\n",
            "data: {\"type\":\"state\",\"slot\":1,\"phase\":\"TG\",\"busy\":2,\"peak\":2,\"n_ctx\":4096,\"n_ctx_used\":0,\"seq\":3}\n\n"
        ));
        for evt in take_frames(&mut buf) {
            apply(9400, &evt);
        }
        let agg = aggregate(9400).expect("aggregate");
        assert!(!agg.wave_ready, "lane 1 has not produced a token");
        assert_eq!(agg.t_wave_start, None);

        let mut buf = String::from("data: {\"type\":\"gen_progress\",\"slot\":1,\"decoded\":3,\"gen_ms\":50.0,\"tps\":60.0,\"seq\":4}\n\n");
        for evt in take_frames(&mut buf) {
            apply(9400, &evt);
        }
        let agg = aggregate(9400).expect("aggregate");
        assert!(agg.wave_ready, "every busy lane has decoded");
        let lane1_first = slot_snapshot(9400, 1)
            .unwrap()
            .t_first_token
            .expect("lane 1 token");
        assert_eq!(
            agg.t_wave_start,
            Some(lane1_first),
            "the wave clock starts at the LAST lane's first token"
        );
    }

    #[test]
    fn slots_do_not_overwrite_each_other() {
        let mut buf = String::from(concat!(
            "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":1,\"peak\":1,\"n_ctx\":4096,\"n_ctx_used\":0,\"seq\":1}\n\n",
            "data: {\"type\":\"state\",\"slot\":1,\"phase\":\"IDLE\",\"busy\":1,\"peak\":2,\"n_ctx\":4096,\"n_ctx_used\":77,\"seq\":2}\n\n"
        ));
        for evt in take_frames(&mut buf) {
            apply(9100, &evt);
        }
        assert_eq!(slot_snapshot(9100, 0).unwrap().phase, "PP");
        assert_eq!(slot_snapshot(9100, 1).unwrap().n_ctx_used, 77);
        // one busy slot: the aggregate follows it rather than the most recent frame
        assert_eq!(snapshot(9100).unwrap().phase, "PP");
    }

    #[test]
    fn spec_totals_accumulate_and_close_the_request() {
        let mut buf = String::from(concat!(
            "data: {\"type\":\"request_end\",\"slot\":0,\"task\":1,\"prompt_ms\":100.0,\"predicted_ms\":50.0,",
            "\"tokens_evaluated\":512,\"tokens_predicted\":32,\"cache_hit_tokens\":0,",
            "\"spec_accepted\":10,\"spec_draft\":20,\"lib_prompt_ms\":90.0,\"lib_tokens_evaluated\":512,\"seq\":1}\n\n",
            "data: {\"type\":\"request_end\",\"slot\":0,\"task\":2,\"prompt_ms\":110.0,\"predicted_ms\":60.0,",
            "\"tokens_evaluated\":512,\"tokens_predicted\":32,\"cache_hit_tokens\":0,",
            "\"spec_accepted\":5,\"spec_draft\":10,\"lib_prompt_ms\":95.0,\"lib_tokens_evaluated\":512,\"seq\":2}\n\n"
        ));
        for evt in take_frames(&mut buf) {
            apply(9101, &evt);
        }
        let t = slot_snapshot(9101, 0).unwrap();
        assert_eq!((t.spec_accepted_total, t.spec_draft_total), (15, 30));
        assert!(t.request_closed);

        // next request reopens it
        let mut buf = String::from("data: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":1,\"peak\":1,\"n_ctx\":4096,\"n_ctx_used\":0,\"seq\":3}\n\n");
        for evt in take_frames(&mut buf) {
            apply(9101, &evt);
        }
        assert!(!slot_snapshot(9101, 0).unwrap().request_closed);
    }

    #[test]
    fn aggregate_uses_windowed_live_rate_over_cumulative_slot_tps() {
        let port = 9600;
        let mut buf = String::from(concat!(
            "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"TG\",\"busy\":2,\"peak\":2,\"n_ctx\":4096,\"n_ctx_used\":100,\"seq\":1}\n\n",
            "data: {\"type\":\"gen_progress\",\"slot\":0,\"decoded\":10,\"gen_ms\":5000.0,\"tps\":2.0,\"seq\":2}\n\n",
            "data: {\"type\":\"state\",\"slot\":1,\"phase\":\"TG\",\"busy\":2,\"peak\":2,\"n_ctx\":4096,\"n_ctx_used\":100,\"seq\":3}\n\n",
            "data: {\"type\":\"gen_progress\",\"slot\":1,\"decoded\":10,\"gen_ms\":5000.0,\"tps\":2.0,\"seq\":4}\n\n"
        ));
        for evt in take_frames(&mut buf) {
            apply(port, &evt);
        }
        std::thread::sleep(std::time::Duration::from_millis(80));
        let mut buf2 = String::from(concat!(
            "data: {\"type\":\"gen_progress\",\"slot\":0,\"decoded\":14,\"gen_ms\":5080.0,\"tps\":2.7,\"seq\":5}\n\n",
            "data: {\"type\":\"gen_progress\",\"slot\":1,\"decoded\":14,\"gen_ms\":5080.0,\"tps\":2.7,\"seq\":6}\n\n"
        ));
        for evt in take_frames(&mut buf2) {
            apply(port, &evt);
        }
        let agg = aggregate(port).expect("aggregate");
        assert!(
            agg.gen_tps > 40.0,
            "expected windowed live rate >> cumulative 5.4, got {}",
            agg.gen_tps
        );
    }

    #[test]
    fn aggregate_populates_wave_prefill_and_first_token_only_after_pp() {
        let port = 9601;
        let mut buf = String::from(concat!(
            "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":2,\"peak\":2,\"n_ctx\":4096,\"n_ctx_used\":0,\"seq\":1}\n\n",
            "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"TG\",\"busy\":2,\"peak\":2,\"n_ctx\":4096,\"n_ctx_used\":50,\"seq\":2}\n\n",
            "data: {\"type\":\"gen_progress\",\"slot\":0,\"decoded\":1,\"gen_ms\":10.0,\"tps\":20.0,\"seq\":3}\n\n",
            "data: {\"type\":\"state\",\"slot\":1,\"phase\":\"PP\",\"busy\":2,\"peak\":2,\"n_ctx\":4096,\"n_ctx_used\":0,\"seq\":4}\n\n"
        ));
        for evt in take_frames(&mut buf) {
            apply(port, &evt);
        }
        let agg_pp = aggregate(port).expect("aggregate during PP");
        assert_eq!(agg_pp.phase, "PP");
        assert_eq!(agg_pp.t_prefill_end, None);
        assert_eq!(agg_pp.t_first_token, None);

        let mut buf2 = String::from(concat!(
            "data: {\"type\":\"state\",\"slot\":1,\"phase\":\"TG\",\"busy\":2,\"peak\":2,\"n_ctx\":4096,\"n_ctx_used\":50,\"seq\":5}\n\n",
            "data: {\"type\":\"gen_progress\",\"slot\":1,\"decoded\":1,\"gen_ms\":10.0,\"tps\":20.0,\"seq\":6}\n\n"
        ));
        for evt in take_frames(&mut buf2) {
            apply(port, &evt);
        }
        let agg_tg = aggregate(port).expect("aggregate in TG");
        assert_eq!(agg_tg.phase, "TG");
        assert!(agg_tg.t_request_start.is_some());
        assert!(agg_tg.t_prefill_end.is_some());
        assert!(agg_tg.t_first_token.is_some());
    }

    #[test]
    fn aggregate_pp_counters_ignore_already_decoding_lanes() {
        let port = 9602;
        let mut buf = String::from(concat!(
            "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":1,\"peak\":1,\"n_ctx\":4096,\"n_ctx_used\":0,\"seq\":1}\n\n",
            "data: {\"type\":\"prompt_progress\",\"slot\":0,\"total\":50000,\"cache\":0,\"processed\":50000,\"time_ms\":20000.0,\"seq\":2}\n\n",
            "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"TG\",\"busy\":1,\"peak\":1,\"n_ctx\":4096,\"n_ctx_used\":50000,\"seq\":3}\n\n",
            "data: {\"type\":\"gen_progress\",\"slot\":0,\"decoded\":10,\"gen_ms\":100.0,\"tps\":100.0,\"seq\":4}\n\n",
            "data: {\"type\":\"state\",\"slot\":1,\"phase\":\"PP\",\"busy\":2,\"peak\":2,\"n_ctx\":4096,\"n_ctx_used\":0,\"seq\":5}\n\n",
            "data: {\"type\":\"prompt_progress\",\"slot\":1,\"total\":4096,\"cache\":0,\"processed\":512,\"time_ms\":250.0,\"seq\":6}\n\n",
            "data: {\"type\":\"prompt_progress\",\"slot\":1,\"total\":4096,\"cache\":0,\"processed\":1024,\"time_ms\":500.0,\"seq\":7}\n\n"
        ));
        for evt in take_frames(&mut buf) {
            apply(port, &evt);
        }
        let agg = aggregate(port).expect("aggregate during overlap");
        assert_eq!(agg.phase, "PP");
        assert_eq!(agg.pp_processed, 1024);
        assert_eq!(agg.pp_total, 4096);
        assert_eq!(agg.pp_time_ms, 500.0);
        assert!(
            (agg.prefill_tps() - 2048.0).abs() < 1.0,
            "got {}",
            agg.prefill_tps()
        );
    }
}
