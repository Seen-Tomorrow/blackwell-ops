//! TG (generation) burst benchmark — lockstep multi-slot decode after barrier prefill.
//!
//! Strategy:
//! - Single-slot (`parallel == 1`): optional warmup + 1 measured run (`cache_prompt: false`).
//! - Multi-slot (`parallel > 1`): Two-Phase lockstep run so early slots never begin generating
//!   while later slots are still prefilling:
//!   1. **Phase 1 (Fill):** N concurrent rotated prompts (`id_slot: i`, `n_predict: 0`,
//!      `cache_prompt: false`, `no_checkpoint: true`) fill every slot at pure prefill speed.
//!   2. **Barrier:** wait for all N prefills to finish (KV + speculative draft state warm in VRAM).
//!   3. **Phase 2 (Decode):** N concurrent `+1 token` continuations (`id_slot: i`, `n_predict: K`,
//!      `cache_prompt: true`, `no_checkpoint: true`) evaluate 1 token/slot in a single batch and
//!      enter `GENERATING` on the same tick.
//! - Headline TG TPS = steady-state parallel wave (`wave_tokens / wave_ms`). If a wave ever fails
//!   to open (e.g. an external server ignoring `cache_prompt`), non-overlapping feeds are never
//!   summed via `sum_engine`; fallback uses true decode-span wall throughput.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::bench_cancel::{self, post_json, BenchPortGuard};
use crate::bench_prompts::{self, TG_PREFILL_TARGET_TOKENS};
use serde::Serialize;

use tokio::task::JoinSet;

/// Short decode length for multi-slot warmup so `×N` CUDA graphs warm quickly before the measured wave.
const TG_PARALLEL_WARMUP_TOKENS: usize = 64;

fn bench_session_log(line: &str) {
    // Console stays quiet: the full run trace still lands in the session log file,
    // and the archive save is the one line worth printing (bench_archive::info).
    log::debug!("{line}");
    crate::session_log::append_session_line(line);
}

#[derive(Debug, Clone)]
struct RunStats {
    prompt_tps: f64,
    gen_tps: f64,
    prompt_tokens: usize,
    gen_tokens: usize,
    prompt_ms: f64,
    predicted_ms: f64,
    cache_tokens: usize,
}

#[derive(Debug, Serialize)]
pub struct BenchResult {
    pub prompt_tokens: usize,
    pub gen_tokens: usize,
    /// Prefill throughput (tokens/sec) — single-slot engine rate when parallel=1; Phase 1 aggregate when parallel>1
    pub prompt_tps: f64,
    /// Generation throughput (tokens/sec) — engine `predicted_ms` when parallel=1; system aggregate when parallel>1
    pub gen_tps: f64,
    /// Per-request inter-token latency (ms) — `1000 / per_request_gen_tps` when parallel>1, else `1000 / gen_tps`
    pub itl_ms: f64,
    pub success: bool,
    pub error: Option<String>,
    /// Concurrent `/completion` feeds on the measured run (1 = legacy single-request bench).
    pub parallel_requests: usize,
    /// Total generated tokens / steady-wave seconds when `parallel_requests > 1`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aggregate_gen_tps: Option<f64>,
    /// Mean per-request decode rate (`aggregate_gen_tps / parallel_requests`) when `parallel_requests > 1`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub per_request_gen_tps: Option<f64>,
}

fn bench_stopped_result(parallel_requests: usize) -> BenchResult {
    BenchResult {
        prompt_tokens: 0,
        gen_tokens: 0,
        prompt_tps: 0.0,
        gen_tps: 0.0,
        itl_ms: 0.0,
        success: false,
        error: Some("Stopped".to_string()),
        parallel_requests,
        aggregate_gen_tps: None,
        per_request_gen_tps: None,
    }
}

fn stats_from_completion(parsed: &serde_json::Value) -> RunStats {
    let p_tokens = parsed["tokens_evaluated"].as_u64().unwrap_or(0) as usize;
    let g_tokens = parsed["tokens_predicted"].as_u64().unwrap_or(0) as usize;
    let p_ms = parsed["timings"]["prompt_ms"].as_f64().unwrap_or(0.0);
    let g_ms = parsed["timings"]["predicted_ms"].as_f64().unwrap_or(0.0);
    let cache_tokens = parsed["timings"]["cache_n"].as_u64().unwrap_or(0) as usize;
    let prompt_tps = if p_ms > 0.0 {
        (p_tokens as f64 / p_ms) * 1000.0
    } else {
        0.0
    };
    let gen_tps = if g_ms > 0.0 {
        (g_tokens as f64 / g_ms) * 1000.0
    } else {
        0.0
    };
    RunStats {
        prompt_tps,
        gen_tps,
        prompt_tokens: p_tokens,
        gen_tokens: g_tokens,
        prompt_ms: p_ms,
        predicted_ms: g_ms,
        cache_tokens,
    }
}

#[derive(Clone)]
enum BenchPromptPayload {
    Text(String),
    Tokens(Vec<i64>),
}

impl BenchPromptPayload {
    fn to_json(&self) -> serde_json::Value {
        match self {
            Self::Text(s) => serde_json::json!(s),
            Self::Tokens(t) => serde_json::json!(t),
        }
    }
}

#[derive(Clone)]
struct LockstepFeedPrompts {
    phase1: BenchPromptPayload,
    phase2: BenchPromptPayload,
}

