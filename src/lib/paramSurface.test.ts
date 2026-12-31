import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import {
  USER_ADDED_UI_GROUP,
  groupEditCaps,
  isDedicatedSurfaceParam,
  paramEditCaps,
} from "./paramSurface";
import {
  templateParallelOptionsForProvider,
  templateParallelOptionsFromParams,
} from "./engineSurfaces";
import type { ProviderConfig, UserEditedTemplateParam } from "./types";

const here = dirname(fileURLToPath(import.meta.url));
const masterFactoryPath = join(
  here,
  "..",
  "..",
  "src-tauri",
  "runtime",
  "ggml-master",
  "config",
  "ggml-master-default-config.json",
);

describe("paramSurface invariants", () => {
  it("every curated factory param in ggml-master maps to a dedicated UI surface", () => {
    const factory = JSON.parse(readFileSync(masterFactoryPath, "utf8")) as {
      params: Array<{ key: string; ui_group?: string; dock?: string }>;
    };
    const unmapped = factory.params
      .filter((p) => !isDedicatedSurfaceParam(p))
      .map((p) => `${p.key} (${p.ui_group ?? ""})`);
    expect(unmapped).toEqual([]);
  });

  it("user-added catalog params outside known surfaces render as free chips", () => {
    expect(
      isDedicatedSurfaceParam({
        key: "custom_my_flag",
        ui_group: USER_ADDED_UI_GROUP,
      }),
    ).toBe(false);
  });

  it("any param added to SAMPLER group automatically routes to the sampler surface", () => {
    expect(
      isDedicatedSurfaceParam({
        key: "dry_multiplier",
        ui_group: "SAMPLER",
      }),
    ).toBe(true);
  });

  it("locks factory param structure for regular users while allowing value customization", () => {
    const caps = paramEditCaps("user", { isFactoryProvider: true, isFactoryParam: true });
    expect(caps.addValue).toBe(true);
    expect(caps.deleteUserValue).toBe(true);
    expect(caps.hideValue).toBe(true);
    expect(caps.changeDefault).toBe(true);
    expect(caps.restoreParam).toBe(true);

    expect(caps.deleteFactoryValue).toBe(false);
    expect(caps.deleteParam).toBe(false);
    expect(caps.editMetadata).toBe(false);
    expect(caps.hideParam).toBe(false);
    expect(caps.reorderParam).toBe(false);
    expect(caps.essentialsCurate).toBe(false);
  });

  it("gives regular users full row control on user-added catalog params and custom providers", () => {
    for (const ctx of [
      { isFactoryProvider: true, isFactoryParam: false },
      { isFactoryProvider: false, isFactoryParam: false },
    ]) {
      const caps = paramEditCaps("user", ctx);
      expect(caps.addValue).toBe(true);
      expect(caps.deleteUserValue).toBe(true);
      expect(caps.deleteFactoryValue).toBe(true);
      expect(caps.hideValue).toBe(true);
      expect(caps.changeDefault).toBe(true);
      expect(caps.hideParam).toBe(true);
      expect(caps.deleteParam).toBe(true);
      expect(caps.editMetadata).toBe(true);
    }
  });

  it("keeps group layout mutations DEV-only", () => {
    expect(groupEditCaps("locked")).toEqual({
      create: false,
      rename: false,
      deleteEmpty: false,
      reorder: false,
      moveParam: false,
    });
    expect(groupEditCaps("user")).toEqual({
      create: false,
      rename: false,
      deleteEmpty: false,
      reorder: false,
      moveParam: false,
    });
    expect(groupEditCaps("dev")).toEqual({
      create: true,
      rename: true,
      deleteEmpty: true,
      reorder: true,
      moveParam: true,
    });
  });

  it("derives Fusion bench AGENTS chips strictly from the template parallel param (factory + user-added − hidden)", () => {
    const factory = JSON.parse(readFileSync(masterFactoryPath, "utf8")) as {
      params: Array<{ key: string; label?: string; values?: (string | number)[]; default?: string | number }>;
    };
    const parallelRaw = factory.params.find((p) => p.key === "parallel");
    expect(parallelRaw).toBeDefined();

    const baseParam: UserEditedTemplateParam = {
      key: "parallel",
      label: parallelRaw!.label ?? "PARALLEL",
      values: parallelRaw!.values ?? [],
      order: 0,
      defaultValue: parallelRaw!.default ?? 1,
    };

    // Exact factory set from template (e.g. [1, 2, 4, 8, 16, 24, 32, 48, 64, 96, 128])
    const expectedFactory = (parallelRaw!.values ?? []).map(Number).sort((a, b) => a - b);
    expect(templateParallelOptionsFromParams([baseParam])).toEqual(expectedFactory);

    // User additions appear sorted; catalog-hidden values drop out.
    const customized: UserEditedTemplateParam = {
      ...baseParam,
      userAddedValues: [12, 512],
      hiddenValues: [2, 24],
    };
    expect(templateParallelOptionsFromParams([customized])).toEqual(
      Array.from(
        new Set([...expectedFactory.filter((n) => n !== 2 && n !== 24), 12, 512]),
      ).sort((a, b) => a - b),
    );

    // Provider resolution picks the running seat's provider template (and returns [] when absent).
    const providers = [
      { id: "ggml-master", userEditedTemplateParams: [customized] },
      { id: "custom-no-parallel", userEditedTemplateParams: [{ key: "ctx", label: "CTX", values: [4096], order: 0 }] },
    ] as unknown as ProviderConfig[];

    expect(templateParallelOptionsForProvider(providers, "ggml-master", [baseParam])).toEqual(
      templateParallelOptionsFromParams([customized]),
    );
    expect(templateParallelOptionsForProvider(providers, "custom-no-parallel", [baseParam])).toEqual([]);
    expect(templateParallelOptionsForProvider(providers, undefined, [baseParam])).toEqual(expectedFactory);
  });
});
