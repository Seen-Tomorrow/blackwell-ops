import { describe, expect, it } from "vitest";
import {
  createPpInterpState,
  samplePpInterp,
  syncPpInterpAnchor,
} from "./ppInterpolation";

describe("ppInterpolation", () => {
  it("glides smoothly at measured pp_rate between batch frames without overshooting the in-flight batch", () => {
    const state = createPpInterpState();

    // First real batch arrives: 4096 / 32768 at t=1000ms.
    syncPpInterpAnchor(state, { active: true, processed: 4096, total: 32768, nowMs: 1000 });
    expect(samplePpInterp(state, 8192, 1000)).toEqual({
      tokens: 4096,
      progress: 4096 / 32768,
    });

    // 250 ms later at 8192 tok/s -> +2048 projected tokens (6144), smoothly mid-batch.
    const mid = samplePpInterp(state, 8192, 1250);
    expect(mid.tokens).toBe(6144);
    expect(mid.progress).toBeCloseTo(6144 / 32768, 6);

    // If next batch stalls for 5s, clamp at 92% of the 4096-token batch (4096 + 3768 = 7864).
    const stalled = samplePpInterp(state, 8192, 6000);
    expect(stalled.tokens).toBe(4096 + Math.floor(4096 * 0.92));

    // Next real batch arrives (8192): snaps cleanly forward and keeps gliding.
    syncPpInterpAnchor(state, { active: true, processed: 8192, total: 32768, nowMs: 6100 });
    expect(samplePpInterp(state, 8192, 6100).tokens).toBe(8192);
    expect(samplePpInterp(state, 8192, 6225).tokens).toBe(8192 + 1024);

    // Final batch completes at total: snaps to 100%.
    syncPpInterpAnchor(state, { active: true, processed: 32768, total: 32768, nowMs: 9000 });
    expect(samplePpInterp(state, 8192, 9000)).toEqual({ tokens: 32768, progress: 1 });
  });

  it("resets cleanly on inactive phase or a new smaller prompt", () => {
    const state = createPpInterpState();
    syncPpInterpAnchor(state, { active: true, processed: 16384, total: 32768, nowMs: 1000 });
    samplePpInterp(state, 10000, 1200);

    syncPpInterpAnchor(state, { active: false, processed: 0, total: 0, nowMs: 1500 });
    expect(samplePpInterp(state, 10000, 1600)).toEqual({ tokens: 0, progress: 0 });

    syncPpInterpAnchor(state, { active: true, processed: 2048, total: 8192, nowMs: 2000 });
    expect(samplePpInterp(state, 0, 2200)).toEqual({ tokens: 2048, progress: 0.25 });
  });

  it("never extrapolates to 100% before the final partial batch arrives", () => {
    const state = createPpInterpState();
    syncPpInterpAnchor(state, { active: true, processed: 4096, total: 10000, nowMs: 1000 });
    syncPpInterpAnchor(state, { active: true, processed: 8192, total: 10000, nowMs: 1500 });

    // Only 1808 tokens remain (< 4096 batchStep); clamp at 92% of the remaining partial batch.
    const stalledFinal = samplePpInterp(state, 20000, 5000);
    expect(stalledFinal.tokens).toBe(8192 + Math.floor(1808 * 0.92));
    expect(stalledFinal.tokens).toBeLessThan(10000);
    expect(stalledFinal.progress).toBeLessThan(1);

    syncPpInterpAnchor(state, { active: true, processed: 10000, total: 10000, nowMs: 5200 });
    expect(samplePpInterp(state, 20000, 5200)).toEqual({ tokens: 10000, progress: 1 });
  });
});