/// Build `(phase1, phase2)` pairs where `phase2` is guaranteed to be a strict token-prefix
/// extension of `phase1` by at least 1 token so Phase 2 hits 100% KV/recurrent cache without
/// needing a context rollback or checkpoint.
async fn build_lockstep_feed_pairs(
    client: &reqwest::Client,
    port: u16,
    prompts: &[String],
) -> Vec<LockstepFeedPrompts> {
    if prompts.is_empty() {
        return Vec::new();
    }
    let p0 = &prompts[0];
    let p0_ext = format!("{p0}\n");
    let seam_ok = match (
        bench_prompts::tokenize_prompt(client, port, p0, true).await,
        bench_prompts::tokenize_prompt(client, port, &p0_ext, true).await,
    ) {
        (Some(t1), Some(t2)) if t2.len() > t1.len() && t2.starts_with(&t1) => Some(true),
        (Some(_), Some(t2)) if t2.len() >= 2 => Some(false),
        _ => None,
    };

    match seam_ok {
        Some(true) | None => prompts
            .iter()
            .map(|p| LockstepFeedPrompts {
                phase1: BenchPromptPayload::Text(p.clone()),
                phase2: BenchPromptPayload::Text(format!("{p}\n")),
            })
            .collect(),
        Some(false) => {
            // Rare BPE/SentencePiece seam merge when appending `\n`: tokenize every feed once
            // and slice exact `[0..len-1]` vs `[0..len]` token arrays.
            let futs = prompts.iter().map(|p| {
                let client = client.clone();
                let ext = format!("{p}\n");
                let raw = p.clone();
                async move {
                    if let Some(toks) = bench_prompts::tokenize_prompt(&client, port, &ext, true).await {
                        if toks.len() >= 2 {
                            return LockstepFeedPrompts {
                                phase1: BenchPromptPayload::Tokens(toks[..toks.len() - 1].to_vec()),
                                phase2: BenchPromptPayload::Tokens(toks),
                            };
                        }
                    }
                    LockstepFeedPrompts {
                        phase1: BenchPromptPayload::Text(raw),
                        phase2: BenchPromptPayload::Text(ext),
                    }
                }
            });
            futures_util::future::join_all(futs).await
        }
    }
}

fn bench_body(
    prompt: &BenchPromptPayload,
    n_predict: usize,
    id_slot: Option<usize>,
    cache_prompt: bool,
) -> serde_json::Value {
    // Pin deterministic greedy sampling with all penalties disabled so server-level CLI
    // sampler flags (e.g. M DEFAULTS presence_penalty or custom repeat_penalty) never leak
    // into benchmark runs or distort speculative decoding acceptance.
    let mut body = serde_json::json!({
        "prompt": prompt.to_json(),
        "n_predict": n_predict,
        "temperature": 0.0,
        "top_k": 1,
        "top_p": 1.0,
        "min_p": 0.0,
        "repeat_penalty": 1.0,
        "presence_penalty": 0.0,
        "frequency_penalty": 0.0,
        "stream": true,
        "return_progress": true,
        "sse_ping_interval": 1,
        "cache_prompt": cache_prompt,
        "no_checkpoint": true,
        "ignore_eos": true,
    });
    if let Some(slot) = id_slot {
        body["id_slot"] = serde_json::json!(slot as i64);
    }
    body
}

/// Probe live `/slots` once for both slot count and minimum per-slot `n_ctx`.
async fn probe_engine_slots(client: &reqwest::Client, port: u16) -> (usize, usize) {
    if let Ok(resp) = client
        .get(format!("http://127.0.0.1:{port}/slots"))
        .send()
        .await
    {
        if let Ok(slots) = resp.json::<Vec<serde_json::Value>>().await {
            let count = slots.len().max(1);
            let min_n_ctx = slots
                .iter()
                .filter_map(|s| s.get("n_ctx").and_then(|v| v.as_u64()).map(|n| n as usize))
                .filter(|n| *n > 0)
                .min()
                .unwrap_or(0);
            return (count, min_n_ctx);
        }
    }
    (1, 0)
}

#[derive(Debug, Clone, Copy)]
struct WaveWindowSample {
    wave_tokens: u64,
    wave_ms: f64,
    ramp_ms: f64,
}

/// Tracks steady-state parallel decode: opens when every concurrent feed has produced
/// its first token and closes when the first feed finishes, excluding staggered prefill
/// ramps and end-of-wave drain tails. Also tracks the full active decode span
/// (`[first_any_token_at, last_stop_at]`) so a collapsed wave falls back honestly.
struct ParallelWaveTracker {
    expected: usize,
    launch_start: Instant,
    per_feed_decoded: Vec<u64>,
    started_count: usize,
    any_finished: bool,
    wave_start: Option<Instant>,
    start_tokens: Vec<u64>,
    wave_end: Option<Instant>,
    end_tokens: Vec<u64>,
    first_any_token_at: Option<Instant>,
    last_stop_at: Option<Instant>,
}

impl ParallelWaveTracker {
    fn new(expected: usize, launch_start: Instant) -> Self {
        Self {
            expected,
            launch_start,
            per_feed_decoded: vec![0; expected],
            started_count: 0,
            any_finished: false,
            wave_start: None,
            start_tokens: Vec::new(),
            wave_end: None,
            end_tokens: Vec::new(),
            first_any_token_at: None,
            last_stop_at: None,
        }
    }

