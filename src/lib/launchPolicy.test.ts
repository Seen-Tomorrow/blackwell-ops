/**
 * Leakage / policy unit tests.
 * Pure modules only; no React / localStorage.
 */
import { describe, expect, it } from "vitest";
import type { GpuInfo, UserEditedTemplateParam } from "./types";
import {
  JOE_FULL_AUTO_DEFAULTS,
  applyBatchPolicy,
  filterValuesToKeySet,
  getLaunchPolicy,
  mergeLaunchValues,
  resolveLaunchKeySet,
  resolveLaunchPolicyId,
  resolveSmartBatchPush,
  seedFullAutoProfile,
} from "./launchPolicy";
import { buildLaunchConfig, factoryDefaultsFromParams, type BuildLaunchConfigInput } from "./buildLaunchConfig";
import { pickHighNumeric } from "./multiAgentBooster";

function param(
  key: string,
  values: (string | number)[],
  opts?: Partial<UserEditedTemplateParam>,
): UserEditedTemplateParam {
  return {
    key,
    label: key.toUpperCase(),
    values,
    order: 0,
    hidden: false,
    defaultValue: values[0],
    factoryDefault: values[0],
    flag: `--${key.replace(/_/g, "-")}`,
    ptype: "arg_select",
    ui_group: "PERFORMANCE",
    note: "",
    ...opts,
  };
}

const template: UserEditedTemplateParam[] = [
  param("ctx", [8192, 32768], { ui_group: "SYSTEM", dock: "ctx" }),
  param("parallel", [1, 4, 8], { ui_group: "SYSTEM" }),
  param("kv_quant", ["q4_0", "q8_0", "f16"], { ui_group: "SYSTEM" }),
  param("reasoning", ["off", "on", 2000, 4000], { ui_group: "SYSTEM" }),
  param("vision", ["off", "auto", "on"], { ui_group: "FEATURE-FLAGS" }),
  param("flash_attn", ["off", "on"], { ui_group: "FEATURE-FLAGS" }),
  param("load_mode", ["auto", "mmap", "mlock"], { ui_group: "FEATURE-FLAGS" }),
  param("temp", [0.6, 0.8, 1.0], { ui_group: "SAMPLING", essential: false }),
  param("batch", [512, 2048, 8192, 16384], { essential: true }),
  param("ubatch", [256, 512, 2048], { essential: true }),
  param("split", ["none", "layer"], { ui_group: "SYSTEM" }),
  param("offload_mode", ["regular", "moe_optimal"], { ui_group: "SYSTEM" }),
  param("base_port", [8080], { ui_group: "SYSTEM", dock: "port" }),
  param("device", ["GPU-0", "GPU-1"], { ui_group: "MULTI-GPU" }),
];

const factoryDefaults = factoryDefaultsFromParams(template);
const essentialKeys = new Set(["device", "ctx", "batch", "ubatch", "base_port"]);

describe("resolveLaunchPolicyId", () => {
  it("maps FIT ON → full_auto", () => {
    expect(resolveLaunchPolicyId({ fullAutoMode: true, configView: "full" })).toBe("full_auto");
    expect(resolveLaunchPolicyId({ fullAutoMode: true, configView: "essentials" })).toBe("full_auto");
  });
  it("maps Assisted essentials / full", () => {
    expect(resolveLaunchPolicyId({ fullAutoMode: false, configView: "essentials" })).toBe(
      "assisted_essentials",
    );
    expect(resolveLaunchPolicyId({ fullAutoMode: false, configView: "full" })).toBe("assisted_full");
  });
});

