/**
 * Pure launch builder — template + profile + policy + FIT snapshot → EngineConfig.
 *
 * No React. No EngineConfigPanel. Covered by unit tests (leakage cases).
 *
 * Convergence point for former buildLaunchFullConfig + key filter + Smart batch inject.
 */

import type {
  ConfigViewMode,
  EngineConfig,
  GpuInfo,
  ModelEntry,
  UserEditedTemplateParam,
  VramManifest,
} from "./types";
import { buildAutoVramLaunchParams } from "./autoVramLaunch";
import { sameParamValue, visibleParamValuesOf } from "./engineSurfaces";
import { forecastSnapshotFromManifest } from "./forecastSnapshot";
import { buildLaunchExtraParams, resolveParamDefaultValue } from "./paramConfigResolve";
import { vramTopoTag } from "./telemetryGpu";
import {
  type LaunchPolicy,
  type LaunchPolicyId,
  filterValuesToKeySet,
  getLaunchPolicy,
  mergeLaunchValues,
  applyBatchPolicy,
  resolveLaunchKeySet,
  resolveLaunchPolicyId,
  resolveSmartBatchPush,
} from "./launchPolicy";
import { snapEssentialsHiddenInValues } from "./launchProfile";
import {
  type SpecBoostMethod,
  buildSpecCliExtraParams,
  activeBoostMethodFromParams,
  isAnySpecProfileActive,
  SPEC_CLI_TYPE,
  SPEC_CLI_N_MAX,
  SPEC_CLI_N_MIN,
  SPEC_CLI_P_MIN,
  SPEC_CLI_DRAFT,
  SPEC_PROFILE_PARAM_KEYS,
} from "./specProfiles";
import type { DflashVariant } from "./spec/adapters";
import { pickHighNumeric } from "./multiAgentBooster";
import type { RunningSlotInfo } from "../services/vram/shared";

const SPEC_CLI_KEYS = new Set([
  SPEC_CLI_TYPE,
  SPEC_CLI_N_MAX,
  SPEC_CLI_N_MIN,
  SPEC_CLI_P_MIN,
  SPEC_CLI_DRAFT,
  ...SPEC_PROFILE_PARAM_KEYS,
]);

function stripAllSpecKeys(extra: Record<string, unknown>): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(extra)) {
    if (SPEC_CLI_KEYS.has(k) || k.startsWith("mtp_") || k.startsWith("dflash_")) continue;
    if (k === "spec_type" || k.startsWith("spec_draft")) continue;
    out[k] = v;
  }
  return out;
}

/** BLACKWELL enables GPU-side sampling by default; VANILLA / EXP stay pure vanilla OFF. */
export function defaultBackendSamplingForProfile(binaryProfile?: string): "on" | "off" {
  return String(binaryProfile ?? "").trim().toLowerCase() === "blackwell" ? "on" : "off";
}

/** Factory default map from template rows (key → defaultValue / first value). */
export function factoryDefaultsFromParams(
  params: UserEditedTemplateParam[],
): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const p of params) {
    if (p.hidden && !p.key.startsWith("mtp_") && !p.key.startsWith("dflash_")) continue;
    const d = resolveParamDefaultValue(p);
    if (d !== undefined) out[p.key] = d;
  }
  return out;
}

/**
 * Placement the app owns for this launch.
 *
 * The layer plan is the only writer of `-ts`: when a launch really splits layers across
 * devices, its exact per-card boundaries ride in `extra_params` (so the CLI gets them in
 * the same click, with no provider-save round trip) and `--fit` is turned off because fit
 * cannot see a shared card on WDDM.
 */
export type LayerPlacement = {
  /** `-ts` string, e.g. "0.524,0.476". */
  tensorSplit: string;
};

export type BuildLaunchConfigInput = {
  model: ModelEntry;
  finalAlias: string;
  /** Mode-specific durable profile values (not another mode's bag). */
  profileValues: Record<string, unknown>;
  /**
   * Live merged config from the panel (profile + cockpit UI).
   * Used as profileValues when profileValues omitted, and for cockpitLive.
   */
  config?: Record<string, unknown>;
  policy: LaunchPolicy;
  /** When true and policy.batch=smart_push, inject high batch/ubatch for this launch only. */
  smartBatchPush?: boolean;
  effectiveBackendType: string;
  selectedBinaryProfile: string;
  /** Provider supports FIT/auto-vram path. */
  fitLaunchSupported: boolean;
  essentialFactoryKeys: Set<string>;
  /** Product Boost method; if omitted, derived from visible profile groups. */
  specMethod?: SpecBoostMethod;
  /** Exact DFlash-family variant auto-detected from the selected draft GGUF. */
  dflashVariant?: DflashVariant;
  allParamsResolved: UserEditedTemplateParam[];
  gpus: GpuInfo[];
  runningSlotsForPlan: RunningSlotInfo[];
  vramManifest: VramManifest | null;
  testFlagsEnabled: boolean;
  testFlags: string;
  testFlagsMode: "replace" | "add";
  /**
   * App-owned layer placement. Ignored unless the launch's final split mode is `layer`
   * on more than one GPU.
   */
  placement?: LayerPlacement;
  excludedAutoSplitGpus?: number[];
};

