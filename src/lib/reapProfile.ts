import type { ModelMetadata } from "./types";

export const DEFAULT_REAP_PROFILE = "coder";
export const REAP_PRUNE_STEPS = [0, 5, 10, 15, 20, 25, 30] as const;

export interface ReapProfileSummary {
  name: string;
  path: string;
  n_layer: number;
  n_expert: number;
  total_tokens: number;
  updated_unix_s: number;
  profiled_layers: number;
  zero_hit_pct: number;
  bottom_10_mass_pct: number;
  bottom_20_mass_pct: number;
  bottom_30_mass_pct: number;
}

export interface ReapSupportSpec {
  isMoe: boolean;
  supported: boolean;
  totalExperts: number;
  nativeUsed: number;
}

export interface ResolvedReapState {
  profileName: string;
  activeProfile: ReapProfileSummary | null;
  hasProfile: boolean;
  collectArmed: boolean;
  requestedPrunePct: number;
  /** Effective compaction percentage passed to forecast & launch (0 when recording or no profile). */
  effectivePrunePct: number;
  keptExperts: number;
}

export function inspectReapSupport(meta: ModelMetadata | null | undefined): ReapSupportSpec {
  const totalExperts = Math.max(0, Math.round(Number(meta?.n_expert ?? 0) || 0));
  const nativeUsed = Math.max(0, Math.round(Number(meta?.n_expert_used ?? 0) || 0));
  const isMoe = totalExperts > 1 && nativeUsed >= 1;
  return {
    isMoe,
    supported: isMoe && totalExperts >= 16,
    totalExperts,
    nativeUsed,
  };
}

export function resolveReapState(
  config: Record<string, unknown>,
  profiles: ReapProfileSummary[],
  meta: ModelMetadata | null | undefined,
): ResolvedReapState {
  const spec = inspectReapSupport(meta);
  const rawName = String(config.reap_profile ?? DEFAULT_REAP_PROFILE).trim().toLowerCase();
  const profileName = rawName || DEFAULT_REAP_PROFILE;
  const activeProfile =
    profiles.find((p) => p.name.toLowerCase() === profileName) ??
    (profiles.length > 0 && rawName === "" ? profiles[0] : null);
  const hasProfile = Boolean(activeProfile && activeProfile.total_tokens > 0);

  const rawCollect = String(config.reap_collect ?? "off").trim().toLowerCase();
  const collectArmed = rawCollect === "on" || rawCollect === "true" || rawCollect === "1";

  const rawPct = Math.round(Number(config.reap_prune_pct ?? 0) || 0);
  const requestedPrunePct = Math.max(0, Math.min(50, rawPct));
  const effectivePrunePct =
    spec.supported && !collectArmed && hasProfile ? requestedPrunePct : 0;

  const keptExperts =
    effectivePrunePct > 0
      ? Math.max(
          Math.max(spec.nativeUsed * 2, 16),
          Math.round(spec.totalExperts * (1 - effectivePrunePct / 100)),
        )
      : spec.totalExperts;

  return {
    profileName: activeProfile?.name ?? profileName,
    activeProfile,
    hasProfile,
    collectArmed,
    requestedPrunePct,
    effectivePrunePct,
    keptExperts,
  };
}

export function formatReapTokens(tokens: number): string {
  if (!Number.isFinite(tokens) || tokens <= 0) return "0 tok";
  if (tokens >= 1_000_000) return `${(tokens / 1_000_000).toFixed(1)}M tok`;
  if (tokens >= 1_000) return `${(tokens / 1_000).toFixed(tokens >= 10_000 ? 0 : 1)}K tok`;
  return `${Math.round(tokens)} tok`;
}
