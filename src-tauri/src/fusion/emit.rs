//! Emit / presentation layer — the curated `FusionUpdate` contract + emit-on-change fingerprint
//! + the last-snapshot cache used to rehydrate frontend listeners.
//!
//! Extracted from `brain.rs` (Option D decomposition). Pure data + serialization: no mutable
//! brain state lives here. `FusionBrain` builds a `FusionUpdate`, fingerprints it, and calls
//! `cache_fusion_snapshot`; the snapshot cache is keyed by slot_idx for HMR/remount rehydrate.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::fusion::lifecycle::InferencePhase;
use crate::fusion::meter::FusionMeterLane;
use crate::fusion::EngineState;

// ── Per-slot CTX info emitted to frontend ────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlotCtxInfo {
    pub id: usize,
    pub n_decoded: usize,
    #[serde(rename = "sessionNDecoded")]
    pub session_n_decoded: usize,
    #[serde(rename = "totalTokensLifetime")]
    pub total_tokens_lifetime: usize,
    pub is_processing: bool,
    // Full context usage for this slot (n_prompt_tokens + n_decoded). Enables accurate "ctx fill" including prefill + cached history.
    #[serde(rename = "promptTokens")]
    pub prompt_tokens: usize,
    #[serde(rename = "promptTokensProcessed")]
    pub prompt_tokens_processed: usize,
    #[serde(rename = "promptTokensCache")]
    pub prompt_tokens_cache: usize,
    // Additional from full /slots (useful for UI: remaining budget in this request, task id, etc.)
    #[serde(rename = "nRemain")]
    pub n_remain: i64,
    #[serde(rename = "idTask", skip_serializing_if = "Option::is_none")]
    pub id_task: Option<i64>,
    #[serde(rename = "speculative")]
    pub speculative: bool,
    /// Per-slot KV budget from engine (`/slots` n_ctx or log `n_ctx_slot`).
    #[serde(rename = "nCtxSlot")]
    pub n_ctx_slot: usize,
    #[serde(default)]
    pub phase: InferencePhase,
    #[serde(rename = "genTps", default)]
    pub gen_tps: f64,
    #[serde(rename = "ppTps", default)]
    pub pp_tps: f64,
}

