import { describe, expect, it } from "vitest";
import type { EngineConfig, GpuInfo, ModelMetadata } from "../../../lib/types";
import { fitProbeKey, learnedIdentityKey, liveEvalKey } from "../../../hooks/useScenarioEvaluator";
import { chooseSecondCtx } from "../../../lib/forecastCurveRun";
import { evaluate } from "./evaluate";
import { computeAutoMoeCacheGb } from "./adapters/ggml_master";
import type { ForecastInput } from "./types";

/**
 * The resolver's rules, not its numbers.
 *
 * A point is only valid at the CTX it was measured at. Scaling a lone point is what made
 * every CTX read EXACT; the four states are the contract that keeps the label honest.
 */

const GIB = 1024;

function gpu(): GpuInfo {
  return {
    index: 0,
    name: "test gpu",
    memory_total: 98_304,
    memory_total_manufactured: 98_304,
    memory_used: 4_000,
    memory_free: 90_000,
    driver_model: "TCC",
  } as unknown as GpuInfo;
}

function input(over: Partial<ForecastInput>): ForecastInput {
  const engineConfig = {
    alias: "",
    model_path: "C:/models/test.gguf",
    port: 0,
    backend_type: "ggml-master",
    extra_params: { ctx: 65_536, split: "none", device: "GPU-0", kv_quant: "f16" },
  } as unknown as EngineConfig;
  return {
    modelMeta: {
      file_size_bytes: 20 * GIB ** 3,
      n_layer: 40,
      n_embd: 5120,
      n_head: 40,
      n_head_kv: 8,
      architecture: "test",
    } as unknown as ModelMetadata,
    engineConfig,
    gpus: [gpu()],
    runningSlots: [],
    ramAvailableGb: 64,
    ramManufacturedGb: 128,
    // The number and the gate both carry the measured per-device runtime; pin it at 512 MiB.
    gpuCalibration: [{ index: 0, median_residual_mib: 512, samples: 1 }],
    fullAutoMode: false,
    ...over,
  };
}

const launchPoint = (ctx: number, gb: number, hostGb = 1) => ({
  ctx,
  vramMib: gb * GIB,
  hostMib: hostGb * GIB,
});

