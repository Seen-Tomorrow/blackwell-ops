import type { BrainsId, CodingModeId, SpeedBoostId, ThinkId } from "./multiAgentBooster";
import {
  THROUGHPUT_STOPS,
  sameParamValue,
  type ParamValue,
  type SamplerKey,
  type ThroughputId,
} from "./engineSurfaces";
import { interpolateGbAtCtx } from "./sliderParamUtils";

/** FULL AUTO outcomes — the app owns the knobs until the user takes control. */
export type FullAutoGoal = "balanced" | "context" | "agents" | "fastest";

export interface FullAutoGoalOption {
  id: FullAutoGoal;
  label: string;
  note: string;
}

export const FULL_AUTO_GOALS: FullAutoGoalOption[] = [
  { id: "balanced", label: "BALANCED", note: "Solo · Solid KV · auto-fit CTX" },
  { id: "context", label: "MAX CTX", note: "Solo · Light KV · highest safe CTX" },
  { id: "agents", label: "MAX AGENTS", note: "4–8 agents · Solid KV · BALANCE batch" },
  { id: "fastest", label: "MAX PERFORMANCE", note: "Solo · MTP/draft when ready · SPEED batch" },
];

export interface FullAutoGoalPlan {
  codingMode: CodingModeId;
  speed: SpeedBoostId;
  brains: BrainsId;
  think: ThinkId;
  throughput: ThroughputId;
}

/**
 * Autopilot cockpit plans. Paired with VRAM/metadata-aware CTX & topology sizing
 * (`pickSafeAutopilotCtx`, `canFitSingleGpuForFastest`, `pickAgentsModeForVram`).
 */
export const FULL_AUTO_GOAL_PLANS: Record<FullAutoGoal, FullAutoGoalPlan> = {
  balanced: {
    codingMode: "solo",
    speed: "smart",
    brains: "solid",
    think: "on",
    throughput: "balance",
  },
  context: {
    codingMode: "solo",
    speed: "smart",
    brains: "light",
    think: "on",
    throughput: "latency",
  },
  agents: {
    codingMode: "group",
    speed: "smart",
    brains: "solid",
    think: "on",
    throughput: "balance",
  },
  fastest: {
    codingMode: "solo",
    speed: "mtp",
    brains: "solid",
    think: "on",
    throughput: "speed",
  },
};

export interface AutopilotCtxInput {
  goal: FullAutoGoal;
  ctxOptions: number[];
  trainedCtx?: number | null;
  forecastCurve?: Array<{ ctx: number; gb: number }> | null;
  forecastFreeGb?: number | null;
  defaultCtx?: number;
}

/**
 * Pick the highest safe CTX rung for an Autopilot goal, bounded by:
 * 1. Goal ceiling (BALANCED/FASTEST ≤ 64K, MAX AGENTS ≤ 128K, MAX CTX ≤ 512K)
 * 2. Model's `n_ctx_train` when published in GGUF metadata
 * 3. Live VRAM forecast cliff (5% headroom margin) when available
 */
export function pickSafeAutopilotCtx(input: AutopilotCtxInput): number | null {
  const sorted = [...new Set(input.ctxOptions)]
    .filter((v) => Number.isFinite(v) && v > 0)
    .sort((a, b) => a - b);
  if (sorted.length === 0) return null;

  const goalCap =
    input.goal === "context"
      ? 524288
      : input.goal === "agents"
        ? 131072
        : 65536;
  const trainedCap =
    input.trainedCtx != null && Number.isFinite(input.trainedCtx) && input.trainedCtx > 0
      ? input.trainedCtx
      : null;
  const ceiling = trainedCap != null ? Math.min(goalCap, trainedCap) : goalCap;

  const withinCeiling = sorted.filter((v) => v <= ceiling);
  const candidates = withinCeiling.length > 0 ? withinCeiling : [sorted[0]];

  const curve = input.forecastCurve ?? [];
  const freeGb = input.forecastFreeGb;
  if (curve.length > 0 && freeGb != null && Number.isFinite(freeGb) && freeGb > 0) {
    const safeBudgetGb = freeGb * 0.95;
    let bestFitting: number | null = null;
    for (const ctx of candidates) {
      const gb = interpolateGbAtCtx(curve, ctx);
      if (gb != null && gb <= safeBudgetGb) {
        bestFitting = ctx;
      }
    }
    return bestFitting ?? candidates[0];
  }

  if (input.goal === "context") {
    return candidates[candidates.length - 1];
  }
  if (candidates.includes(65536)) return 65536;
  if (input.defaultCtx != null && candidates.includes(input.defaultCtx)) return input.defaultCtx;
  return candidates[candidates.length - 1];
}

