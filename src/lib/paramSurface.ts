/**
 * Single source of truth for parameter surface routing and CONFIG edit capabilities.
 *
 * Replaces the scattered key sets that used to live across `systemParams.ts`,
 * `paramDisplayZone.ts`, `launchProfile.ts`, and `customProvider.ts`.
 *
 * Product rule:
 * - Every curated factory param renders on a dedicated UI surface (`chrome`,
 *   `cockpit`, `sampler`, `throughput`, `experts`, `compat`, or `spec`).
 * - Any param outside those surfaces (user-added `--help` params or custom
 *   providers) renders as a free chip row.
 * - On factory providers, regular users can customize values/defaults and
 *   add/delete their own `--help` catalog params, while factory param structure
 *   and group layout stay locked. DEV keeps full authoring + factory export.
 */

import { normalizeUiGroup, paramUiGroup } from "./storage";

// ── Group constants ─────────────────────────────────────────────────────────

export const USER_ADDED_UI_GROUP = "USER-ADDED-FROM-CATALOG";
export const SAMPLER_UI_GROUP = "SAMPLER";
export const SPEC_PROFILE_NGRAM_GROUP = "SPECULATIVE-NGRAM";
export const SPEC_PROFILE_MTP_GROUP = "SPECULATIVE-MTP";
export const SPEC_PROFILE_DFLASH_GROUP = "SPECULATIVE-DFLASH";

export const SPEC_PROFILE_GROUP_SET: ReadonlySet<string> = new Set([
  SPEC_PROFILE_NGRAM_GROUP,
  SPEC_PROFILE_MTP_GROUP,
  SPEC_PROFILE_DFLASH_GROUP,
]);

// ── Surface registry ────────────────────────────────────────────────────────

/** Topology-only params synthesized from live GPU scan (never stored in factory JSON). */
export const ENGINE_ONLY_PARAM_KEYS: ReadonlySet<string> = new Set(["device"]);

/** Placement / dock chrome params rendered in the top bar / launch dock (not scroll matrix). */
export const PANEL_CHROME_PARAM_KEYS: ReadonlySet<string> = new Set([
  "device",
  "split",
  "base_port",
  "ctx",
]);

/** Cockpit header toggle flags (also included in `COCKPIT_OWNED_PARAM_KEYS`). */
export const COCKPIT_FLAG_PARAM_KEYS = ["vision", "flash_attn", "load_mode"] as const;

/** Primary cockpit controls (sliders / toggles) always owned by live cockpit UI. */
export const COCKPIT_OWNED_PARAM_KEYS: ReadonlySet<string> = new Set([
  "parallel",
  "unified_kv",
  "kv_quant",
  "reasoning",
  "ctx",
  ...COCKPIT_FLAG_PARAM_KEYS,
]);

/** Keys blocked from re-adding via the `--help` catalog modal (already owned by chrome/cockpit). */
export const CATALOG_BLOCKED_PARAM_KEYS: ReadonlySet<string> = new Set([
  ...ENGINE_ONLY_PARAM_KEYS,
  ...PANEL_CHROME_PARAM_KEYS,
  ...COCKPIT_OWNED_PARAM_KEYS,
]);

/** Dedicated non-cockpit surface keys (promotes these out of the free-chip matrix). */
export const DEDICATED_BAY_SURFACE_KEYS: ReadonlySet<string> = new Set([
  // Placement plan output (`-ts` written by layer planner, not a free chip)
  "tensor_split",
  // Sampler (TASK block) — any param in `SAMPLER` group is also matched dynamically below
  "temp",
  "top_p",
  "top_k",
  "min_p",
  "presence_penalty",
  "repeat_penalty",
  "frequency_penalty",
  // Throughput & cache
  "batch",
  "ubatch",
  "unified_kv",
  "cache_ram",
  "cache_disk",
  // MoE experts / Overdrive
  "cpu_moe",
  "n_cpu_moe",
  "moe_cache_mib",
  "moe_cache_cpu_share",
  // Launch-or-not compatibility flags
  "jinja",
  "chat_input_special",
  "swa_full",
  "spm_infill",
  "reasoning_preserve",
]);

export function isCatalogVisibleParam(def: { key: string }): boolean {
  return !ENGINE_ONLY_PARAM_KEYS.has(def.key);
}

export function isCockpitOwnedParam(key: string): boolean {
  return COCKPIT_OWNED_PARAM_KEYS.has(key);
}

export function isPanelChromeParam(def: { key: string; dock?: string | null }): boolean {
  return Boolean(def.dock) || PANEL_CHROME_PARAM_KEYS.has(def.key);
}

/**
 * True when a param is rendered by a dedicated UI instrument (chrome, cockpit,
 * TASK/sampler, throughput, experts, compat, or spec Boost) rather than as a
 * free chip row.
 */
