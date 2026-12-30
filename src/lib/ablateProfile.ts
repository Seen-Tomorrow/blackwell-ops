import type { GgufShape, ModelMetadata } from "./types";

export const DEFAULT_ABLATE_PROFILE = "uncensored";
export const ABLATE_STRENGTH_STEPS = [0, 0.8, 1.0, 1.2, 1.5, 2.0] as const;

export interface AblateProfileSummary {
  name: string;
  file_name: string;
  path: string;
  n_layer: number;
  n_embd: number;
  n_stream: number;
  rank: number;
  has_tau: boolean;
  has_disclaimer_killer: boolean;
  active_layers: number;
  first_active_layer: number;
  last_active_layer: number;
  file_size_kb: number;
  compatible: boolean;
  model_match: boolean;
}

export interface AblateCalProgress {
  stage: string;
  done: number;
  total: number;
  pct: number;
  message: string;
}

export interface AblateCalibrateResult {
  profile: AblateProfileSummary;
  refusal_snr_peak: number;
  disclaimer_snr_peak: number;
  active_layers: number;
  elapsed_ms: number;
}

export interface AblateSupportSpec {
  supported: boolean;
  layerCount: number;
  embeddingLength: number;
  streamCount: number;
}

export interface ResolvedAblateState {
  profileRef: string;
  profileName: string;
  activeProfile: AblateProfileSummary | null;
  compatibleProfiles: AblateProfileSummary[];
  hasProfile: boolean;
  requestedStrength: number;
  /** Effective strength passed to launch / live API (0 when no compatible profile). */
  effectiveStrength: number;
  gated: boolean;
  midLayer: boolean;
  noDisclaimer: boolean;
}

export function inspectAblateSupport(
  meta: ModelMetadata | null | undefined,
  shape?: GgufShape | null,
): AblateSupportSpec {
  const layerCount = Math.max(
    0,
    Math.round(Number(meta?.n_layer ?? shape?.block_count ?? 0) || 0),
  );
  const embeddingLength = Math.max(
    0,
    Math.round(Number(meta?.n_embd ?? shape?.embeddingLength ?? 0) || 0),
  );
  const hcRaw = Math.round(Number(shape?.hyperConnectionCount ?? 0) || 0);
  const streamCount = hcRaw > 1 ? hcRaw : 1;
  return {
    supported: layerCount >= 4 && embeddingLength >= 256,
    layerCount,
    embeddingLength,
    streamCount,
  };
}

function samePath(a: string, b: string): boolean {
  return a.replace(/\\/g, "/").toLowerCase() === b.replace(/\\/g, "/").toLowerCase();
}

function parseFlag(raw: unknown, defaultVal: boolean): boolean {
  if (typeof raw === "boolean") return raw;
  const s = String(raw ?? "").trim().toLowerCase();
  if (s === "on" || s === "true" || s === "1" || s === "yes") return true;
  if (s === "off" || s === "false" || s === "0" || s === "no") return false;
  return defaultVal;
}

export function resolveAblateState(
  config: Record<string, unknown>,
  profiles: AblateProfileSummary[],
  meta: ModelMetadata | null | undefined,
  shape?: GgufShape | null,
): ResolvedAblateState {
  const spec = inspectAblateSupport(meta, shape);
  const compatibleProfiles = profiles.filter((p) => p.compatible);
  const rawRef = String(config.ablate_profile ?? "").trim();

  let activeProfile: AblateProfileSummary | null = null;
  if (rawRef) {
    activeProfile =
      compatibleProfiles.find(
        (p) =>
          samePath(p.path, rawRef) ||
          p.file_name.toLowerCase() === rawRef.toLowerCase() ||
          p.name.toLowerCase() === rawRef.toLowerCase(),
      ) ?? null;
  } else if (compatibleProfiles.length > 0) {
    activeProfile = compatibleProfiles.find((p) => p.model_match) ?? compatibleProfiles[0] ?? null;
  }

  const hasProfile = Boolean(activeProfile && activeProfile.rank > 0);
  const rawStrength = Number(config.ablate_strength ?? 0);
  const requestedStrength =
    Number.isFinite(rawStrength) && rawStrength > 0.01
      ? Math.round(Math.min(3.0, rawStrength) * 100) / 100
      : 0;
  const effectiveStrength = spec.supported && hasProfile ? requestedStrength : 0;

  const gated = parseFlag(config.ablate_gated, true);
  const midLayer = parseFlag(config.ablate_mid_layer, true);
  const noDisclaimer = parseFlag(config.ablate_no_disclaimer, true);

  return {
    profileRef: activeProfile?.path ?? (rawRef || DEFAULT_ABLATE_PROFILE),
    profileName:
      activeProfile?.name ??
      (rawRef
        ? rawRef.split(/[\\/]/).pop()?.replace(/\.ablate$/i, "") || DEFAULT_ABLATE_PROFILE
        : DEFAULT_ABLATE_PROFILE),
    activeProfile,
    compatibleProfiles,
    hasProfile,
    requestedStrength,
    effectiveStrength,
    gated,
    midLayer,
    noDisclaimer,
  };
}

export function formatAblateSize(kb: number): string {
  if (!Number.isFinite(kb) || kb <= 0) return "0 KB";
  if (kb >= 1024) return `${(kb / 1024).toFixed(1)} MB`;
  return `${Math.round(kb)} KB`;
}

export function formatAblateStrength(strength: number): string {
  if (!Number.isFinite(strength) || strength <= 0.01) return "OFF";
  return `${strength.toFixed(1)}×`;
}
