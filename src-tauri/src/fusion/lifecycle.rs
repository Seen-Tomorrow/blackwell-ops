//! Request lifecycle — phase, request clock, TTFT split and the freeze policy.
//!
//! This is the behaviour every fusion brain shares. It owns no data source: it never reads
//! `/slots`, `/metrics`, stderr or the telemetry stream. A brain hands it the numbers it already
//! has and reads back the values the `FusionUpdate` is built from, so the freeze/latch rules
//! cannot drift between the polling brain and the SSE brain.
//!
//! Ported from `FusionBrain`; the policy is behaviour, not data — do not re-derive it.

use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::fusion::meter;

/// Per-request + session TG AVG floor: suppress elapsed≈0 spikes (500 ms filters the 200k flash).
pub const MIN_TG_PER_REQUEST_AVG_MS: u64 = 500;
/// Agent bursts (file reads) gap `/slots` briefly — don't flash IDLE or zero CTX.
pub const INTER_REQUEST_GAP_HOLD_MS: u64 = 1200;

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum InferencePhase {
    #[default]
    Idle,
    #[serde(rename = "PP")]
    PP, // Prompt Processing (prefill)
    Tg, // Token Generation
}

/// What the freeze policy needs from `SseBrain`.
pub struct FreezeInput {
    /// Generated tokens inside the steady-state wave (excluding pre-wave ramp tokens).
    pub wave_tokens: usize,
    /// Peak concurrent busy slots observed during this request/wave.
    pub peak_wave: usize,
    /// When the wave decode clock opened, if it opened.
    pub wave_start: Option<Instant>,
}

#[derive(Default)]
pub struct RequestLifecycle {
    /// Display phase (PP/TG/IDLE) for the update.
    pub phase: InferencePhase,
    /// Authoritative request start.
    pub request_start: Option<Instant>,
    /// Frozen wall-clock when request ends.
    pub request_elapsed_frozen_ms: u64,
    /// Set on definitive request end.
    pub request_closed: bool,
    pub ttft_ms: Option<f64>,
    pub prefill_ms: Option<f64>,
    pub decode_ttft_ms: Option<f64>,
    /// "Last known" hero value — persists across phase transitions.
    pub last_gen_tps: f64,
    /// Pinned hero AVG when `request_closed` (immune to post-end elapsed growth).
    pub frozen_request_gen_tps: f64,
    /// Pinned per-slot TG after freeze (system ÷ concurrent peak).
    pub frozen_gen_tps_per_slot: f64,
    /// Concurrent peak captured at freeze.
    pub frozen_concurrent_slots: usize,
    /// Peak per-request gen tokens this wave.
    pub peak_gen_tokens_request: usize,
    /// Peak live gen TPS this wave — multi-slot drain undercounts `last_gen` near the end.
    pub peak_gen_tps_request: f64,
    /// Peak concurrent slots this request/wave.
    pub sticky_wave_peak: usize,
}

impl RequestLifecycle {
    /// Authoritative request start — clears per-request timing for a new request.
    ///
    /// Returns true on a *true boundary* (closed → open, or first start), so the caller bumps
    /// `meter_seq` then — not on every multi-slot `NewPrompt` of the same request.
    pub fn begin_request(&mut self) -> bool {
        let boundary = self.request_closed || self.request_start.is_none();
        self.request_closed = false;
        self.frozen_request_gen_tps = 0.0;
        self.frozen_gen_tps_per_slot = 0.0;
        self.frozen_concurrent_slots = 0;
        self.sticky_wave_peak = 0;
        self.peak_gen_tokens_request = 0;
        self.peak_gen_tps_request = 0.0;
        self.request_start = Some(Instant::now());
        self.request_elapsed_frozen_ms = 0;
        self.ttft_ms = None;
        self.prefill_ms = None;
        self.decode_ttft_ms = None;
        boundary
    }

    /// Definitive request end: freeze the elapsed clock and close the request.
    pub fn close(&mut self) {
        if let Some(start) = self.request_start.take() {
            self.request_elapsed_frozen_ms = start.elapsed().as_millis() as u64;
        }
        self.request_closed = true;
        // Keep last_gen_tps — frozen hero AVG after request end (do not zero).
    }

