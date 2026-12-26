/**
 * Exponential glide step for live numeric gauges (hero tok/s readouts).
 *
 * - Smoothly approaches `target` with time constant `tauMs` and zero overshoot.
 * - Enforces a minimum tail step tied to `snapEps` so the last 1–2 display units
 *   settle crisply instead of lingering on an exponential tail.
 * - Snaps cleanly to exact `target` once within `snapEps`, allowing the caller to
 *   stop `requestAnimationFrame` with zero drift and zero idle CPU.
 */

export interface SmoothScalarStep {
  value: number;
  settled: boolean;
}

const FRAME_REF_MS = 16.67;

export function stepSmoothScalar(
  current: number,
  target: number,
  dtMs: number,
  tauMs: number,
  snapEps: number,
): SmoothScalarStep {
  if (!Number.isFinite(target)) {
    return { value: current, settled: true };
  }
  if (!Number.isFinite(current) || tauMs <= 0) {
    return { value: target, settled: true };
  }
  const eps = Math.max(0, snapEps);
  const diff = target - current;
  const absDiff = Math.abs(diff);
  if (absDiff <= eps) {
    return { value: target, settled: true };
  }
  const safeDt = Math.max(0, dtMs);
  if (safeDt === 0) {
    return { value: current, settled: false };
  }

  const alpha = 1 - Math.exp(-safeDt / tauMs);
  const expStep = absDiff * alpha;
  const tailFloor = eps > 0 ? eps * (safeDt / FRAME_REF_MS) : 0;
  const step = Math.min(absDiff, Math.max(expStep, tailFloor));
  const next = current + Math.sign(diff) * step;

  if (Math.abs(target - next) <= eps) {
    return { value: target, settled: true };
  }
  return { value: next, settled: false };
}