/**
 * MAX PERFORMANCE only pins a single GPU when that GPU can comfortably hold
 * the model weights + runtime/KV headroom. Otherwise keep multi-GPU split.
 */
export function canFitSingleGpuForFastest(
  bestSingleGpuFreeMib: number,
  modelFileBytes: number | null | undefined,
): boolean {
  if (!Number.isFinite(bestSingleGpuFreeMib) || bestSingleGpuFreeMib <= 0) return false;
  if (modelFileBytes == null || !Number.isFinite(modelFileBytes) || modelFileBytes <= 0) {
    return true;
  }
  const weightMib = modelFileBytes / (1024 * 1024);
  return bestSingleGpuFreeMib >= weightMib * 1.15 + 2048;
}

/**
 * MAX AGENTS picks Squad (×8) on high-VRAM rigs (≥ 48 GB free) and Group (×4)
 * on tighter cards so each agent keeps a usable per-slot context window.
 */
export function pickAgentsModeForVram(totalFreeGb: number | null | undefined): CodingModeId {
  if (totalFreeGb != null && Number.isFinite(totalFreeGb) && totalFreeGb >= 48) {
    return "squad";
  }
  return "group";
}

export function fullAutoGoalBatchLabel(goal: FullAutoGoal | null): string | null {
  if (!goal) return null;
  const throughput = FULL_AUTO_GOAL_PLANS[goal].throughput;
  return THROUGHPUT_STOPS.find((stop) => stop.id === throughput)?.label ?? null;
}

export type FullAutoFitState = "ready" | "tight" | "estimating";

// ── Workload layer ─────────────────────────────────────────────────────────

export type FullAutoWorkload = "chat" | "coding" | "longdoc" | "batch";

export interface FullAutoWorkloadOption {
  id: FullAutoWorkload;
  label: string;
  note: string;
  /** Explicit sampler values — no percent positions, no provider-value drift. */
  sampler: Record<SamplerKey, ParamValue>;
  /** Preferred tweak values; only applied when the template exposes them. */
  tweaks: Record<string, ParamValue>;
}

export const FULL_AUTO_WORKLOADS: FullAutoWorkloadOption[] = [
  {
    id: "chat",
    label: "CHAT",
    note: "0.7 / 0.95 · min-p 0.05 · Jinja on",
    sampler: {
      temp: 0.7,
      top_p: 0.95,
      top_k: 20,
      min_p: 0.05,
      presence_penalty: 0,
      repeat_penalty: 1,
      frequency_penalty: 0,
    },
    tweaks: {
      jinja: "on",
      swa_full: "off",
      spm_infill: "on",
      cache_ram: 8192,
      reasoning_preserve: "on",
    },
  },
  {
    id: "coding",
    label: "CODING",
    note: "0.3 / 0.95 · min-p 0.05 · larger cache",
    sampler: {
      temp: 0.3,
      top_p: 0.95,
      top_k: 20,
      min_p: 0.05,
      presence_penalty: 0,
      repeat_penalty: 1,
      frequency_penalty: 0,
    },
    tweaks: {
      jinja: "on",
      swa_full: "off",
      spm_infill: "on",
      cache_ram: 16384,
      reasoning_preserve: "on",
    },
  },
  {
    id: "longdoc",
    label: "LONG-DOC",
    note: "0.3 / 0.9 · min-p 0.05 · SWA full · 32K cache",
    sampler: {
      temp: 0.3,
      top_p: 0.9,
      top_k: 20,
      min_p: 0.05,
      presence_penalty: 0,
      repeat_penalty: 1,
      frequency_penalty: 0,
    },
    tweaks: {
      jinja: "on",
      swa_full: "on",
      spm_infill: "on",
      cache_ram: 32768,
      reasoning_preserve: "on",
    },
  },
  {
    id: "batch",
    label: "BATCH",
    note: "greedy · top-k 1 · zero penalties · max TPS",
    sampler: {
      temp: 0,
      top_p: 1,
      top_k: 1,
      min_p: 0,
      presence_penalty: 0,
      repeat_penalty: 1,
      frequency_penalty: 0,
    },
    tweaks: {
      jinja: "off",
      swa_full: "off",
      spm_infill: "off",
      cache_ram: 8192,
      reasoning_preserve: "off",
    },
  },
];

