/**
 * Engine surface routing — which params live as free chips (the maintenance
 * bay) and which are promoted to an instrument.
 *
 * The rule is intentionally data-shaped: a param is a "surface" param if the
 * cockpit / dock owns its value. The bay still renders every other param,
 * including anything added from the live catalog.
 */

import type { ProviderConfig, UserEditedTemplateParam } from "./types";
import { DEDICATED_BAY_SURFACE_KEYS } from "./paramSurface";

export type ParamValue = string | number;
export type ParamBag = Record<string, unknown>;

// ── Sampler ─────────────────────────────────────────────────────────────────

export const SAMPLER_KEYS = [
  "temp",
  "top_p",
  "top_k",
  "min_p",
  "presence_penalty",
  "repeat_penalty",
  "frequency_penalty",
] as const;

export type SamplerKey = (typeof SAMPLER_KEYS)[number];

const SAMPLER_LABEL: Record<SamplerKey, string> = {
  temp: "TEMP",
  top_p: "TOP P",
  top_k: "TOP K",
  min_p: "MIN P",
  presence_penalty: "PRESENCE P",
  repeat_penalty: "REPEAT P",
  frequency_penalty: "FREQ P",
};

// ── Throughput ──────────────────────────────────────────────────────────────

export type ThroughputId = "latency" | "balance" | "speed";

export interface ThroughputDef {
  id: ThroughputId;
  label: string;
  blurb: string;
  defaults?: boolean;
  batch?: number;
  ubatch?: number;
}

/** Three personalities; BALANCE is the template default. */
export const THROUGHPUT_STOPS: ThroughputDef[] = [
  { id: "latency", label: "LATENCY", blurb: "Small prompts, snappiest first token", batch: 0.15, ubatch: 0.05 },
  { id: "balance", label: "BALANCE", blurb: "Template batch — the safe default", defaults: true },
  { id: "speed", label: "SPEED", blurb: "Big-prompt / many-agent workloads", batch: 0.9, ubatch: 0.85 },
];

// ── Compat ──────────────────────────────────────────────────────────────────

/** Launch-or-not flags. They belong next to the launch button, not in the wall. */
export const COMPAT_KEYS = [
  "jinja",
  "chat_input_special",
  "swa_full",
  "spm_infill",
  "reasoning_preserve",
] as const;

// ── Surface routing ─────────────────────────────────────────────────────────

/** Params promoted out of the maintenance bay (delegates to unified paramSurface registry). */
export function isSurfaceParam(key: string): boolean {
  return DEDICATED_BAY_SURFACE_KEYS.has(key);
}

/**
 * Launch-or-not flags that must always emit their resolved value — the engine
 * default is not guaranteed to match the template default.
 */
export const ALWAYS_LAUNCH_KEYS: ReadonlySet<string> = new Set<string>([
  "unified_kv",
  "backend_sampling",
  /** TASK-row control, outside the essentials key set — value must still emit. */
  "cache_ram",
  "cache_disk",
  ...COMPAT_KEYS,
]);

// ── Value helpers ───────────────────────────────────────────────────────────

export function sameParamValue(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (a == null || b == null) return false;
  const na = Number(a);
  const nb = Number(b);
  if (Number.isFinite(na) && Number.isFinite(nb)) return na === nb;
  return String(a).toLowerCase() === String(b).toLowerCase();
}

/** Usable values: factory list + user-added, deduped, hidden-object values dropped. */
function paramValuesOf(def: UserEditedTemplateParam): ParamValue[] {
  const seen = new Set<string>();
  const out: ParamValue[] = [];
  for (const raw of [...(def.values ?? []), ...(def.userAddedValues ?? [])]) {
    if (raw == null || typeof raw === "object") continue;
    const key = String(raw);
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(raw);
  }
  return out;
}

/** Same as paramValuesOf, minus catalog-hidden values (the template's hidden list). */
export function visibleParamValuesOf(def: UserEditedTemplateParam): ParamValue[] {
  const hidden = new Set((def.hiddenValues ?? []).map((value) => String(value)));
  return paramValuesOf(def).filter((value) => !hidden.has(String(value)));
}

function sortedValues(def: UserEditedTemplateParam): ParamValue[] {
  const values = visibleParamValuesOf(def);
  const nums = values.map((v) => Number(v));
  if (values.length > 1 && nums.every((n) => Number.isFinite(n))) {
    return [...values].sort((a, b) => Number(a) - Number(b));
  }
  return values;
}

/** Ascending numeric values when possible; shared by the batch slider. */
export function sortedParamValues(def: UserEditedTemplateParam): ParamValue[] {
  return sortedValues(def);
}

/**
 * Positive integer concurrency chips from a template's `parallel` values,
 * deduped and sorted ascending.
 */
export function parseBenchParallelOptions(
  values: readonly (string | number)[] | undefined | null,
): number[] {
  if (!values?.length) return [];
  const seen = new Set<number>();
  const out: number[] = [];
  for (const raw of values) {
    const n = Number(raw);
    if (!Number.isInteger(n) || n < 1) continue;
    if (seen.has(n)) continue;
    seen.add(n);
    out.push(n);
  }
  out.sort((a, b) => a - b);
  return out;
}

/** Template `parallel` concurrency options from a param list (visible values only). */
export function templateParallelOptionsFromParams(
  params: readonly UserEditedTemplateParam[] | undefined | null,
): number[] {
  const def = params?.find((p) => p.key === "parallel");
  if (!def) return [];
  return parseBenchParallelOptions(visibleParamValuesOf(def));
}