// ── FusionUpdate — curated data structure for frontend subscribers ───

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FusionUpdate {
    pub alias: String,
    #[serde(rename = "slotIdx")]
    pub slot_idx: usize,
    pub port: u16,

    /// Where the live prefill/gen values came from this tick: "sse" when the engine
    /// `/events/sse` stream is attached, otherwise "poll" (/slots + /metrics + stderr).
    #[serde(rename = "telemetrySource")]
    pub telemetry_source: String,

    // Lifecycle (3 states)
    pub engine_state: EngineState,

    // Phase — fused from both sources
    pub phase: InferencePhase,

    /// Request-average prefill TPS (tokens processed / wall elapsed) — matches bench `tokens_evaluated / prompt_ms`.
    #[serde(rename = "prefillTpsSession")]
    pub prefill_tps_session: f64,

    /// Per-poll / log-chunk prefill TPS (responsive; use with hero LIVE mode).
    #[serde(rename = "prefillTpsInstant")]
    pub prefill_tps_instant: f64,

    /// Primary prefill progress 0→1 computed from /slots (n_prompt_tokens_processed / n_prompt_tokens). Bypasses log throttle/miss issues.
    #[serde(rename = "prefillProgress")]
    pub prefill_progress: f64,
    /// n_prompt_tokens_processed from /slots for current request (real-time, no log dependency).
    #[serde(rename = "prefillTokens")]
    pub prefill_tokens: usize,
    /// Target prompt size for current request (from /slots n_prompt_tokens or NewPrompt log).
    #[serde(rename = "prefillTokensTotal")]
    pub prefill_tokens_total: usize,

    // ── Generation metrics (primary source = /slots) ─────────────
    #[serde(rename = "genTps")]
    pub gen_tps: f64,

    /// Session-average TG TPS (cumulative decode wall) — hero AVG mode, mirrors prefillTpsSession.
    #[serde(rename = "genTpsSession")]
    pub gen_tps_session: f64,

    /// Per-poll / log-chunk generation TPS (responsive; use with hero LIVE mode).
    #[serde(rename = "genTpsInstant")]
    pub gen_tps_instant: f64,

    #[serde(rename = "genTokensPerRequestSlots")]
    pub gen_tokens_per_request_slots: usize,

    // Combined session total
    #[serde(rename = "genTokensPerSession")]
    pub gen_tokens_per_session: usize,

    // ── Context usage (primary source = /slots only) ───────────────
    #[serde(rename = "ctxUsedSession")]
    pub ctx_used_session: usize,
    #[serde(rename = "ctxFillPct")]
    pub ctx_fill_pct: f64,
    #[serde(rename = "ctxTotal")]
    pub ctx_total: usize,
    /// Single-slot KV ceiling (`n_ctx_slot`): under unified KV this is the shared pool
    /// capped by model/per-slot limits; under split KV it is `ctx_total / parallel`.
    #[serde(rename = "ctxPerSlot")]
    pub ctx_per_slot: usize,

    // ── Request timing ─────────────────────────────────────────────
    #[serde(rename = "requestElapsedMs")]
    pub request_elapsed_ms: u64,
    #[serde(rename = "ttftMs", skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<f64>,
    /// Wall ms for prompt prefill only (sampler_init / prompt eval complete).
    #[serde(rename = "prefillMs", skip_serializing_if = "Option::is_none")]
    pub prefill_ms: Option<f64>,
    /// Wall ms from prefill complete → first output token (TG decode start).
    #[serde(rename = "decodeTtftMs", skip_serializing_if = "Option::is_none")]
    pub decode_ttft_ms: Option<f64>,

    // ── Per-slot CTX bars (from /slots only) ───────────────────────
    #[serde(rename = "slotCtx")]
    pub slot_ctx: Vec<SlotCtxInfo>,

    // ── Engine config ──────────────────────────────────────────────
    pub parallel: i64,
    pub unified_kv: bool,

    /// Session cumulative MTP draft acceptance rate (accepted / generated), 0–1.
    #[serde(rename = "specDraftAcceptRate", skip_serializing_if = "Option::is_none")]
    pub spec_draft_accept_rate: Option<f64>,
    #[serde(rename = "specDraftAccepted")]
    pub spec_draft_accepted: u64,
    #[serde(rename = "specDraftGenerated")]
    pub spec_draft_generated: u64,
    /// Last completed request draft acceptance.
    #[serde(rename = "specDraftAcceptRateLast", skip_serializing_if = "Option::is_none")]
    pub spec_draft_accept_rate_last: Option<f64>,
    #[serde(rename = "specDraftAcceptedLast", skip_serializing_if = "Option::is_none")]
    pub spec_draft_accepted_last: Option<usize>,
    #[serde(rename = "specDraftGeneratedLast", skip_serializing_if = "Option::is_none")]
    pub spec_draft_generated_last: Option<usize>,

    /// Wall clock + hero AVG/LIVE must not tick after request end.
    #[serde(rename = "requestClosed")]
    pub request_closed: bool,

    /// Hero meter lane — parallel bench uses poll-only aggregate wall clock (stderr is per-slot).
    #[serde(rename = "meterLane")]
    pub meter_lane: FusionMeterLane,
    #[serde(rename = "busySlotCount")]
    pub busy_slot_count: usize,
    /// Peak concurrent busy slots this wave (latched) — denominator for per-slot TPS.
    #[serde(rename = "concurrentSlots")]
    pub concurrent_slots: usize,
    /// System TG tok/s ÷ concurrent slots — “per agent” rate under multi-slot load.
    #[serde(rename = "genTpsPerSlot")]
    pub gen_tps_per_slot: f64,
    /// LIVE counterpart of genTpsPerSlot (poll instant ÷ concurrent).
    #[serde(rename = "genTpsPerSlotInstant")]
    pub gen_tps_per_slot_instant: f64,
    /// Monotonic boundary id — bumps on NewPrompt / bench meter reset (FE edge-triggered wipe).
    #[serde(rename = "meterSeq")]
    pub meter_seq: u64,
}