    fn record(&mut self, feed_idx: usize, decoded: u64, is_stop: bool, now: Instant) {
        if feed_idx >= self.expected {
            return;
        }
        let prev = self.per_feed_decoded[feed_idx];
        if decoded > prev {
            self.per_feed_decoded[feed_idx] = decoded;
            if prev == 0 {
                self.started_count += 1;
                if self.first_any_token_at.is_none() {
                    self.first_any_token_at = Some(now);
                }
            }
        }
        if self.wave_start.is_none() && !self.any_finished && self.started_count == self.expected {
            self.wave_start = Some(now);
            self.start_tokens = self.per_feed_decoded.clone();
        }
        if is_stop {
            self.any_finished = true;
            self.last_stop_at = Some(now);
            if self.wave_start.is_some() && self.wave_end.is_none() {
                self.wave_end = Some(now);
                self.end_tokens = self.per_feed_decoded.clone();
            }
        }
    }

    fn sample(&self) -> Option<WaveWindowSample> {
        let (start, end) = (self.wave_start?, self.wave_end?);
        let wave_ms = end.saturating_duration_since(start).as_secs_f64() * 1000.0;
        let wave_tokens: u64 = self
            .end_tokens
            .iter()
            .zip(&self.start_tokens)
            .map(|(e, s)| e.saturating_sub(*s))
            .sum();
        let ramp_ms = start.saturating_duration_since(self.launch_start).as_secs_f64() * 1000.0;
        if wave_ms >= 500.0 && wave_tokens >= self.expected as u64 {
            Some(WaveWindowSample {
                wave_tokens,
                wave_ms,
                ramp_ms,
            })
        } else {
            None
        }
    }

    fn decode_span_ms(&self) -> Option<f64> {
        let (first, last) = (self.first_any_token_at?, self.last_stop_at?);
        let ms = last.saturating_duration_since(first).as_secs_f64() * 1000.0;
        (ms > 1.0).then_some(ms)
    }
}

async fn run_one_completion(
    client: &reqwest::Client,
    url: &str,
    body: &serde_json::Value,
    port: u16,
) -> Result<RunStats, String> {
    let parsed = post_json(client, url, body, port).await?;
    Ok(stats_from_completion(&parsed))
}

fn emit_tg_progress(
    app_handle: &tauri::AppHandle,
    port: u16,
    phase: &str,
    run: usize,
    total: usize,
    effective_length: usize,
    warmup_skipped: bool,
    parallel_requests: usize,
) {
    crate::ipc_emit::emit_guarded(
        app_handle,
        "bench-tg-progress",
        serde_json::json!({
            "port": port,
            "phase": phase,
            "run": run,
            "total": total,
            "effectiveLength": effective_length,
            "warmupSkipped": warmup_skipped,
            "parallelRequests": parallel_requests,
        }),
    );
}

