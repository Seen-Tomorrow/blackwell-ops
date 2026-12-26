/**
 * Rate-driven UI interpolation for prefill progress between real `n_batch` frames.
 *
 * `llama.cpp` computes an entire `n_batch`/`n_ubatch` tensor in parallel across the GPU,
 * so real `prompt_progress` frames advance in batch-sized steps (e.g. 4096 tok). This
 * helper glides the progress bar and token readout smoothly between batch arrivals using
 * the real measured `pp_rate` with zero engine overhead, clamped to 92% of the in-flight
 * batch so it never runs away if a batch stalls and snaps cleanly to truth on arrival.
 */

export interface PpInterpState {
  active: boolean;
  total: number;
  anchorProcessed: number;
  anchorAtMs: number;
  batchStep: number;
  displayedTokens: number;
}

export interface PpInterpInput {
  active: boolean;
  processed: number;
  total: number;
  nowMs: number;
}

export interface PpInterpReading {
  tokens: number;
  progress: number;
}

const DEFAULT_BATCH_STEP = 4096;
const MIN_BATCH_STEP = 256;
const MAX_BATCH_STEP = 32768;
const IN_FLIGHT_CEILING_RATIO = 0.92;

export function createPpInterpState(): PpInterpState {
  return {
    active: false,
    total: 0,
    anchorProcessed: 0,
    anchorAtMs: 0,
    batchStep: DEFAULT_BATCH_STEP,
    displayedTokens: 0,
  };
}

export function syncPpInterpAnchor(state: PpInterpState, input: PpInterpInput): void {
  const { active, nowMs } = input;
  const total = Math.max(0, Math.floor(input.total));
  const processed = Math.max(0, Math.min(total > 0 ? total : Number.MAX_SAFE_INTEGER, Math.floor(input.processed)));

  if (!active || total <= 0) {
    state.active = false;
    state.total = 0;
    state.anchorProcessed = 0;
    state.anchorAtMs = nowMs;
    state.batchStep = DEFAULT_BATCH_STEP;
    state.displayedTokens = 0;
    return;
  }

  const isNewPrefill =
    !state.active || total !== state.total || processed < state.anchorProcessed;
  if (isNewPrefill) {
    state.active = true;
    state.total = total;
    state.anchorProcessed = processed;
    state.anchorAtMs = nowMs;
    state.batchStep =
      processed >= MIN_BATCH_STEP && processed < total
        ? Math.min(MAX_BATCH_STEP, processed)
        : DEFAULT_BATCH_STEP;
    state.displayedTokens = processed;
    return;
  }

  if (processed > state.anchorProcessed) {
    const delta = processed - state.anchorProcessed;
    if (delta >= MIN_BATCH_STEP && delta <= MAX_BATCH_STEP) {
      state.batchStep = delta;
    }
    state.anchorProcessed = processed;
    state.anchorAtMs = nowMs;
    state.displayedTokens =
      processed >= total ? total : Math.max(state.displayedTokens, processed);
  }
}

export function samplePpInterp(
  state: PpInterpState,
  rateTps: number,
  nowMs: number,
): PpInterpReading {
  if (!state.active || state.total <= 0) {
    return { tokens: 0, progress: 0 };
  }
  if (state.anchorProcessed >= state.total) {
    state.displayedTokens = state.total;
    return { tokens: state.total, progress: 1 };
  }

  const safeRate = Number.isFinite(rateTps) && rateTps > 0 ? rateTps : 0;
  let tokens = Math.max(state.displayedTokens, state.anchorProcessed);

  if (safeRate > 0) {
    const dtSec = Math.max(0, (nowMs - state.anchorAtMs) / 1000);
    const remaining = Math.max(0, state.total - state.anchorProcessed);
    const inFlight = Math.min(state.batchStep, remaining);
    const ceiling = Math.min(
      state.total - 1,
      Math.floor(state.anchorProcessed + inFlight * IN_FLIGHT_CEILING_RATIO),
    );
    const projected = Math.floor(state.anchorProcessed + safeRate * dtSec);
    tokens = Math.min(state.total, Math.max(tokens, Math.min(ceiling, projected)));
  }

  state.displayedTokens = tokens;
  return {
    tokens,
    progress: Math.min(1, tokens / state.total),
  };
}
