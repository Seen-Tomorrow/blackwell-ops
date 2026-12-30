import { describe, expect, it } from "vitest";
import { isPpChipAllowed, isTgPrefillAllowed } from "./benchBudget";

describe("benchBudget", () => {
  it("allows exact-match PP target and blocks targets above maxSlotCtx", () => {
    expect(isPpChipAllowed(8192, 8192)).toBe(true);
    expect(isPpChipAllowed(16384, 8192)).toBe(false);
    expect(isPpChipAllowed(100_000, 262_144)).toBe(true);
    expect(isPpChipAllowed(100_000, undefined)).toBe(true);
    expect(isPpChipAllowed(100_000, 0)).toBe(true);
  });

  it("checks TG CTX against both single-slot ceiling and unified total pool", () => {
    // Unified KV: 768K pool, 256K n_ctx_train cap.
    const unified = { ctxTotal: 786_432, maxSlotCtx: 262_144, nPredict: 512 };
    expect(isTgPrefillAllowed({ ...unified, tok: 32_768, effectiveParallel: 1 })).toBe(true);
    expect(isTgPrefillAllowed({ ...unified, tok: 32_768, effectiveParallel: 16 })).toBe(true);
    expect(isTgPrefillAllowed({ ...unified, tok: 32_768, effectiveParallel: 96 })).toBe(false);
    expect(isTgPrefillAllowed({ ...unified, tok: 4_096, effectiveParallel: 96 })).toBe(true);
    expect(isTgPrefillAllowed({ ...unified, tok: 512, effectiveParallel: 96 })).toBe(true);

    // Split KV: 768K / 96 = 8K fixed slot.
    const split = { ctxTotal: 786_432, maxSlotCtx: 8_192, nPredict: 512 };
    expect(isTgPrefillAllowed({ ...split, tok: 4_096, effectiveParallel: 1 })).toBe(true);
    expect(isTgPrefillAllowed({ ...split, tok: 8_192, effectiveParallel: 1 })).toBe(false);
  });
});