export function isDedicatedSurfaceParam(def: {
  key: string;
  dock?: string | null;
  ui_group?: string;
}): boolean {
  if (isPanelChromeParam(def)) return true;
  if (COCKPIT_OWNED_PARAM_KEYS.has(def.key)) return true;
  if (DEDICATED_BAY_SURFACE_KEYS.has(def.key)) return true;
  const g = paramUiGroup(def.ui_group);
  if (g === SAMPLER_UI_GROUP || SPEC_PROFILE_GROUP_SET.has(g)) return true;
  if (
    def.key.startsWith("ngram_") ||
    def.key.startsWith("mtp_") ||
    def.key.startsWith("dflash_")
  ) {
    return true;
  }
  return false;
}

// ── CONFIG actor & edit capabilities ────────────────────────────────────────

export type ConfigActor = "locked" | "user" | "dev";

export function resolveConfigActor(opts: {
  editorUnlocked: boolean;
  isDev: boolean;
  devPreviewAsUser?: boolean;
}): ConfigActor {
  if (!opts.editorUnlocked) return "locked";
  if (opts.isDev && !opts.devPreviewAsUser) return "dev";
  return "user";
}

export const FACTORY_PARAM_LOCKED_TOOLTIP =
  "Factory parameter structure is locked. You can add custom values, hide/unhide values, or change the default.";

export type ParamEditCaps = {
  addValue: boolean;
  deleteFactoryValue: boolean;
  deleteUserValue: boolean;
  hideValue: boolean;
  changeDefault: boolean;
  hideParam: boolean;
  deleteParam: boolean;
  editMetadata: boolean;
  restoreParam: boolean;
  reorderParam: boolean;
  essentialsCurate: boolean;
};

export type GroupEditCaps = {
  create: boolean;
  rename: boolean;
  deleteEmpty: boolean;
  reorder: boolean;
  moveParam: boolean;
};

const NONE_PARAM_CAPS: ParamEditCaps = {
  addValue: false,
  deleteFactoryValue: false,
  deleteUserValue: false,
  hideValue: false,
  changeDefault: false,
  hideParam: false,
  deleteParam: false,
  editMetadata: false,
  restoreParam: false,
  reorderParam: false,
  essentialsCurate: false,
};

const FULL_PARAM_CAPS: ParamEditCaps = {
  addValue: true,
  deleteFactoryValue: true,
  deleteUserValue: true,
  hideValue: true,
  changeDefault: true,
  hideParam: true,
  deleteParam: true,
  editMetadata: true,
  restoreParam: true,
  reorderParam: true,
  essentialsCurate: true,
};

/**
 * Capability policy for one param row in `CONFIG → PARAMETERS`.
 * - `locked`: read-only.
 * - `dev`: unrestricted template authoring.
 * - `user`: factory params on a factory provider have locked structure (add/remove own
 *   values, hide/unhide values, change default, restore); user-added catalog params and
 *   custom-provider params have full control over values/metadata/visibility/deletion.
 */
export function paramEditCaps(
  actor: ConfigActor,
  ctx: { isFactoryParam: boolean; isFactoryProvider: boolean },
): ParamEditCaps {
  if (actor === "locked") return NONE_PARAM_CAPS;
  if (actor === "dev") return FULL_PARAM_CAPS;

  // Regular user on a factory-curated param: structure locked, values & default customizable.
  if (ctx.isFactoryProvider && ctx.isFactoryParam) {
    return {
      addValue: true,
      deleteFactoryValue: false,
      deleteUserValue: true,
      hideValue: true,
      changeDefault: true,
      hideParam: false,
      deleteParam: false,
      editMetadata: false,
      restoreParam: true,
      reorderParam: false,
      essentialsCurate: false,
    };
  }

  // User-added `--help` catalog param or custom-provider param: full row control.
  return {
    addValue: true,
    deleteFactoryValue: true,
    deleteUserValue: true,
    hideValue: true,
    changeDefault: true,
    hideParam: true,
    deleteParam: true,
    editMetadata: true,
    restoreParam: false,
    reorderParam: false,
    essentialsCurate: false,
  };
}

const NONE_GROUP_CAPS: GroupEditCaps = {
  create: false,
  rename: false,
  deleteEmpty: false,
  reorder: false,
  moveParam: false,
};

const FULL_GROUP_CAPS: GroupEditCaps = {
  create: true,
  rename: true,
  deleteEmpty: true,
  reorder: true,
  moveParam: true,
};

/** Group layout editing (create/rename/reorder/delete) is DEV-only; users add catalog params into USER-ADDED-FROM-CATALOG. */
export function groupEditCaps(actor: ConfigActor): GroupEditCaps {
  return actor === "dev" ? FULL_GROUP_CAPS : NONE_GROUP_CAPS;
}

/** Normalize a group list (trim/uppercase/dedupe). */
export function normalizeGroupList(groups: string[] | undefined | null): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  for (const raw of groups ?? []) {
    const g = normalizeUiGroup(raw);
    if (!g || seen.has(g)) continue;
    seen.add(g);
    out.push(g);
  }
  return out;
}