/**
 * Essentials curation can snap an ubatch to the factory default after the
 * throughput pair was chosen. If that leaves ubatch > batch (e.g. LATENCY
 * 1024/1536), choose the highest allowed ubatch that still fits the batch.
 */
function clampUbatchToBatch(
  merged: Record<string, unknown>,
  defs: UserEditedTemplateParam[],
  policy: LaunchPolicy,
): Record<string, unknown> {
  const batch = Number(merged.batch);
  const ubatch = Number(merged.ubatch);
  if (!Number.isFinite(batch) || !Number.isFinite(ubatch)) return merged;
  if (batch <= 0 || ubatch <= batch) return merged;

  const ubatchDef = defs.find((def) => def.key === "ubatch");
  if (!ubatchDef) return merged;
  const hidden = new Set(
    (policy.keySet === "full" ? [] : ubatchDef.essentialsHiddenValues ?? []).map(String),
  );
  const candidates = visibleParamValuesOf(ubatchDef)
    .map(Number)
    .filter((value) => Number.isFinite(value) && value > 0 && value <= batch && !hidden.has(String(value)))
    .sort((a, b) => a - b);
  if (candidates.length === 0) return merged;
  // The pair was invalid because snap moved ubatch upward. Prefer the
  // smallest allowed value rather than the largest that fits: the goal that
  // reaches this path is the latency/low-memory side.
  return { ...merged, ubatch: candidates[0] };
}

/**
 * Build the EngineConfig payload sent to `launch_engine` (port resolved on backend).
 */