describe("§8 leakage cases", () => {
  it("1: Assisted Full mlock does not seed Full Auto load_mode", () => {
    const legacy = {
      load_mode: "mlock",
      temp: 1.0,
      batch: 16384,
      vision: "auto",
      parallel: 8,
      kv_quant: "q8_0",
    };
    const fullAuto = seedFullAutoProfile({ legacyValues: legacy, factoryDefaults });
    expect(fullAuto.load_mode).toBe("auto");
    expect(fullAuto.vision).toBe("off"); // Joe default — not "auto" from Assisted
    expect(fullAuto.parallel).toBe(8); // cockpit kept
    expect(fullAuto.temp).toBe(factoryDefaults.temp); // not 1.0 from Assisted
    expect(fullAuto.batch).not.toBe(16384); // not power batch residue
  });

  it("1b: Full Auto launch emits auto not mlock from Assisted profile bag", () => {
    const assisted = { load_mode: "mlock", parallel: 1, kv_quant: "q8_0", ctx: 8192 };
    // Wrong bag (would be the old shared map) — Full Auto must still force Joe via merge
    const policy = getLaunchPolicy("full_auto");
    // Correct profile after seed:
    const profile = seedFullAutoProfile({
      legacyValues: assisted,
      factoryDefaults,
    });
    const merged = mergeLaunchValues({
      policy,
      factoryDefaults,
      profileValues: profile,
      cockpitLive: { parallel: 1 },
    });
    expect(merged.load_mode).toBe("auto");

    const keys = resolveLaunchKeySet({
      policy,
      essentialFactoryKeys: essentialKeys,
      specActive: false,
      allParams: template,
    });
    const filtered = filterValuesToKeySet(merged, keys);
    expect(filtered.load_mode).toBe("auto");
    expect(String(filtered.load_mode)).not.toBe("mlock");
  });

  it("2: Full Auto uses goal-owned profile batch (not smart_push)", () => {
    const policy = getLaunchPolicy("full_auto");
    expect(policy.batch).toBe("profile");
    // smart_push helper stays inert under profile policy
    const push = resolveSmartBatchPush({
      policy,
      pushBatch: true,
      batchValues: [512, 2048, 16384],
      ubatchValues: [256, 512, 2048],
      pickHigh: pickHighNumeric,
    });
    expect(push.batch).toBeUndefined();
    expect(push.ubatch).toBeUndefined();

    const kept = applyBatchPolicy({
      policy,
      merged: { batch: 16384, ubatch: 2048, parallel: 1 },
      factoryDefaults: { batch: 512, ubatch: 256 },
    });
    expect(kept.batch).toBe(16384);
    expect(kept.ubatch).toBe(2048);

    const power = getLaunchPolicy("assisted_full");
    expect(power.batch).toBe("profile");
  });

  it("2b: Full Auto never launches ubatch above batch after Essentials snapping", () => {
    const latencyTemplate = template.map((p) => {
      if (p.key === "batch") return { ...p, values: [512, 1024, 2048], defaultValue: 1024 };
      if (p.key === "ubatch") {
        return {
          ...p,
          values: [256, 512, 1536],
          defaultValue: 1536,
          essentialsHiddenValues: [256, 1536],
        };
      }
      return p;
    });
    const cfg = buildLaunchConfig({
      model: {
        path: "C:/models/test.gguf",
        author: "t",
        name: "test",
        quant: "Q4",
        size_str: "1G",
        vision: false,
      },
      finalAlias: "test",
      profileValues: { batch: 1024, ubatch: 256, parallel: 1 },
      policy: getLaunchPolicy("full_auto"),
      effectiveBackendType: "ggml-master",
      selectedBinaryProfile: "vanilla",
      fitLaunchSupported: false,
      essentialFactoryKeys: essentialKeys,
      allParamsResolved: latencyTemplate,
      gpus: [],
      runningSlotsForPlan: [],
      vramManifest: null,
      testFlagsEnabled: false,
      testFlags: "",
      testFlagsMode: "add",
    });
    expect(cfg.extra_params?.batch).toBe(1024);
    expect(cfg.extra_params?.ubatch).toBe(512);
  });

  it("3: Full Auto Think 2k sets reasoning budget; never forces vision", () => {
    const policy = getLaunchPolicy("full_auto");
    const profile = seedFullAutoProfile({
      legacyValues: { reasoning: 2000, parallel: 1 },
      factoryDefaults,
    });
    const merged = mergeLaunchValues({
      policy,
      factoryDefaults,
      profileValues: profile,
      cockpitLive: { reasoning: 2000, parallel: 1 },
    });
    expect(merged.reasoning).toBe(2000);
    expect(merged.vision).toBe(JOE_FULL_AUTO_DEFAULTS.vision);
    expect(merged.vision).toBe("off");
  });

  it("4: Header VISION ON survives cockpit merge (not overwritten by Agents)", () => {
    const policy = getLaunchPolicy("full_auto");
    const profile = {
      ...seedFullAutoProfile({ legacyValues: {}, factoryDefaults }),
      vision: "on",
    };
    // Cockpit plan only writes parallel/kv/reasoning — vision stays from profile
    const merged = mergeLaunchValues({
      policy,
      factoryDefaults,
      profileValues: profile,
      cockpitLive: { parallel: 8, kv_quant: "q4_0", reasoning: "on" },
    });
    expect(merged.vision).toBe("on");
    expect(merged.parallel).toBe(8);
  });

  it("ESS-hidden value is snapped off Full Auto / Essentials CLI", () => {
    const model = {
      path: "C:/models/test.gguf",
      author: "t",
      name: "test",
      quant: "Q4",
      size_str: "1G",
      vision: false,
    };
    const params = template.map((p) =>
      p.key === "batch"
        ? { ...p, essentialsHiddenValues: [16384], defaultValue: 512, factoryDefault: 512 }
        : p,
    );
    const cfg = buildLaunchConfig({
      model,
      finalAlias: "test",
      profileValues: {
        ...seedFullAutoProfile({ legacyValues: { parallel: 1 }, factoryDefaults }),
        batch: 16384,
      },
      policy: getLaunchPolicy("full_auto"),
      effectiveBackendType: "ggml-master",
      selectedBinaryProfile: "vanilla",
      fitLaunchSupported: false,
      essentialFactoryKeys: essentialKeys,
      allParamsResolved: params,
      gpus: [],
      runningSlotsForPlan: [],
      vramManifest: null,
      testFlagsEnabled: false,
      testFlags: "",
      testFlagsMode: "add",
    });
    expect(cfg.extra_params?.batch).not.toBe(16384);
    expect(cfg.extra_params?.batch).toBe(512);

    // Assisted Full keeps the power value
    const power = buildLaunchConfig({
      model,
      finalAlias: "test",
      profileValues: { batch: 16384, parallel: 1 },
      policy: getLaunchPolicy("assisted_full"),
      effectiveBackendType: "ggml-master",
      selectedBinaryProfile: "vanilla",
      fitLaunchSupported: false,
      essentialFactoryKeys: essentialKeys,
      allParamsResolved: params,
      gpus: [],
      runningSlotsForPlan: [],
      vramManifest: null,
      testFlagsEnabled: false,
      testFlags: "",
      testFlagsMode: "add",
    });
    expect(power.extra_params?.batch).toBe(16384);
  });

  it("5: Assisted Full temp=1.0 does not appear on Full Auto essentials key set", () => {
    const policy = getLaunchPolicy("full_auto");
    // Even if temp sneaks into merged values, key set filters it out
    const merged = mergeLaunchValues({
      policy,
      factoryDefaults,
      profileValues: { temp: 1.0, ctx: 8192, parallel: 1 },
    });
    const keys = new Set(
      resolveLaunchKeySet({
        policy,
        essentialFactoryKeys: essentialKeys,
        specActive: false,
        allParams: template,
      }),
    );
    const filtered = filterValuesToKeySet(merged, keys);
    expect(filtered.temp).toBeUndefined();
    expect(keys.has("temp")).toBe(false);
  });

  it("5b: Assisted Full key set includes temp", () => {
    const policy = getLaunchPolicy("assisted_full");
    const keys = resolveLaunchKeySet({
      policy,
      essentialFactoryKeys: essentialKeys,
      specActive: false,
      allParams: template,
    });
    expect(keys).toContain("temp");
  });

  it("6: Full Auto topology is fit_owned (device/split not from Assisted)", () => {
    const policy = getLaunchPolicy("full_auto");
    expect(policy.topology).toBe("fit_owned");
    // device/split may still be in bag; FIT builder ignores them in fullAutoMode
    const seeded = seedFullAutoProfile({
      legacyValues: { device: "GPU-1", split: "layer" },
      factoryDefaults,
    });
    expect(seeded.device).toBeUndefined();
    expect(seeded.split).toBeUndefined();
  });
});