async fn run_two_phase_parallel(
    app_handle: &tauri::AppHandle,
    client: &reqwest::Client,
    url: &str,
    feeds: &[LockstepFeedPrompts],
    prefill_tokens: usize,
    n_predict: usize,
    port: u16,
    phase_label: &str,
    run_idx: usize,
    total_runs: usize,
    warmup_skipped: bool,
) -> Result<RunStats, String> {
    let n = feeds.len().max(1);

    // ── Phase 1: pure parallel prefill barrier (n_predict=0, cache_prompt=false) ──
    emit_tg_progress(
        app_handle,
        port,
        "prefill",
        run_idx,
        total_runs,
        prefill_tokens,
        warmup_skipped,
        n,
    );
    bench_session_log(&format!(
        "[BENCH_TG] phase1 prefill×{n} barrier ({phase_label})"
    ));

    let p1_start = Instant::now();
    let mut p1_set = JoinSet::new();
    for (i, feed) in feeds.iter().enumerate() {
        let client = client.clone();
        let url = url.to_string();
        let prompt = feed.phase1.clone();
        p1_set.spawn(async move {
            let body = bench_body(&prompt, 0, Some(i), false);
            let res = run_one_completion(&client, &url, &body, port).await;
            (i, res)
        });
    }

    let mut p1_prompt_tokens: usize = 0;
    while let Some(joined) = p1_set.join_next().await {
        let (_i, res) = joined.map_err(|e| format!("Prefill barrier task failed: {e}"))?;
        match res {
            Ok(stats) => {
                p1_prompt_tokens += stats.prompt_tokens;
            }
            Err(e) => {
                p1_set.abort_all();
                while p1_set.join_next().await.is_some() {}
                return Err(e);
            }
        }
    }
    let p1_wall_ms = p1_start.elapsed().as_secs_f64() * 1000.0;
    let p1_sys_pp_tps = if p1_wall_ms > 1.0 && p1_prompt_tokens > 0 {
        (p1_prompt_tokens as f64 / p1_wall_ms) * 1000.0
    } else {
        0.0
    };
    bench_session_log(&format!(
        "[BENCH_TG] phase1 prefill×{n} done in {p1_wall_ms:.0} ms | p_tok={p1_prompt_tokens} sys_pp={p1_sys_pp_tps:.1} t/s"
    ));

    if bench_cancel::stop_after_current_requested(port) {
        return Err(bench_cancel::STOPPED_ERR.to_string());
    }

    // ── Phase 2: lockstep parallel decode (cache_prompt=true, +1 tok -> all slots enter TG together) ──
    emit_tg_progress(
        app_handle,
        port,
        phase_label,
        run_idx,
        total_runs,
        n_predict,
        warmup_skipped,
        n,
    );
    bench_session_log(&format!(
        "[BENCH_TG] phase2 decode×{n} lockstep ({phase_label}, n_predict={n_predict})"
    ));

    let wall_start = Instant::now();
    let tracker = Arc::new(Mutex::new(ParallelWaveTracker::new(n, wall_start)));
    let mut set = JoinSet::new();

    for (i, feed) in feeds.iter().enumerate() {
        let client = client.clone();
        let url = url.to_string();
        let prompt = feed.phase2.clone();
        let tracker = tracker.clone();
        set.spawn(async move {
            let req_start = Instant::now();
            let body = bench_body(&prompt, n_predict, Some(i), true);
            let cb: bench_cancel::TokenProgressCb = Box::new(move |decoded, is_stop| {
                if let Ok(mut t) = tracker.lock() {
                    t.record(i, decoded, is_stop, Instant::now());
                }
            });
            let result = bench_cancel::post_json_with_progress(&client, &url, &body, port, cb)
                .await
                .map(|parsed| stats_from_completion(&parsed));
            (i, req_start, result)
        });
    }

    let mut runs = Vec::with_capacity(n);
    while let Some(joined) = set.join_next().await {
        let (i, req_start, result) = joined.map_err(|e| format!("Parallel task failed: {e}"))?;
        let elapsed_ms = req_start.elapsed().as_secs_f64() * 1000.0;
        match result {
            Ok(stats) => {
                bench_session_log(&format!(
                    "[BENCH_TG] parallel feed {} done in {:.0} ms | g_tok={} gen={:.1} t/s p_ms={:.0} pred_ms={:.0} cache={}",
                    i,
                    elapsed_ms,
                    stats.gen_tokens,
                    stats.gen_tps,
                    stats.prompt_ms,
                    stats.predicted_ms,
                    stats.cache_tokens,
                ));
                runs.push(stats);
            }
            Err(e) => {
                set.abort_all();
                while set.join_next().await.is_some() {}
                return Err(e);
            }
        }
    }

    let wall_ms = wall_start.elapsed().as_secs_f64() * 1000.0;
    let (wave_sample, decode_span_ms) = tracker
        .lock()
        .ok()
        .map(|t| (t.sample(), t.decode_span_ms()))
        .unwrap_or((None, None));
    let cached_feeds = runs.iter().filter(|r| r.cache_tokens > 0).count();
    let p2_eval_tokens: usize = runs.iter().map(|r| r.prompt_tokens).sum();
    bench_session_log(&format!(
        "[BENCH_TG] phase2 decode×{n} wall {wall_ms:.0} ms ({} feeds, cache_hits={cached_feeds}/{n}, p2_eval={p2_eval_tokens} tok)",
        runs.len()
    ));

    let mut agg = aggregate_parallel_runs(&runs, wall_ms, n, wave_sample, decode_span_ms);
    // `tokens_evaluated` in llama-server Phase 2 includes cached prefix tokens (`p1 + n`),
    // so taking `max` reports the true prompt context without double-counting Phase 1.
    agg.prompt_tokens = p2_eval_tokens.max(p1_prompt_tokens);
    agg.prompt_ms = p1_wall_ms;
    if p1_sys_pp_tps > 0.0 {
        agg.prompt_tps = p1_sys_pp_tps;
    }
    Ok(agg)
}

