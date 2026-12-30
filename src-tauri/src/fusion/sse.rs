//! SseBrain — the stream-only fusion brain.
//!
//! Reads the `/events/sse` snapshot maintained by [`crate::engine_events`] and emits the same
//! `FusionUpdate` contract as the poll brain, on the same render tick. There is no `/slots`, no
//! `/metrics` and no stderr here: the stream is the only source, and a value it cannot supply
//! stays zero/None instead of being guessed.
//!
//! Selected once, at launch, by the capability probe in `start_brain`. The poll brain remains the
//! fallback for engines without the telemetry patch (STABLE builds, unpatched forks).
//!
//! The request lifecycle (clock, TTFT split, freeze/latch) is the shared
//! [`RequestLifecycle`] — this module feeds it stream numbers and never re-derives the policy.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::fusion::emit::{cache_fusion_snapshot, FusionEmitFingerprint, FusionUpdate, SlotCtxInfo};
use crate::fusion::lifecycle::{
    FreezeInput, InferencePhase, RequestLifecycle, INTER_REQUEST_GAP_HOLD_MS,
    MIN_TG_PER_REQUEST_AVG_MS,
};
use crate::fusion::meter::{self, FusionMeterLane};
use crate::fusion::{EngineState, FusionConfig, FUSION_SHUTTING_DOWN};
use crate::log_hub::LogHub;

/// Render tick — the same constant the poll brain and the frontend already share.
fn render_tick_ms() -> u64 {
    crate::log_hub::telemetry_tick_ms().max(1)
}

/// Minimum newly evaluated (uncached) tokens required to overwrite the hero PREFILL rate.
const MIN_MEANINGFUL_PP_TOKENS: u64 = 1024;
/// Wait 1 s after `wave_start` before latching parallel `request_peak_tps` so early 500 ms
/// `gen_progress` flushes carrying pre-wave ramp tokens cannot permanently inflate the frozen hero.
const PARALLEL_PEAK_SETTLE_MS: u64 = 1000;

/// Map an engine `state` phase onto the UI's three-value phase.
///
/// `WAIT` (slot queued) is displayed as idle: it is not work in progress, and the engine emits no
/// own phase for "queued but not started".
fn stream_phase(phase: &str) -> InferencePhase {
    match phase {
        "PP" => InferencePhase::PP,
        "TG" => InferencePhase::Tg,
        _ => InferencePhase::Idle,
    }
}

/// True when a lane is doing work (queued/WAIT lanes are not).
fn lane_busy(lane: &crate::engine_events::SlotTelemetry) -> bool {
    lane.phase == "PP" || lane.phase == "TG"
}

/// Live KV occupancy for one slot directly from engine telemetry:
/// - `PP`: live `pp_processed` once prefill batches report, else prior `n_ctx_used`.
/// - `TG`: prompt baseline `max(pp_processed, n_ctx_used)` + live `gen_decoded`.
/// - `IDLE` / `WAIT`: engine's exact `n_ctx_used` from the `state` frame — preserves filled bars
///   across fast Phase 1 batches and drops instantly to 0 on bulk `SLOT_ERASE`.
fn lane_fill(lane: &crate::engine_events::SlotTelemetry) -> usize {
    match lane.phase.as_str() {
        "PP" => {
            if lane.pp_processed > 0 {
                lane.pp_processed as usize
            } else {
                lane.n_ctx_used.max(0) as usize
            }
        }
        "TG" => {
            let prompt = lane.pp_processed.max(lane.n_ctx_used).max(0) as usize;
            prompt.saturating_add(lane.gen_decoded as usize)
        }
        _ => lane.n_ctx_used.max(0) as usize,
    }
}

pub struct SseBrain {
    alias: String,
    slot_idx: usize,
    port: u16,
    ctx_total: usize,
    parallel: i64,
    unified_kv: bool,
    slot_ctx_cap: usize,
    req: RequestLifecycle,
    engine_state: EngineState,
    meter_seq: u64,
    last_emit_fp: Option<FusionEmitFingerprint>,

    /// Generated tokens in the current request (latched max — lanes reset their counters when
    /// they release, so the live sum would fall near the end of a parallel wave).
    request_tokens: u64,
    /// Timestamp when `request_tokens` last advanced (avoids sawtoothing `avg_tps` between ticks).
    last_token_at: Option<Instant>,
    /// Peak system TG rate seen this request (the freeze's parallel fallback).
    request_peak_tps: f64,
    /// Peak concurrent lanes this request (per-slot denominator + freeze).
    peak_wave: usize,
    /// Last-lane decode clock, latched once the whole wave has produced a token.
    wave_start: Option<Instant>,
    /// Tokens already generated before `wave_start` opened (excluded from `avg_tps` numerator).
    wave_token_base: u64,
    /// Busy lane count when `wave_start` was latched (detects late-joining batches).
    wave_lane_count: usize,
    /// Upstream `t_wave_start` timestamp from `engine_events::aggregate` (detects wave advance).
    wave_source_ts: Option<Instant>,
    /// Cumulative generated tokens since this brain started (the update's session total).
    session_tokens: u64,
    /// Last tick with a non-idle phase — the close fallback when no `request_end` is seen.
    last_active_at: Option<Instant>,
    /// Port request counter at the last request boundary (see `engine_events::request_epoch`).
    request_epoch: u64,
    /// Last steady PP rate from a meaningful (>= MIN_MEANINGFUL_PP_TOKENS) prefill.
    last_meaningful_pp_tps: f64,
    /// Per-lane last_request signature already folded into `last_meaningful_pp_tps`.
    last_folded_req: HashMap<i32, (u64, u64)>,
    /// Last `engine_events::port_version(self.port)` processed by `tick`.
    last_port_version: u64,
    /// Last `EngineState` actually emitted to frontend listeners.
    last_emitted_state: Option<EngineState>,
    /// Cumulative SSE spec totals seen on the previous `observe` tick.
    prev_spec_acc_total: u64,
    prev_spec_draft_total: u64,
    /// Baseline snapshot of `spec_*_total` when the current/last request wave opened.
    wave_spec_acc_base: u64,
    wave_spec_draft_base: u64,
    /// SSE `seq` watermark when the current wave opened (for MIN-mode `request_end` fallback).
    wave_start_seq: u64,
}

impl SseBrain {
    fn new(config: &FusionConfig) -> Self {
        Self {
            alias: config.alias.clone(),
            slot_idx: config.slot_idx,
            port: config.port,
            ctx_total: config.ctx_total,
            parallel: config.parallel,
            unified_kv: config.unified_kv,
            slot_ctx_cap: config.slot_ctx_cap,
            req: RequestLifecycle::default(),
            // The brain starts with the engine process, before the model is loaded. `/events/sse`
            // carries no readiness event, so readiness comes from the launch path's own probe
            // (`engine_stack::slot_ready`) rather than from the stream.
            engine_state: if crate::engine_stack::slot_ready(config.slot_idx) {
                EngineState::Ready
            } else {
                EngineState::Loading
            },
            meter_seq: 0,
            last_emit_fp: None,
            request_tokens: 0,
            last_token_at: None,
            request_peak_tps: 0.0,
            peak_wave: 0,
            wave_start: None,
            wave_token_base: 0,
            wave_lane_count: 0,
            wave_source_ts: None,
            session_tokens: 0,
            last_active_at: None,
            request_epoch: 0,
            last_meaningful_pp_tps: 0.0,
            last_folded_req: HashMap::new(),
            last_port_version: u64::MAX,
            last_emitted_state: None,
            prev_spec_acc_total: 0,
            prev_spec_draft_total: 0,
            wave_spec_acc_base: 0,
            wave_spec_draft_base: 0,
            wave_start_seq: 0,
        }
    }

    fn begin_request(&mut self) {
        if self.req.begin_request() {
            self.meter_seq = self.meter_seq.wrapping_add(1);
        }
        self.req.phase = InferencePhase::PP;
        self.request_tokens = 0;
        self.last_token_at = None;
        self.request_peak_tps = 0.0;
        self.peak_wave = 0;
        self.wave_start = None;
        self.wave_token_base = 0;
        self.wave_lane_count = 0;
        self.wave_source_ts = None;
        self.engine_state = EngineState::Active;
    }

