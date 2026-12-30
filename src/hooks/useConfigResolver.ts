/**
 * Merges param factory defaults with per-mode profile overrides.
 *
 * Full Auto / Assisted Essentials / Assisted Full each have their own value map
 * (see launchProfiles). Switching modes loads another profile — no silent leakage.
 */

import { useState, useCallback, useEffect, useMemo, useRef, type MutableRefObject } from "react";
import type { ModelEntry, UserEditedTemplateParam } from "../lib/types";
import { paramsVisibilityFingerprint, resolveParamDefaultValue } from "../lib/paramConfigResolve";
import {
  isSpecProfileParamKey,
  DFLASH_DRAFT_MODEL,
  MTP_DRAFT_MODEL,
  SPEC_PROFILE_PARAM_KEYS,
} from "../lib/specProfiles";
import {
  modelSpecOverrideKey,
  readJsonStorage,
  removeStorage,
  writeJsonStorage,
  type ModelSpecOverride,
} from "../lib/storage";
import { EVENTS } from "../lib/events";
import {
  type LaunchPolicyId,
  resolveLaunchPolicyId,
  getLaunchPolicy,
  mergeLaunchValues,
} from "../lib/launchPolicy";
import { factoryDefaultsFromParams } from "../lib/buildLaunchConfig";
import {
  clearAllProfiles,
  patchProfileValues,
  readCatalogOverrideStore,
  switchActivePolicy,
  writeCatalogOverrideStore,
} from "../lib/launchProfiles";
import type { ConfigViewMode } from "../lib/types";

// Preserve mixed-case values like "8K", "GPU-0"; lowercase pure-alpha strings.
const normalizeValue = (value: unknown): unknown => {
  if (typeof value !== "string") return value;

  const hasLower = /[a-z]/.test(value);
  const hasUpper = /[A-Z]/.test(value);

  if (hasLower && hasUpper) return value;
  if (/^\d+[KMGT]$/i.test(value)) return value;
  if (/^GPU-\d+$/i.test(value)) return value;

  return value.toLowerCase();
};

const SPEC_KEY_SET = new Set<string>(SPEC_PROFILE_PARAM_KEYS);
/** Manual draft head keys — preserved across SPEC = OFF toggles in clearSpecConfig. */
const DRAFT_HEAD_KEY_SET = new Set<string>([MTP_DRAFT_MODEL, DFLASH_DRAFT_MODEL]);

interface UseConfigResolverOptions {
  model: ModelEntry | null;
  userEditedParams: UserEditedTemplateParam[];
  backendType: string;
  /** Active launch policy — drives which profile is read/written. */
  fullAutoMode: boolean;
  configView: ConfigViewMode;
  /**
   * When true, loadConfig is a no-op so FIT probe / param fingerprint reloads
   * cannot revert knobs while an endpoint bag is being hydrated.
   */
  hydrateLockRef?: MutableRefObject<boolean>;
}

function shallowEqualConfig(a: Record<string, any>, b: Record<string, any>): boolean {
  const keysA = Object.keys(a);
  const keysB = Object.keys(b);
  if (keysA.length !== keysB.length) return false;
  for (const key of keysA) {
    if (!Object.is(a[key], b[key])) return false;
  }
  return true;
}