/// Concurrent multi-slot headline TG.
///
/// Prefers `steady_wave` (all feeds decoding simultaneously, excluding ramp & drain tail).
/// When `steady_wave` is unavailable, `sum_engine` is ONLY valid when every feed actually
/// overlapped in time (`min_predicted_ms >= 0.80 * wall_decode_ms`); if feeds staggered so
/// badly that early feeds finished before late feeds started, summing per-feed rates is
/// physically invalid and we fall back to true `decode_span` / wall throughput instead.
fn aggregate_parallel_runs(
    runs: &[RunStats],
    wall_ms: f64,
    parallel_requests: usize,
    wave_window: Option<WaveWindowSample>,
    decode_span_ms: Option<f64>,
) -> RunStats {
    if runs.is_empty() {
        return RunStats {
            prompt_tps: 0.0,
            gen_tps: 0.0,
            prompt_tokens: 0,
            gen_tokens: 0,
            prompt_ms: 0.0,
            predicted_ms: 0.0,
            cache_tokens: 0,
        };
    }

    let n = runs.len() as f64;
    let total_gen: usize = runs.iter().map(|r| r.gen_tokens).sum();
    let total_prompt: usize = runs.iter().map(|r| r.prompt_tokens).sum();
    let total_cache: usize = runs.iter().map(|r| r.cache_tokens).sum();
    let min_prompt_ms = runs
        .iter()
        .map(|r| r.prompt_ms)
        .fold(f64::INFINITY, f64::min);
    let min_prompt_ms = if min_prompt_ms.is_finite() { min_prompt_ms } else { 0.0 };
    let max_prompt_ms = runs.iter().map(|r| r.prompt_ms).fold(0.0f64, f64::max);
    let min_predicted_ms = runs
        .iter()
        .map(|r| r.predicted_ms)
        .filter(|m| *m > 0.0)
        .fold(f64::INFINITY, f64::min);
    let min_predicted_ms = if min_predicted_ms.is_finite() {
        min_predicted_ms
    } else {
        0.0
    };
    let max_predicted_ms = runs.iter().map(|r| r.predicted_ms).fold(0.0f64, f64::max);
    let avg_prompt_tps = runs.iter().map(|r| r.prompt_tps).sum::<f64>() / n;
    let avg_gen_tps = runs.iter().map(|r| r.gen_tps).sum::<f64>() / n;
    let sum_engine_gen_tps: f64 = runs.iter().map(|r| r.gen_tps).filter(|t| *t > 0.0).sum();
    let engine_window_tps = if max_predicted_ms > 1.0 && total_gen > 0 {
        (total_gen as f64 / max_predicted_ms) * 1000.0
    } else {
        0.0
    };
    let wall_decode_ms = (wall_ms - min_prompt_ms).max(0.0);
    let wall_decode_tps = if wall_decode_ms > 1.0 && total_gen > 0 {
        (total_gen as f64 / wall_decode_ms) * 1000.0
    } else {
        0.0
    };
    let wall_raw_tps = if wall_ms > 0.0 && total_gen > 0 {
        (total_gen as f64 / wall_ms) * 1000.0
    } else {
        0.0
    };
    let decode_span_tps = decode_span_ms.and_then(|ms| {
        if ms > 1.0 && total_gen > 0 {
            Some(((total_gen as f64 / ms) * 1000.0, ms))
        } else {
            None
        }
    });

    let steady_wave_tps = wave_window.and_then(|w| {
        if w.wave_ms >= 500.0 && w.wave_tokens >= parallel_requests as u64 {
            Some(((w.wave_tokens as f64 / w.wave_ms) * 1000.0, w))
        } else {
            None
        }
    });

    // Guard `sum_engine`: summing per-feed decode rates is only valid when feeds actually
    // ran concurrently across most of the decode wall (not staggered non-overlapping runs).
    let feeds_overlapped =
        wall_decode_ms <= 1.0 || (min_predicted_ms > 0.0 && min_predicted_ms >= 0.80 * wall_decode_ms);

    let (system_gen_tps, decode_window_ms, src) = if let Some((tps, w)) = steady_wave_tps {
        (tps, w.wave_ms, "steady_wave")
    } else if feeds_overlapped && sum_engine_gen_tps > 0.0 {
        let win = if max_predicted_ms > 1.0 {
            max_predicted_ms
        } else {
            wall_decode_ms.max(1.0)
        };
        (sum_engine_gen_tps, win, "sum_engine")
    } else if feeds_overlapped && engine_window_tps > 0.0 {
        (engine_window_tps, max_predicted_ms, "max_predicted")
    } else if let Some((tps, ms)) = decode_span_tps {
        (tps, ms, "decode_span")
    } else if wall_decode_tps > 0.0 {
        (wall_decode_tps, wall_decode_ms, "http_wall_decode")
    } else if wall_raw_tps > 0.0 {
        (wall_raw_tps, wall_ms.max(1.0), "http_wall_raw")
    } else {
        (0.0, wall_ms.max(1.0), "none")
    };

    let wave_log = match steady_wave_tps {
        Some((tps, w)) => format!(
            "wave {:.1} (tok={} ms={:.0} ramp={:.0})",
            tps, w.wave_tokens, w.wave_ms, w.ramp_ms
        ),
        None => format!(
            "wave - (overlapped={feeds_overlapped} min_pred={min_predicted_ms:.0})"
        ),
    };

    bench_session_log(&format!(
        "[BENCH_TG] parallel×{} | headline {:.1} TPS src={src} | {wave_log} | sum_engine {:.1} | max_pred_win {:.1} (ms={:.0}) | wall_dec {:.1} | wall_raw {:.1} | per-req avg {:.1} | max_p_ms={:.0} wall_ms={:.0} | g_tok={}",
        parallel_requests,
        system_gen_tps,
        sum_engine_gen_tps,
        engine_window_tps,
        max_predicted_ms,
        wall_decode_tps,
        wall_raw_tps,
        avg_gen_tps,
        max_prompt_ms,
        wall_ms,
        total_gen
    ));

    RunStats {
        prompt_tps: avg_prompt_tps,
        gen_tps: system_gen_tps,
        prompt_tokens: total_prompt,
        gen_tokens: total_gen,
        prompt_ms: max_prompt_ms,
        predicted_ms: decode_window_ms,
        cache_tokens: total_cache,
    }
}