describe("buildLaunchConfig policy metadata", () => {
  it("tags extra_params with __launch_policy", () => {
    const model = {
      path: "C:/models/test.gguf",
      author: "t",
      name: "test",
      quant: "Q4",
      size_str: "1G",
      vision: false,
      // no metadata → non-FIT simple path
    };
    const cfg = buildLaunchConfig({
      model,
      finalAlias: "test",
      profileValues: {
        ...seedFullAutoProfile({ legacyValues: { parallel: 1 }, factoryDefaults }),
        ctx: 8192,
      },
      policy: getLaunchPolicy("full_auto"),
      smartBatchPush: false,
      effectiveBackendType: "ggml-master",
      selectedBinaryProfile: "vanilla",
      fitLaunchSupported: false,
      essentialFactoryKeys: essentialKeys,
      allParamsResolved: template,
      gpus: [],
      runningSlotsForPlan: [],
      vramManifest: null,
      testFlagsEnabled: false,
      testFlags: "",
      testFlagsMode: "add",
    });
    expect(cfg.extra_params?.__launch_policy).toBe("full_auto");
    expect(cfg.extra_params?.__memory_mode).toBe("full_auto");
    expect(cfg.extra_params?.load_mode).toBe("auto");
    expect(cfg.extra_params?.temp).toBeUndefined();
  });

  it("Full Auto launches the goal-selected profile batch", () => {
    const model = {
      path: "C:/models/test.gguf",
      author: "t",
      name: "test",
      quant: "Q4",
      size_str: "1G",
      vision: false,
    };
    const withSmart = buildLaunchConfig({
      model,
      finalAlias: "test",
      profileValues: {
        ...seedFullAutoProfile({ legacyValues: { parallel: 1 }, factoryDefaults }),
        batch: 16384,
        ubatch: 2048,
      },
      policy: getLaunchPolicy("full_auto"),
      smartBatchPush: true, // ignored — policy.batch is profile
      effectiveBackendType: "ggml-master",
      selectedBinaryProfile: "vanilla",
      fitLaunchSupported: false,
      essentialFactoryKeys: essentialKeys,
      allParamsResolved: template,
      gpus: [],
      runningSlotsForPlan: [],
      vramManifest: null,
      testFlagsEnabled: false,
      testFlags: "",
      testFlagsMode: "add",
    });
    // The goal writes its throughput pair into the full_auto profile.
    expect(withSmart.extra_params?.batch).toBe(16384);
    expect(withSmart.extra_params?.ubatch).toBe(2048);

    const assisted = buildLaunchConfig({
      model,
      finalAlias: "test",
      profileValues: { batch: 512, parallel: 1, temp: 1.0 },
      policy: getLaunchPolicy("assisted_full"),
      smartBatchPush: true,
      effectiveBackendType: "ggml-master",
      selectedBinaryProfile: "vanilla",
      fitLaunchSupported: false,
      essentialFactoryKeys: essentialKeys,
      allParamsResolved: template,
      gpus: [],
      runningSlotsForPlan: [],
      vramManifest: null,
      testFlagsEnabled: false,
      testFlags: "",
      testFlagsMode: "add",
    });
    expect(assisted.extra_params?.batch).toBe(512);
    expect(assisted.extra_params?.temp).toBe(1.0);
  });

  it("one owner writes -ts into the launch payload, and clears a stale split otherwise", () => {
    const model = {
      path: "C:/models/test.gguf",
      author: "t",
      name: "test",
      quant: "Q4",
      size_str: "1G",
      vision: false,
    };
    const gpus = [
      { index: 0, memory_total: 24576 },
      { index: 1, memory_total: 24576 },
    ] as unknown as GpuInfo[];
    const base: BuildLaunchConfigInput = {
      model,
      finalAlias: "test",
      profileValues: { ctx: 8192, parallel: 1, split: "layer" },
      policy: getLaunchPolicy("assisted_full"),
      effectiveBackendType: "ggml-master",
      selectedBinaryProfile: "vanilla" as const,
      fitLaunchSupported: false,
      essentialFactoryKeys: essentialKeys,
      allParamsResolved: template,
      gpus,
      runningSlotsForPlan: [],
      vramManifest: null,
      testFlagsEnabled: false,
      testFlags: "",
      testFlagsMode: "add" as const,
    };

    const placed = buildLaunchConfig({
      ...base,
      placement: { tensorSplit: "0.524,0.476" },
    });
    expect(placed.extra_params?.split).toBe("layer");
    expect(placed.extra_params?.tensor_split).toBe("0.524,0.476");
    expect(placed.extra_params?.__fit_off).toBe(true);

    // Without a plan the row is blanked: a leftover -ts makes --fit abort, and the engine
    // must not inherit the split from a previous takeover.
    const unplaced = buildLaunchConfig(base);
    expect(unplaced.extra_params?.tensor_split).toBe("");
    expect(unplaced.extra_params?.__fit_off).toBeUndefined();
  });

  it("emits unified_kv off/on from each endpoint seat bag across Full Auto and Assisted", () => {
    const templateWithUnifiedKv: UserEditedTemplateParam[] = [
      ...template,
      param("unified_kv", ["on", "off"], {
        flag: "--kv-unified",
        flag_pair: ["--kv-unified", "--no-kv-unified"],
        ptype: "switch_onoff",
        ui_group: "PERFORMANCE",
        defaultValue: "on",
        factoryDefault: "on",
      }),
    ];
    const model = {
      path: "C:/models/test.gguf",
      author: "t",
      name: "test",
      quant: "Q4",
      size_str: "1G",
      vision: false,
    };

    for (const policyId of ["full_auto", "assisted_essentials"] as const) {
      const slotSeat = buildLaunchConfig({
        model,
        finalAlias: "BRAIN",
        profileValues: { ctx: 262144, parallel: 3, unified_kv: "off" },
        policy: getLaunchPolicy(policyId),
        effectiveBackendType: "ggml-master",
        selectedBinaryProfile: "vanilla",
        fitLaunchSupported: false,
        essentialFactoryKeys: essentialKeys,
        allParamsResolved: templateWithUnifiedKv,
        gpus: [],
        runningSlotsForPlan: [],
        vramManifest: null,
        testFlagsEnabled: false,
        testFlags: "",
        testFlagsMode: "add",
      });
      expect(slotSeat.extra_params?.unified_kv).toBe("off");

      const unifiedSeat = buildLaunchConfig({
        model,
        finalAlias: "WORKER",
        profileValues: { ctx: 524288, parallel: 4, unified_kv: "on" },
        policy: getLaunchPolicy(policyId),
        effectiveBackendType: "ggml-master",
        selectedBinaryProfile: "vanilla",
        fitLaunchSupported: false,
        essentialFactoryKeys: essentialKeys,
        allParamsResolved: templateWithUnifiedKv,
        gpus: [],
        runningSlotsForPlan: [],
        vramManifest: null,
        testFlagsEnabled: false,
        testFlags: "",
        testFlagsMode: "add",
      });
      expect(unifiedSeat.extra_params?.unified_kv).toBe("on");
    }
  });

  it("defaults backend_sampling ON for BLACKWELL and OFF for VANILLA/EXP while explicit toggle wins", () => {
    const templateWithBs: UserEditedTemplateParam[] = [
      ...template,
      param("backend_sampling", ["off", "on"], {
        flag: "--backend-sampling",
        flag_pair: [],
        ptype: "switch_onoff",
        ui_group: "FEATURE-FLAGS",
        defaultValue: "off",
        factoryDefault: "off",
      }),
    ];
    const model = {
      path: "C:/models/test.gguf",
      author: "t",
      name: "test",
      quant: "Q4",
      size_str: "1G",
      vision: false,
    };

    for (const policyId of ["full_auto", "assisted_essentials", "assisted_full"] as const) {
      const base: Omit<BuildLaunchConfigInput, "selectedBinaryProfile"> = {
        model,
        finalAlias: "test",
        profileValues: { ctx: 8192, parallel: 4 },
        policy: getLaunchPolicy(policyId),
        effectiveBackendType: "ggml-master",
        fitLaunchSupported: false,
        essentialFactoryKeys: essentialKeys,
        allParamsResolved: templateWithBs,
        gpus: [],
        runningSlotsForPlan: [],
        vramManifest: null,
        testFlagsEnabled: false,
        testFlags: "",
        testFlagsMode: "add",
      };

      expect(buildLaunchConfig({ ...base, selectedBinaryProfile: "blackwell" }).extra_params?.backend_sampling).toBe("on");
      expect(buildLaunchConfig({ ...base, selectedBinaryProfile: "vanilla" }).extra_params?.backend_sampling).toBe("off");
      expect(buildLaunchConfig({ ...base, selectedBinaryProfile: "exp" }).extra_params?.backend_sampling).toBe("off");

      expect(
        buildLaunchConfig({
          ...base,
          selectedBinaryProfile: "blackwell",
          profileValues: { ctx: 8192, parallel: 4, backend_sampling: "off" },
        }).extra_params?.backend_sampling,
      ).toBe("off");
      expect(
        buildLaunchConfig({
          ...base,
          selectedBinaryProfile: "vanilla",
          profileValues: { ctx: 8192, parallel: 4, backend_sampling: "on" },
        }).extra_params?.backend_sampling,
      ).toBe("on");
    }
  });
});