/** Which task the current sampler bag represents, or CUSTOM after any edit. */
export function detectSamplerTask(
  config: Record<string, unknown>,
): FullAutoWorkload | "custom" {
  for (const option of FULL_AUTO_WORKLOADS) {
    const match = Object.entries(option.sampler).every(([key, value]) => {
      const actual =
        config[key] === undefined && (key === "frequency_penalty" || key === "presence_penalty")
          ? 0
          : config[key];
      return sameParamValue(actual, value);
    });
    if (match) return option.id;
  }
  return "custom";
}

export function fullAutoWorkloadLabel(workload: FullAutoWorkload | null): string | null {
  if (!workload) return null;
  return FULL_AUTO_WORKLOADS.find((item) => item.id === workload)?.label ?? null;
}

/** Sampler keys a GGUF may publish under `general.sampling.*` (author recommendation). */
const MODEL_SAMPLING_KEYS: readonly [string, string][] = [
  ["general.sampling.temp", "temp"],
  ["general.sampling.top_p", "top_p"],
  ["general.sampling.top_k", "top_k"],
  ["general.sampling.min_p", "min_p"],
  ["general.sampling.presence_penalty", "presence_penalty"],
  ["general.sampling.frequency_penalty", "frequency_penalty"],
  ["general.sampling.repeat_penalty", "repeat_penalty"],
];

/**
 * Author sampler values read from the model header, or null when the file has none.
 *
 * Only keys the file actually declares come back. An absent `top_k` is not the same
 * statement as `top_k 0`, so nothing is zeroed on the model's behalf — a model that
 * publishes no recommendation leaves the profile's sampler untouched.
 */
export function modelSamplerFrom(
  rawKvs: Record<string, string> | undefined | null,
): Record<string, number> | null {
  if (!rawKvs) return null;
  const out: Record<string, number> = {};
  for (const [kvKey, samplerKey] of MODEL_SAMPLING_KEYS) {
    const raw = rawKvs[kvKey];
    if (raw == null || raw === "") continue;
    const n = Number(raw);
    if (Number.isFinite(n)) out[samplerKey] = n;
  }
  return Object.keys(out).length > 0 ? out : null;
}

/** f32 in the file leaves tails like 0.949999988 — keep 4 places for display and CLI. */
function tidy(n: number): number {
  return Math.round(n * 10_000) / 10_000;
}

/**
 * Author sampler values from the in-process header read (`GgufShape`). This is the
 * primary source: it needs no engine spawn, so it cannot be missing because a
 * catalog scan came back short. `modelSamplerFrom` stays as the `rawKvs` fallback.
 */
export function modelSamplerFromShape(
  shape:
    | {
        samplingTemp?: number | null;
        samplingTopP?: number | null;
        samplingTopK?: number | null;
        samplingMinP?: number | null;
      }
    | null
    | undefined,
): Record<string, number> | null {
  if (!shape) return null;
  const out: Record<string, number> = {};
  if (shape.samplingTemp != null) out.temp = tidy(shape.samplingTemp);
  if (shape.samplingTopP != null) out.top_p = tidy(shape.samplingTopP);
  if (shape.samplingTopK != null) out.top_k = tidy(shape.samplingTopK);
  if (shape.samplingMinP != null) out.min_p = tidy(shape.samplingMinP);
  return Object.keys(out).length > 0 ? out : null;
}
