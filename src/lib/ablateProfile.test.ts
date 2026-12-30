import { describe, expect, it } from "vitest";
import {
  formatAblateSize,
  formatAblateStrength,
  inspectAblateSupport,
  resolveAblateState,
  type AblateProfileSummary,
} from "./ablateProfile";
import type { GgufShape, ModelMetadata } from "./types";

function makeMeta(n_layer: number, n_embd: number, hc = 0): { meta: ModelMetadata; shape?: GgufShape } {
  return {
    meta: {
      architecture: hc > 1 ? "qwen4exp" : "qwen3",
      n_layer,
      n_embd,
    } as unknown as ModelMetadata,
    shape: hc > 0 ? { hyperConnectionCount: hc, embeddingLength: n_embd } : undefined,
  };
}

const SAMPLE_PROFILE: AblateProfileSummary = {
  name: "uncensored",
  file_name: "Qwen3.8-Flash-Next__uncensored.ablate",
  path: "C:/AI-MASTER/models/model_EXTRAS/ablate/Qwen3.8-Flash-Next__uncensored.ablate",
  n_layer: 48,
  n_embd: 2560,
  n_stream: 4,
  rank: 2,
  has_tau: true,
  has_disclaimer_killer: true,
  active_layers: 32,
  first_active_layer: 16,
  last_active_layer: 47,
  file_size_kb: 3841,
  compatible: true,
  model_match: true,
};

describe("ablateProfile", () => {
  it("supports both dense and MoE/HC models with valid geometry", () => {
    const empty = makeMeta(0, 0);
    expect(inspectAblateSupport(empty.meta, empty.shape).supported).toBe(false);
    const dense = makeMeta(32, 4096);
    const denseSpec = inspectAblateSupport(dense.meta, dense.shape);
    expect(denseSpec.supported).toBe(true);
    expect(denseSpec.streamCount).toBe(1);

    const hc = makeMeta(48, 2560, 4);
    const hcSpec = inspectAblateSupport(hc.meta, hc.shape);
    expect(hcSpec.supported).toBe(true);
    expect(hcSpec.streamCount).toBe(4);
  });

  it("requires a compatible profile before activating effective strength", () => {
    const { meta, shape } = makeMeta(48, 2560, 4);
    const empty = resolveAblateState({ ablate_strength: 1.2 }, [], meta, shape);
    expect(empty.hasProfile).toBe(false);
    expect(empty.effectiveStrength).toBe(0);

    const mismatch = resolveAblateState(
      { ablate_strength: 1.2 },
      [{ ...SAMPLE_PROFILE, compatible: false }],
      meta,
      shape,
    );
    expect(mismatch.hasProfile).toBe(false);
    expect(mismatch.effectiveStrength).toBe(0);
  });

  it("auto-selects matching cross-quant profile and defaults flags cleanly", () => {
    const { meta, shape } = makeMeta(48, 2560, 4);
    const active = resolveAblateState({ ablate_strength: 1.2 }, [SAMPLE_PROFILE], meta, shape);
    expect(active.hasProfile).toBe(true);
    expect(active.profileRef).toBe(SAMPLE_PROFILE.path);
    expect(active.effectiveStrength).toBe(1.2);
    expect(active.gated).toBe(true);
    expect(active.midLayer).toBe(true);
    expect(active.noDisclaimer).toBe(true);
    expect(formatAblateSize(3841)).toBe("3.8 MB");
    expect(formatAblateStrength(1.2)).toBe("1.2×");
    expect(formatAblateStrength(0)).toBe("OFF");
  });
});