function resolveConfigBag(opts: {
  cleanedParams: UserEditedTemplateParam[];
  backendType: string;
  modelPath: string;
  policyId: LaunchPolicyId;
  factoryDefaults: Record<string, unknown>;
  syncActivePolicy: boolean;
}): Record<string, any> {
  const { cleanedParams, backendType, modelPath, policyId, factoryDefaults, syncActivePolicy } = opts;
  if (!cleanedParams.length) return {};

  const store = readCatalogOverrideStore(backendType, factoryDefaults, policyId);
  if (syncActivePolicy && store.activePolicy !== policyId) {
    store.activePolicy = policyId;
    writeCatalogOverrideStore(backendType, store);
  }

  const profile = store.profiles[policyId] ?? {};
  const modelSpec = modelPath
    ? readJsonStorage<ModelSpecOverride>(modelSpecOverrideKey(modelPath))
    : null;

  const policy = getLaunchPolicy(policyId);
  const baseMerged = mergeLaunchValues({
    policy,
    factoryDefaults,
    profileValues: profile,
  });

  const resolved: Record<string, any> = {};

  for (const p of cleanedParams) {
    const isSpecKey = SPEC_KEY_SET.has(p.key);
    if (isSpecKey) {
      const modelVal = modelSpec?.[p.key as keyof ModelSpecOverride];
      const fallback = resolveParamDefaultValue(p);
      resolved[p.key] = modelVal ?? profile[p.key] ?? fallback;
      continue;
    }
    if (p.hidden || !p.values?.length) continue;
    resolved[p.key] = baseMerged[p.key] ?? resolveParamDefaultValue(p);
  }

  if (profile.moe_cache_auto !== undefined) {
    resolved.moe_cache_auto = profile.moe_cache_auto;
  }
  if (profile.ncmoe_strategy !== undefined) {
    resolved.ncmoe_strategy = profile.ncmoe_strategy;
  }
  if (profile.expert_used_override !== undefined) {
    resolved.expert_used_override = profile.expert_used_override;
  }
  if (profile.reap_profile !== undefined) {
    resolved.reap_profile = profile.reap_profile;
  }
  if (profile.reap_prune_pct !== undefined) {
    resolved.reap_prune_pct = profile.reap_prune_pct;
  }
  if (profile.reap_collect !== undefined) {
    resolved.reap_collect = profile.reap_collect;
  }
  if (profile.ablate_profile !== undefined) {
    resolved.ablate_profile = profile.ablate_profile;
  }
  if (profile.ablate_strength !== undefined) {
    resolved.ablate_strength = profile.ablate_strength;
  }
  if (profile.ablate_gated !== undefined) {
    resolved.ablate_gated = profile.ablate_gated;
  }
  if (profile.ablate_mid_layer !== undefined) {
    resolved.ablate_mid_layer = profile.ablate_mid_layer;
  }
  if (profile.ablate_no_disclaimer !== undefined) {
    resolved.ablate_no_disclaimer = profile.ablate_no_disclaimer;
  }

  return Object.fromEntries(
    Object.entries(resolved).map(([k, v]) => [k, normalizeValue(v)]),
  );
}

