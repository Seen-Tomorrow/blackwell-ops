import { describe, expect, it } from "vitest";
import {
  FULL_AUTO_SPEC_EXTRAS_DEFAULT,
  resolveFullAutoDecision,
} from "./fullAutoContract";
import {
  FULL_AUTO_WORKLOADS,
  MODEL_SAMPLER_BASELINE,
  canFitSingleGpuForFastest,
  matchesModelSampler,
  modelSamplerFrom,
  modelSamplerFromShape,
  pickAgentsModeForVram,
  pickSafeAutopilotCtx,
  resolveModelHeaderSampler,
  resolveModelSampler,
} from "./fullAutoGoals";

function input(overrides: Partial<Parameters<typeof resolveFullAutoDecision>[0]> = {}) {
  return {
    goal: "fastest" as const,
    workload: "coding" as const,
    capabilities: [] as ("mtp" | "dflash" | "eagle3")[],
    dflashLibraryReady: false,
    dflashGettable: false,
    kvQuantValues: ["q8_0", "q4_0"],
    hasBakedMtp: false,
    mtpDraftPath: "",
    ...overrides,
  };
}

describe("resolveFullAutoDecision", () => {
  it("uses baked-in MTP for FASTEST without a draft file", () => {
    const d = resolveFullAutoDecision(
      input({ capabilities: ["mtp"], hasBakedMtp: true }),
    );
    expect(d.spec.method).toBe("mtp");
    expect(d.spec.draftSource).toBe("built-in");
    expect(d.spec.needsDraft).toBe(false);
    expect(d.spec.specType).toBe("draft-mtp");
  });

  it("marks external MTP as needing a head until one is saved", () => {
    const d = resolveFullAutoDecision(input({ capabilities: ["mtp"] }));
    expect(d.spec.method).toBe("mtp");
    expect(d.spec.draftSource).toBe("none");
    expect(d.spec.needsDraft).toBe(true);
    expect(d.reasons.join(" ")).toMatch(/no head/i);
  });

  it("keeps a saved external MTP head", () => {
    const d = resolveFullAutoDecision(
      input({ capabilities: ["mtp"], mtpDraftPath: "C:/heads/mtp.gguf" }),
    );
    expect(d.spec.draftSource).toBe("saved");
    expect(d.spec.needsDraft).toBe(false);
  });

  it("falls back to DFlash when MTP is unavailable but a draft is ready", () => {
    const d = resolveFullAutoDecision(
      input({
        capabilities: ["dflash"],
        dflashLibraryReady: true,
        dflashGettable: true,
      }),
    );
    expect(d.spec.method).toBe("dflash");
    expect(d.spec.draftSource).toBe("external");
    expect(d.spec.needsDraft).toBe(false);
  });

  it("falls back to Off and hints when nothing is usable", () => {
    const d = resolveFullAutoDecision(input());
    expect(d.spec.method).toBe("off");
    expect(d.plan.speed).toBe("smart");
    expect(d.reasons.length).toBeGreaterThan(0);
  });

  it("uses the safe extras defaults and accepts overrides", () => {
    const d = resolveFullAutoDecision(
      input({ capabilities: ["mtp"], hasBakedMtp: true }),
    );
    expect(d.spec.extras).toEqual(FULL_AUTO_SPEC_EXTRAS_DEFAULT);

    const tuned = resolveFullAutoDecision(
      input({
        capabilities: ["mtp"],
        hasBakedMtp: true,
        specExtras: { nMax: 8, nMin: 2, pMin: 0.5 },
      }),
    );
    expect(tuned.spec.extras).toEqual({ nMax: 8, nMin: 2, pMin: 0.5 });
  });

  it("honors a FULL AUTO spec-lane override", () => {
    const off = resolveFullAutoDecision(
      input({ capabilities: ["mtp"], hasBakedMtp: true, speedOverride: "off" }),
    );
    expect(off.spec.method).toBe("off");

    const dflash = resolveFullAutoDecision(
      input({
        capabilities: ["dflash"],
        dflashLibraryReady: true,
        speedOverride: "dflash",
      }),
    );
    expect(dflash.spec.method).toBe("dflash");
  });
});