/** Resolve a running engine seat's template `parallel` options by provider id. */
export function templateParallelOptionsForProvider(
  providers: readonly ProviderConfig[] | undefined | null,
  providerId: string | undefined | null,
  fallbackParams?: readonly UserEditedTemplateParam[] | null,
): number[] {
  if (providerId && providers?.length) {
    const prov = providers.find((p) => p.id === providerId);
    if (prov?.userEditedTemplateParams?.length) {
      return templateParallelOptionsFromParams(prov.userEditedTemplateParams);
    }
  }
  return templateParallelOptionsFromParams(fallbackParams);
}

export function defaultValueOf(def: UserEditedTemplateParam): ParamValue | undefined {
  if (def.defaultValue !== undefined) return def.defaultValue;
  return paramValuesOf(def)[0];
}

/** Pick a valid value at a 0..1 position in this param's own list. */
export function pickPercent(def: UserEditedTemplateParam, percent: number): ParamValue | undefined {
  const values = sortedValues(def);
  if (values.length === 0) return defaultValueOf(def);
  const i = Math.round(Math.min(1, Math.max(0, percent)) * (values.length - 1));
  return values[i];
}

/** Resolve a batch/ubatch pair for one throughput preset from the live catalog. */
export function throughputPair(
  defs: UserEditedTemplateParam[],
  id: ThroughputId,
): { batch: ParamValue; ubatch: ParamValue } | null {
  const stop = THROUGHPUT_STOPS.find((item) => item.id === id);
  const batchDef = defs.find((def) => def.key === "batch");
  const ubatchDef = defs.find((def) => def.key === "ubatch");
  if (!stop || !batchDef || !ubatchDef) return null;
  const batch = stop.defaults
    ? defaultValueOf(batchDef)
    : pickPercent(batchDef, stop.batch ?? 0);
  const ubatch = stop.defaults
    ? defaultValueOf(ubatchDef)
    : pickPercent(ubatchDef, stop.ubatch ?? 0);
  if (batch === undefined || ubatch === undefined) return null;
  return { batch, ubatch };
}

export function isParamTuned(def: UserEditedTemplateParam, config: ParamBag): boolean {
  const current = config[def.key];
  if (current === undefined || current === null) return false;
  if (def.defaultValue === undefined) return false;
  return !sameParamValue(current, def.defaultValue);
}

export function countTuned(defs: UserEditedTemplateParam[], config: ParamBag): number {
  let n = 0;
  for (const def of defs) if (isParamTuned(def, config)) n += 1;
  return n;
}

export function formatParamValue(value: unknown): string {
  if (value === undefined || value === null || value === "") return "—";
  return String(value);
}

// ── Sampler state ───────────────────────────────────────────────────────────

/** Canonical sampler params first, plus any additional template params in ui_group "SAMPLER". */
export function samplerDefs(defs: UserEditedTemplateParam[]): UserEditedTemplateParam[] {
  const seen = new Set<string>();
  const out: UserEditedTemplateParam[] = [];
  for (const key of SAMPLER_KEYS) {
    const found = defs.find((d) => d.key === key);
    if (found) {
      seen.add(found.key);
      out.push(found);
    }
  }
  for (const def of defs) {
    if (seen.has(def.key)) continue;
    if ((def.ui_group ?? "").toUpperCase() === "SAMPLER") {
      seen.add(def.key);
      out.push(def);
    }
  }
  return out;
}

export function samplerFingerprint(
  defs: UserEditedTemplateParam[],
  config: ParamBag,
): Array<{ key: string; label: string; value: string; tuned: boolean }> {
  const out: Array<{ key: string; label: string; value: string; tuned: boolean }> = [];
  for (const def of defs) {
    const knownLabel = (SAMPLER_LABEL as Record<string, string>)[def.key];
    const isSamplerGroup = (def.ui_group ?? "").toUpperCase() === "SAMPLER";
    if (!knownLabel && !isSamplerGroup) continue;
    out.push({
      key: def.key,
      label: knownLabel ?? (def.label || def.key).toUpperCase(),
      value: formatParamValue(config[def.key] ?? def.defaultValue),
      tuned: isParamTuned(def, config),
    });
  }
  return out;
}

// ── Throughput state ────────────────────────────────────────────────────────

export function throughputDefs(defs: UserEditedTemplateParam[]): UserEditedTemplateParam[] {
  return ["batch", "ubatch"]
    .map((key) => defs.find((d) => d.key === key))
    .filter((d): d is UserEditedTemplateParam => Boolean(d));
}

function throughputValues(
  defs: UserEditedTemplateParam[],
  stop: ThroughputDef,
): Map<string, ParamValue> {
  const out = new Map<string, ParamValue>();
  for (const def of defs) {
    if (stop.defaults) {
      const v = defaultValueOf(def);
      if (v !== undefined) out.set(def.key, v);
      continue;
    }
    const percent = def.key === "batch" ? stop.batch : stop.ubatch;
    if (percent === undefined) continue;
    const v = pickPercent(def, percent);
    if (v !== undefined) out.set(def.key, v);
  }
  return out;
}

export function detectThroughput(
  defs: UserEditedTemplateParam[],
  config: ParamBag,
): ThroughputId | "custom" {
  for (const stop of THROUGHPUT_STOPS) {
    const values = throughputValues(defs, stop);
    if (values.size === 0) continue;
    let match = true;
    for (const [key, value] of values) {
      if (!sameParamValue(config[key], value)) {
        match = false;
        break;
      }
    }
    if (match) return stop.id;
  }
  return "custom";
}
