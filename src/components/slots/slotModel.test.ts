import { describe, expect, it } from "vitest";
import {
  buildSlotRenderModel,
  computeDieGrid,
  computeSpecGrid,
  formatSlotHoverReadout,
  formatSlotSummaryReadout,
} from "./slotModel";

describe("slotModel", () => {
  it("maps every factory parallel stop cleanly with zero wasted cells in DIE grid", () => {
    const factoryStops = [1, 2, 4, 8, 16, 24, 32, 48, 64, 96, 128];
    for (const n of factoryStops) {
      const { cols, rows } = computeDieGrid(n);
      expect(cols * rows).toBe(n);
    }
  });

  it("keeps SPEC as 1 sweeping row up to x64 and 2 tall rows for x96/x128", () => {
    expect(computeSpecGrid(8)).toEqual({ cols: 8, rows: 1 });
    expect(computeSpecGrid(64)).toEqual({ cols: 64, rows: 1 });
    expect(computeSpecGrid(96)).toEqual({ cols: 48, rows: 2 });
    expect(computeSpecGrid(128)).toEqual({ cols: 64, rows: 2 });
  });

  it("builds full 128-slot render items and accurate phase summary without truncating >32", () => {
    const model = buildSlotRenderModel(
      [
        {
          id: 0,
          n_decoded: 1024,
          sessionNDecoded: 1024,
          totalTokensLifetime: 1024,
          is_processing: true,
          phase: "TG",
          genTps: 45.2,
          promptTokens: 0,
          promptTokensProcessed: 0,
          promptTokensCache: 0,
          nCtxSlot: 4096,
        },
        {
          id: 95,
          n_decoded: 0,
          sessionNDecoded: 2048,
          totalTokensLifetime: 2048,
          is_processing: true,
          phase: "PP",
          ppTps: 18500,
          promptTokens: 4096,
          promptTokensProcessed: 2048,
          promptTokensCache: 1024,
          nCtxSlot: 4096,
        },
      ],
      128,
      4096,
      524288,
      0,
    );

    expect(model.items).toHaveLength(128);
    expect(model.summary.ppCount).toBe(1);
    expect(model.summary.tgCount).toBe(1);
    expect(model.summary.activeCount).toBe(2);
    expect(model.summary.peakPct).toBeCloseTo(50, 4);
    expect(formatSlotHoverReadout(model.items[0]!)).toContain("S1·ROOT");
    expect(formatSlotHoverReadout(model.items[95]!)).toContain("S96");
    expect(formatSlotSummaryReadout(model.summary)).toContain("1 PP · 1 TG");
  });

  it("normalizes unified-KV per-slot n_ctx to fair share so x64 slots fill visibly to 100%", () => {
    const totalCtx = 262_144; // 256K unified pool across x64 => 4K fair share per slot
    const model = buildSlotRenderModel(
      [
        {
          id: 0,
          n_decoded: 2048,
          sessionNDecoded: 2048,
          totalTokensLifetime: 2048,
          is_processing: true,
          phase: "TG",
          genTps: 60,
          promptTokens: 0,
          promptTokensProcessed: 0,
          promptTokensCache: 0,
          nCtxSlot: totalCtx,
        },
      ],
      64,
      totalCtx,
      totalCtx,
    );

    expect(model.summary.perSlotBudget).toBe(4096);
    expect(model.items[0]!.capacity).toBe(4096);
    expect(model.items[0]!.pct).toBeCloseTo(50, 4);
    expect(model.summary.peakPct).toBeCloseTo(50, 4);
  });

  it("normalizes unified-KV n_ctx_train cap below ctxTotal to fair share without inflating above raw", () => {
    const totalCtx = 786_432; // 768K pool
    const trainedCap = 262_144; // 256K model n_ctx_train (< totalCtx)

    // x96: fairShare = 8192 < trainedCap -> normalize to 8192.
    const wide = buildSlotRenderModel(
      [
        {
          id: 0,
          n_decoded: 4096,
          sessionNDecoded: 4096,
          totalTokensLifetime: 4096,
          is_processing: true,
          phase: "TG",
          genTps: 40,
          promptTokens: 0,
          promptTokensProcessed: 0,
          promptTokensCache: 0,
          nCtxSlot: trainedCap,
        },
      ],
      96,
      trainedCap,
      totalCtx,
      undefined,
      true,
    );
    expect(wide.summary.perSlotBudget).toBe(8192);
    expect(wide.items[0]!.capacity).toBe(8192);
    expect(wide.items[0]!.pct).toBeCloseTo(50, 4);

    // x2: fairShare = 393216 > trainedCap -> keep 262144 (never inflate past model cap).
    const narrow = buildSlotRenderModel(
      [
        {
          id: 0,
          n_decoded: 131_072,
          sessionNDecoded: 131_072,
          totalTokensLifetime: 131_072,
          is_processing: true,
          phase: "TG",
          genTps: 40,
          promptTokens: 0,
          promptTokensProcessed: 0,
          promptTokensCache: 0,
          nCtxSlot: trainedCap,
        },
      ],
      2,
      trainedCap,
      totalCtx,
      undefined,
      true,
    );
    expect(narrow.summary.perSlotBudget).toBe(trainedCap);
    expect(narrow.items[0]!.capacity).toBe(trainedCap);
    expect(narrow.items[0]!.pct).toBeCloseTo(50, 4);
  });
});
