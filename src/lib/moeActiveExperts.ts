import type { ModelMetadata } from "./types";

export interface MoeActiveExpertsSpec {
  /** Model is an MoE with >= 2 native active experts. */
  isMoe: boolean;
  /** True when `--override-kv <arch>.expert_used_count=int:<N>` is safe for this model. */
  supported: boolean;
  /** Human-readable disable reason when `isMoe && !supported`. */
  disabledReason: string | null;
  architecture: string;
  nativeUsed: number;
  minUsed: number;
}

export interface ResolvedExpertUsedOverride {
  effective: number;
  isReduced: boolean;
  /** Exact `--override-kv` argument (`<arch>.expert_used_count=int:<N>`), or null when native. */
  overrideKv: string | null;
}

/**
 * Inspect whether a MoE model supports reduce-only `--override-kv <arch>.expert_used_count`.
 *
 * Grouped routing (`expert_group_count > 1`, e.g. DeepSeek-V3) and per-layer variable expert
 * arrays (`expert_used_count = [...]`) are gated off.
 */
export function inspectMoeActiveExperts(
  meta: ModelMetadata | null | undefined,
): MoeActiveExpertsSpec {
  const nativeUsed = Math.max(0, Math.round(Number(meta?.n_expert_used ?? 0) || 0));
  const totalExperts = Math.max(0, Math.round(Number(meta?.n_expert ?? 0) || 0));
  const architecture = String(meta?.architecture ?? "").trim();

  if (totalExperts <= 1 || nativeUsed < 2 || !architecture) {
    return {
      isMoe: false,
      supported: false,
      disabledReason: null,
      architecture,
      nativeUsed,
      minUsed: 1,
    };
  }

  const rawKvs = meta?.rawKvs ?? {};
  const rawGroup = rawKvs[`${architecture}.expert_group_count`];
  const groupCount = rawGroup != null ? Number(rawGroup) : 0;
  if (Number.isFinite(groupCount) && groupCount > 1) {
    return {
      isMoe: true,
      supported: false,
      disabledReason: `Grouped routing (${groupCount} groups) — active expert override disabled`,
      architecture,
      nativeUsed,
      minUsed: 1,
    };
  }

  const rawUsed = rawKvs[`${architecture}.expert_used_count`];
  if (typeof rawUsed === "string" && rawUsed.trim().startsWith("[")) {
    return {
      isMoe: true,
      supported: false,
      disabledReason: "Per-layer variable expert count — override disabled",
      architecture,
      nativeUsed,
      minUsed: 1,
    };
  }

  const minUsed = nativeUsed <= 2 ? 1 : 2;
  return {
    isMoe: true,
    supported: true,
    disabledReason: null,
    architecture,
    nativeUsed,
    minUsed,
  };
}

/** Resolve the active expert count and `--override-kv` token (reduce-only, never above native). */
export function resolveExpertUsedOverride(
  meta: ModelMetadata | null | undefined,
  rawValue: unknown,
): ResolvedExpertUsedOverride {
  const spec = inspectMoeActiveExperts(meta);
  if (!spec.supported) {
    return { effective: spec.nativeUsed, isReduced: false, overrideKv: null };
  }
  const parsed = Number(rawValue);
  if (!Number.isFinite(parsed) || parsed <= 0) {
    return { effective: spec.nativeUsed, isReduced: false, overrideKv: null };
  }
  const clamped = Math.min(spec.nativeUsed, Math.max(spec.minUsed, Math.round(parsed)));
  if (clamped >= spec.nativeUsed) {
    return { effective: spec.nativeUsed, isReduced: false, overrideKv: null };
  }
  return {
    effective: clamped,
    isReduced: true,
    overrideKv: `${spec.architecture}.expert_used_count=int:${clamped}`,
  };
}