export function useConfigResolver({
  model,
  userEditedParams,
  backendType,
  fullAutoMode,
  configView,
  hydrateLockRef,
}: UseConfigResolverOptions) {
  const modelPath = model?.path ?? "";

  const policyId = useMemo(
    () => resolveLaunchPolicyId({ fullAutoMode, configView }),
    [fullAutoMode, configView],
  );

  const policyIdRef = useRef(policyId);
  policyIdRef.current = policyId;

  const cleanedParams = userEditedParams;

  const paramsFingerprint = useMemo(
    () => paramsVisibilityFingerprint(cleanedParams),
    [cleanedParams],
  );

  const factoryDefaults = useMemo(
    () => factoryDefaultsFromParams(cleanedParams),
    [cleanedParams],
  );

  // Heterogeneous param bag — panel treats values as any; pure builder re-types at launch.
  // Eagerly resolve on mount so returning to OPS paints with the persisted config
  // (including draft paths & ctx) on render 1 without a transient empty-config probe.
  const [config, setConfig] = useState<Record<string, any>>(() =>
    resolveConfigBag({
      cleanedParams,
      backendType,
      modelPath,
      policyId,
      factoryDefaults,
      syncActivePolicy: false,
    }),
  );

  const loadConfig = useCallback((force = false) => {
    if (!force && hydrateLockRef?.current) return;
    if (!cleanedParams.length) {
      setConfig((prev) => (Object.keys(prev).length === 0 ? prev : {}));
      return;
    }

    const normalized = resolveConfigBag({
      cleanedParams,
      backendType,
      modelPath,
      policyId,
      factoryDefaults,
      syncActivePolicy: true,
    });

    setConfig((prev) => (shallowEqualConfig(prev, normalized) ? prev : normalized));
  }, [cleanedParams, backendType, modelPath, policyId, factoryDefaults, hydrateLockRef]);

  // Load when model / params / provider change
  useEffect(() => {
    loadConfig();
  }, [modelPath, paramsFingerprint, backendType, loadConfig]);

  // Mode switch: only change activePolicy + reload. Do NOT flush the full resolved
  // config bag into the profile — that materializes factory defaults as "overrides"
  // and freezes them forever. updateParam/updateParams already patch sparsely.
  const prevPolicyRef = useRef<LaunchPolicyId | null>(null);
  const prevBackendRef = useRef(backendType);
  useEffect(() => {
    if (prevBackendRef.current !== backendType) {
      prevBackendRef.current = backendType;
      prevPolicyRef.current = policyId;
      return;
    }
    if (prevPolicyRef.current === null) {
      prevPolicyRef.current = policyId;
      return;
    }
    if (prevPolicyRef.current === policyId) return;

    prevPolicyRef.current = policyId;
    // A mode switch owns the load: do not let a stale bag-hydration lock keep
    // the previous mode's config on screen.
    if (hydrateLockRef) hydrateLockRef.current = false;
    switchActivePolicy(backendType, policyId, factoryDefaults);
    loadConfig(true);
  }, [policyId, backendType, factoryDefaults, loadConfig]);

  useEffect(() => {
    const handler = () => loadConfig();
    window.addEventListener(EVENTS.paramConfigChanged, handler);
    return () => window.removeEventListener(EVENTS.paramConfigChanged, handler);
  }, [loadConfig]);

  const updateParam = useCallback(
    (key: string, value: unknown) => {
      const normalizedValue = normalizeValue(value);
      setConfig((prev) =>
        Object.is(prev[key], normalizedValue) ? prev : { ...prev, [key]: normalizedValue },
      );

      if (modelPath && SPEC_KEY_SET.has(key)) {
        const prev = readJsonStorage<ModelSpecOverride>(modelSpecOverrideKey(modelPath)) ?? {};
        if (Object.is(prev[key], normalizedValue)) return;
        writeJsonStorage(modelSpecOverrideKey(modelPath), { ...prev, [key]: normalizedValue });
        return;
      }

      patchProfileValues(
        backendType,
        policyIdRef.current,
        { [key]: normalizedValue },
        factoryDefaults,
      );
    },
    [backendType, modelPath, factoryDefaults],
  );

  const updateParams = useCallback(
    (patch: Record<string, unknown>) => {
      const normalized: Record<string, unknown> = {};
      for (const [k, v] of Object.entries(patch)) {
        normalized[k] = normalizeValue(v);
      }
      setConfig((prev) => {
        for (const [k, v] of Object.entries(normalized)) {
          if (!Object.is(prev[k], v)) return { ...prev, ...normalized };
        }
        return prev;
      });

      const modelPatch: Record<string, unknown> = {};
      const catalogPatch: Record<string, unknown> = {};
      for (const [k, v] of Object.entries(normalized)) {
        if (SPEC_KEY_SET.has(k)) modelPatch[k] = v;
        else catalogPatch[k] = v;
      }
      if (modelPath && Object.keys(modelPatch).length > 0) {
        const prev = readJsonStorage<ModelSpecOverride>(modelSpecOverrideKey(modelPath)) ?? {};
        writeJsonStorage(modelSpecOverrideKey(modelPath), { ...prev, ...modelPatch });
      }
      if (Object.keys(catalogPatch).length > 0) {
        patchProfileValues(backendType, policyIdRef.current, catalogPatch, factoryDefaults);
      }
    },
    [backendType, modelPath, factoryDefaults],
  );

  const clearOverrides = useCallback(() => {
    clearAllProfiles(backendType);
    if (modelPath) {
      removeStorage(modelSpecOverrideKey(modelPath));
    }
    loadConfig();
  }, [backendType, modelPath, loadConfig]);

  const copyActiveProfileTo = useCallback((target: LaunchPolicyId) => {
    const source = policyIdRef.current;
    if (source === target) return;
    const store = readCatalogOverrideStore(backendType, factoryDefaults, source);
    store.profiles[target] = { ...store.profiles[source] };
    store.activePolicy = target;
    writeCatalogOverrideStore(backendType, store);
  }, [backendType, factoryDefaults]);

  // SPEC = OFF clears the active spec mode/knobs, while preserving the user's assigned
  // draft head per lane (`mtp_draft_model`, `dflash_draft_model`) in `modelSpecOverrideKey`.
  const clearSpecConfig = useCallback(() => {
    if (modelPath) {
      const prev = readJsonStorage<Record<string, unknown>>(modelSpecOverrideKey(modelPath)) ?? {};
      let changed = false;
      for (const k of SPEC_PROFILE_PARAM_KEYS) {
        if (DRAFT_HEAD_KEY_SET.has(k)) continue;
        if (k in prev) {
          delete prev[k];
          changed = true;
        }
      }
      if (changed) {
        if (Object.keys(prev).length) writeJsonStorage(modelSpecOverrideKey(modelPath), prev);
        else removeStorage(modelSpecOverrideKey(modelPath));
      }
    }
    setConfig((prev) => {
      const next = { ...prev };
      for (const k of SPEC_PROFILE_PARAM_KEYS) {
        if (DRAFT_HEAD_KEY_SET.has(k)) continue;
        delete next[k];
      }
      return next;
    });
  }, [modelPath]);

  return {
    config,
    updateParam,
    updateParams,
    copyActiveProfileTo,
    clearOverrides,
    clearSpecConfig,
    /** Active launch policy id for this resolver. */
    policyId,
    /** Params with obsolete SPECULATIVE-DECODING rows removed. */
    resolvedParams: cleanedParams,
  };
}

// Re-export for callers that want factory defaults without importing buildLaunchConfig
;
