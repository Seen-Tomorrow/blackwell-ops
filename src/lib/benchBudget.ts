/**
 * Pure context-budget checks for Fusion benchmark chips (PP target & TG prefill depth).
 */

/**
 * Exact-match PP targets (e.g. 8K on an 8K/slot engine) are allowed because
 * `cmd_bench_pp_burst` probes live `/slots` and clamps by 2% (256–512 tok) for headroom.
 */
export function isPpChipAllowed(tok: number, maxSlotCtx?: number): boolean {
  return maxSlotCtx == null || maxSlotCtx <= 0 || tok <= maxSlotCtx;
}

export interface TgPrefillBudgetInput {
  tok: number;
  nPredict: number;
  maxSlotCtx?: number;
  ctxTotal?: number;
  effectiveParallel: number;
}

/**
 * TG context depth must fit both the single-slot ceiling (`maxSlotCtx`) and
 * 95% of the total KV pool across the active parallel feeds.
 */
export function isTgPrefillAllowed({
  tok,
  nPredict,
  maxSlotCtx,
  ctxTotal,
  effectiveParallel,
}: TgPrefillBudgetInput): boolean {
  if (tok <= 512) return true;
  if (maxSlotCtx != null && maxSlotCtx > 0 && tok + nPredict + 64 > maxSlotCtx) {
    return false;
  }
  if (
    ctxTotal != null
    && ctxTotal > 0
    && (tok + nPredict) * Math.max(1, effectiveParallel) > Math.floor(ctxTotal * 0.95)
  ) {
    return false;
  }
  return true;
}
