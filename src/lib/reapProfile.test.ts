import { describe, expect, it } from "vitest";
import {
  formatReapTokens,
  inspectReapSupport,
  resolveReapState,
  type ReapProfileSummary,
} from "./reapProfile";
import type { ModelMetadata } from "./types";

function makeMeta(n_expert: number, n_expert_used: number, n_layer = 40): ModelMetadata {
  return {
    architecture: "deepseek41",
    n_layer,
    n_expert,
    n_expert_used,
  } as unknown as ModelMetadata;
}

const SAMPLE_PROFILE: ReapProfileSummary = {
  name: "coder",
  file_name: "DeepSeek-V4.1-Flash-1214__coder.reap",
  path: "C:/AI-MASTER/models/model_EXTRAS/reap/DeepSeek-V4.1-Flash-1214__coder.reap",
  n_layer: 40,
  n_expert: 384,
  total_tokens: 40964,
  updated_unix_s: 1797800000,
  profiled_layers: 40,
  zero_hit_pct: 1.93,
  bottom_10_mass_pct: 0.07,
  bottom_20_mass_pct: 0.37,
  bottom_30_mass_pct: 1.04,
  compatible: true,
  model_match: true,
};

describe("reapProfile", () => {
  it("gates Virtual REAP to MoE models with >= 16 experts", () => {
    expect(inspectReapSupport(makeMeta(0, 0)).supported).toBe(false);
    expect(inspectReapSupport(makeMeta(8, 2)).supported).toBe(false);
    expect(inspectReapSupport(makeMeta(384, 6)).supported).toBe(true);
    expect(inspectReapSupport(makeMeta(512, 10, 48)).supported).toBe(true);
  });

  it("suppresses compaction when recording or when no compatible profile exists", () => {
    const meta = makeMeta(384, 6);
    const noProf = resolveReapState({ reap_prune_pct: 20 }, [], meta);
    expect(noProf.hasProfile).toBe(false);
    expect(noProf.effectivePrunePct).toBe(0);
    expect(noProf.keptExperts).toBe(384);

    const incompatible = { ...SAMPLE_PROFILE, compatible: false, n_expert: 512 };
    const mismatch = resolveReapState({ reap_prune_pct: 20 }, [incompatible], meta);
    expect(mismatch.hasProfile).toBe(false);
    expect(mismatch.effectivePrunePct).toBe(0);

    const rec = resolveReapState(
      { reap_profile: SAMPLE_PROFILE.path, reap_prune_pct: 20, reap_collect: "on" },
      [SAMPLE_PROFILE],
      meta,
    );
    expect(rec.collectArmed).toBe(true);
    expect(rec.effectivePrunePct).toBe(0);
  });

  it("matches by full path or auto-picks compatible profile across quants", () => {
    const meta = makeMeta(384, 6);
    const active = resolveReapState(
      { reap_prune_pct: 20, reap_collect: "off" },
      [SAMPLE_PROFILE],
      meta,
    );
    expect(active.hasProfile).toBe(true);
    expect(active.profileRef).toBe(SAMPLE_PROFILE.path);
    expect(active.effectivePrunePct).toBe(20);
    expect(active.keptExperts).toBe(307);
    expect(formatReapTokens(40964)).toBe("41K tok");
  });
});
