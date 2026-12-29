import { describe, expect, it } from "vitest";
import {
  computeAbCompare,
  formatSignedPct,
  resolveEngineLiveVramMib,
  type AbPaneSnapshot,
} from "./abCompare";
import type { GpuInfo } from "./types";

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
    expect(cmp.vram?.baseGib).toBeCloseTo(44_236 / 1024, 2);
    expect(cmp.vram?.candGib).toBeCloseTo(52_736 / 1024, 2);
    expect(cmp.vram?.deltaGib).toBeCloseTo((52_736 - 44_236) / 1024, 2);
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

  it("prefers live NVML VRAM on dedicated GPUs and falls back to launch ledger when GPUs are shared", () => {
    const gpus: GpuInfo[] = [
      {
        index: 0,
        name: "RTX PRO 6000",
        memory_total: 97_887,
        memory_total_manufactured: 98_304,
        memory_used: 47_514,
        memory_reserved: 0,
        memory_free: 50_373,
        temperature_gpu: 40,
        temperature_hot_spot: null,
        temperature_memory: null,
        power_draw: 100,
        power_limit: 600,
        utilization_gpu: 0,
        utilization_memory: 0,
      },
      {
        index: 1,
        name: "RTX PRO 6000",
        memory_total: 97_887,
        memory_total_manufactured: 98_304,
        memory_used: 73_216,
        memory_reserved: 0,
        memory_free: 24_671,
        temperature_gpu: 42,
        temperature_hot_spot: null,
        temperature_memory: null,
        power_draw: 100,
        power_limit: 600,
        utilization_gpu: 0,
        utilization_memory: 0,
      },
    ];
    const disjointStack = [
      { idx: 0, status: "RUNNING", gpu: "0" },
      { idx: 1, status: "RUNNING", gpu: "1" },
    ];
    expect(resolveEngineLiveVramMib(0, "0", 47_500, gpus, disjointStack)).toEqual({
      mib: 47_514,
      source: "nvml",
    });
    expect(resolveEngineLiveVramMib(1, "1", 47_600, gpus, disjointStack)).toEqual({
      mib: 73_216,
      source: "nvml",
    });

    const sharedStack = [
      { idx: 0, status: "RUNNING", gpu: "0" },
      { idx: 1, status: "RUNNING", gpu: "0" },
    ];
    expect(resolveEngineLiveVramMib(1, "0", 47_600, gpus, sharedStack)).toEqual({
      mib: 47_600,
      source: "ledger",
    });
  });
});