    fn close_request_with_lanes(&mut self, lanes: &[crate::engine_events::SlotTelemetry]) {
        // MIN SSE mode (`gen_ms=0`) or sub-interval requests emit no `gen_progress` frames;
        // recover exact final tokens, TG rate, and decode elapsed from `request_end`.
        let mut fallback_tps = 0.0_f64;
        let mut fallback_elapsed_ms = 0_u64;
        let mut fallback_lanes = 0_usize;
        if self.request_tokens == 0 && !lanes.is_empty() {
            let mut total_pred = 0_u64;
            let mut sum_tps = 0.0_f64;
            let mut max_pred_ms = 0.0_f64;
            for lane in lanes {
                if lane.last_request_seq > self.wave_start_seq {
                    if let Some(r) = &lane.last_request {
                        if r.tokens_predicted >= 2 && r.predicted_ms >= 1.0 {
                            total_pred += r.tokens_predicted;
                            sum_tps += meter::clamp_display_tps(
                                r.tokens_predicted as f64 / (r.predicted_ms / 1000.0),
                            );
                            if r.predicted_ms > max_pred_ms {
                                max_pred_ms = r.predicted_ms;
                            }
                            fallback_lanes += 1;
                        }
                    }
                }
            }
            if total_pred > 0 {
                self.request_tokens = total_pred;
                fallback_tps = meter::clamp_display_tps(sum_tps);
                fallback_elapsed_ms = max_pred_ms.round() as u64;
                if fallback_lanes > self.peak_wave {
                    self.peak_wave = fallback_lanes;
                }
                if self.req.last_gen_tps <= 0.0 {
                    self.req.last_gen_tps = fallback_tps;
                }
                if fallback_tps > self.request_peak_tps {
                    self.request_peak_tps = fallback_tps;
                }
            }
        }

        // Feed the shared freeze policy the numbers this brain owns; it decides peak vs last.
        self.req.sticky_wave_peak = self.peak_wave;
        if self.request_peak_tps > self.req.peak_gen_tps_request {
            self.req.peak_gen_tps_request = self.request_peak_tps;
        }
        let wave_tokens = self.request_tokens.saturating_sub(self.wave_token_base) as usize;
        self.req.freeze(FreezeInput {
            wave_tokens,
            peak_wave: self.peak_wave,
            wave_start: self.wave_start,
        });
        if self.req.frozen_request_gen_tps <= 0.0 && fallback_tps > 0.0 {
            self.req.frozen_request_gen_tps = fallback_tps;
            self.req.frozen_concurrent_slots = fallback_lanes.max(1);
            self.req.frozen_gen_tps_per_slot =
                meter::per_slot_tps(fallback_tps, fallback_lanes.max(1));
        }
        let gen_elapsed_ms = self
            .wave_start
            .map(|s| s.elapsed().as_millis() as u64)
            .unwrap_or(fallback_elapsed_ms);
        self.session_tokens = self.session_tokens.saturating_add(self.request_tokens);
        self.req.close();
        self.req.request_elapsed_frozen_ms = gen_elapsed_ms;
        self.request_tokens = 0;
        self.last_token_at = None;
        self.request_peak_tps = 0.0;
        self.peak_wave = 0;
        self.wave_start = None;
        self.wave_token_base = 0;
        self.wave_lane_count = 0;
        self.wave_source_ts = None;
        // The stream goes IDLE after the request; carry that into the update instead of leaving
        // the display stuck in PP/TG until the next request starts.
        self.req.phase = InferencePhase::Idle;
        self.engine_state = EngineState::Ready;
    }

    #[cfg(test)]
    fn close_request(&mut self) {
        self.close_request_with_lanes(&[]);
    }

    /// Tokens ÷ wall since the wave clock started. Zero until the whole wave has decoded and the
    /// 500 ms floor has passed — the row-4 rule ("AVG starts when the last lane decodes").
    fn avg_tps(&self, now: Instant) -> f64 {
        let Some(start) = self.wave_start else {
            return 0.0;
        };
        let sample_at = self.last_token_at.unwrap_or(now);
        let elapsed_ms = sample_at.saturating_duration_since(start).as_millis() as u64;
        let wave_tokens = self.request_tokens.saturating_sub(self.wave_token_base);
        if elapsed_ms < MIN_TG_PER_REQUEST_AVG_MS || wave_tokens == 0 {
            return 0.0;
        }
        meter::clamp_display_tps(wave_tokens as f64 / (elapsed_ms as f64 / 1000.0))
    }

    fn fold_lane_pp(&mut self, lane: &crate::engine_events::SlotTelemetry) {
        if lane.phase == "PP" {
            let evaluated = (lane.pp_processed - lane.pp_cache).max(0) as u64;
            if evaluated >= MIN_MEANINGFUL_PP_TOKENS {
                let rate = meter::clamp_display_tps(lane.prefill_tps());
                if rate > 0.0 {
                    self.last_meaningful_pp_tps = rate;
                }
            }
        }
        if let Some(r) = &lane.last_request {
            let sig = (r.tokens_evaluated, r.prompt_ms.to_bits());
            if self.last_folded_req.get(&lane.slot).copied() != Some(sig) {
                self.last_folded_req.insert(lane.slot, sig);
                if r.tokens_evaluated >= MIN_MEANINGFUL_PP_TOKENS {
                    let rate = meter::prefill_tps(r.tokens_evaluated as f64, r.prompt_ms);
                    if rate > 0.0 {
                        self.last_meaningful_pp_tps = rate;
                    }
                }
            }
        }
    }

    fn select_pp_rate(&self, evaluated: u64, raw: f64) -> f64 {
        if evaluated >= MIN_MEANINGFUL_PP_TOKENS && raw > 0.0 {
            raw
        } else if self.last_meaningful_pp_tps > 0.0 {
            self.last_meaningful_pp_tps
        } else {
            raw
        }
    }

    /// Fold one snapshot into the lifecycle and the request-local latches.
    ///
    /// The caller fetches the snapshot once per tick and hands the *same* view to
    /// [`Self::build_update`], so the phase the update is built from cannot differ from the phase
    /// this method just observed.
    fn observe(
        &mut self,
        t: Option<&crate::engine_events::SlotTelemetry>,
        lanes: &[crate::engine_events::SlotTelemetry],
        now: Instant,
    ) {
        let Some(t) = t else {
            // Attach gap or engine gone: hold the last emitted state until the app stops the
            // brain (stop_brain emits the terminal update).
            return;
        };
        if lanes.is_empty() {
            self.fold_lane_pp(t);
        } else {
            for lane in lanes {
                self.fold_lane_pp(lane);
            }
        }
        let phase = stream_phase(&t.phase);
        let busy = lanes.iter().filter(|l| lane_busy(l)).count();

        let (spec_acc_total, spec_draft_total) = (t.spec_accepted_total, t.spec_draft_total);
        if spec_acc_total < self.wave_spec_acc_base || spec_draft_total < self.wave_spec_draft_base {
            self.wave_spec_acc_base = 0;
            self.wave_spec_draft_base = 0;
        }
        if spec_acc_total < self.prev_spec_acc_total || spec_draft_total < self.prev_spec_draft_total {
            self.prev_spec_acc_total = 0;
            self.prev_spec_draft_total = 0;
        }

        // Hard request boundary: a `state: PP` transition bumps the port's epoch. This catches
        // back-to-back requests whose IDLE state can fall between two 25 ms render ticks.
        let epoch = crate::engine_events::request_epoch(self.port);
        let epoch_advanced = epoch != self.request_epoch;
        if epoch_advanced {
            self.request_epoch = epoch;
            if self.req.request_start.is_some() && !self.req.request_closed {
                self.close_request_with_lanes(lanes);
            }
        }

        let open = self.req.request_start.is_some() && !self.req.request_closed;
        if !open {
            if phase == InferencePhase::Idle {
                if epoch_advanced {
                    // A complete wave started and finished between two ticks — anchor its delta
                    // to the previous tick's totals so it never blends with the prior run.
                    self.wave_spec_acc_base = self.prev_spec_acc_total;
                    self.wave_spec_draft_base = self.prev_spec_draft_total;
                }
                self.prev_spec_acc_total = spec_acc_total;
                self.prev_spec_draft_total = spec_draft_total;
                return;
            }
            self.begin_request();
            self.wave_spec_acc_base = self.prev_spec_acc_total;
            self.wave_spec_draft_base = self.prev_spec_draft_total;
            self.wave_start_seq = t.seq;
        }

        self.req.phase = phase;
        if busy > self.peak_wave {
            self.peak_wave = busy;
        }
        if phase != InferencePhase::Idle {
            self.last_active_at = Some(now);
            if phase == InferencePhase::Tg {
                if let Some(ms) = t
                    .t_prefill_end
                    .zip(t.t_request_start)
                    .map(|(end, start)| end.saturating_duration_since(start).as_secs_f64() * 1000.0)
                    .filter(|&ms| ms > 0.0)
                {
                    self.req.prefill_ms = Some(ms);
                }
                if let Some(ms) = t.decode_ttft_ms() {
                    self.req.decode_ttft_ms = Some(ms);
                }
                if let Some(ms) = t.ttft_ms() {
                    self.req.ttft_ms = Some(ms);
                }
            }

            // Tokens this request: summed decoded, monotonic (lanes reset on release).
            // Must be updated BEFORE snapshotting `wave_token_base` so pre-wave ramp tokens
            // are excluded from the steady-state wave average.
            if t.gen_decoded > self.request_tokens {
                self.request_tokens = t.gen_decoded;
                self.last_token_at = Some(now);
            }

            // Latch the wave clock: solo starts at its first token, parallel only when every busy
            // lane has decoded (and resets if a later batch enters PP or more lanes join).
            if self.parallel <= 1 {
                if self.wave_start.is_none() {
                    self.wave_start = t.t_first_token;
                }
            } else if phase == InferencePhase::PP {
                self.wave_start = None;
                self.wave_token_base = 0;
                self.wave_lane_count = 0;
                self.wave_source_ts = None;
                self.request_peak_tps = 0.0;
                self.req.last_gen_tps = 0.0;
                self.req.prefill_ms = None;
                self.req.decode_ttft_ms = None;
                self.req.ttft_ms = None;
            } else if t.wave_ready {
                if let Some(ws) = t.t_wave_start {
                    if self.wave_start.is_none()
                        || Some(ws) > self.wave_source_ts
                        || busy > self.wave_lane_count
                    {
                        self.wave_start = Some(now);
                        self.wave_source_ts = Some(ws);
                        self.wave_token_base = self.request_tokens;
                        self.wave_lane_count = busy;
                        self.request_peak_tps = 0.0;
                        self.req.last_gen_tps = 0.0;
                    }
                }
            }

            let avg = self.avg_tps(now);
            if avg > 0.0 {
                self.req.last_gen_tps = avg;
                let wave_settled = self.peak_wave <= 1
                    || self.wave_start.is_some_and(|start| {
                        self.last_token_at
                            .unwrap_or(now)
                            .saturating_duration_since(start)
                            .as_millis() as u64
                            >= PARALLEL_PEAK_SETTLE_MS
                    });
                if wave_settled && avg > self.request_peak_tps {
                    self.request_peak_tps = avg;
                }
            }
        }

        // Close on the first `request_end` after the engine went idle. The aggregate's
        // all-lanes-closed flag is wrong for a one-lane request on a wide engine, so any lane's
        // end is enough; the phase guard keeps an early-finishing lane from closing the wave.
        let still_open = self.req.request_start.is_some() && !self.req.request_closed;
        let any_closed = lanes.iter().any(|l| l.request_closed);
        let idle_long = self
            .last_active_at
            .map(|t| now.saturating_duration_since(t).as_millis() >= INTER_REQUEST_GAP_HOLD_MS as u128)
            .unwrap_or(false);
        if still_open && phase == InferencePhase::Idle && (any_closed || idle_long) {
            self.close_request_with_lanes(lanes);
        }
        self.prev_spec_acc_total = spec_acc_total;
        self.prev_spec_draft_total = spec_draft_total;
    }

