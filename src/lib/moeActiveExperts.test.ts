import { describe, expect, it } from "vitest";
import type { ModelMetadata } from "./types";
import { inspectMoeActiveExperts, resolveExpertUsedOverride } from "./moeActiveExperts";

function makeMeta(overrides: Partial<ModelMetadata> = {}): ModelMetadata {
  return {
    architecture: "deepseek41",
    modelTypeLabel: "400B-A16B",
    n_layer: 40,
    n_ctx_train: 131072,
    n_embd: 4096,
    n_head: 32,
    n_head_kv: 32,
    n_expert: 384,
    n_expert_used: 6,
    rope_freq_base: 10000,
    rope_dim: 64,
    feed_forward_length: 12288,
    expert_feed_forward_length: 1536,
    file_type_str: "Q2_K",
    bpw: 2.5,
    tensor_counts: {},
    total_params_str: "400B",
    vocab_size: 129280,
    general_name: "DeepSeek-V4.1",
    rope_scaling_type: "",
    tokenizer_model: "gpt2",
    file_size_bytes: 0,
    scan_timestamp: 0,
    file_created: 0,
    nextn_predict_layers: 0,
    rawKvs: {
      "deepseek41.expert_used_count": "6",
    },
    ...overrides,
  };
}

describe("moeActiveExperts", () => {
  it("allows reduce-only override on standard MoE models and never exceeds native", () => {
    const meta = makeMeta({ architecture: "deepseek41", n_expert: 384, n_expert_used: 6 });
    const spec = inspectMoeActiveExperts(meta);
    expect(spec.supported).toBe(true);
    expect(spec.minUsed).toBe(2);
    expect(spec.nativeUsed).toBe(6);

    expect(resolveExpertUsedOverride(meta, undefined)).toEqual({
      effective: 6,
      isReduced: false,
      overrideKv: null,
    });
    expect(resolveExpertUsedOverride(meta, 4)).toEqual({
      effective: 4,
      isReduced: true,
      overrideKv: "deepseek41.expert_used_count=int:4",
    });
    // Attempting to raise above native clamps back to native (no override emitted)
    expect(resolveExpertUsedOverride(meta, 10)).toEqual({
      effective: 6,
      isReduced: false,
      overrideKv: null,
    });
    // Values below minUsed clamp to minUsed
    expect(resolveExpertUsedOverride(meta, 1)).toEqual({
      effective: 2,
      isReduced: true,
      overrideKv: "deepseek41.expert_used_count=int:2",
    });
  });

  it("gates off grouped routing (expert_group_count > 1) but allows group_count == 1", () => {
    const grouped = makeMeta({
      architecture: "deepseek2",
      n_expert: 256,
      n_expert_used: 8,
      rawKvs: {
        "deepseek2.expert_used_count": "8",
        "deepseek2.expert_group_count": "8",
      },
    });
    expect(inspectMoeActiveExperts(grouped).supported).toBe(false);
    expect(resolveExpertUsedOverride(grouped, 6).overrideKv).toBeNull();

    const singleGroup = makeMeta({
      architecture: "nemotron_h_moe",
      n_expert: 512,
      n_expert_used: 22,
      rawKvs: {
        "nemotron_h_moe.expert_used_count": "22",
        "nemotron_h_moe.expert_group_count": "1",
      },
    });
    expect(inspectMoeActiveExperts(singleGroup).supported).toBe(true);
    expect(resolveExpertUsedOverride(singleGroup, 14).overrideKv).toBe(
      "nemotron_h_moe.expert_used_count=int:14",
    );
  });

  it("gates off dense models and per-layer variable expert arrays", () => {
    expect(inspectMoeActiveExperts(makeMeta({ n_expert: 0, n_expert_used: 0 })).isMoe).toBe(false);
    const variable = makeMeta({
      architecture: "custom_moe",
      rawKvs: { "custom_moe.expert_used_count": "[4, 6, 8]" },
    });
    expect(inspectMoeActiveExperts(variable).supported).toBe(false);
  });
});
