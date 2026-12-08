import { describe, expect, it } from "vitest";
import {
  buildAllExternalClientPresets,
  buildExternalClientPreset,
  EXTERNAL_CLIENT_IDS,
} from "./externalClientPresets";

describe("externalClientPresets", () => {
  const endpoint = { port: 8102, modelId: "BRAIN-Qwen3", nCtx: 65536 };

  it("produces one preset per supported external client pointing at the slot port", () => {
    const presets = buildAllExternalClientPresets(endpoint);
    expect(presets.map((p) => p.id)).toEqual(EXTERNAL_CLIENT_IDS);
    for (const preset of presets) {
      expect(preset.snippet).toContain("8102");
      expect(preset.snippet).toContain("BRAIN-Qwen3");
    }
  });

  it("emits valid JSON for Cline, Roo Code, and OpenCode presets", () => {
    for (const id of ["cline", "roo-code", "opencode"] as const) {
      const preset = buildExternalClientPreset(id, endpoint);
      const parsed = JSON.parse(preset.snippet) as Record<string, unknown>;
      expect(parsed).toBeTruthy();
    }
  });

  it("points Claude Code at the root server URL without trailing /v1", () => {
    const claude = buildExternalClientPreset("claude-code", endpoint);
    expect(claude.snippet).toContain('ANTHROPIC_BASE_URL = "http://127.0.0.1:8102"');
    expect(claude.snippet).not.toContain("/v1");
  });
});