    fn build_update(
        &self,
        t: Option<&crate::engine_events::SlotTelemetry>,
        lanes: &[crate::engine_events::SlotTelemetry],
        now: Instant,
    ) -> FusionUpdate {
        let busy = lanes.iter().filter(|l| lane_busy(l)).count();
        let open = !self.req.request_closed && self.req.request_start.is_some();
        let concurrent = if self.req.request_closed && self.req.frozen_concurrent_slots > 1 {
            self.req.frozen_concurrent_slots
        } else {
            busy.max(self.peak_wave).max(1)
        };
        let parallel_lane = concurrent > 1;

        // Prefill: pipeline-compensated live rate while PP, then the completed request's slot clock.
        let (pp_rate, pp_progress, pp_tokens, pp_total) = match t {
            Some(t) if t.phase == "PP" => {
                let evaluated_u64 = (t.pp_processed - t.pp_cache).max(0) as u64;
                let raw = meter::clamp_display_tps(t.prefill_tps());
                (
                    self.select_pp_rate(evaluated_u64, raw),
                    if t.pp_total > 0 {
                        (t.pp_processed as f64 / t.pp_total as f64).clamp(0.0, 1.0)
                    } else {
                        0.0
                    },
                    t.pp_processed.max(0) as usize,
                    t.pp_total.max(0) as usize,
                )
            }
            Some(t) => {
                let (eval_u64, raw) = t
                    .last_request
                    .as_ref()
                    .map(|r| {
                        (
                            r.tokens_evaluated,
                            meter::prefill_tps(r.tokens_evaluated as f64, r.prompt_ms),
                        )
                    })
                    .unwrap_or((0, 0.0));
                (self.select_pp_rate(eval_u64, raw), 0.0, 0, 0)
            }
            None => (0.0, 0.0, 0, 0),
        };

        let gen_avg = if self.req.request_closed {
            if self.req.frozen_request_gen_tps > 0.0 {
                self.req.frozen_request_gen_tps
            } else {
                self.req.last_gen_tps
            }
        } else if open {
            self.avg_tps(now)
        } else {
            self.req.last_gen_tps
        };
        let parallel_tg_ready =
            self.parallel <= 1 || (self.req.phase != InferencePhase::PP && self.wave_start.is_some());
        let gen_instant = match t {
            Some(t) if open && parallel_tg_ready => meter::clamp_display_tps(t.live_gen_tps()),
            _ => 0.0,
        };

        let (ttft, prefill_ms, decode_ttft) = if self.req.phase == InferencePhase::PP {
            (None, None, None)
        } else {
            match t {
                Some(t) => {
                    let ttft = self.req.ttft_ms.or_else(|| t.ttft_ms());
                    let prefill = self.req.prefill_ms.or_else(|| {
                        t.t_prefill_end
                            .zip(t.t_request_start)
                            .map(|(end, start)| {
                                end.saturating_duration_since(start).as_secs_f64() * 1000.0
                            })
                            .or_else(|| {
                                if self.parallel <= 1 {
                                    t.last_request.as_ref().map(|r| r.prompt_ms)
                                } else {
                                    None
                                }
                            })
                    });
                    let decode = self.req.decode_ttft_ms.or_else(|| t.decode_ttft_ms());
                    (ttft, prefill, decode)
                }
                None => (self.req.ttft_ms, self.req.prefill_ms, self.req.decode_ttft_ms),
            }
        };

        let ctx_per_slot = lanes
            .iter()
            .find_map(|l| (l.n_ctx > 0).then_some(l.n_ctx as usize))
            .unwrap_or_else(|| self.fallback_ctx_per_slot());
        let slot_ctx: Vec<SlotCtxInfo> = lanes
            .iter()
            .map(|l| {
                let fill = lane_fill(l);
                SlotCtxInfo {
                    id: l.slot.max(0) as usize,
                    n_decoded: l.gen_decoded as usize,
                    session_n_decoded: fill,
                    total_tokens_lifetime: fill,
                    is_processing: lane_busy(l),
                    prompt_tokens: l.pp_total.max(0) as usize,
                    prompt_tokens_processed: l.pp_processed.max(0) as usize,
                    prompt_tokens_cache: l.pp_cache.max(0) as usize,
                    n_remain: 0,
                    id_task: None,
                    // The telemetry stream does not carry per-lane spec flags.
                    speculative: false,
                    n_ctx_slot: if l.n_ctx > 0 { l.n_ctx as usize } else { ctx_per_slot },
                    phase: stream_phase(&l.phase),
                    gen_tps: if l.phase == "TG" {
                        meter::clamp_display_tps(l.live_gen_tps())
                    } else {
                        0.0
                    },
                    pp_tps: if l.phase == "PP" {
                        l.prefill_tps()
                    } else {
                        0.0
                    },
                }
            })
            .collect();
        let ctx_used_session = slot_ctx
            .iter()
            .map(|s| s.session_n_decoded)
            .max()
            .unwrap_or(0);
        let ctx_fill_pct = slot_ctx
            .iter()
            .filter(|s| s.n_ctx_slot > 0)
            .map(|s| s.session_n_decoded as f64 / s.n_ctx_slot as f64 * 100.0)
            .fold(0.0_f64, f64::max);

        let (spec_acc, spec_draft, live_spec_acc, live_spec_draft) = t
            .map(|t| {
                (
                    t.spec_accepted_total,
                    t.spec_draft_total,
                    t.live_spec_accepted,
                    t.live_spec_draft,
                )
            })
            .unwrap_or((0, 0, 0, 0));
        let wave_spec_acc = spec_acc.saturating_sub(self.wave_spec_acc_base) + live_spec_acc;
        let wave_spec_draft = spec_draft.saturating_sub(self.wave_spec_draft_base) + live_spec_draft;
        let (spec_rate, spec_acc_last, spec_gen_last) = if wave_spec_draft > 0 {
            (
                Some(wave_spec_acc as f64 / wave_spec_draft as f64),
                Some(wave_spec_acc as usize),
                Some(wave_spec_draft as usize),
            )
        } else {
            (None, None, None)
        };

        let live_tg_lanes = lanes.iter().filter(|l| l.phase == "TG").count();
        let (gen_tps_per_slot, gen_tps_per_slot_instant) = if self.req.request_closed
            && self.req.frozen_gen_tps_per_slot > 0.0
        {
            (
                self.req.frozen_gen_tps_per_slot,
                self.req.frozen_gen_tps_per_slot,
            )
        } else {
            (
                meter::per_slot_tps(gen_avg, concurrent),
                // LIVE /slot divides live system TG by the lanes currently decoding (not peak_wave),
                // so a drain tail with 42/96 slots still active reports true per-slot speed.
                meter::per_slot_tps(gen_instant, live_tg_lanes.max(1)),
            )
        };

        FusionUpdate {
            alias: self.alias.clone(),
            slot_idx: self.slot_idx,
            port: self.port,
            telemetry_source: "sse".to_string(),
            engine_state: self.engine_state.clone(),
            phase: self.req.phase,
            prefill_tps_session: pp_rate,
            // The stream's PP rate is already the steady figure, so LIVE and AVG agree here.
            prefill_tps_instant: pp_rate,
            prefill_progress: pp_progress,
            prefill_tokens: pp_tokens,
            prefill_tokens_total: pp_total,
            gen_tps: gen_avg,
            gen_tps_session: gen_avg,
            gen_tps_instant: gen_instant,
            gen_tokens_per_request_slots: if open && parallel_tg_ready {
                self.request_tokens.saturating_sub(self.wave_token_base) as usize
            } else {
                0
            },
            gen_tokens_per_session: self.session_tokens as usize,
            ctx_used_session,
            ctx_fill_pct,
            ctx_total: self.ctx_total,
            ctx_per_slot,
            request_elapsed_ms: if self.req.request_closed {
                self.req.request_elapsed_frozen_ms
            } else if let Some(start) = self.wave_start {
                now.saturating_duration_since(start).as_millis() as u64
            } else {
                0
            },
            ttft_ms: ttft,
            prefill_ms,
            decode_ttft_ms: decode_ttft,
            slot_ctx,
            parallel: self.parallel,
            unified_kv: self.unified_kv,
            spec_draft_accept_rate: if spec_draft > 0 {
                Some(spec_acc as f64 / spec_draft as f64)
            } else {
                None
            },
            spec_draft_accepted: spec_acc,
            spec_draft_generated: spec_draft,
            spec_draft_accept_rate_last: spec_rate,
            spec_draft_accepted_last: spec_acc_last,
            spec_draft_generated_last: spec_gen_last,
            request_closed: self.req.request_closed,
            meter_lane: if parallel_lane {
                FusionMeterLane::Parallel
            } else {
                FusionMeterLane::Single
            },
            busy_slot_count: busy,
            concurrent_slots: concurrent,
            gen_tps_per_slot,
            gen_tps_per_slot_instant,
            meter_seq: self.meter_seq,
        }
    }

