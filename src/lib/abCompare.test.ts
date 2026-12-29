import { describe, expect, it } from "vitest";
import { computeAbCompare, formatSignedPct, type AbPaneSnapshot } from "./abCompare";

function snap(
  label: "A" | "B",
  overrides: Partial<AbPaneSnapshot> = {},
): AbPaneSnapshot {
  return {
    label,
    fusion: null,
    bench: null,
    ...overrides,
  };
}

describe("computeAbCompare", () => {
  it("computes TG speedup, ITL reduction, and winner from bench results", () => {
    const a = snap("A", {
      profileLabel: "VANILLA CUDA 13.4",
      vramMib: 44_236,
      bench: {
        tgResult: {
          prompt_tokens: 49_000,
          gen_tokens: 24_576,
          prompt_tps: 9000,
          gen_tps: 1433.5,
          itl_ms: 66.97,
          success: true,
          parallel_requests: 96,
          aggregate_gen_tps: 1433.5,
          per_request_gen_tps: 14.93,
        },
        ppResult: null,
      },
    });
    const b = snap("B", {
      profileLabel: "BLACKWELL CUDA 13.4",
      vramMib: 52_736,
      bench: {
        tgResult: {
          prompt_tokens: 49_000,
          gen_tokens: 24_576,
          prompt_tps: 12000,
          gen_tps: 4235.8,
          itl_ms: 22.66,
          success: true,
          parallel_requests: 96,
          aggregate_gen_tps: 4235.8,
          per_request_gen_tps: 44.12,
        },
        ppResult: null,
      },
    });

    const cmp = computeAbCompare(a, b, "A");
    expect(cmp.winner).toBe("B");
    expect(cmp.baseProfile).toBe("VANILLA");
    expect(cmp.candProfile).toBe("BLACKWELL");
    expect(cmp.tg?.source).toBe("bench");
    expect(cmp.tg?.ratio).toBeCloseTo(4235.8 / 1433.5, 2);
    expect(cmp.tg?.pct).toBeCloseTo(195.48, 1);
    expect(cmp.itl?.pct).toBeCloseTo(-66.16, 1);
    expect(cmp.vramDeltaGib).toBeCloseTo((52_736 - 44_236) / 1024, 2);
  });

  it("flips direction cleanly when baseline is switched to B", () => {
    const a = snap("A", {
      bench: {
        tgResult: { prompt_tokens: 512, gen_tokens: 512, prompt_tps: 1000, gen_tps: 100, itl_ms: 10, success: true },
        ppResult: null,
      },
    });
    const b = snap("B", {
      bench: {
        tgResult: { prompt_tokens: 512, gen_tokens: 512, prompt_tps: 2000, gen_tps: 200, itl_ms: 5, success: true },
        ppResult: null,
      },
    });

    const flipped = computeAbCompare(a, b, "B");
    expect(flipped.baseline).toBe("B");
    expect(flipped.candidate).toBe("A");
    expect(flipped.tg?.pct).toBeCloseTo(-50.0, 2);
    expect(flipped.tg?.ratio).toBeCloseTo(0.5, 2);
    expect(flipped.winner).toBe("B");
  });

  it("returns null deltas when one pane has no metrics yet", () => {
    const a = snap("A", {
      bench: {
        tgResult: { prompt_tokens: 512, gen_tokens: 512, prompt_tps: 1000, gen_tps: 100, itl_ms: 10, success: true },
        ppResult: null,
      },
    });
    const b = snap("B");

    const cmp = computeAbCompare(a, b, "A");
    expect(cmp.tg).toBeNull();
    expect(cmp.winner).toBeNull();
  });

  it("formats signed percentages cleanly", () => {
    expect(formatSignedPct(195.48)).toBe("+195.5%");
    expect(formatSignedPct(-66.16)).toBe("\u221266.2%");
    expect(formatSignedPct(0)).toBe("0.0%");
  });
});