    /// Freeze policy — pins the hero value and the concurrent denominator at request end.
    ///
    /// Multi-slot waves pin the *peak* (end-of-wave drain lowers `last_gen` as lanes finish one
    /// by one); solo requests pin `last_gen`; with no live rate at all the pin falls back to
    /// `tokens ÷ wall` from `wave_start`.
    pub fn freeze(&mut self, input: FreezeInput) {
        let tokens = input.wave_tokens.max(self.peak_gen_tokens_request);
        if tokens > self.peak_gen_tokens_request {
            self.peak_gen_tokens_request = tokens;
        }

        let live_pin = if self.sticky_wave_peak > 1 {
            self.last_gen_tps.max(self.peak_gen_tps_request)
        } else {
            self.last_gen_tps
        };
        if live_pin > 0.0 {
            self.frozen_request_gen_tps = meter::clamp_display_tps(live_pin);
        } else if let Some(start) = input.wave_start {
            let elapsed_ms = start.elapsed().as_millis().max(1) as u64;
            if tokens > 0 && elapsed_ms >= MIN_TG_PER_REQUEST_AVG_MS {
                self.frozen_request_gen_tps = meter::clamp_display_tps(
                    (tokens as f64) / (elapsed_ms as f64 / 1000.0),
                );
            }
        }
        if self.frozen_request_gen_tps > 0.0 {
            self.last_gen_tps = self.frozen_request_gen_tps;
        }

        let peak = self.sticky_wave_peak.max(input.peak_wave).max(1);
        self.frozen_concurrent_slots = peak;
        self.frozen_gen_tps_per_slot = meter::per_slot_tps(self.frozen_request_gen_tps, peak);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn open_request() -> RequestLifecycle {
        let mut r = RequestLifecycle::default();
        r.begin_request();
        r
    }

    #[test]
    fn first_begin_is_a_boundary_second_is_not() {
        let mut r = RequestLifecycle::default();
        assert!(r.begin_request(), "first start must bump the meter");
        assert!(!r.begin_request(), "a second slot's NewPrompt is not a boundary");
        r.close();
        assert!(r.begin_request(), "closed → open is a boundary again");
    }

    #[test]
    fn close_freezes_elapsed_and_blocks_reopen() {
        let mut r = open_request();
        r.request_start = Some(Instant::now() - Duration::from_millis(250));
        r.close();
        assert!(r.request_closed);
        assert_eq!(r.request_start, None);
        assert!(r.request_elapsed_frozen_ms >= 249, "got {}", r.request_elapsed_frozen_ms);
    }

    #[test]
    fn freeze_pins_the_peak_for_a_parallel_wave() {
        let mut r = open_request();
        r.last_gen_tps = 100.0;
        r.peak_gen_tps_request = 140.0;
        r.sticky_wave_peak = 4;
        r.freeze(FreezeInput {
            wave_tokens: 800,
            peak_wave: 4,
            wave_start: None,
        });
        assert_eq!(r.frozen_request_gen_tps, 140.0);
        assert_eq!(r.frozen_concurrent_slots, 4);
        assert!((r.frozen_gen_tps_per_slot - 35.0).abs() < 1e-9);
        assert_eq!(r.last_gen_tps, 140.0);
    }

    #[test]
    fn freeze_pins_last_gen_for_a_solo_request() {
        let mut r = open_request();
        r.last_gen_tps = 639.0;
        r.freeze(FreezeInput {
            wave_tokens: 4096,
            peak_wave: 1,
            wave_start: None,
        });
        assert_eq!(r.frozen_request_gen_tps, 639.0);
        assert_eq!(r.frozen_concurrent_slots, 1);
    }

    #[test]
    fn freeze_falls_back_to_wall_when_no_live_rate() {
        let mut r = open_request();
        r.freeze(FreezeInput {
            wave_tokens: 2000,
            peak_wave: 1,
            wave_start: Some(Instant::now() - Duration::from_millis(1000)),
        });
        assert!(
            (r.frozen_request_gen_tps - 2000.0).abs() < 50.0,
            "got {}",
            r.frozen_request_gen_tps
        );
    }

    #[test]
    fn freeze_credits_at_least_the_tokens_already_latched() {
        let mut r = open_request();
        r.peak_gen_tokens_request = 5000;
        r.freeze(FreezeInput {
            wave_tokens: 0,
            peak_wave: 1,
            wave_start: None,
        });
        assert_eq!(r.peak_gen_tokens_request, 5000, "never rewinds the token latch");
    }

    #[test]
    fn inference_phase_serializes_as_idle_pp_tg() {
        assert_eq!(serde_json::to_string(&InferencePhase::Idle).unwrap(), "\"IDLE\"");
        assert_eq!(serde_json::to_string(&InferencePhase::PP).unwrap(), "\"PP\"");
        assert_eq!(serde_json::to_string(&InferencePhase::Tg).unwrap(), "\"TG\"");
        assert_eq!(
            serde_json::from_str::<InferencePhase>("\"PP\"").unwrap(),
            InferencePhase::PP
        );
        assert_eq!(
            serde_json::from_str::<InferencePhase>("\"TG\"").unwrap(),
            InferencePhase::Tg
        );
        assert_eq!(
            serde_json::from_str::<InferencePhase>("\"IDLE\"").unwrap(),
            InferencePhase::Idle
        );
    }
}