export function buildLaunchConfig(input: BuildLaunchConfigInput): EngineConfig {
  const {
    model,
    finalAlias,
    policy,
    smartBatchPush = false,
    effectiveBackendType,
    selectedBinaryProfile,
    fitLaunchSupported,
    essentialFactoryKeys,
    specMethod: specMethodIn,
    dflashVariant,
    allParamsResolved,
    gpus,
    runningSlotsForPlan,
    vramManifest,
    testFlagsEnabled,
    testFlags,
    testFlagsMode,
    placement,
  } = input;

  const factoryDefaults = factoryDefaultsFromParams(allParamsResolved);
  if ("backend_sampling" in factoryDefaults) {
    factoryDefaults.backend_sampling = defaultBackendSamplingForProfile(selectedBinaryProfile);
  }
  const profileValues = input.profileValues ?? input.config ?? {};
  const cockpitLive = input.config ?? profileValues;

  // Anything the user changed from template still reaches the CLI in Essentials.
  const tunedKeys = new Set<string>();
  for (const [key, value] of Object.entries(input.config ?? {})) {
    const factory = factoryDefaults[key];
    if (factory === undefined || value === undefined) continue;
    if (!sameParamValue(value, factory)) tunedKeys.add(key);
  }

  const method: SpecBoostMethod =
    specMethodIn
    ?? (isAnySpecProfileActive(allParamsResolved)
      ? activeBoostMethodFromParams(allParamsResolved)
      : "off");

  // 1–4. Merge layers (factory → Joe fallbacks → profile → cockpit)
  let merged = mergeLaunchValues({
    policy,
    factoryDefaults,
    profileValues,
    cockpitLive,
  });

  // batch/ubatch policy: factory (Joe Smart safe) | profile | smart_push (future)
  merged = applyBatchPolicy({ policy, merged, factoryDefaults });
  if (policy.batch === "smart_push" && smartBatchPush) {
    const batchDef = allParamsResolved.find((p) => p.key === "batch");
    const ubatchDef = allParamsResolved.find((p) => p.key === "ubatch");
    const push = resolveSmartBatchPush({
      policy,
      pushBatch: true,
      batchValues: batchDef?.values,
      ubatchValues: ubatchDef?.values,
      pickHigh: pickHighNumeric,
    });
    if (push.batch != null) merged.batch = push.batch;
    if (push.ubatch != null) merged.ubatch = push.ubatch;
  }

  // Essentials curation is hard on Full Auto + Assisted Essentials (not Assisted Full).
  // Prevents profile residue of ESS-hidden chips (e.g. batch 16k) from reaching CLI.
  if (policy.keySet !== "full") {
    merged = snapEssentialsHiddenInValues(merged, allParamsResolved);
  }
  merged = clampUbatchToBatch(merged, allParamsResolved, policy);

  const launchKeys = resolveLaunchKeySet({
    policy,
    essentialFactoryKeys,
    specActive: method !== "off",
    allParams: allParamsResolved,
    tunedKeys,
  }).filter(
    (k) =>
      !SPEC_CLI_KEYS.has(k)
      && !k.startsWith("ngram_")
      && !k.startsWith("mtp_")
      && !k.startsWith("dflash_"),
  );

  // Only emit allowed keys from the merged bag
  const filteredConfig = filterValuesToKeySet(merged, launchKeys);
  // Keep full merged for FIT topology reads when user_chrome (device/split from profile)
  const fitConfig =
    policy.topology === "fit_owned"
      ? filteredConfig
      : { ...merged, ...filteredConfig };

  const fullAutoMode = policy.id === "full_auto";

  const extraParams: Record<string, unknown> =
    fitLaunchSupported && model.metadata
      ? buildAutoVramLaunchParams({
          config: fitConfig,
          launchKeys,
          paramDefs: allParamsResolved,
          gpus,
          runningSlots: runningSlotsForPlan,
          manifest: vramManifest,
          fullAutoMode,
          memoryMode: fullAutoMode ? "full_auto" : "assisted",
          excludedAutoSplitGpus: input.excludedAutoSplitGpus,
        })
      : buildLaunchExtraParams({
          config: filteredConfig,
          keys: launchKeys,
          paramDefs: allParamsResolved,
        });

  let launchExtra = stripAllSpecKeys(extraParams);
  if (method !== "off") {
    launchExtra = {
      ...launchExtra,
      ...buildSpecCliExtraParams(
        method,
        { ...merged, ...filteredConfig },
        allParamsResolved,
        dflashVariant,
      ),
    };
  }

  // One owner for layer placement. Only `split=layer` on more than one card uses `-ts`;
  // writing it into extra_params makes the CLI see it on the same click (the old provider
  // save was async, and a launch in the same tick missed the value). When the app is not
  // placing, explicitly blank the row: a leftover `-ts` makes `--fit` abort with
  // "tensor_split already set by user".
  const finalSplit = String(
    launchExtra.split ?? filteredConfig.split ?? merged.split ?? "none",
  ).trim().toLowerCase();
  if (placement && gpus.length > 1 && finalSplit === "layer") {
    launchExtra = {
      ...launchExtra,
      split: "layer",
      tensor_split: placement.tensorSplit,
      __fit_off: true,
    };
  } else {
    launchExtra = { ...launchExtra, tensor_split: "" };
  }

  const parallelRaw = filteredConfig.parallel ?? launchExtra.parallel ?? merged.parallel ?? 1;
  const parallelN = Math.max(1, Number(parallelRaw) || 1);
  const vramTopo = vramTopoTag(gpus, launchExtra.device ?? merged.device ?? "GPU-0");
  const hostOffload =
    vramManifest?.style?.launchPaint === "offload"
    || (vramManifest?.ramSpillGb ?? 0) > 2.5;

  const fullConfig: EngineConfig = {
    alias: finalAlias,
    model_path: model.path,
    port: 0,
    backend_type: effectiveBackendType,
    binary_profile: selectedBinaryProfile,
    extra_params: {
      ...launchExtra,
      parallel: parallelN,
      __memory_mode: fullAutoMode ? "full_auto" : "assisted",
      __launch_policy: policy.id,
      __vram_topo: vramTopo || undefined,
      ...(model.metadata?.n_layer ? { __n_layers: model.metadata.n_layer } : {}),
      ...(hostOffload ? { __host_offload: "1", __cpu_affinity: "off" } : {}),
      __forecast: forecastSnapshotFromManifest(vramManifest, model, {
        ...merged,
        ...launchExtra,
      }),
    },
  };

  if (testFlagsEnabled && testFlags.trim()) {
    const testArgs = testFlags.trim().split(/\s+/).filter(Boolean);
    fullConfig.extra_params =
      testFlagsMode === "replace"
        ? { __test_args: testArgs }
        : { ...fullConfig.extra_params, __test_args_add: testArgs };
  }

  return fullConfig;
}

// ── Convenience: resolve policy from UI flags + build ───────────────────────

export type BuildLaunchConfigFromUiInput = Omit<BuildLaunchConfigInput, "policy" | "profileValues"> & {
  fullAutoMode: boolean;
  configView: ConfigViewMode;
  /** Live panel config (active profile + cockpit). */
  config: Record<string, unknown>;
  policyId?: LaunchPolicyId;
  smartBatchPush?: boolean;
};

/** Thin adapter for call sites that still pass fullAutoMode + configView. */
export function buildLaunchConfigFromUi(input: BuildLaunchConfigFromUiInput): EngineConfig {
  const policyId =
    input.policyId
    ?? resolveLaunchPolicyId({
      fullAutoMode: input.fullAutoMode,
      configView: input.configView,
    });
  const policy = getLaunchPolicy(policyId);
  return buildLaunchConfig({
    ...input,
    policy,
    profileValues: input.config,
    smartBatchPush: input.smartBatchPush,
  });
}