describe("AUTOPILOT VRAM & metadata sizing", () => {
  const rungs = [4096, 8192, 16384, 32768, 65536, 131072, 262144, 524288];

  it("caps MAX CTX by trainedCtx and live VRAM cliff instead of blindly picking 512K", () => {
    const curve = [
      { ctx: 4096, gb: 10 },
      { ctx: 65536, gb: 16 },
      { ctx: 131072, gb: 22 },
      { ctx: 262144, gb: 34 },
    ];
    expect(
      pickSafeAutopilotCtx({
        goal: "context",
        ctxOptions: rungs,
        trainedCtx: 262144,
        forecastCurve: curve,
        forecastFreeGb: 24, // 95% = 22.8 GB → 131072 fits, 262144 does not
      }),
    ).toBe(131072);

    expect(
      pickSafeAutopilotCtx({
        goal: "context",
        ctxOptions: rungs,
        trainedCtx: 32768,
        forecastCurve: curve,
        forecastFreeGb: 96,
      }),
    ).toBe(32768);
  });

  it("only pins single GPU for MAX PERFORMANCE when the model fits on one card", () => {
    const seventyB = 42 * 1024 * 1024 * 1024;
    expect(canFitSingleGpuForFastest(24 * 1024, seventyB)).toBe(false);
    expect(canFitSingleGpuForFastest(96 * 1024, seventyB)).toBe(true);
  });

  it("scales MAX AGENTS concurrency from free VRAM", () => {
    expect(pickAgentsModeForVram(24)).toBe("quad");
    expect(pickAgentsModeForVram(96)).toBe("octa");
  });
});

describe("sampler presets & M DEFAULTS", () => {
  it("drops the BATCH preset and keeps CHAT / CODING / LONG-DOC", () => {
    expect(FULL_AUTO_WORKLOADS.map((w) => w.id)).toEqual(["chat", "coding", "longdoc"]);
  });

  it("reads canonical general.sampling.penalty_* keys and ignores old wrong names", () => {
    const parsed = modelSamplerFrom({
      "general.sampling.temp": "0.6",
      "general.sampling.penalty_repeat": "1.1",
      "general.sampling.penalty_present": "0.5",
      "general.sampling.penalty_freq": "0.25",
      "general.sampling.repeat_penalty": "1.9",
      "general.sampling.presence_penalty": "1.9",
      "general.sampling.frequency_penalty": "1.9",
    });
    expect(parsed).toEqual({
      temp: 0.6,
      repeat_penalty: 1.1,
      presence_penalty: 0.5,
      frequency_penalty: 0.25,
    });
  });

  it("reads penalty fields from GgufShape with f32 tidying", () => {
    expect(
      modelSamplerFromShape({
        samplingTemp: 0.6000000238,
        samplingRepeatPenalty: 1.1000000238,
        samplingPresencePenalty: 0.5,
        samplingFrequencyPenalty: 0.25,
      }),
    ).toEqual({
      temp: 0.6,
      repeat_penalty: 1.1,
      presence_penalty: 0.5,
      frequency_penalty: 0.25,
    });
  });

  it("overlays GgufShape over rawKvs per key", () => {
    expect(
      resolveModelHeaderSampler(
        { samplingTemp: 0.5, samplingRepeatPenalty: 1.15 },
        {
          "general.sampling.temp": "0.9",
          "general.sampling.top_p": "0.92",
          "general.sampling.penalty_present": "0.4",
        },
      ),
    ).toEqual({
      temp: 0.5,
      top_p: 0.92,
      presence_penalty: 0.4,
      repeat_penalty: 1.15,
    });
    expect(resolveModelHeaderSampler(null, undefined)).toBeNull();
  });

  it("resets undeclared sampler keys to baseline and detects drift on any key", () => {
    const header = { temp: 0.5, repeat_penalty: 1.1 };
    const resolved = resolveModelSampler(header);
    expect(resolved).toEqual({
      ...MODEL_SAMPLER_BASELINE,
      temp: 0.5,
      repeat_penalty: 1.1,
    });

    expect(matchesModelSampler(resolved, header)).toBe(true);
    expect(matchesModelSampler({ ...resolved, presence_penalty: 1.5 }, header)).toBe(false);
    expect(matchesModelSampler({ ...resolved, top_k: 1 }, header)).toBe(false);
    expect(matchesModelSampler(resolved, null)).toBe(false);
    expect(matchesModelSampler(resolved, {})).toBe(false);

    const omittedPenalties = {
      temp: 0.5,
      top_p: MODEL_SAMPLER_BASELINE.top_p,
      top_k: MODEL_SAMPLER_BASELINE.top_k,
      min_p: MODEL_SAMPLER_BASELINE.min_p,
    };
    expect(matchesModelSampler(omittedPenalties, { temp: 0.5 })).toBe(true);
  });
});