#[tauri::command(rename_all = "camelCase")]
pub async fn cmd_burst_bench(
    app_handle: tauri::AppHandle,
    port: u16,
    n_predict: usize,
    bench_prompt_mode: String,
    tg_warmup_enabled: bool,
    parallel_requests: Option<usize>,
    tg_prefill_tokens: Option<usize>,
) -> Result<BenchResult, String> {
    bench_cancel::begin(port);
    let _guard = BenchPortGuard(port);
    let url = format!("http://127.0.0.1:{port}/completion");
    let raw_requested = parallel_requests.unwrap_or(1);
    // 0 = ENGINE MAX: probe live /slots and run every slot the engine started with.
    let client = bench_cancel::bench_http_client()?;
    let (engine_slots, min_slot_n_ctx) = probe_engine_slots(&client, port).await;
    let requested_parallel = if raw_requested == 0 {
        engine_slots.clamp(1, 256)
    } else {
        raw_requested.clamp(1, 256)
    };
    let parallel_requests = requested_parallel.min(engine_slots);
    if parallel_requests < requested_parallel {
        log::warn!(
            "[BENCH_TG] parallel×{} requested but engine has {} slot(s) — capping to {}",
            requested_parallel,
            engine_slots,
            parallel_requests
        );
    }

    let requested_prefill = tg_prefill_tokens
        .unwrap_or(TG_PREFILL_TARGET_TOKENS)
        .clamp(64, 65_536);
    let effective_prefill_tokens = if min_slot_n_ctx > n_predict + 128 {
        let max_safe = min_slot_n_ctx - n_predict - 64;
        if requested_prefill > max_safe {
            log::warn!(
                "[BENCH_TG] prefill depth {} + n_predict {} exceeds per-slot n_ctx {} — clamping prefill to {}",
                requested_prefill,
                n_predict,
                min_slot_n_ctx,
                max_safe
            );
            max_safe
        } else {
            requested_prefill
        }
    } else {
        if min_slot_n_ctx > 0 && requested_prefill + n_predict > min_slot_n_ctx {
            log::warn!(
                "[BENCH_TG] prompt (~{}) + n_predict ({}) exceeds per-slot n_ctx ({}) — decode may truncate at context limit",
                requested_prefill,
                n_predict,
                min_slot_n_ctx
            );
        }
        requested_prefill
    };

    bench_session_log(&format!(
        "[BENCH_TG] start | n_predict={} parallel={} engine_slots={} min_slot_n_ctx={} mode={} prefill_target={}",
        n_predict,
        parallel_requests,
        engine_slots,
        min_slot_n_ctx,
        bench_prompt_mode,
        effective_prefill_tokens
    ));

    let warmup_runs = if tg_warmup_enabled { 1 } else { 0 };
    let total_runs = warmup_runs + 1;

    // Build calibrated prompt(s): single calibrated text for x1, or N rotated lockstep
    // `(phase1, phase2)` pairs for xN so multi-slot feeds stay length-matched and diverse.
    let single_prompt: Option<BenchPromptPayload>;
    let parallel_feeds: Vec<LockstepFeedPrompts>;
    if parallel_requests == 1 {
        let text = match bench_prompts::build_prompt_for_token_target(
            &client,
            port,
            effective_prefill_tokens,
            &bench_prompt_mode,
            "[BENCH_TG]",
        )
        .await
        {
            Ok(text) => text,
            Err(e) if bench_cancel::is_stopped_err(&e) => {
                return Ok(bench_stopped_result(parallel_requests));
            }
            Err(e) => return Err(e),
        };
        single_prompt = Some(BenchPromptPayload::Text(text));
        parallel_feeds = Vec::new();
    } else {
        let rotated = match bench_prompts::build_parallel_prompts_for_token_target(
            &client,
            port,
            effective_prefill_tokens,
            &bench_prompt_mode,
            parallel_requests,
            "[BENCH_TG]",
        )
        .await
        {
            Ok(list) => list,
            Err(e) if bench_cancel::is_stopped_err(&e) => {
                return Ok(bench_stopped_result(parallel_requests));
            }
            Err(e) => return Err(e),
        };
        parallel_feeds = build_lockstep_feed_pairs(&client, port, &rotated).await;
        single_prompt = None;
    }

    let mut measured_run: Option<RunStats> = None;
    let mut measured_parallel = 1usize;
    let mut measured_per_request_gen_tps: Option<f64> = None;
    let mut measured_aggregate_gen_tps: Option<f64> = None;

    for run in 0..total_runs {
        if bench_cancel::stop_after_current_requested(port) {
            return Ok(bench_stopped_result(parallel_requests));
        }

        let is_warmup = run < warmup_runs;
        let phase = if is_warmup { "warmup" } else { "measured" };
        // Warmup matches the measured concurrency so multi-slot CUDA graphs are actually warm.
        let run_parallel = parallel_requests;
        let effective_length = if is_warmup {
            if run_parallel > 1 {
                TG_PARALLEL_WARMUP_TOKENS
            } else {
                TG_PREFILL_TARGET_TOKENS
            }
        } else {
            n_predict
        };

        let outcome = if run_parallel > 1 {
            run_two_phase_parallel(
                &app_handle,
                &client,
                &url,
                &parallel_feeds,
                effective_prefill_tokens,
                effective_length,
                port,
                phase,
                run + 1,
                total_runs,
                warmup_runs == 0,
            )
            .await
        } else {
            emit_tg_progress(
                &app_handle,
                port,
                phase,
                run + 1,
                total_runs,
                effective_length,
                warmup_runs == 0,
                1,
            );
            let prompt = single_prompt.as_ref().expect("single prompt initialized");
            let body = bench_body(prompt, effective_length, None, false);
            run_one_completion(&client, &url, &body, port).await
        };

        match outcome {
            Ok(summary) => {
                if !is_warmup && run_parallel > 1 {
                    measured_per_request_gen_tps = Some(summary.gen_tps / run_parallel as f64);
                    measured_aggregate_gen_tps = Some(summary.gen_tps);
                }

                bench_session_log(&format!(
                    "[BENCH_TG] run {} | mode={} | parallel={} | prefill: {:.1} TPS | gen: {:.1} TPS | p_tok={} g_tok={} p_ms={:.0} pred_ms={:.0}",
                    run + 1,
                    bench_prompt_mode,
                    run_parallel,
                    summary.prompt_tps,
                    summary.gen_tps,
                    summary.prompt_tokens,
                    summary.gen_tokens,
                    summary.prompt_ms,
                    summary.predicted_ms,
                ));

                if !is_warmup {
                    measured_parallel = run_parallel;
                    measured_run = Some(summary);
                }
            }
            Err(e) if bench_cancel::is_stopped_err(&e) => {
                return Ok(bench_stopped_result(parallel_requests));
            }
            Err(e) => return Err(e),
        }

        if bench_cancel::stop_after_current_requested(port) {
            return Ok(bench_stopped_result(parallel_requests));
        }
    }

    let run = match measured_run {
        Some(r) => r,
        None => {
            return Ok(BenchResult {
                prompt_tokens: 0,
                gen_tokens: 0,
                prompt_tps: 0.0,
                gen_tps: 0.0,
                itl_ms: 0.0,
                success: false,
                error: Some("No successful measured runs".to_string()),
                parallel_requests: 1,
                aggregate_gen_tps: None,
                per_request_gen_tps: None,
            });
        }
    };

    let per_req_tps_for_itl = measured_per_request_gen_tps.unwrap_or(run.gen_tps);
    let itl_ms = if per_req_tps_for_itl > 0.0 {
        1000.0 / per_req_tps_for_itl
    } else {
        0.0
    };

    bench_session_log(&format!(
        "[BENCH_TG] RESULT | mode={} | parallel={} | prefill: {:.1} TPS | gen: {:.1} TPS | ITL: {:.2}ms | g_tok={} per_req_avg={:?} aggregate={:?}",
        bench_prompt_mode,
        measured_parallel,
        run.prompt_tps,
        run.gen_tps,
        itl_ms,
        run.gen_tokens,
        measured_per_request_gen_tps,
        measured_aggregate_gen_tps,
    ));

    // Persist the measurement. Fire-and-forget: the archive must never delay or fail a
    // bench, and `/props` + telemetry enrichment happens inside the capture task.
    {
        let metrics = serde_json::json!({
            "success": true,
            "prompt_tokens": run.prompt_tokens,
            "gen_tokens": run.gen_tokens,
            "prompt_tps": run.prompt_tps,
            "gen_tps": run.gen_tps,
            "itl_ms": itl_ms,
            "parallel_requests": measured_parallel,
            "aggregate_gen_tps": measured_aggregate_gen_tps,
            "per_request_gen_tps": measured_per_request_gen_tps,
        });
        let params = serde_json::json!({
            "prompt_mode": bench_prompt_mode.clone(),
            "prefill_tokens": effective_prefill_tokens,
            "n_predict": n_predict,
            "tg_warmup_enabled": tg_warmup_enabled,
            "parallel_requests": requested_parallel,
            "measured_parallel": measured_parallel,
            "engine_slots": engine_slots,
        });
        let bench_port = port;
        tokio::spawn(async move {
            if let Err(e) =
                crate::bench_archive::capture("tg_burst", bench_port, params, metrics).await
            {
                log::warn!("[bench-archive] tg capture failed: {e}");
            }
        });
    }

    Ok(BenchResult {
        prompt_tokens: run.prompt_tokens,
        gen_tokens: run.gen_tokens,
        prompt_tps: run.prompt_tps,
        gen_tps: run.gen_tps,
        itl_ms,
        success: true,
        error: None,
        parallel_requests: measured_parallel,
        aggregate_gen_tps: measured_aggregate_gen_tps,
        per_request_gen_tps: measured_per_request_gen_tps,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(gen_tokens: usize, predicted_ms: f64, prompt_ms: f64) -> RunStats {
        let gen_tps = if predicted_ms > 0.0 {
            (gen_tokens as f64 / predicted_ms) * 1000.0
        } else {
            0.0
        };
        let prompt_tokens = 512usize;
        let prompt_tps = if prompt_ms > 0.0 {
            (prompt_tokens as f64 / prompt_ms) * 1000.0
        } else {
            0.0
        };
        RunStats {
            prompt_tps,
            gen_tps,
            prompt_tokens,
            gen_tokens,
            prompt_ms,
            predicted_ms,
            cache_tokens: 0,
        }
    }

    /// Fully overlapped ×8 @ ~57.87 t/s/slot without a wave sample uses engine sum, not fat wall.
    #[test]
    fn parallel_aggregate_uses_engine_sum_not_fat_wall() {
        let runs: Vec<RunStats> = (0..8)
            .map(|i| {
                let prompt_ms = 2173.0 - i as f64 * 3.5;
                let predicted_ms = 8831.0 - i as f64 * 0.15;
                slot(512, predicted_ms, prompt_ms)
            })
            .collect();
        let wall_ms = 11_050.0;
        let agg = aggregate_parallel_runs(&runs, wall_ms, 8, None, None);
        let expected_sum: f64 = runs.iter().map(|r| r.gen_tps).sum();
        assert!(
            (agg.gen_tps - expected_sum).abs() < 0.5,
            "headline {} != sum_engine {}",
            agg.gen_tps,
            expected_sum
        );
        assert!(
            agg.gen_tps > 450.0 && agg.gen_tps < 480.0,
            "expected ~463, got {}",
            agg.gen_tps
        );
    }

    #[test]
    fn parallel_aggregate_falls_back_to_max_predicted_without_rates() {
        let runs = vec![
            RunStats {
                prompt_tps: 0.0,
                gen_tps: 0.0,
                prompt_tokens: 512,
                gen_tokens: 512,
                prompt_ms: 2000.0,
                predicted_ms: 8000.0,
                cache_tokens: 0,
            },
            RunStats {
                prompt_tps: 0.0,
                gen_tps: 0.0,
                prompt_tokens: 512,
                gen_tokens: 512,
                prompt_ms: 2100.0,
                predicted_ms: 8100.0,
                cache_tokens: 0,
            },
        ];
        let agg = aggregate_parallel_runs(&runs, 10_200.0, 2, None, None);
        // 1024 / 8100 * 1000 ≈ 126.4
        assert!((agg.gen_tps - 126.4).abs() < 1.0, "got {}", agg.gen_tps);
    }

    /// Repro of x128 wave collapse where early feeds finish before late feeds start:
    /// summing non-overlapping per-feed rates inflated headline from ~1,800 to ~4,958.
    #[test]
    fn parallel_aggregate_never_sums_non_overlapping_feeds_when_wave_collapses() {
        let runs: Vec<RunStats> = (0..128)
            .map(|i| {
                // Early feeds ran slow during ramp (10-15s), late feeds ran fast during drain (4-6s).
                let predicted_ms = if i < 64 {
                    10_500.0 + (i as f64) * 50.0
                } else {
                    4_200.0 + ((127 - i) as f64) * 60.0
                };
                slot(256, predicted_ms, 250.0)
            })
            .collect();
        let sum_engine: f64 = runs.iter().map(|r| r.gen_tps).sum();
        assert!(sum_engine > 4_000.0, "test fixture should have inflated sum_engine");

        let agg = aggregate_parallel_runs(&runs, 18_523.0, 128, None, Some(18_250.0));
        // Honest active decode span: 32768 / 18.25s ≈ 1795.5 TPS (never inflated sum_engine).
        assert!(
            (agg.gen_tps - 1795.5).abs() < 5.0,
            "expected honest decode_span ~1795.5, got {}",
            agg.gen_tps
        );
    }

    #[test]
    fn wave_tracker_excludes_prefill_ramp_and_drain_tail() {
        use std::time::Duration;
        let launch = Instant::now();
        let mut tracker = ParallelWaveTracker::new(32, launch);
        // Slots 0..30 start decoding during staggered 5.3s prefill ramp, emitting 10 tokens each.
        for i in 0..31 {
            tracker.record(i, 10, false, launch + Duration::from_millis(600 + (i as u64) * 150));
        }
        assert!(tracker.sample().is_none(), "wave must not open before slot 31 decodes");
        // Slot 31 emits its first token at t=5800ms -> wave opens.
        let t_open = launch + Duration::from_millis(5800);
        tracker.record(31, 1, false, t_open);
        // Steady-state decode for 10.0s at 26.7 tok/s/slot = 267 tokens per slot -> 8544 tokens total.
        let t_close = t_open + Duration::from_millis(10_000);
        for i in 0..31 {
            tracker.record(i, 277, false, t_close - Duration::from_millis(10));
        }
        tracker.record(31, 268, true, t_close);

        let sample = tracker.sample().expect("steady wave sample");
        assert_eq!(sample.wave_tokens, 31 * 267 + 267);
        assert!((sample.wave_ms - 10_000.0).abs() < 1.0);
        assert!((sample.ramp_ms - 5800.0).abs() < 1.0);
        let tps = (sample.wave_tokens as f64 / sample.wave_ms) * 1000.0;
        assert!((tps - 854.4).abs() < 1.0, "expected ~854.4, got {tps}");
    }

    #[test]
    fn wave_tracker_returns_none_when_feed_finishes_before_wave_opens() {
        use std::time::Duration;
        let launch = Instant::now();
        let mut tracker = ParallelWaveTracker::new(4, launch);
        tracker.record(0, 16, true, launch + Duration::from_millis(100));
        tracker.record(1, 16, false, launch + Duration::from_millis(200));
        tracker.record(2, 16, false, launch + Duration::from_millis(300));
        tracker.record(3, 16, true, launch + Duration::from_millis(400));
        assert!(tracker.sample().is_none());
        let span = tracker.decode_span_ms().expect("active decode span");
        assert!((span - 300.0).abs() < 1.0, "got {span}");
    }

    #[test]
    fn parallel_aggregate_prefers_steady_wave_over_ramp_contaminated_sum_engine() {
        // Simulate x32 where sum_engine is dragged down to 640 by prefill ramp, while steady_wave is 854.
        let runs: Vec<RunStats> = (0..32).map(|_| slot(512, 25_600.0, 2_000.0)).collect();
        let wave = Some(WaveWindowSample {
            wave_tokens: 8544,
            wave_ms: 10_000.0,
            ramp_ms: 5_800.0,
        });
        let agg = aggregate_parallel_runs(&runs, 28_000.0, 32, wave, Some(26_000.0));
        assert!((agg.gen_tps - 854.4).abs() < 0.5, "got {}", agg.gen_tps);
        assert!((agg.predicted_ms - 10_000.0).abs() < 1.0);
    }
}