    fn fallback_ctx_per_slot(&self) -> usize {
        let base = if self.unified_kv || self.parallel <= 1 {
            self.ctx_total
        } else {
            (self.ctx_total / self.parallel as usize).max(1)
        };
        if self.slot_ctx_cap > 0 && base > 0 {
            base.min(self.slot_ctx_cap)
        } else {
            base
        }
    }

    fn emit(&mut self, log_hub: &LogHub, update: FusionUpdate) {
        let fp = FusionEmitFingerprint::from_update(&update);
        if self.last_emit_fp.as_ref() == Some(&fp) {
            return;
        }
        self.last_emit_fp = Some(fp);
        self.last_emitted_state = Some(update.engine_state.clone());
        cache_fusion_snapshot(&update);
        log_hub.emit("fusion-update", &update);
    }

    /// Promote LOADING → READY from the launch path's readiness fact (the stream has no event).
    /// Never touches ACTIVE — a request in flight must keep the UI's live belt.
    fn sync_ready(&mut self) {
        if self.engine_state == EngineState::Loading
            && crate::engine_stack::slot_ready(self.slot_idx)
        {
            self.engine_state = EngineState::Ready;
        }
    }

    /// One snapshot for both the lifecycle fold and the update built from it.
    fn stream_view(
        &self,
    ) -> (
        Option<crate::engine_events::SlotTelemetry>,
        Vec<crate::engine_events::SlotTelemetry>,
    ) {
        let lanes = crate::engine_events::lanes(self.port);
        let snapshot = if self.parallel <= 1 {
            crate::engine_events::snapshot(self.port)
        } else {
            crate::engine_events::aggregate(self.port)
        };
        (snapshot, lanes)
    }

    fn should_skip_idle_tick(&self, port_ver: u64) -> bool {
        let req_open = self.req.request_start.is_some() && !self.req.request_closed;
        self.engine_state == EngineState::Ready
            && self.last_emitted_state == Some(EngineState::Ready)
            && !req_open
            && self.req.phase == InferencePhase::Idle
            && self.last_emit_fp.is_some()
            && port_ver == self.last_port_version
    }

    fn tick(&mut self, log_hub: &LogHub) {
        let now = Instant::now();
        self.sync_ready();
        let port_ver = crate::engine_events::port_version(self.port);
        if self.should_skip_idle_tick(port_ver) {
            return;
        }
        self.last_port_version = port_ver;
        let (snapshot, lanes) = self.stream_view();
        self.observe(snapshot.as_ref(), &lanes, now);
        let update = self.build_update(snapshot.as_ref(), &lanes, now);
        self.emit(log_hub, update);
    }

    fn terminal_update(&self) -> FusionUpdate {
        let (snapshot, lanes) = self.stream_view();
        let mut update = self.build_update(snapshot.as_ref(), &lanes, Instant::now());
        update.engine_state = EngineState::Ready;
        update.phase = InferencePhase::Idle;
        update.request_closed = true;
        update
    }

    pub(crate) fn spawn(
        log_hub: LogHub,
        config: FusionConfig,
    ) -> (tokio::task::JoinHandle<()>, tokio_util::sync::CancellationToken) {
        let cancel = tokio_util::sync::CancellationToken::new();
        let cancel_spawn = cancel.clone();
        // JoinHandle (not AbortOnDrop): app exit must cancel+await cleanly.
        let join = tokio::spawn(async move {
            Self::run(log_hub, config, cancel_spawn).await;
        });
        (join, cancel)
    }

