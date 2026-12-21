//! Hero meter lanes and pure TPS math shared by `SseBrain` and `RequestLifecycle`.

use serde::{Deserialize, Serialize};

const MAX_DISPLAY_TPS: f64 = 200_000.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FusionMeterLane {
    Single,
    Parallel,
}

pub fn clamp_display_tps(tps: f64) -> f64 {
    if !tps.is_finite() || tps <= 0.0 || tps >= MAX_DISPLAY_TPS {
        0.0
    } else {
        tps
    }
}

/// Prefill tok/s directly from engine-reported tokens and wall ms — matches `bench_pp_burst`
/// and `llama-server`'s `prompt_per_second` with no synthetic setup deduction.
pub fn prefill_tps(tokens: f64, slot_ms: f64) -> f64 {
    if tokens <= 0.0 || slot_ms <= 0.0 {
        return 0.0;
    }
    clamp_display_tps(tokens / slot_ms * 1000.0)
}

/// System TG tok/s ÷ concurrent slots — “per agent” rate under multi-slot load.
/// Returns 0 when there's nothing to divide (no system rate, or ≤1 slot).
pub fn per_slot_tps(system: f64, concurrent: usize) -> f64 {
    if system <= 0.0 || concurrent <= 1 {
        return 0.0;
    }
    clamp_display_tps(system / concurrent as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_rejects_ceiling_spike() {
        assert_eq!(clamp_display_tps(200_000.0), 0.0);
        assert_eq!(clamp_display_tps(1_000_000.0), 0.0);
        assert!(clamp_display_tps(21_049.0) > 0.0);
    }

    #[test]
    fn prefill_tps_matches_tokens_over_seconds() {
        let tps = prefill_tps(2050.0, 250.0);
        assert!((tps - 8200.0).abs() < 1e-6, "got {tps}");
        let long = prefill_tps(32768.0, 4000.0);
        assert!((long - 8192.0).abs() < 1e-6, "got {long}");
    }

    #[test]
    fn prefill_tps_rejects_zero_negative_and_ceiling_inputs() {
        assert_eq!(prefill_tps(0.0, 100.0), 0.0);
        assert_eq!(prefill_tps(100.0, 0.0), 0.0);
        assert_eq!(prefill_tps(-10.0, 100.0), 0.0);
        assert_eq!(prefill_tps(100_000.0, 0.1), 0.0);
    }
}