describe("forecast resolver states", () => {
  it("EXACT: a launch measured at this CTX", () => {
    const m = evaluate(input({ learnedCurve: [launchPoint(65_536, 40)] }));
    expect(m?.memorySourceState).toBe("launch_exact");
    expect(m?.memorySource?.kind).toBe("learned");
    expect(m?.memorySource?.exact).toBe(true);
    expect(m?.vramTotalGb).toBeCloseTo(40.5, 1);
  });

  it("the expert cache is part of the launch's VRAM need, not of host RAM", () => {
    const base = evaluate(input({ learnedVramMib: 4 * GIB, learnedHostMib: 32 * GIB }));
    const cached = evaluate(
      input({ learnedVramMib: 4 * GIB, learnedHostMib: 32 * GIB, moeCacheMib: 16 * GIB }),
    );
    expect(cached!.vramTotalGb - base!.vramTotalGb).toBeCloseTo(16, 1);
    expect(cached!.ramTotalGb).toBeCloseTo(base!.ramTotalGb, 1);
  });

  it("a deliberate CPU-expert launch is not discarded as a weight spill", () => {
    const row = {
      learnedVramMib: 4 * GIB,
      learnedHostMib: 32 * GIB,
      learnedHostModelMib: 32 * GIB,
    };
    const plain = evaluate(input(row));
    const experts = evaluate(input({ ...row, moeCpuExperts: true, moeCacheMib: 16 * GIB }));
    expect(plain?.memorySourceState).not.toBe("launch_exact");
    expect(experts?.memorySourceState).toBe("launch_exact");
    expect(experts?.vramTotalGb).toBeCloseTo(20.5, 1);
    expect(experts?.ramTotalGb).toBeGreaterThan(31);
  });

  it("a stale draft path with spec off adds nothing", () => {
    const m = evaluate(
      input({
        learnedVramMib: 20 * GIB,
        learnedHostMib: GIB,
        draftSizeMib: 2048,
        engineConfig: {
          ...input({}).engineConfig,
          extra_params: {
            ctx: 65_536,
            split: "none",
            device: "GPU-0",
            spec_type: "none",
            dflash_draft_model: "C:/models/draft.gguf",
          },
        },
      }),
    );
    expect(m?.vramTotalGb).toBeCloseTo(20.5, 1);
  });

  it("a learned row that excludes the draft gets the draft addon", () => {
    const withDraft = input({
      learnedVramMib: 40 * GIB,
      learnedHostMib: GIB,
      learnedSpecIncluded: false,
      draftSizeMib: 10 * GIB,
      engineConfig: {
        ...input({}).engineConfig,
        extra_params: {
          ctx: 65_536,
          split: "none",
          device: "GPU-0",
          spec_type: "draft-dflash",
          dflash_draft_model: "C:/models/draft.gguf",
        },
      },
    });
    const withoutDraft = evaluate({ ...withDraft, learnedSpecIncluded: true });
    // 10 GiB of draft + its measured overhead, not a confidence trick.
    expect(evaluate(withDraft)!.vramTotalGb).toBeGreaterThan(50);
    expect(withoutDraft!.vramTotalGb).toBeCloseTo(40.5, 1);
  });

  it("vision projector is charged to one card and disappears when off", () => {
    const base = {
      learnedVramMib: 20 * GIB,
      learnedHostMib: GIB,
      mmprojSizeMib: 888,
    };
    const off = evaluate(input({ ...base, visionOn: false }))!;
    const on = evaluate(input({ ...base, visionOn: true }))!;
    // 888 MiB on one card, not spread across the pool.
    expect(on.vramTotalGb - off.vramTotalGb).toBeCloseTo(888 / 1024, 2);
    expect(on.gpuAllocations[0].projectedLoadGb - off.gpuAllocations[0].projectedLoadGb)
      .toBeCloseTo(888 / 1024, 2);
  });

  it("a PLE lookup table is lazy SSD-mapped, not committed RAM or VRAM", () => {
    const m = evaluate(
      input({
        learnedVramMib: 80 * GIB,
        learnedHostMib: 0.9 * GIB,
        modelEngramMib: 27_466,
      }),
    )!;
    // The 26.8 GB PLE table is lazy-mapped on disk; it must not inflate VRAM or committed RAM.
    expect(m.vramTotalGb).toBeCloseTo(80.5, 1);
    expect(m.ramEngramGb).toBeGreaterThan(26);
    expect(m.ramTotalGb).toBeLessThan(2);
    expect(m.ramSpillGb).toBeCloseTo(0, 1);
  });

  it("draft host buffers are not a weight spill", () => {
    // A spec row has no host component breakdown; 5 GB of host buffers is normal, not a
    // reason to throw away the exact learned row and fall back to a base-only probe.
    const m = evaluate(
      input({
        learnedVramMib: 40 * GIB,
        learnedHostMib: 5 * GIB,
        learnedHostModelMib: undefined,
      }),
    );
    expect(m?.memorySourceState).toBe("launch_exact");
    expect(m?.vramTotalGb).toBeCloseTo(40.5, 1);
  });

  it("INCOMPLETE: a lone launch is scaled by its own measured KV", () => {
    // 40 GB @64K, 4 GB of it KV → +4 GB per +64K tokens → 44 GB @128K.
    const m = evaluate(
      input({
        learnedCurve: [{ ctx: 65_536, vramMib: 40 * GIB, hostMib: GIB, kvMib: 4 * GIB }],
        engineConfig: {
          ...input({}).engineConfig,
          extra_params: { ctx: 131_072, split: "none", device: "GPU-0" },
        },
      }),
    );
    expect(m?.memorySourceState).toBe("launch_other");
    expect(m?.memorySource?.kind).toBe("learned");
    expect(m?.memorySource?.exact).toBe(false);
    expect(m?.vramTotalGb).toBeCloseTo(44.5, 1);
    expect(m?.memorySourceAnchorCtx).toBe(65_536);
  });

  it("INCOMPLETE: falls back to header KV geometry when the row carries no KV", () => {
    // 40 blocks, 8 KV heads, head_dim 128, f16 → 0.15625 MiB per token.
    const m = evaluate(
      input({
        learnedCurve: [{ ctx: 65_536, vramMib: 40 * GIB, hostMib: GIB }],
        engineConfig: {
          ...input({}).engineConfig,
          extra_params: { ctx: 131_072, split: "none", device: "GPU-0" },
        },
      }),
    );
    expect(m?.vramTotalGb).toBeCloseTo(50.5, 1);
  });

  it("CURVE: two launches define a line at any CTX", () => {
    const m = evaluate(
      input({
        learnedCurve: [launchPoint(65_536, 40), launchPoint(262_144, 60)],
        engineConfig: {
          ...input({}).engineConfig,
          extra_params: { ctx: 131_072, split: "none", device: "GPU-0" },
        },
      }),
    );
    expect(m?.memorySourceState).toBe("launch_curve");
    expect(m?.memorySource?.kind).toBe("learned_curve");
    expect(m?.learnedInterpolated).toBe(true);
    // Linear between 40 @64K and 60 @256K → 46.67 @128K.
    expect(m?.vramTotalGb).toBeCloseTo(47.17, 1);
  });

  it("MEASURED: a probe at this CTX", () => {
    const m = evaluate(
      input({
        fitProbeVramMib: 50 * GIB,
        fitProbeHostMib: 1024,
        fitProbeAnchorCtx: 65_536,

        fitProbeMeasuredAt: "Nov 6, 12:00",
      }),
    );
    expect(m?.memorySourceState).toBe("probe_exact");
    expect(m?.memorySource?.kind).toBe("fit_probe");
    expect(m?.memorySource?.exact).toBe(true);
    expect(m?.vramTotalGb).toBeCloseTo(50.5, 1);
  });

  it("a probe is not painted at another CTX — there is no launch point to scale", () => {
    const m = evaluate(
      input({
        fitProbeVramMib: 50 * GIB,
        fitProbeComponentsMib: [
          { model_mib: 30 * GIB, ctx_mib: 8 * GIB, compute_mib: 12 * GIB },
        ],
        fitProbeAnchorCtx: 131_072,

        fitProbeMeasuredAt: "Nov 6, 12:00",
      }),
    );
    expect(m).toBeNull();
  });

  it("a launch that spilled weights to host is not a need measurement", () => {
    const spilled = { ctx: 65_536, vramMib: 20 * GIB, hostMib: 60 * GIB };
    // Alone: it cannot paint an EXACT need, and there is nothing else to paint.
    expect(evaluate(input({ learnedCurve: [spilled] }))).toBeNull();
    // With a probe it still paints, but from the probe, and keeps the spill as history.
    const m = evaluate(
      input({
        learnedCurve: [spilled],
        learnedVramMib: 20 * GIB,
        learnedHostMib: 60 * GIB,
        learnedHostModelMib: 58 * GIB,
        learnedAnchorCtx: 65_536,
        learnedMeasuredAt: "2026-11-06T10:00:00Z",
        fitProbeVramMib: 72 * GIB,
        fitProbeAnchorCtx: 65_536,

        fitProbeMeasuredAt: "Nov 6, 12:00",
      }),
    );
    expect(m?.memorySourceState).toBe("probe_exact");
    expect(m?.vramTotalGb).toBeCloseTo(72.5, 1);
    expect(m?.lastLaunchSpillGb).toBeCloseTo(58, 1);
  });

  it("INCOMPLETE CURVE: two probes give a line the KV slope cannot", () => {
    const m = evaluate(
      input({
        fitProbeCurve: [
          { ctx: 65_536, vramMib: 30 * GIB },
          { ctx: 196_608, vramMib: 60 * GIB },
        ],
        engineConfig: {
          ...input({}).engineConfig,
          extra_params: { ctx: 131_072, split: "none", device: "GPU-0" },
        },
      }),
    );
    expect(m?.memorySourceState).toBe("probe_curve");
    expect(m?.memorySource?.kind).toBe("fit_probe");
    expect(m?.memorySource?.exact).toBe(false);
    // 30 @64K → 60 @192K, so 45 @128K.
    expect(m?.vramTotalGb).toBeCloseTo(45.5, 1);
  });

  it("INCOMPLETE CURVE: a launch level anchored on a probe slope", () => {
    const m = evaluate(
      input({
        learnedCurve: [launchPoint(65_536, 40)],
        fitProbeCurve: [
          { ctx: 65_536, vramMib: 30 * GIB },
          { ctx: 196_608, vramMib: 60 * GIB },
        ],
        engineConfig: {
          ...input({}).engineConfig,
          extra_params: { ctx: 131_072, split: "none", device: "GPU-0" },
        },
      }),
    );
    expect(m?.memorySourceState).toBe("probe_anchored");
    // The launch measured 40 at 64K where the probe said 30; the +15 the probe predicts
    // by 128K is added to the measured level → 55, not 45.
    expect(m?.vramTotalGb).toBeCloseTo(55.5, 1);
  });

  it("a measured lookup table keeps a huge host row from reading as spill", () => {
    // DeepSeek-V4.1: 127 GB host, 125.9 GB of it the by-design Engram table. The header
    // size may be missing; the launch's own measurement must win.
    const m = evaluate(
      input({
        learnedCurve: [
          {
            ctx: 65_536,
            vramMib: 162_953,
            hostMib: 130_636,
            engramMib: 128_910,
          },
        ],
      }),
    );
    expect(m?.memorySourceState).toBe("launch_exact");
    expect(m?.lastLaunchSpillGb).toBeUndefined();
  });

  it("verdict FITS: one card holds the whole launch", () => {
    const m = evaluate(input({ learnedCurve: [launchPoint(65_536, 40)] }));
    expect(m?.fits).toBe(true);
    expect(m?.style.launchPaint).toBe("fit");
    expect(m?.style.uiTemplate.launchSummary).toBe("Fits — full on GPU");
  });

  it("verdict SPILL: over the card but inside VRAM+RAM", () => {
    // 95.5 GB on a 96 GB card with 87.9 free: over its headroom, far inside 151.9.
    const m = evaluate(input({ learnedCurve: [launchPoint(65_536, 95)] }));
    expect(m?.fits).toBe(true);
    expect(m?.style.launchPaint).toBe("offload");
    expect(m?.style.uiTemplate.launchSummary).toMatch(/^Fits with spill/);
  });

  it("verdict WON'T RUN: over VRAM plus RAM", () => {
    const m = evaluate(input({ learnedCurve: [launchPoint(65_536, 200)] }));
    expect(m?.fits).toBe(false);
    expect(m?.style.launchPaint).toBe("nofit");
    expect(m?.style.uiTemplate.launchSummary).toMatch(/^Won't run/);
  });

  it("a probe adds the vision projector; an anchored launch adds it once", () => {
    // 50 GB probe + 2 GB mmproj.
    const probe = evaluate(
      input({
        mmprojSizeMib: 2048,
        visionOn: true,
        fitProbeVramMib: 50 * GIB,
        fitProbeAnchorCtx: 65_536,

        fitProbeMeasuredAt: "Nov 6, 12:00",
      }),
    );
    expect(probe?.vramTotalGb).toBeCloseTo(52.5, 1);

    // Anchored: the learned launch level is engine-self and excludes the projector, so the
    // launch needs the same +2 GB exactly once (not once per source).
    const anchored = evaluate(
      input({
        mmprojSizeMib: 2048,
        visionOn: true,
        learnedCurve: [launchPoint(65_536, 40)],
        fitProbeCurve: [
          { ctx: 65_536, vramMib: 30 * GIB },
          { ctx: 196_608, vramMib: 60 * GIB },
        ],
        engineConfig: {
          ...input({}).engineConfig,
          extra_params: { ctx: 131_072, split: "none", device: "GPU-0" },
        },
      }),
    );
    expect(anchored?.memorySourceState).toBe("probe_anchored");
    expect(anchored?.vramTotalGb).toBeCloseTo(57.5, 1);
  });

  it("a probe adds the external draft head on our side", () => {
    // 2 GB draft weights + max(0.4, 55%) overhead = 3.1 GB.
    const m = evaluate(
      input({
        draftSizeMib: 2048,
        engineConfig: {
          ...input({}).engineConfig,
          extra_params: {
            ctx: 65_536,
            split: "none",
            device: "GPU-0",
            spec_type: "draft-dflash",
            dflash_draft_model: "C:/models/draft.gguf",
          },
        },
        fitProbeVramMib: 50 * GIB,
        fitProbeAnchorCtx: 65_536,

        fitProbeMeasuredAt: "Nov 6, 12:00",
      }),
    );
    expect(m?.vramTotalGb).toBeCloseTo(53.6, 1);
  });

  it("a by-design host lookup table is not spill", () => {
    // 120 GB host row, all of it the model's Engram table: still a full-GPU launch point.
    const m = evaluate(
      input({
        modelEngramMib: 120 * GIB,
        learnedCurve: [{ ctx: 65_536, vramMib: 40 * GIB, hostMib: 121 * GIB }],
      }),
    );
    expect(m?.memorySourceState).toBe("launch_exact");
    expect(m?.lastLaunchSpillGb).toBeUndefined();
  });

  it("forecastCurve includes runtime overhead, vision, and expert cache, sorted ascending", () => {
    const m = evaluate(
      input({
        learnedCurve: [launchPoint(131_072, 20), launchPoint(32_768, 12)],
        mmprojSizeMib: 1024,
        visionOn: true,
        moeCpuExperts: true,
        moeCacheMib: 8 * GIB,
      }),
    )!;
    // 65,536 interpolated between 12 @32K and 20 @128K = 14.67 + 0.5 runtime + 1.0 vision + 8.0 cache = 24.17
    expect(m.forecastCurve?.map((p) => p.ctx)).toEqual([32_768, 65_536, 131_072]);
    const atLive = m.forecastCurve?.find((p) => p.ctx === 65_536);
    expect(atLive?.gb).toBeCloseTo(m.vramTotalGb, 2);
    expect(m.forecastCurve![0].gb).toBeCloseTo(12 + 0.5 + 1 + 8, 1);
  });

  it("reactive keys: cpu_moe invalidates probe/learned; moe_cache_mib invalidates liveEvalKey only", () => {
    const base = { backend_type: "ggml-master", kv_quant: "q8_0", split: "none", ctx: 65_536, cpu_moe: "off", moe_cache_auto: "off", moe_cache_mib: 0 };
    const cmoe0 = { ...base, cpu_moe: "on", moe_cache_mib: 0 };
    const cmoe8 = { ...base, cpu_moe: "on", moe_cache_mib: 8192 };

    expect(fitProbeKey(cmoe0, false)).not.toBe(fitProbeKey(base, false));
    expect(learnedIdentityKey(cmoe0, false)).not.toBe(learnedIdentityKey(base, false));

    expect(fitProbeKey(cmoe8, false)).toBe(fitProbeKey(cmoe0, false));
    expect(learnedIdentityKey(cmoe8, false)).toBe(learnedIdentityKey(cmoe0, false));
    expect(liveEvalKey(cmoe8, false)).not.toBe(liveEvalKey(cmoe0, false));
  });

  it("chooseSecondCtx picks furthest lower for >=32K and ~32K for <32K", () => {
    expect(chooseSecondCtx(65_536, [4096, 8192, 32_768, 65_536])).toBe(4096);
    expect(chooseSecondCtx(4096, [4096, 8192, 16_384, 32_768, 65_536])).toBe(32_768);
  });

  it("computeAutoMoeCacheGb sizes single and asymmetric multi-GPU caches with and without -ts", () => {
    // Single 16 GB GPU: 16 - 4 base - 1.25 headroom = 10.75 GB, snapped to 256 MiB, capped by hostExpertsGb
    const single = computeAutoMoeCacheGb({
      perGpuBaseGb: [4],
      gpuAvailableGb: [16],
      hostExpertsGb: 40,
      targetIdx: 0,
    });
    expect(single.totalCacheGb).toBeCloseTo(10.75, 1);

    // Asymmetric 16 GB + 96 GB WITH explicit -ts 0.5 / 0.5: tightest card (16 GB) caps total cache
    const multiWithTs = computeAutoMoeCacheGb({
      perGpuBaseGb: [2, 2],
      gpuAvailableGb: [16, 96],
      hostExpertsGb: 40,
      targetIdx: 0,
      splitWeights: [0.5, 0.5],
    });
    // 16 - 2 - 1.25 = 12.75 avail on GPU0 -> / 0.5 = 25.5 GB total (12.75 per card)
    expect(multiWithTs.totalCacheGb).toBeCloseTo(25.5, 1);
    expect(multiWithTs.perGpuCacheGb[0]).toBeCloseTo(12.75, 1);
    expect(multiWithTs.perGpuCacheGb[1]).toBeCloseTo(12.75, 1);

    // Asymmetric 16 GB + 96 GB WITHOUT -ts: upstream splits by remaining free VRAM (14 vs 94 GB),
    // so both cards contribute proportionally and all 40 GB of host experts fit in cache.
    const multiNoTs = computeAutoMoeCacheGb({
      perGpuBaseGb: [2, 2],
      gpuAvailableGb: [16, 96],
      hostExpertsGb: 40,
      targetIdx: 0,
    });
    expect(multiNoTs.totalCacheGb).toBeCloseTo(40.0, 1);
    expect(multiNoTs.perGpuCacheGb[1]).toBeGreaterThan(multiNoTs.perGpuCacheGb[0] * 5);
  });

  it("evaluate with moeCpuExperts + moeCacheAuto sizes cache and keeps CTX ribbon on base", () => {
    const m = evaluate(
      input({
        learnedCurve: [launchPoint(32_768, 4, 32), launchPoint(131_072, 8, 32)],
        moeCpuExperts: true,
        moeCacheAuto: true,
      }),
    )!;
    expect(m.moeOverdrive?.active).toBe(true);
    expect(m.moeOverdrive?.autoCache).toBe(true);
    expect(m.moeOverdrive?.cacheMib).toBeGreaterThan(0);
    expect(m.style.vramNeedTone).toBe("ok");
    expect(m.ramSpillGb).toBe(0);
    const atLive = m.forecastCurve?.find((p) => p.ctx === 65_536);
    expect(atLive?.gb).toBeCloseTo(m.moeOverdrive!.baseVramGb, 1);
  });

  it("Engram host table + small host embeddings keep ramNeedTone ok and ramWeightGb 0; real spill warns", () => {
    const engramFit = evaluate(
      input({
        modelEngramMib: 27_466,
        fitProbeVramMib: 14_000,
        fitProbeHostMib: 600,
        fitProbeHostModelMib: 300,
      }),
    );
    expect(engramFit).not.toBeNull();
    expect(engramFit!.style.ramNeedTone).toBe("ok");
    expect(engramFit!.ramEngramGb).toBeGreaterThan(26);
    expect(engramFit!.ramWeightGb).toBe(0);

    const realSpill = evaluate(
      input({
        modelEngramMib: 27_466,
        fitProbeVramMib: 14_000,
        fitProbeHostMib: 34_000,
        fitProbeHostModelMib: 33_000,
      }),
    );
    expect(realSpill).not.toBeNull();
    expect(realSpill!.style.ramNeedTone).toBe("warn");
    expect(realSpill!.ramWeightGb).toBeGreaterThan(2.5);
  });

  it("Overdrive + Engram keeps lazy Engram out of committed ramNeedGb", () => {
    const m = evaluate(
      input({
        modelMeta: { ...input({}).modelMeta, file_size_bytes: Math.round(61.9 * 1024 ** 3) },
        learnedCurve: [launchPoint(32_768, 4, 32.3), launchPoint(131_072, 8, 32.3)],
        moeCpuExperts: true,
        moeCacheAuto: true,
        modelEngramMib: 27_443,
      }),
    )!;
    expect(m.moeOverdrive?.active).toBe(true);
    expect(m.moeOverdrive?.ssdPaged).toBe(false);
    expect(m.moeOverdrive?.hostExpertsGb).toBeCloseTo(32.3, 1);
    expect(m.ramEngramGb).toBeCloseTo(26.8, 1);
    expect(m.ramTotalGb).toBeCloseTo(32.3, 1);
  });

  it("Overdrive + Engram gates --no-host on pinned RAM cap (DeepSeek-V4.1 Full vs Coder)", () => {
    const dsv41Full256 = evaluate(
      input({
        modelMeta: { ...input({}).modelMeta, file_size_bytes: Math.round(279.8 * 1024 ** 3) },
        fitProbeVramMib: Math.round(10.9 * 1024),
        fitProbeHostMib: Math.round(272.8 * 1024),
        moeCpuExperts: true,
        moeCacheAuto: true,
        modelEngramMib: Math.round(125.9 * 1024),
        ramManufacturedGb: 256,
        ramAvailableGb: 210,
      }),
    )!;
    expect(dsv41Full256.fits).toBe(true);
    expect(dsv41Full256.moeOverdrive?.ssdPaged).toBe(true);
    expect(dsv41Full256.style.launchPaint).toBe("fit");
    expect(dsv41Full256.style.ramNeedTone).toBe("warn");
    expect(dsv41Full256.style.uiTemplate.launchSummary).toContain("--no-host");
    expect(dsv41Full256.moeOverdrive?.hostExpertsGb).toBeCloseTo(146.9, 1);
    expect(dsv41Full256.ramEngramGb).toBeCloseTo(125.9, 1);
    expect(dsv41Full256.ramTotalGb).toBeCloseTo(146.9, 1);

    const dsv41Coder256 = evaluate(
      input({
        modelMeta: { ...input({}).modelMeta, file_size_bytes: Math.round(68.1 * 1024 ** 3) },
        fitProbeVramMib: Math.round(10.9 * 1024),
        fitProbeHostMib: Math.round(62.0 * 1024),
        moeCpuExperts: true,
        moeCacheAuto: true,
        modelEngramMib: Math.round(125.9 * 1024),
        ramManufacturedGb: 256,
        ramAvailableGb: 185,
      }),
    )!;
    expect(dsv41Coder256.fits).toBe(true);
    expect(dsv41Coder256.moeOverdrive?.ssdPaged).toBe(false);
    expect(dsv41Coder256.style.launchPaint).toBe("fit");
    expect(dsv41Coder256.style.ramNeedTone).toBe("ok");
    expect(dsv41Coder256.moeOverdrive?.hostExpertsGb).toBeCloseTo(62.0, 1);
    expect(dsv41Coder256.ramEngramGb).toBeCloseTo(125.9, 1);
    expect(dsv41Coder256.ramTotalGb).toBeCloseTo(62.0, 1);

    const dsv41Full384 = evaluate(
      input({
        modelMeta: { ...input({}).modelMeta, file_size_bytes: Math.round(279.8 * 1024 ** 3) },
        fitProbeVramMib: Math.round(10.9 * 1024),
        fitProbeHostMib: Math.round(272.8 * 1024),
        moeCpuExperts: true,
        moeCacheAuto: true,
        modelEngramMib: Math.round(125.9 * 1024),
        ramManufacturedGb: 384,
        ramAvailableGb: 340,
      }),
    )!;
    expect(dsv41Full384.fits).toBe(true);
    expect(dsv41Full384.moeOverdrive?.ssdPaged).toBe(false);
    expect(dsv41Full384.style.launchPaint).toBe("fit");
    expect(dsv41Full384.style.ramNeedTone).toBe("ok");
    expect(dsv41Full384.moeOverdrive?.hostExpertsGb).toBeCloseTo(146.9, 1);
    expect(dsv41Full384.ramEngramGb).toBeCloseTo(125.9, 1);
    expect(dsv41Full384.ramTotalGb).toBeCloseTo(146.9, 1);
    expect(dsv41Full384.moeOverdrive?.coveragePct).toBeGreaterThanOrEqual(50);

    const plainOverRam = evaluate(
      input({
        modelMeta: { ...input({}).modelMeta, file_size_bytes: Math.round(279.8 * 1024 ** 3) },
        fitProbeVramMib: Math.round(10.9 * 1024),
        fitProbeHostMib: Math.round(280.0 * 1024),
        moeCpuExperts: false,
        modelEngramMib: 0,
        ramAvailableGb: 240,
      }),
    )!;
    expect(plainOverRam.fits).toBe(false);
    expect(plainOverRam.style.launchPaint).toBe("nofit");
  });

  it("vision toggle invalidates liveEvalKey and adds/removes mmprojSizeMib on vramTotalGb", () => {
    const base = { backend_type: "ggml-master", kv_quant: "q8_0", split: "none", ctx: 65_536, vision: "auto" };
    const off = { ...base, vision: "off" };
    expect(liveEvalKey(base, false)).not.toBe(liveEvalKey(off, false));

    const withVision = evaluate(input({ learnedCurve: [launchPoint(65_536, 40)], mmprojSizeMib: 1024, visionOn: true }))!;
    const noVision = evaluate(input({ learnedCurve: [launchPoint(65_536, 40)], mmprojSizeMib: 1024, visionOn: false }))!;
    expect(withVision.vramTotalGb - noVision.vramTotalGb).toBeCloseTo(1.0, 2);
  });

  it("selective 2-of-3 GPU split reports 2 GPUs and leaves unselected GPU at 0", () => {
    const gpus3 = [
      { ...gpu(), index: 0, memory_free: 95 * 1024 },
      { ...gpu(), index: 1, memory_free: 95 * 1024 },
      { ...gpu(), index: 2, memory_total: 32_768, memory_total_manufactured: 32_768, memory_free: 31 * 1024 },
    ];
    const m = evaluate(
      input({
        gpus: gpus3,
        engineConfig: {
          ...input({}).engineConfig,
          extra_params: { ctx: "65536", kv_quant: "q8_0", split: "layer", device: "GPU-0,GPU-1" },
        },
        fitProbeVramMib: 60 * 1024,
        fitProbeHostMib: 1500,
        fitProbeHostModelMib: 0,
      }),
    )!;
    expect(m.style.uiTemplate.heroText).toContain("split across 2 GPUs");
    expect(m.gpuAllocations[2].projectedLoadGb).toBe(0);
    expect(m.gpuAllocations[0].projectedLoadGb).toBeGreaterThan(20);
    expect(m.gpuAllocations[1].projectedLoadGb).toBeGreaterThan(20);
  });

  it("high-CTX host compute buffer over 2.5 GB with 0 host model weights does not paint spill/amber", () => {
    const m = evaluate(
      input({
        fitProbeVramMib: 30 * 1024,
        fitProbeHostMib: 2650,
        fitProbeHostModelMib: 0,
      }),
    )!;
    expect(m.fits).toBe(true);
    expect(m.style.launchPaint).toBe("fit");
    expect(m.style.vramNeedTone).toBe("ok");
  });

  it("Overdrive picks --load-mode none vs dio for in-graph CUDA lookup and enforces Windows multi-GPU WDDM pin cap", () => {
    // 384 GB host, 340 GB free, 146.9 GB host experts, 1 GPU: 2*146.9 + 4 = 297.8 <= 340 -> none
    const pinNone = evaluate(
      input({
        modelMeta: { ...input({}).modelMeta, file_size_bytes: Math.round(279.8 * 1024 ** 3) },
        fitProbeVramMib: Math.round(10.9 * 1024),
        fitProbeHostMib: Math.round(272.8 * 1024),
        fitProbeEngramMib: Math.round(125.9 * 1024),
        moeCpuExperts: true,
        moeCacheAuto: true,
        ramManufacturedGb: 384,
        ramAvailableGb: 340,
      }),
    )!;
    expect(pinNone.moeOverdrive?.ssdPaged).toBe(false);
    expect(pinNone.moeOverdrive?.recommendedLoadMode).toBe("none");
    expect(pinNone.moeOverdrive?.hostExpertsGb).toBeCloseTo(146.9, 1);

    // Same model on 384 GB host with 220 GB free: 146.9 + 4 <= 220 < 2*146.9 + 4 -> dio
    const pinDio = evaluate(
      input({
        modelMeta: { ...input({}).modelMeta, file_size_bytes: Math.round(279.8 * 1024 ** 3) },
        fitProbeVramMib: Math.round(10.9 * 1024),
        fitProbeHostMib: Math.round(272.8 * 1024),
        fitProbeEngramMib: Math.round(125.9 * 1024),
        moeCpuExperts: true,
        moeCacheAuto: true,
        ramManufacturedGb: 384,
        ramAvailableGb: 220,
      }),
    )!;
    expect(pinDio.moeOverdrive?.ssdPaged).toBe(false);
    expect(pinDio.moeOverdrive?.recommendedLoadMode).toBe("dio");

    // Same model split across 2 GPUs on 384 GB Windows host: WDDM pin budget = (192 - 4) / 2 = 94 GB < 146.9 -> ssdPaged
    const dualGpuPinCap = evaluate(
      input({
        gpus: [gpu(), { ...gpu(), index: 1 }],
        engineConfig: {
          ...input({}).engineConfig,
          extra_params: { ctx: "65536", kv_quant: "q8_0", split: "layer", device: "GPU-0,GPU-1" },
        },
        modelMeta: { ...input({}).modelMeta, file_size_bytes: Math.round(279.8 * 1024 ** 3) },
        fitProbeVramMib: Math.round(12.0 * 1024),
        fitProbeGpuBreakdownMib: [Math.round(6.0 * 1024), Math.round(6.0 * 1024)],
        fitProbeHostMib: Math.round(272.8 * 1024),
        fitProbeEngramMib: Math.round(125.9 * 1024),
        moeCpuExperts: true,
        moeCacheAuto: true,
        ramManufacturedGb: 384,
        ramAvailableGb: 340,
      }),
    )!;
    expect(dualGpuPinCap.moeOverdrive?.ssdPaged).toBe(true);
    expect(dualGpuPinCap.moeOverdrive?.recommendedLoadMode).toBeUndefined();
  });

  it("DIRECT -ncmoe trim subtracts offloaded experts from VRAM, adds pinned RAM, and fits without --no-host", () => {
    const dual96 = [
      { ...gpu(), index: 0, memory_total: 97_280, memory_free: 96_563, memory_total_manufactured: 98_304 },
      { ...gpu(), index: 1, memory_total: 97_280, memory_free: 96_563, memory_total_manufactured: 98_304 },
    ];
    const m = evaluate(
      input({
        gpus: dual96,
        engineConfig: {
          ...input({}).engineConfig,
          extra_params: { ctx: "32768", kv_quant: "q4_0", split: "layer", device: "GPU-0,GPU-1", n_cpu_moe: 2 },
        },
        modelMeta: { ...input({}).modelMeta, file_size_bytes: Math.round(311.5 * 1024 ** 3) },
        fitProbeVramMib: Math.round(186.9 * 1024),
        fitProbeHostMib: Math.round(126.6 * 1024),
        fitProbeEngramMib: Math.round(125.9 * 1024),
        layerSplitMib: [Math.round(89.0 * 1024), Math.round(88.5 * 1024)],
        ncmoeLayers: 2,
        ncmoeOffloadedGb: 9.4,
        ramManufacturedGb: 256,
        ramAvailableGb: 230,
      }),
    )!;
    expect(m.fits).toBe(true);
    expect(m.style.launchPaint).toBe("fit");
    expect(m.ncmoeTrim).toEqual({
      layers: 2,
      offloadedGb: 9.4,
      cacheGb: 0,
      autoCache: false,
      coveragePct: 0,
      ssdPaged: false,
      recommendedLoadMode: "none",
    });
    expect(m.ramTotalGb).toBeGreaterThanOrEqual(9.5);
    expect(m.ramTotalGb).toBeLessThan(12.0);
  });

  it("DIRECT -ncmoe with AUTO cache sizes cache strictly on GPU-0 and learned trim is not double-subtracted", () => {
    const dual96 = [
      { ...gpu(), index: 0, memory_total: 97_280, memory_free: 96_563, memory_total_manufactured: 98_304 },
      { ...gpu(), index: 1, memory_total: 97_280, memory_free: 96_563, memory_total_manufactured: 98_304 },
    ];
    const probeAuto = evaluate(
      input({
        gpus: dual96,
        engineConfig: {
          ...input({}).engineConfig,
          extra_params: { ctx: "65536", kv_quant: "q4_0", split: "layer", device: "GPU-0,GPU-1", n_cpu_moe: 2, moe_cache_auto: "on" },
        },
        modelMeta: { ...input({}).modelMeta, file_size_bytes: Math.round(311.5 * 1024 ** 3) },
        fitProbeVramMib: Math.round(186.9 * 1024),
        fitProbeHostMib: Math.round(126.6 * 1024),
        fitProbeEngramMib: Math.round(125.9 * 1024),
        layerSplitMib: [Math.round(88.0 * 1024), Math.round(89.5 * 1024)],
        ncmoeLayers: 2,
        ncmoeOffloadedGb: 9.4,
        moeCacheAuto: true,
        ramManufacturedGb: 256,
        ramAvailableGb: 230,
      }),
    )!;
    expect(probeAuto.fits).toBe(true);
    expect(probeAuto.ncmoeTrim?.autoCache).toBe(true);
    expect(probeAuto.ncmoeTrim!.cacheGb).toBeGreaterThan(2.0);
    // Cache sits strictly on GPU-0, not GPU-1.
    expect(probeAuto.gpuAllocations[0].projectedLoadGb).toBeGreaterThan(
      probeAuto.gpuAllocations[1].projectedLoadGb,
    );

    // Learned launch keyed on ncmoe=2 already reflects the trimmed VRAM (177.5 GB, NOT 186.9 GB).
    const learnedTrim = evaluate(
      input({
        gpus: dual96,
        engineConfig: {
          ...input({}).engineConfig,
          extra_params: { ctx: "65536", kv_quant: "q4_0", split: "layer", device: "GPU-0,GPU-1", n_cpu_moe: 2 },
        },
        modelMeta: { ...input({}).modelMeta, file_size_bytes: Math.round(311.5 * 1024 ** 3) },
        learnedVramMib: Math.round(177.5 * 1024),
        learnedHostMib: Math.round(9.8 * 1024),
        learnedEngramMib: Math.round(125.9 * 1024),
        learnedGpuBreakdownMib: [Math.round(88.0 * 1024), Math.round(89.5 * 1024)],
        ncmoeLayers: 2,
        ncmoeOffloadedGb: 9.4,
        ramManufacturedGb: 256,
        ramAvailableGb: 230,
      }),
    )!;
    // Must stay near 177.5 + runtime overhead (~179 GB), NOT double-subtract 9.4 GB down to ~169 GB.
    expect(learnedTrim.vramTotalGb).toBeGreaterThan(177.0);
    expect(learnedTrim.ramTotalGb).toBeLessThan(12.0);
  });

  it("Overdrive + spec reserves extra compute headroom and folds measured moe_borrow into TG coverage", () => {
    const baseOverdrive = evaluate(
      input({
        fitProbeVramMib: 10 * 1024,
        fitProbeHostMib: 120 * 1024,
        fitProbeComponentsMib: [{ model_mib: 6000, ctx_mib: 2240, compute_mib: 2000 }],
        moeCpuExperts: true,
        moeCacheAuto: true,
      }),
    )!;
    const withMtp = evaluate(
      input({
        engineConfig: {
          ...input({}).engineConfig,
          extra_params: { ctx: "65536", kv_quant: "q8_0", split: "none", spec_type: "draft-mtp" },
        },
        fitProbeVramMib: 10 * 1024,
        fitProbeHostMib: 120 * 1024,
        fitProbeComponentsMib: [{ model_mib: 6000, ctx_mib: 2240, compute_mib: 2000 }],
        moeCpuExperts: true,
        moeCacheAuto: true,
      }),
    )!;
    expect(withMtp.moeOverdrive!.cacheMib).toBeLessThan(baseOverdrive.moeOverdrive!.cacheMib);

    // Measured compute-buffer borrow boosts TG coverage without inflating vramTotalGb
    const withBorrow = evaluate(
      input({
        learnedCurve: [launchPoint(65_536, 10, 100)],
        learnedMoeBorrowMib: 10 * 1024,
        moeCpuExperts: true,
        moeCacheAuto: false,
        moeCacheMib: 40 * 1024,
      }),
    )!;
    const withoutBorrow = evaluate(
      input({
        learnedCurve: [launchPoint(65_536, 10, 100)],
        moeCpuExperts: true,
        moeCacheAuto: false,
        moeCacheMib: 40 * 1024,
      }),
    )!;
    expect(withBorrow.vramTotalGb).toBeCloseTo(withoutBorrow.vramTotalGb, 2);
    expect(withBorrow.moeOverdrive?.borrowedCacheMib).toBe(10 * 1024);
    expect(withBorrow.moeOverdrive?.coveragePct).toBe(50);
    expect(withoutBorrow.moeOverdrive?.coveragePct).toBe(40);
  });

  it("native probe with draftIncluded / reapIncluded does not double-count draft or double-subtract REAP", () => {
    const dual96 = [
      { ...gpu(), index: 0, memory_total: 97_280, memory_free: 96_000, memory_total_manufactured: 98_304 },
      { ...gpu(), index: 1, memory_total: 97_280, memory_free: 96_000, memory_total_manufactured: 98_304 },
    ];
    const baseCfg = {
      ...input({}).engineConfig,
      extra_params: {
        ctx: "65536",
        kv_quant: "q8_0",
        split: "tensor",
        device: "GPU-0,GPU-1",
        spec_type: "draft-dspark",
        dflash_draft_model: "C:/models/dspark.gguf",
        reap_prune_pct: 20,
      },
    };
    const nativeProbe = evaluate(
      input({
        gpus: dual96,
        gpuCalibration: [
          { index: 0, median_residual_mib: 512, samples: 1 },
          { index: 1, median_residual_mib: 512, samples: 1 },
        ],
        engineConfig: baseCfg,
        draftSizeMib: 8 * GIB,
        reapPrunePct: 20,
        reapSavedGb: 15,
        fitProbeVramMib: 80 * GIB,
        fitProbeGpuBreakdownMib: [40 * GIB, 40 * GIB],
        fitProbeAnchorCtx: 65_536,
        fitProbeDraftIncluded: true,
        fitProbeReapIncluded: true,
      }),
    )!;
    // 80 GiB probed + 2 * 0.5 GiB calibration = 81.0 GiB (no +8 GiB draft addon, no -15 GiB REAP double-sub)
    expect(nativeProbe.vramTotalGb).toBeCloseTo(81.0, 1);

    const legacyProbe = evaluate(
      input({
        gpus: dual96,
        gpuCalibration: [
          { index: 0, median_residual_mib: 512, samples: 1 },
          { index: 1, median_residual_mib: 512, samples: 1 },
        ],
        engineConfig: baseCfg,
        draftSizeMib: 8 * GIB,
        reapPrunePct: 20,
        reapSavedGb: 15,
        fitProbeVramMib: 80 * GIB,
        fitProbeGpuBreakdownMib: [40 * GIB, 40 * GIB],
        fitProbeAnchorCtx: 65_536,
        fitProbeDraftIncluded: false,
        fitProbeReapIncluded: false,
      }),
    )!;
    // Legacy probe still applies draft addon (+9.25 GiB) and REAP delta (-15 GiB)
    expect(legacyProbe.vramTotalGb).toBeLessThan(nativeProbe.vramTotalGb - 4.0);
  });

  it("BW_FAST repack caps against NVML physical free VRAM minus floor and never causes OOM", () => {
    // Ample headroom: 90 GiB free, 20 GiB base + 0.5 GiB OH + 0.375 GiB BW pool = 20.875 GiB;
    // headroom above 12 GiB floor = 57.125 GiB > 23 GiB repack -> adds full 23 GiB.
    const ample = evaluate(
      input({
        fitProbeVramMib: 20 * GIB,
        fitProbeGpuBreakdownMib: [20 * GIB],
        fitProbeAnchorCtx: 65_536,
        fitProbeBwFastActive: true,
        fitProbeBwRepackMib: [23 * GIB],
        fitProbeBwRepackFloorGib: 12,
      }),
    )!;
    expect(ample.vramTotalGb).toBeCloseTo(43.88, 1);
    expect(ample.fits).toBe(true);
    expect(ample.style.launchPaint).toBe("fit");

    // Tight headroom: 90 GiB free, 80 GiB base -> free after base (~9.1 GiB) < 12 GiB floor -> 0 repack, still FITS!
    const tight = evaluate(
      input({
        fitProbeVramMib: 80 * GIB,
        fitProbeGpuBreakdownMib: [80 * GIB],
        fitProbeAnchorCtx: 65_536,
        fitProbeBwFastActive: true,
        fitProbeBwRepackMib: [10 * GIB],
        fitProbeBwRepackFloorGib: 12,
      }),
    )!;
    expect(tight.vramTotalGb).toBeCloseTo(80.88, 1);
    expect(tight.fits).toBe(true);
    expect(tight.style.launchPaint).toBe("fit");
  });

  it("fitProbeKey invalidates on binary_profile, unified_kv, swa_full, and reap_prune_pct", () => {
    const base = {
      backend_type: "ggml-master",
      binary_profile: "vanilla",
      kv_quant: "q8_0",
      split: "tensor",
      unified_kv: "on",
      swa_full: "off",
      reap_prune_pct: 0,
    };
    expect(fitProbeKey({ ...base, binary_profile: "blackwell" }, false)).not.toBe(fitProbeKey(base, false));
    expect(fitProbeKey({ ...base, unified_kv: "off" }, false)).not.toBe(fitProbeKey(base, false));
    expect(fitProbeKey({ ...base, swa_full: "on" }, false)).not.toBe(fitProbeKey(base, false));
    expect(fitProbeKey({ ...base, reap_prune_pct: 20, reap_profile: "p.reap" }, false)).not.toBe(fitProbeKey(base, false));
    // backend_sampling mirrors output.weight under tensor split only; single/layer stay invariant
    expect(fitProbeKey({ ...base, split: "tensor", backend_sampling: "on" }, false)).not.toBe(
      fitProbeKey({ ...base, split: "tensor", backend_sampling: "off" }, false),
    );
    expect(fitProbeKey({ ...base, split: "none", backend_sampling: "on" }, false)).toBe(
      fitProbeKey({ ...base, split: "none", backend_sampling: "off" }, false),
    );
    expect(fitProbeKey({ ...base, split: "layer", backend_sampling: "on" }, false)).toBe(
      fitProbeKey({ ...base, split: "layer", backend_sampling: "off" }, false),
    );
  });
});