    async fn run(
        log_hub: LogHub,
        config: FusionConfig,
        cancel: tokio_util::sync::CancellationToken,
    ) {
        let mut brain = Self::new(&config);
        // Paint the idle glass immediately; the engine is already loaded when this starts.
        let (snapshot, lanes) = brain.stream_view();
        let init = brain.build_update(snapshot.as_ref(), &lanes, Instant::now());
        brain.emit(&log_hub, init);

        let mut current_tick_ms = render_tick_ms();
        let mut tick = tokio::time::interval(Duration::from_millis(current_tick_ms));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = cancel.cancelled() => {
                    if !FUSION_SHUTTING_DOWN.load(std::sync::atomic::Ordering::Acquire)
                        && !crate::app_lifecycle::is_shutting_down()
                    {
                        let term = brain.terminal_update();
                        brain.emit(&log_hub, term);
                    }
                    return;
                }
                _ = tick.tick() => {
                    brain.tick(&log_hub);
                    let next_ms = render_tick_ms();
                    if next_ms != current_tick_ms {
                        current_tick_ms = next_ms;
                        tick = tokio::time::interval(Duration::from_millis(current_tick_ms));
                        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(parallel: i64) -> FusionConfig {
        FusionConfig {
            alias: "sse".into(),
            slot_idx: 0,
            port: 9998,
            ctx_total: 65536,
            parallel,
            unified_kv: true,
            slot_ctx_cap: 0,
        }
    }

    #[test]
    fn pp_progress_fields_are_emitted_during_prefill() {
        // Real frame shapes from the telemetry patch: one PP state, then prompt_progress.
        let port = 9997;
        let mut brain = SseBrain::new(&FusionConfig {
            port,
            parallel: 16,
            ..config(16)
        });
        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":1,\"peak\":1,\"n_ctx\":4096,\"n_ctx_used\":0,\"seq\":1}\n\n",
                "data: {\"type\":\"prompt_progress\",\"slot\":0,\"total\":4096,\"cache\":0,\"processed\":512,\"time_ms\":128.4,\"seq\":2}\n\n",
                "data: {\"type\":\"prompt_progress\",\"slot\":0,\"total\":4096,\"cache\":0,\"processed\":2048,\"time_ms\":401.2,\"seq\":3}\n\n"
            ),
        );

        let t = crate::engine_events::snapshot(port).expect("snapshot");
        let now = Instant::now();
        brain.observe(Some(&t), &[], now);
        let update = brain.build_update(Some(&t), &[], now);

        assert_eq!(update.phase, InferencePhase::PP);
        assert_eq!(update.prefill_tokens, 2048, "processed tokens drive the bar");
        assert_eq!(update.prefill_tokens_total, 4096, "task size must be present");
        assert!(
            (update.prefill_progress - 0.5).abs() < 1e-9,
            "progress = processed / total, got {}",
            update.prefill_progress
        );
        assert!(
            update.prefill_tps_session > 0.0,
            "the PP hero rate comes from the same frame"
        );
    }

    #[test]
    fn stream_phase_maps_wait_to_idle() {
        assert_eq!(stream_phase("PP"), InferencePhase::PP);
        assert_eq!(stream_phase("TG"), InferencePhase::Tg);
        assert_eq!(stream_phase("IDLE"), InferencePhase::Idle);
        assert_eq!(stream_phase("WAIT"), InferencePhase::Idle);
        assert_eq!(stream_phase(""), InferencePhase::Idle);
    }

    #[test]
    fn wave_avg_needs_the_last_lane_and_the_floor() {
        let mut brain = SseBrain::new(&config(16));
        brain.begin_request();
        brain.request_tokens = 4000;
        // No wave clock yet: the last lane has not decoded.
        assert_eq!(brain.avg_tps(Instant::now()), 0.0);
        // Wave open, but under the 500 ms floor: still zero.
        brain.wave_start = Some(Instant::now());
        assert_eq!(brain.avg_tps(Instant::now()), 0.0);
        // Past the floor: tokens ÷ wall since the last-lane start.
        brain.wave_start = Some(Instant::now() - Duration::from_millis(2000));
        let tps = brain.avg_tps(Instant::now());
        assert!((tps - 2000.0).abs() < 100.0, "got {tps}");
    }

    #[test]
    fn solo_close_pins_last_gen_and_parallel_close_pins_peak() {
        // Solo: the pin is the live rate.
        let mut solo = SseBrain::new(&config(1));
        solo.begin_request();
        solo.request_tokens = 4096;
        solo.req.last_gen_tps = 640.0;
        solo.close_request();
        assert_eq!(solo.req.frozen_request_gen_tps, 640.0);
        assert!(solo.req.request_closed);
        assert_eq!(solo.engine_state, EngineState::Ready);

        // Parallel: the wave peak wins over the drained last value.
        let mut par = SseBrain::new(&config(16));
        par.begin_request();
        par.request_tokens = 32000;
        par.peak_wave = 16;
        par.request_peak_tps = 1720.0;
        par.req.last_gen_tps = 1400.0;
        par.close_request();
        assert_eq!(par.req.frozen_request_gen_tps, 1720.0);
        assert_eq!(par.req.frozen_concurrent_slots, 16);
    }

    #[test]
    fn gen_tokens_session_accumulates_once_per_request() {
        let mut brain = SseBrain::new(&config(1));
        brain.begin_request();
        brain.request_tokens = 1000;
        brain.close_request();
        brain.begin_request();
        brain.request_tokens = 500;
        brain.close_request();
        assert_eq!(brain.session_tokens, 1500);
    }

    #[test]
    fn wave_avg_excludes_prefill_ramp_tokens() {
        let mut brain = SseBrain::new(&config(32));
        brain.begin_request();
        brain.wave_start = Some(Instant::now() - Duration::from_millis(1000));
        brain.wave_token_base = 318;
        brain.request_tokens = 318 + 866;
        let tps = brain.avg_tps(Instant::now());
        assert!((tps - 866.0).abs() < 40.0, "expected ~866, got {tps}");
    }

    #[test]
    fn parallel_pp_ramp_gates_live_tg_and_resets_premature_wave_start() {
        let port = 9996;
        let mut brain = SseBrain::new(&FusionConfig {
            port,
            parallel: 32,
            ..config(32)
        });
        let now = Instant::now();
        // Batch 1 (slot 0) finishes PP and decodes while slot 1 is still in PP.
        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":1,\"peak\":1,\"n_ctx\":2048,\"n_ctx_used\":0,\"seq\":1}\n\n",
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"TG\",\"busy\":1,\"peak\":1,\"n_ctx\":2048,\"n_ctx_used\":625,\"seq\":2}\n\n",
                "data: {\"type\":\"gen_progress\",\"slot\":0,\"decoded\":1,\"gen_ms\":50.0,\"tps\":20.0,\"seq\":3}\n\n",
                "data: {\"type\":\"state\",\"slot\":1,\"phase\":\"PP\",\"busy\":2,\"peak\":2,\"n_ctx\":2048,\"n_ctx_used\":0,\"seq\":4}\n\n"
            ),
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, now);
        let u = brain.build_update(snap.as_ref(), &lanes, now);
        assert_eq!(u.phase, InferencePhase::PP);
        assert_eq!(u.gen_tps_instant, 0.0, "ramp TG must not leak during PP");
        assert_eq!(u.gen_tokens_per_request_slots, 0);
        assert_eq!(u.request_elapsed_ms, 0, "TIME must stay 0 during PP ramp");
        assert!(brain.wave_start.is_none());
    }

    #[test]
    fn slot_ctx_exposes_simultaneous_tg_and_pp_lanes_with_cache() {
        let port = 9995;
        let mut brain = SseBrain::new(&FusionConfig {
            port,
            parallel: 4,
            ..config(4)
        });
        let now = Instant::now();
        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":1,\"peak\":1,\"n_ctx\":102400,\"n_ctx_used\":0,\"seq\":1}\n\n",
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"TG\",\"busy\":1,\"peak\":1,\"n_ctx\":102400,\"n_ctx_used\":1024,\"seq\":2}\n\n",
                "data: {\"type\":\"gen_progress\",\"slot\":0,\"decoded\":16,\"gen_ms\":100.0,\"tps\":160.0,\"seq\":3}\n\n",
                "data: {\"type\":\"state\",\"slot\":1,\"phase\":\"PP\",\"busy\":2,\"peak\":2,\"n_ctx\":102400,\"n_ctx_used\":0,\"seq\":4}\n\n",
                "data: {\"type\":\"prompt_progress\",\"slot\":1,\"total\":12400,\"cache\":10400,\"processed\":10900,\"time_ms\":250.0,\"seq\":5}\n\n",
                "data: {\"type\":\"prompt_progress\",\"slot\":1,\"total\":12400,\"cache\":10400,\"processed\":11400,\"time_ms\":500.0,\"seq\":6}\n\n"
            ),
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, now);
        let u = brain.build_update(snap.as_ref(), &lanes, now);

        let s0 = u.slot_ctx.iter().find(|s| s.id == 0).expect("slot 0");
        let s1 = u.slot_ctx.iter().find(|s| s.id == 1).expect("slot 1");
        assert_eq!(s0.phase, InferencePhase::Tg);
        assert!(s0.gen_tps > 0.0, "decoding slot must report gen_tps");
        assert_eq!(s0.pp_tps, 0.0);

        assert_eq!(s1.phase, InferencePhase::PP);
        assert!(s1.pp_tps > 0.0, "prefilling slot must report pp_tps");
        assert_eq!(s1.pp_tps as u64, 2000);
        assert_eq!(s1.prompt_tokens_cache, 10400);
        assert_eq!(s1.gen_tps, 0.0);
    }

    #[test]
    fn small_prefill_holds_last_meaningful_pp_rate() {
        let port = 9994;
        let mut brain = SseBrain::new(&FusionConfig {
            port,
            parallel: 1,
            ..config(1)
        });
        let now = Instant::now();
        // Meaningful 4096-token prefill (~2100 tok/s).
        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":1,\"peak\":1,\"n_ctx\":32768,\"n_ctx_used\":0,\"seq\":1}\n\n",
                "data: {\"type\":\"prompt_progress\",\"slot\":0,\"total\":4096,\"cache\":0,\"processed\":4096,\"time_ms\":2000.0,\"seq\":2}\n\n",
                "data: {\"type\":\"request_end\",\"slot\":0,\"task\":1,\"prompt_ms\":2000.0,\"predicted_ms\":500.0,\"tokens_evaluated\":4096,\"tokens_predicted\":32,\"cache_hit_tokens\":0,\"spec_accepted\":0,\"spec_draft\":0,\"lib_prompt_ms\":1950.0,\"lib_tokens_evaluated\":4096,\"seq\":3}\n\n",
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"IDLE\",\"busy\":0,\"peak\":1,\"n_ctx\":32768,\"n_ctx_used\":4128,\"seq\":4}\n\n"
            ),
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, now);
        let first = brain.build_update(snap.as_ref(), &lanes, now);
        assert!(first.prefill_tps_session > 2000.0, "got {}", first.prefill_tps_session);

        // Tiny cached tool-call turn: only 50 new tokens in 250 ms (~250 tok/s raw).
        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":1,\"peak\":1,\"n_ctx\":32768,\"n_ctx_used\":0,\"seq\":5}\n\n",
                "data: {\"type\":\"prompt_progress\",\"slot\":0,\"total\":40000,\"cache\":39950,\"processed\":40000,\"time_ms\":250.0,\"seq\":6}\n\n"
            ),
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, now + Duration::from_secs(1));
        let during_small_pp = brain.build_update(snap.as_ref(), &lanes, now + Duration::from_secs(1));
        assert_eq!(during_small_pp.prefill_tps_session, first.prefill_tps_session);
        assert_eq!(during_small_pp.prefill_tokens, 40000);
        assert!((during_small_pp.prefill_progress - 1.0).abs() < 1e-9);

        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"request_end\",\"slot\":0,\"task\":2,\"prompt_ms\":250.0,\"predicted_ms\":100.0,\"tokens_evaluated\":50,\"tokens_predicted\":10,\"cache_hit_tokens\":39950,\"spec_accepted\":0,\"spec_draft\":0,\"lib_prompt_ms\":200.0,\"lib_tokens_evaluated\":50,\"seq\":7}\n\n",
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"IDLE\",\"busy\":0,\"peak\":1,\"n_ctx\":32768,\"n_ctx_used\":40010,\"seq\":8}\n\n"
            ),
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, now + Duration::from_secs(2));
        let after_small_pp = brain.build_update(snap.as_ref(), &lanes, now + Duration::from_secs(2));
        assert_eq!(after_small_pp.prefill_tps_session, first.prefill_tps_session);
    }

    #[test]
    fn cold_engine_small_prefill_falls_back_to_raw_rate() {
        let port = 9993;
        let mut brain = SseBrain::new(&FusionConfig {
            port,
            parallel: 1,
            ..config(1)
        });
        let now = Instant::now();
        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":1,\"peak\":1,\"n_ctx\":32768,\"n_ctx_used\":0,\"seq\":1}\n\n",
                "data: {\"type\":\"prompt_progress\",\"slot\":0,\"total\":128,\"cache\":0,\"processed\":128,\"time_ms\":150.0,\"seq\":2}\n\n"
            ),
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, now);
        let u = brain.build_update(snap.as_ref(), &lanes, now);
        assert!(u.prefill_tps_session > 0.0, "cold engine should still show raw rate");
    }

    #[test]
    fn loading_to_ready_promotion_is_never_suppressed_by_idle_fast_path() {
        let port = 9992;
        let mut brain = SseBrain::new(&FusionConfig {
            port,
            parallel: 1,
            ..config(1)
        });
        brain.engine_state = EngineState::Loading;

        // Simulate initial emit + a Loading tick syncing last_port_version.
        let now = Instant::now();
        let (snap, lanes) = brain.stream_view();
        let init = brain.build_update(snap.as_ref(), &lanes, now);
        brain.last_emit_fp = Some(FusionEmitFingerprint::from_update(&init));
        brain.last_emitted_state = Some(EngineState::Loading);
        let port_ver = crate::engine_events::port_version(port);
        brain.last_port_version = port_ver;

        // Loading → Ready promotion happens with no new SSE frame (same port_ver).
        brain.engine_state = EngineState::Ready;
        assert!(
            !brain.should_skip_idle_tick(port_ver),
            "Ready transition must emit before idle fast-path engages"
        );

        // Once Ready has been emitted and no new SSE event arrived, idle ticks are skipped.
        let ready = brain.build_update(snap.as_ref(), &lanes, now);
        brain.last_emit_fp = Some(FusionEmitFingerprint::from_update(&ready));
        brain.last_emitted_state = Some(EngineState::Ready);
        assert!(brain.should_skip_idle_tick(port_ver));

        // Any subsequent port_version bump immediately wakes the brain.
        assert!(!brain.should_skip_idle_tick(port_ver.wrapping_add(1)));
    }

    #[test]
    fn spec_accept_resets_per_wave_and_sums_parallel_lanes_without_bleeding_prior_runs() {
        let port = 9991;
        let mut brain = SseBrain::new(&FusionConfig {
            port,
            parallel: 2,
            ..config(2)
        });
        let now = Instant::now();

        // Run 1 (JSON): 90% acceptance (900/1000) across 2 parallel lanes.
        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":1,\"peak\":1,\"n_ctx\":32768,\"n_ctx_used\":0,\"seq\":1}\n\n",
                "data: {\"type\":\"state\",\"slot\":1,\"phase\":\"PP\",\"busy\":2,\"peak\":2,\"n_ctx\":32768,\"n_ctx_used\":0,\"seq\":2}\n\n"
            ),
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, now);
        let during_r1 = brain.build_update(snap.as_ref(), &lanes, now);
        assert_eq!(during_r1.spec_draft_accept_rate_last, None);

        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"request_end\",\"slot\":0,\"task\":1,\"prompt_ms\":100.0,\"predicted_ms\":500.0,\"tokens_evaluated\":512,\"tokens_predicted\":512,\"cache_hit_tokens\":0,\"spec_accepted\":450,\"spec_draft\":500,\"lib_prompt_ms\":90.0,\"lib_tokens_evaluated\":512,\"seq\":3}\n\n",
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"IDLE\",\"busy\":1,\"peak\":2,\"n_ctx\":32768,\"n_ctx_used\":1024,\"seq\":4}\n\n",
                "data: {\"type\":\"request_end\",\"slot\":1,\"task\":2,\"prompt_ms\":100.0,\"predicted_ms\":500.0,\"tokens_evaluated\":512,\"tokens_predicted\":512,\"cache_hit_tokens\":0,\"spec_accepted\":450,\"spec_draft\":500,\"lib_prompt_ms\":90.0,\"lib_tokens_evaluated\":512,\"seq\":5}\n\n",
                "data: {\"type\":\"state\",\"slot\":1,\"phase\":\"IDLE\",\"busy\":0,\"peak\":2,\"n_ctx\":32768,\"n_ctx_used\":1024,\"seq\":6}\n\n"
            ),
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, now + Duration::from_secs(1));
        let after_r1 = brain.build_update(snap.as_ref(), &lanes, now + Duration::from_secs(1));
        assert!((after_r1.spec_draft_accept_rate_last.unwrap() - 0.9).abs() < 1e-9);
        assert_eq!(after_r1.spec_draft_accepted_last, Some(900));
        assert_eq!(after_r1.spec_draft_generated_last, Some(1000));

        // Run 2 (Prose) starts: per-run acceptance resets immediately instead of holding 90%.
        crate::engine_events::ingest_for_test(
            port,
            "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":1,\"peak\":1,\"n_ctx\":32768,\"n_ctx_used\":0,\"seq\":7}\n\n",
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, now + Duration::from_secs(2));
        let during_r2 = brain.build_update(snap.as_ref(), &lanes, now + Duration::from_secs(2));
        assert_eq!(during_r2.spec_draft_accept_rate_last, None);
        assert_eq!(during_r2.spec_draft_accepted_last, None);
        assert_eq!(during_r2.spec_draft_generated_last, None);

        // Run 2 finishes at 40% (400/1000): must report 40%, never blended 65%.
        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"request_end\",\"slot\":0,\"task\":3,\"prompt_ms\":100.0,\"predicted_ms\":500.0,\"tokens_evaluated\":512,\"tokens_predicted\":512,\"cache_hit_tokens\":0,\"spec_accepted\":400,\"spec_draft\":1000,\"lib_prompt_ms\":90.0,\"lib_tokens_evaluated\":512,\"seq\":8}\n\n",
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"IDLE\",\"busy\":0,\"peak\":1,\"n_ctx\":32768,\"n_ctx_used\":1024,\"seq\":9}\n\n"
            ),
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, now + Duration::from_secs(3));
        let after_r2 = brain.build_update(snap.as_ref(), &lanes, now + Duration::from_secs(3));
        assert!((after_r2.spec_draft_accept_rate_last.unwrap() - 0.4).abs() < 1e-9);
        assert_eq!(after_r2.spec_draft_accepted_last, Some(400));
        assert_eq!(after_r2.spec_draft_generated_last, Some(1000));
        // Session totals remain intact for tooltip/archive inspection.
        assert_eq!(after_r2.spec_draft_accepted, 1300);
        assert_eq!(after_r2.spec_draft_generated, 2000);

        // Fast Run 3 starts and finishes between two ticks at 25% (100/400): must still isolate.
        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":1,\"peak\":1,\"n_ctx\":32768,\"n_ctx_used\":0,\"seq\":10}\n\n",
                "data: {\"type\":\"request_end\",\"slot\":0,\"task\":4,\"prompt_ms\":10.0,\"predicted_ms\":20.0,\"tokens_evaluated\":64,\"tokens_predicted\":128,\"cache_hit_tokens\":0,\"spec_accepted\":100,\"spec_draft\":400,\"lib_prompt_ms\":10.0,\"lib_tokens_evaluated\":64,\"seq\":11}\n\n",
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"IDLE\",\"busy\":0,\"peak\":1,\"n_ctx\":32768,\"n_ctx_used\":192,\"seq\":12}\n\n"
            ),
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, now + Duration::from_secs(4));
        let after_r3 = brain.build_update(snap.as_ref(), &lanes, now + Duration::from_secs(4));
        assert!((after_r3.spec_draft_accept_rate_last.unwrap() - 0.25).abs() < 1e-9);
        assert_eq!(after_r3.spec_draft_accepted_last, Some(100));
        assert_eq!(after_r3.spec_draft_generated_last, Some(400));
    }

    #[test]
    fn spec_accept_streams_live_from_gen_progress_and_avoids_double_count_on_parallel_drain() {
        let port = 9990;
        let mut brain = SseBrain::new(&FusionConfig {
            port,
            parallel: 2,
            ..config(2)
        });
        let now = Instant::now();

        // Both lanes enter TG and report live speculative counters via gen_progress.
        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":1,\"peak\":1,\"n_ctx\":32768,\"n_ctx_used\":0,\"seq\":1}\n\n",
                "data: {\"type\":\"state\",\"slot\":1,\"phase\":\"PP\",\"busy\":2,\"peak\":2,\"n_ctx\":32768,\"n_ctx_used\":0,\"seq\":2}\n\n",
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"TG\",\"busy\":2,\"peak\":2,\"n_ctx\":32768,\"n_ctx_used\":512,\"seq\":3}\n\n",
                "data: {\"type\":\"state\",\"slot\":1,\"phase\":\"TG\",\"busy\":2,\"peak\":2,\"n_ctx\":32768,\"n_ctx_used\":512,\"seq\":4}\n\n",
                "data: {\"type\":\"gen_progress\",\"slot\":0,\"decoded\":64,\"gen_ms\":100.0,\"tps\":640.0,\"spec_accepted\":40,\"spec_draft\":50,\"seq\":5}\n\n",
                "data: {\"type\":\"gen_progress\",\"slot\":1,\"decoded\":64,\"gen_ms\":100.0,\"tps\":640.0,\"spec_accepted\":30,\"spec_draft\":50,\"seq\":6}\n\n"
            ),
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, now);
        let live = brain.build_update(snap.as_ref(), &lanes, now);
        assert!((live.spec_draft_accept_rate_last.unwrap() - 0.7).abs() < 1e-9);
        assert_eq!(live.spec_draft_accepted_last, Some(70));
        assert_eq!(live.spec_draft_generated_last, Some(100));

        // Slot 0 finishes (request_end: 80/100) while Slot 1 is still decoding (live: 60/100).
        // Combined wave must be exact 140/200 (0.70) with zero double-counting of slot 0.
        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"request_end\",\"slot\":0,\"task\":1,\"prompt_ms\":50.0,\"predicted_ms\":200.0,\"tokens_evaluated\":512,\"tokens_predicted\":128,\"cache_hit_tokens\":0,\"spec_accepted\":80,\"spec_draft\":100,\"lib_prompt_ms\":45.0,\"lib_tokens_evaluated\":512,\"seq\":7}\n\n",
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"IDLE\",\"busy\":1,\"peak\":2,\"n_ctx\":32768,\"n_ctx_used\":640,\"seq\":8}\n\n",
                "data: {\"type\":\"gen_progress\",\"slot\":1,\"decoded\":100,\"gen_ms\":180.0,\"tps\":555.0,\"spec_accepted\":60,\"spec_draft\":100,\"seq\":9}\n\n"
            ),
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, now + Duration::from_millis(200));
        let mid_drain = brain.build_update(snap.as_ref(), &lanes, now + Duration::from_millis(200));
        assert!((mid_drain.spec_draft_accept_rate_last.unwrap() - 0.7).abs() < 1e-9);
        assert_eq!(mid_drain.spec_draft_accepted_last, Some(140));
        assert_eq!(mid_drain.spec_draft_generated_last, Some(200));

        // Slot 1 finishes (request_end: 70/100) -> final wave is 150/200 (0.75).
        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"request_end\",\"slot\":1,\"task\":2,\"prompt_ms\":50.0,\"predicted_ms\":220.0,\"tokens_evaluated\":512,\"tokens_predicted\":128,\"cache_hit_tokens\":0,\"spec_accepted\":70,\"spec_draft\":100,\"lib_prompt_ms\":45.0,\"lib_tokens_evaluated\":512,\"seq\":10}\n\n",
                "data: {\"type\":\"state\",\"slot\":1,\"phase\":\"IDLE\",\"busy\":0,\"peak\":2,\"n_ctx\":32768,\"n_ctx_used\":640,\"seq\":11}\n\n"
            ),
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, now + Duration::from_millis(400));
        let done = brain.build_update(snap.as_ref(), &lanes, now + Duration::from_millis(400));
        assert!((done.spec_draft_accept_rate_last.unwrap() - 0.75).abs() < 1e-9);
        assert_eq!(done.spec_draft_accepted_last, Some(150));
        assert_eq!(done.spec_draft_generated_last, Some(200));
    }

    #[test]
    fn min_mode_without_gen_progress_recovers_exact_final_tg_and_spec_from_request_end() {
        let port = 9989;
        let mut brain = SseBrain::new(&FusionConfig {
            port,
            parallel: 1,
            ..config(1)
        });
        let now = Instant::now();

        // MIN mode: PP -> TG -> request_end -> IDLE with zero gen_progress frames in between.
        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":1,\"peak\":1,\"n_ctx\":32768,\"n_ctx_used\":0,\"seq\":1}\n\n",
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"TG\",\"busy\":1,\"peak\":1,\"n_ctx\":32768,\"n_ctx_used\":512,\"seq\":2}\n\n"
            ),
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, now);

        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"request_end\",\"slot\":0,\"task\":1,\"prompt_ms\":50.0,\"predicted_ms\":2000.0,\"tokens_evaluated\":512,\"tokens_predicted\":512,\"cache_hit_tokens\":0,\"spec_accepted\":320,\"spec_draft\":400,\"lib_prompt_ms\":45.0,\"lib_tokens_evaluated\":512,\"seq\":3}\n\n",
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"IDLE\",\"busy\":0,\"peak\":1,\"n_ctx\":32768,\"n_ctx_used\":1024,\"seq\":4}\n\n"
            ),
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, now + Duration::from_secs(2));
        let done = brain.build_update(snap.as_ref(), &lanes, now + Duration::from_secs(2));
        assert!((done.gen_tps - 256.0).abs() < 1e-6, "got {}", done.gen_tps);
        assert_eq!(done.request_elapsed_ms, 2000);
        assert_eq!(done.gen_tokens_per_session, 512);
        assert!((done.spec_draft_accept_rate_last.unwrap() - 0.8).abs() < 1e-9);
    }

    #[test]
    fn solo_request_on_wide_engine_uses_single_meter_lane() {
        let port = 9988;
        let mut brain = SseBrain::new(&FusionConfig {
            port,
            parallel: 128,
            ..config(128)
        });
        let now = Instant::now();
        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":1,\"peak\":1,\"n_ctx\":2048,\"n_ctx_used\":0,\"seq\":1}\n\n",
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"TG\",\"busy\":1,\"peak\":1,\"n_ctx\":2048,\"n_ctx_used\":512,\"seq\":2}\n\n",
                "data: {\"type\":\"gen_progress\",\"slot\":0,\"decoded\":64,\"gen_ms\":200.0,\"tps\":320.0,\"seq\":3}\n\n"
            ),
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, now);
        let live = brain.build_update(snap.as_ref(), &lanes, now);
        assert_eq!(live.meter_lane, FusionMeterLane::Single);
        assert_eq!(live.concurrent_slots, 1);

        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"request_end\",\"slot\":0,\"task\":1,\"prompt_ms\":50.0,\"predicted_ms\":1000.0,\"tokens_evaluated\":512,\"tokens_predicted\":320,\"cache_hit_tokens\":0,\"spec_accepted\":0,\"spec_draft\":0,\"lib_prompt_ms\":45.0,\"lib_tokens_evaluated\":512,\"seq\":4}\n\n",
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"IDLE\",\"busy\":0,\"peak\":1,\"n_ctx\":2048,\"n_ctx_used\":832,\"seq\":5}\n\n"
            ),
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, now + Duration::from_secs(1));
        let closed = brain.build_update(snap.as_ref(), &lanes, now + Duration::from_secs(1));
        assert_eq!(closed.meter_lane, FusionMeterLane::Single);
        assert_eq!(closed.concurrent_slots, 1);
    }

    #[test]
    fn wave_request_tokens_reported_exclude_pre_wave_base() {
        let mut brain = SseBrain::new(&config(32));
        brain.begin_request();
        brain.req.phase = InferencePhase::Tg;
        let now = Instant::now();
        brain.wave_start = Some(now - Duration::from_millis(2000));
        brain.wave_token_base = 500;
        brain.request_tokens = 2500;
        brain.last_token_at = Some(now);
        let u = brain.build_update(None, &[], now);
        assert_eq!(u.gen_tokens_per_request_slots, 2000);
        let expected_avg = u.gen_tokens_per_request_slots as f64 / (u.request_elapsed_ms as f64 / 1000.0);
        assert!((u.gen_tps - expected_avg).abs() < 20.0, "TOK/TIME ({expected_avg}) must match AVG ({})", u.gen_tps);
    }

    #[test]
    fn min_mode_prefill_only_request_end_does_not_latch_bogus_tg() {
        let port = 9987;
        let mut brain = SseBrain::new(&FusionConfig {
            port,
            parallel: 8,
            ..config(8)
        });
        let now = Instant::now();
        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":1,\"peak\":1,\"n_ctx\":4096,\"n_ctx_used\":0,\"seq\":1}\n\n",
                "data: {\"type\":\"request_end\",\"slot\":0,\"task\":1,\"prompt_ms\":120.0,\"predicted_ms\":0.05,\"tokens_evaluated\":512,\"tokens_predicted\":1,\"cache_hit_tokens\":0,\"spec_accepted\":0,\"spec_draft\":0,\"lib_prompt_ms\":115.0,\"lib_tokens_evaluated\":512,\"seq\":2}\n\n",
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"IDLE\",\"busy\":0,\"peak\":1,\"n_ctx\":4096,\"n_ctx_used\":512,\"seq\":3}\n\n"
            ),
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, now);
        let u = brain.build_update(snap.as_ref(), &lanes, now);
        assert_eq!(u.gen_tps, 0.0, "n_predict=0 throwaway token must not fabricate TG");
    }

    #[test]
    fn parallel_peak_tps_waits_for_settle_window_before_latching() {
        let port = 9986;
        let mut brain = SseBrain::new(&FusionConfig {
            port,
            parallel: 8,
            ..config(8)
        });
        let t0 = Instant::now();
        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"TG\",\"busy\":2,\"peak\":2,\"n_ctx\":4096,\"n_ctx_used\":512,\"seq\":1}\n\n",
                "data: {\"type\":\"state\",\"slot\":1,\"phase\":\"TG\",\"busy\":2,\"peak\":2,\"n_ctx\":4096,\"n_ctx_used\":512,\"seq\":2}\n\n",
                "data: {\"type\":\"gen_progress\",\"slot\":0,\"decoded\":10,\"gen_ms\":50.0,\"tps\":200.0,\"seq\":3}\n\n",
                "data: {\"type\":\"gen_progress\",\"slot\":1,\"decoded\":10,\"gen_ms\":50.0,\"tps\":200.0,\"seq\":4}\n\n"
            ),
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, t0);
        assert!(brain.wave_start.is_some());

        // Early 600 ms flush spikes to ~5000 tok/s: must update last_gen_tps but NOT request_peak_tps.
        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"gen_progress\",\"slot\":0,\"decoded\":1510,\"gen_ms\":600.0,\"tps\":2500.0,\"seq\":5}\n\n",
                "data: {\"type\":\"gen_progress\",\"slot\":1,\"decoded\":1510,\"gen_ms\":600.0,\"tps\":2500.0,\"seq\":6}\n\n"
            ),
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, t0 + Duration::from_millis(600));
        assert!(brain.req.last_gen_tps > 4000.0);
        assert_eq!(brain.request_peak_tps, 0.0, "early <1s spike must not latch peak");

        // At 1500 ms steady-state (~3000 tok/s): peak now latches the steady rate.
        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"gen_progress\",\"slot\":0,\"decoded\":2260,\"gen_ms\":1500.0,\"tps\":1500.0,\"seq\":7}\n\n",
                "data: {\"type\":\"gen_progress\",\"slot\":1,\"decoded\":2260,\"gen_ms\":1500.0,\"tps\":1500.0,\"seq\":8}\n\n"
            ),
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, t0 + Duration::from_millis(1500));
        assert!((brain.request_peak_tps - 3000.0).abs() < 50.0, "got {}", brain.request_peak_tps);
    }

    #[test]
    fn idle_slot_fill_tracks_n_ctx_used_across_fast_phase1_and_bulk_erase() {
        let port = 9985;
        let mut brain = SseBrain::new(&FusionConfig {
            port,
            parallel: 8,
            ..config(8)
        });
        let t0 = Instant::now();

        // Slot 0 finishes a fast Phase 1 prefill between ticks (PP -> IDLE with n_ctx_used=512)
        // while Slot 1 is still mid-PP (pp_processed=256).
        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"PP\",\"busy\":1,\"peak\":1,\"n_ctx\":2048,\"n_ctx_used\":0,\"seq\":1}\n\n",
                "data: {\"type\":\"prompt_progress\",\"slot\":0,\"total\":512,\"cache\":0,\"processed\":512,\"time_ms\":30.0,\"seq\":2}\n\n",
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"IDLE\",\"busy\":0,\"peak\":1,\"n_ctx\":2048,\"n_ctx_used\":512,\"seq\":3}\n\n",
                "data: {\"type\":\"state\",\"slot\":1,\"phase\":\"PP\",\"busy\":1,\"peak\":1,\"n_ctx\":2048,\"n_ctx_used\":0,\"seq\":4}\n\n",
                "data: {\"type\":\"prompt_progress\",\"slot\":1,\"total\":512,\"cache\":0,\"processed\":256,\"time_ms\":15.0,\"seq\":5}\n\n"
            ),
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, t0);
        let u = brain.build_update(snap.as_ref(), &lanes, t0);
        let s0 = u.slot_ctx.iter().find(|s| s.id == 0).expect("slot 0");
        let s1 = u.slot_ctx.iter().find(|s| s.id == 1).expect("slot 1");
        assert_eq!(s0.session_n_decoded, 512, "completed Phase 1 slot must keep its KV bar");
        assert_eq!(s1.session_n_decoded, 256, "active PP slot tracks live pp_processed");

        // Slot 1 finishes and then bulk SLOT_ERASE emits IDLE with n_ctx_used=0 on all slots.
        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"state\",\"slot\":1,\"phase\":\"IDLE\",\"busy\":0,\"peak\":1,\"n_ctx\":2048,\"n_ctx_used\":512,\"seq\":6}\n\n",
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"IDLE\",\"busy\":0,\"peak\":1,\"n_ctx\":2048,\"n_ctx_used\":0,\"seq\":7}\n\n",
                "data: {\"type\":\"state\",\"slot\":1,\"phase\":\"IDLE\",\"busy\":0,\"peak\":1,\"n_ctx\":2048,\"n_ctx_used\":0,\"seq\":8}\n\n"
            ),
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, t0 + Duration::from_millis(50));
        let cleared = brain.build_update(snap.as_ref(), &lanes, t0 + Duration::from_millis(50));
        assert_eq!(cleared.ctx_used_session, 0, "bulk erase must drop all slot bars to 0");
        assert!(cleared.slot_ctx.iter().all(|s| s.session_n_decoded == 0));
    }

    #[test]
    fn live_per_slot_divides_by_active_tg_lanes_during_drain() {
        let port = 9984;
        let mut brain = SseBrain::new(&FusionConfig {
            port,
            parallel: 4,
            ..config(4)
        });
        let t0 = Instant::now();
        // 4 slots start TG in lockstep, setting peak_wave = 4.
        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"TG\",\"busy\":4,\"peak\":4,\"n_ctx\":4096,\"n_ctx_used\":512,\"seq\":1}\n\n",
                "data: {\"type\":\"state\",\"slot\":1,\"phase\":\"TG\",\"busy\":4,\"peak\":4,\"n_ctx\":4096,\"n_ctx_used\":512,\"seq\":2}\n\n",
                "data: {\"type\":\"state\",\"slot\":2,\"phase\":\"TG\",\"busy\":4,\"peak\":4,\"n_ctx\":4096,\"n_ctx_used\":512,\"seq\":3}\n\n",
                "data: {\"type\":\"state\",\"slot\":3,\"phase\":\"TG\",\"busy\":4,\"peak\":4,\"n_ctx\":4096,\"n_ctx_used\":512,\"seq\":4}\n\n",
                "data: {\"type\":\"gen_progress\",\"slot\":0,\"decoded\":50,\"gen_ms\":500.0,\"tps\":100.0,\"seq\":5}\n\n",
                "data: {\"type\":\"gen_progress\",\"slot\":1,\"decoded\":50,\"gen_ms\":500.0,\"tps\":100.0,\"seq\":6}\n\n",
                "data: {\"type\":\"gen_progress\",\"slot\":2,\"decoded\":50,\"gen_ms\":500.0,\"tps\":100.0,\"seq\":7}\n\n",
                "data: {\"type\":\"gen_progress\",\"slot\":3,\"decoded\":50,\"gen_ms\":500.0,\"tps\":100.0,\"seq\":8}\n\n"
            ),
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, t0);

        // Drain: 2 slots finish (IDLE), 2 slots still decode at 50 tok/s each (100 tok/s live).
        crate::engine_events::ingest_for_test(
            port,
            concat!(
                "data: {\"type\":\"state\",\"slot\":0,\"phase\":\"IDLE\",\"busy\":2,\"peak\":4,\"n_ctx\":4096,\"n_ctx_used\":768,\"seq\":9}\n\n",
                "data: {\"type\":\"state\",\"slot\":1,\"phase\":\"IDLE\",\"busy\":2,\"peak\":4,\"n_ctx\":4096,\"n_ctx_used\":768,\"seq\":10}\n\n",
                "data: {\"type\":\"gen_progress\",\"slot\":2,\"decoded\":75,\"gen_ms\":1000.0,\"tps\":50.0,\"seq\":11}\n\n",
                "data: {\"type\":\"gen_progress\",\"slot\":3,\"decoded\":75,\"gen_ms\":1000.0,\"tps\":50.0,\"seq\":12}\n\n"
            ),
        );
        let (snap, lanes) = brain.stream_view();
        brain.observe(snap.as_ref(), &lanes, t0 + Duration::from_millis(500));
        let u = brain.build_update(snap.as_ref(), &lanes, t0 + Duration::from_millis(500));
        assert_eq!(u.concurrent_slots, 4);
        assert!(
            (u.gen_tps_per_slot_instant - (u.gen_tps_instant / 2.0)).abs() < 1e-6,
            "LIVE /slot ({}) must divide live TG ({}) by 2 active TG lanes, not peak 4",
            u.gen_tps_per_slot_instant,
            u.gen_tps_instant,
        );
    }

    #[test]
    fn fallback_ctx_per_slot_respects_unified_kv_and_cap() {
        let now = Instant::now();
        // Unified KV idle, ctx_total > slot_ctx_cap -> capped to slot_ctx_cap (not ctx_total / parallel).
        let brain = SseBrain::new(&FusionConfig {
            port: 9983,
            ctx_total: 786_432,
            parallel: 96,
            unified_kv: true,
            slot_ctx_cap: 262_144,
            ..config(96)
        });
        assert_eq!(brain.build_update(None, &[], now).ctx_per_slot, 262_144);

        // Unified KV idle, ctx_total < slot_ctx_cap -> stays at ctx_total.
        let brain = SseBrain::new(&FusionConfig {
            port: 9982,
            ctx_total: 65_536,
            parallel: 16,
            unified_kv: true,
            slot_ctx_cap: 262_144,
            ..config(16)
        });
        assert_eq!(brain.build_update(None, &[], now).ctx_per_slot, 65_536);

        // Unified KV idle, uncapped (slot_ctx_cap == 0) -> full pool.
        let brain = SseBrain::new(&FusionConfig {
            port: 9981,
            ctx_total: 524_288,
            parallel: 96,
            unified_kv: true,
            slot_ctx_cap: 0,
            ..config(96)
        });
        assert_eq!(brain.build_update(None, &[], now).ctx_per_slot, 524_288);

        // Split KV idle -> divides by parallel (524_288 / 96 == 5_461).
        let brain = SseBrain::new(&FusionConfig {
            port: 9980,
            ctx_total: 524_288,
            parallel: 96,
            unified_kv: false,
            slot_ctx_cap: 262_144,
            ..config(96)
        });
        assert_eq!(brain.build_update(None, &[], now).ctx_per_slot, 5_461);

        // Live SSE lane n_ctx > 0 overrides the fallback regardless of slot_ctx_cap.
        let lane = crate::engine_events::SlotTelemetry {
            slot: 0,
            phase: "IDLE".to_string(),
            n_ctx: 131_072,
            ..Default::default()
        };
        let brain = SseBrain::new(&FusionConfig {
            port: 9979,
            ctx_total: 786_432,
            parallel: 96,
            unified_kv: true,
            slot_ctx_cap: 262_144,
            ..config(96)
        });
        assert_eq!(brain.build_update(None, &[lane], now).ctx_per_slot, 131_072);
    }
}