/// Quantized snapshot for emit-on-change (avoids ~10 Hz identical fusion-update IPC).
#[derive(Clone, PartialEq, Eq)]
pub struct FusionEmitFingerprint {
    pub engine_state_tag: u8,
    pub phase_tag: u8,
    pub prefill_progress_milli: u32,
    pub prefill_tokens: u32,
    pub prefill_tokens_total: u32,
    pub prefill_tps_session_centi: u32,
    pub prefill_tps_instant_centi: u32,
    pub gen_tps_deci: u32,
    pub gen_tps_session_deci: u32,
    pub gen_tps_instant_deci: u32,
    pub gen_tokens_request: u32,
    pub gen_tokens_session: u32,
    pub ctx_used: u32,
    pub ctx_fill_centi: u32,
    pub ctx_per_slot: u32,
    pub request_elapsed_ms: u64,
    pub ttft_ms: u64,
    pub prefill_ms: u64,
    pub decode_ttft_ms: u64,
    pub slot_ctx_hash: u64,
    pub spec_draft_accept_rate_milli: u32,
    pub spec_draft_accepted: u64,
    pub spec_draft_generated: u64,
    pub spec_draft_accept_rate_last_milli: Option<u32>,
    pub spec_draft_accepted_last: Option<usize>,
    pub spec_draft_generated_last: Option<usize>,
    pub meter_seq: u64,
    pub concurrent_slots: u32,
    pub gen_tps_per_slot_deci: u32,
}

impl FusionEmitFingerprint {
    pub fn from_update(u: &FusionUpdate) -> Self {
        Self {
            engine_state_tag: engine_state_tag(&u.engine_state),
            phase_tag: phase_tag(&u.phase),
            prefill_progress_milli: (u.prefill_progress * 1000.0).round() as u32,
            prefill_tokens: u.prefill_tokens.min(u32::MAX as usize) as u32,
            prefill_tokens_total: u.prefill_tokens_total.min(u32::MAX as usize) as u32,
            prefill_tps_session_centi: (u.prefill_tps_session * 100.0).round() as u32,
            prefill_tps_instant_centi: (u.prefill_tps_instant * 100.0).round() as u32,
            gen_tps_deci: (u.gen_tps * 10.0).round() as u32,
            gen_tps_session_deci: (u.gen_tps_session * 10.0).round() as u32,
            gen_tps_instant_deci: (u.gen_tps_instant * 10.0).round() as u32,
            gen_tokens_request: u.gen_tokens_per_request_slots.min(u32::MAX as usize) as u32,
            gen_tokens_session: u.gen_tokens_per_session.min(u32::MAX as usize) as u32,
            ctx_used: u.ctx_used_session.min(u32::MAX as usize) as u32,
            ctx_fill_centi: (u.ctx_fill_pct * 100.0).round() as u32,
            ctx_per_slot: u.ctx_per_slot.min(u32::MAX as usize) as u32,
            // Bucketed only above 1 s, which is exactly where `formatMs` switches to
            // 0.1 s resolution — so this is invisible, and it stops a long or stalled
            // request (no tokens, only the clock moving) from emitting every tick.
            // Below 1 s the display shows whole ms, so the raw value is kept.
            //
            // This is NOT a fix for emit rate during active generation: gen_tokens and
            // gen_tps_instant change every tick anyway, so the fingerprint legitimately
            // differs. Idle is already covered — request_elapsed_ms freezes when
            // request_start is None.
            request_elapsed_ms: if u.request_elapsed_ms >= 1000 {
                u.request_elapsed_ms / 100 * 100
            } else {
                u.request_elapsed_ms
            },
            ttft_ms: u.ttft_ms.map(|v| v.round() as u64).unwrap_or(0),
            prefill_ms: u.prefill_ms.map(|v| v.round() as u64).unwrap_or(0),
            decode_ttft_ms: u.decode_ttft_ms.map(|v| v.round() as u64).unwrap_or(0),
            slot_ctx_hash: hash_slot_ctx(&u.slot_ctx),
            spec_draft_accept_rate_milli: u
                .spec_draft_accept_rate
                .map(|r| (r * 1000.0).round() as u32)
                .unwrap_or(0),
            spec_draft_accepted: u.spec_draft_accepted,
            spec_draft_generated: u.spec_draft_generated,
            spec_draft_accept_rate_last_milli: u
                .spec_draft_accept_rate_last
                .map(|r| (r * 1000.0).round() as u32),
            spec_draft_accepted_last: u.spec_draft_accepted_last,
            spec_draft_generated_last: u.spec_draft_generated_last,
            meter_seq: u.meter_seq,
            concurrent_slots: u.concurrent_slots.min(u32::MAX as usize) as u32,
            gen_tps_per_slot_deci: (u.gen_tps_per_slot * 10.0).round() as u32,
        }
    }
}

fn engine_state_tag(s: &EngineState) -> u8 {
    match s {
        EngineState::Loading => 0,
        EngineState::Ready => 1,
        EngineState::Active => 2,
    }
}

fn phase_tag(p: &InferencePhase) -> u8 {
    match p {
        InferencePhase::Idle => 0,
        InferencePhase::PP => 1,
        InferencePhase::Tg => 2,
    }
}

fn hash_slot_ctx(ctx: &[SlotCtxInfo]) -> u64 {
    let mut h: u64 = 0;
    for s in ctx {
        h = h
            .wrapping_mul(31)
            .wrapping_add(s.id as u64)
            .wrapping_mul(31)
            .wrapping_add(s.session_n_decoded as u64)
            .wrapping_mul(31)
            .wrapping_add(s.n_decoded as u64)
            .wrapping_mul(31)
            .wrapping_add(s.prompt_tokens_processed as u64)
            .wrapping_mul(31)
            .wrapping_add(s.prompt_tokens_cache as u64)
            .wrapping_mul(31)
            .wrapping_add(s.is_processing as u64)
            .wrapping_mul(31)
            .wrapping_add(phase_tag(&s.phase) as u64)
            .wrapping_mul(31)
            .wrapping_add((s.gen_tps * 10.0).round() as u64)
            .wrapping_mul(31)
            .wrapping_add(s.pp_tps.round() as u64);
    }
    h
}

// ── Last emitted snapshot cache (frontend rehydrate after HMR / remount) ──

static FUSION_SNAPSHOT_CACHE: std::sync::LazyLock<parking_lot::Mutex<HashMap<usize, FusionUpdate>>> =
    std::sync::LazyLock::new(|| parking_lot::Mutex::new(HashMap::new()));

pub fn cache_fusion_snapshot(update: &FusionUpdate) {
    FUSION_SNAPSHOT_CACHE
        .lock()
        .insert(update.slot_idx, update.clone());
}

pub fn remove_fusion_snapshot(slot_idx: usize) {
    FUSION_SNAPSHOT_CACHE.lock().remove(&slot_idx);
}

/// Return last emitted FusionUpdate per active slot — used to rehydrate frontend listeners.
#[tauri::command]
pub fn get_fusion_snapshots() -> Vec<FusionUpdate> {
    FUSION_SNAPSHOT_CACHE.lock().values().cloned().collect()
}

/// Clear the whole snapshot cache (app shutdown).
pub fn clear_snapshots() {
    FUSION_SNAPSHOT_CACHE.lock().clear();
}
