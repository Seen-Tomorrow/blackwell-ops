//! Engine presentation model — the single place that turns provider config, release packs
//! and the runtime/toolchain state into what the UI shows. Screens render this and never
//! re-derive states or sizes themselves.

import { DEFAULT_BINARY_PROFILE } from "./foundry_constants";
import { DEFAULT_PROVIDER_ID, envBinaryLookup, isProfileBuilt, isProfileSourceActive } from "./types";
import type { BinarySourceKind, BinaryUpdateInfo, ProviderConfig } from "./types";
import type { ToolchainInstallInfo } from "../components/SdkComponentsPanel";

export type EngineModeState = "ready" | "install" | "driver";

export interface EngineModeOverview {
  id: string;
  label: string;
  tagline: string;
  blurb: string;
  cuda: string;
  driverFloor: number | null;
  driverMajor: number | null;
  version: string | null;
  source: BinarySourceKind | undefined;
  sourceBuildDate: string | null;
  state: EngineModeState;
  /** Binary present on disk, regardless of whether its identity could be probed. */
  installed: boolean;
  engineMissing: boolean;
  runtimeMissing: boolean;
  /** Engine pack + missing runtime, in bytes. 0 when nothing needs downloading. */
  sizeBytes: number;
  updateAvailable: boolean;
  /** A published engine pack exists for this mode (false when offline or unpublished). */
  packAvailable: boolean;
  /** Engine version carried by the published pack, if any. */
  packVersion: string | null;
  /** Version of the downloaded catalogue copy, if one exists. */
  catalogVersion: string | null;
  catalogDate: string | null;
  /** Pack size, plus the runtime when that is missing (the real download a click triggers). */
  downloadSizeBytes: number;
  /** Every engine source present on disk, with its identity and build time. */
  sources: EngineSourceOption[];
}

export interface EngineSourceOption {
  id: BinarySourceKind;
  label: string;
  available: boolean;
  active: boolean;
  /** Real engine identity, or null when the scan only has a placeholder. */
  version: string | null;
  /** File build time ("YYYY-MM-DD HH:MM"), sortable. */
  buildDate: string | null;
  /** Newest source on disk (by build time) — the one to recommend. */
  newest: boolean;
}

export interface EngineOverview {
  id: string;
  label: string;
  buildVersion: string | null;
  hasUpdate: boolean;
  modes: EngineModeOverview[];
}

export const MODE_META = [
  {
    id: "blackwell",
    label: "BLACKWELL",
    tagline: "Max speed",
    blurb: "Blackwell-optimized engine on curated CUDA 13.4 (prebuilt pack).",
  },
  {
    id: "vanilla",
    label: "VANILLA",
    tagline: "Pure upstream",
    blurb: "Unmodified upstream llama.cpp on CUDA 13.4 — fallback & A/B baseline.",
  },
] as const;

const EXP_MODE_META = {
  id: "exp",
  label: "EXP",
  tagline: "Experimental",
  blurb: "Custom latest CUDA & VS 2026 Foundry sandbox. Local only — no published pack.",
} as const;

function realVersion(version: string | undefined): string | null {
  if (!version) return null;
  return /disk-scanned|unknown|catalog|bundled|downloaded|foundry-artifact/i.test(version) ? null : version;
}

export function buildEngineOverview(
  providers: ProviderConfig[],
  updates: BinaryUpdateInfo[],
  toolchain: ToolchainInstallInfo | null,
): EngineOverview | null {
  const engine = providers.find((p) => p.id === DEFAULT_PROVIDER_ID);
  if (!engine) return null;

  const expInstalled = isProfileBuilt(engine, "exp");
  const expSdkReady = Boolean(
    toolchain?.profile_checks.some((c) => c.id === "exp" && c.ready),
  );
  const activeMeta = expInstalled || expSdkReady ? [...MODE_META, EXP_MODE_META] : [...MODE_META];

  const modes: EngineModeOverview[] = activeMeta.map((meta) => {
    const isExp = meta.id === "exp";
    const runtime = toolchain?.runtime_versions.find((v) => v.id === meta.id);
    const runtimePack = toolchain?.packs.find(
      (p) => p.kind === "runtime" && p.cuda === runtime?.cuda,
    );
    const update = isExp ? undefined : updates.find((u) => u.profile === meta.id);
    const version = realVersion(engine.buildInfoPerEnv?.[meta.id]?.version);
    const sources: EngineSourceOption[] = (["bundled", "catalog", "foundry"] as const).map(
      (s) => {
        const entry = envBinaryLookup(engine, meta.id, s);
        return {
          id: s,
          label: s === "bundled" ? "Bundled" : s === "catalog" ? "Downloaded" : "Built locally",
          available: Boolean(entry?.path?.trim() || entry?.info),
          active: isProfileSourceActive(engine, meta.id, s),
          version: realVersion(entry?.info?.version),
          buildDate: entry?.info?.buildDate?.trim() || null,
          newest: false,
        };
      },
    );
    // Freshest by build time; ties fall back to the first available entry.
    const dated = sources
      .filter((s) => s.available && s.buildDate)
      .sort((a, b) => (a.buildDate! < b.buildDate! ? 1 : -1));
    if (dated.length > 0) dated[0].newest = true;
    const source: BinarySourceKind =
      sources.find((s) => s.active)?.id ??
      (sources.find((s) => s.id === "bundled" && s.available)?.id ?? "foundry");
    const runtimeMissing = runtime ? !runtime.ready : true;
    const driverBlocked = runtime ? !runtime.driver_ok : false;
    // Existence is a filesystem fact; a version string is only an identity hint. Treating a
    // placeholder identity as "not installed" is what made SOFTWARE claim no engines.
    const installed = isProfileBuilt(engine, meta.id);
    const engineMissing = !installed;

    // Downloading happens when the mode is missing, or when the pack is newer than what
    // is installed; either way the engine pack is the payload, plus the runtime if absent.
    const runtimeSizeBytes = runtimeMissing ? runtimePack?.size_bytes ?? 0 : 0;
    let sizeBytes = 0;
    if (engineMissing) {
      sizeBytes = (update?.packSizeBytes ?? 0) + runtimeSizeBytes;
    } else if (runtimeMissing) {
      sizeBytes = runtimeSizeBytes;
    } else if (update?.available) {
      sizeBytes = update?.packSizeBytes ?? 0;
    }
    // Catalogue download size: the pack itself plus the runtime when it is not installed yet.
    const downloadSizeBytes = (update?.packSizeBytes ?? 0) + runtimeSizeBytes;

    const state: EngineModeState = driverBlocked
      ? "driver"
      : engineMissing || runtimeMissing
        ? "install"
        : "ready";

    return {
      id: meta.id,
      label: meta.label,
      tagline: meta.tagline,
      blurb: meta.blurb,
      cuda: runtime?.cuda ?? update?.cuda ?? "",
      driverFloor: runtime?.min_driver_major ?? null,
      driverMajor: runtime?.driver_major ?? null,
      version,
      source,
      sourceBuildDate: sources.find((s) => s.active)?.buildDate ?? null,
      state,
      installed,
      engineMissing,
      runtimeMissing,
      sizeBytes,
      updateAvailable: isExp ? false : Boolean(update?.available),
      packAvailable: isExp ? false : Boolean(update?.packAvailable),
      packVersion: realVersion(update?.latestVersion),
      catalogVersion: sources.find((s) => s.id === "catalog")?.version ?? null,
      catalogDate: sources.find((s) => s.id === "catalog")?.buildDate ?? null,
      downloadSizeBytes,
      sources,
    };
  });

  return {
    id: engine.id,
    label: engine.display_name || "GGML Master",
    buildVersion: realVersion(engine.buildInfoPerEnv?.[DEFAULT_BINARY_PROFILE]?.version),
    hasUpdate: modes.some((m) => m.updateAvailable),
    modes,
  };
}

/** Leading `MAJOR.MINOR.PATCH` semver tuple from an engine version string, or null. */
export function semverOf(version: string | null | undefined): [number, number, number] | null {
  if (!version) return null;
  const cleaned = version.trim().replace(/^version:\s*/i, "").replace(/^v/i, "");
  const m = /^(\d+)\.(\d+)\.(\d+)(?:$|[-\s(+])/.exec(cleaned);
  return m ? [Number(m[1]), Number(m[2]), Number(m[3])] : null;
}

/** Build number from `b11887-6050b467` or `1.1.1-dev (build 755)`; null for unknown identities. */
export function buildNumberOf(version: string | null | undefined): number | null {
  if (!version) return null;
  const text = version.trim();
  const bare = /^b(\d+)(?:$|-)/i.exec(text);
  if (bare) return Number(bare[1]);
  const parenthesized = /\(build\s+(\d+)\)/i.exec(text);
  return parenthesized ? Number(parenthesized[1]) : null;
}

/**
 * Human identity parts. Probed engines carry `0.7.0-dev (build 11870)`; sidecar builds only
 * have `b11870-74bca395`. The commit is deliberately not shown.
 */
export function engineVersionParts(version: string | null | undefined): {
  name: string | null;
  build: string | null;
} {
  if (!version?.trim()) return { name: null, build: null };
  const text = version.trim();
  const withBuild = /^(.+?)\s*\(build\s+(\d+)\)$/i.exec(text);
  if (withBuild) return { name: withBuild[1], build: withBuild[2] };
  const sidecar = /^b(\d+)(?:-[0-9a-z]+)?$/i.exec(text);
  if (sidecar) return { name: null, build: sidecar[1] };
  return { name: text, build: null };
}

export type PackDownloadAction = "download" | "redownload" | "update";

/**
 * The catalogue only knows packs: no downloaded copy → DOWNLOAD; same build → RE-DOWNLOAD;
 * a higher published `(semver, build)` → UPDATE. A lower published build stays DOWNLOAD
 * (the user may deliberately want it).
 */
export function packDownloadAction(
  packVersion: string | null,
  catalogVersion: string | null,
): PackDownloadAction {
  if (!catalogVersion) return "download";
  if (packVersion && packVersion === catalogVersion) return "redownload";
  const ps = semverOf(packVersion);
  const ls = semverOf(catalogVersion);
  if (ps && ls) {
    for (let i = 0; i < 3; i++) {
      if (ps[i] !== ls[i]) return ps[i] > ls[i] ? "update" : "download";
    }
  }
  const pack = buildNumberOf(packVersion);
  const local = buildNumberOf(catalogVersion);
  if (pack !== null && local !== null) {
    if (pack === local) return "redownload";
    return pack > local ? "update" : "download";
  }
  return "download";
}

export function modeSourceLabel(source: BinarySourceKind | undefined): string {
  switch (source) {
    case "catalog":
      return "Downloaded";
    case "foundry":
      return "Built locally";
    case "bundled":
      return "Bundled";
    default:
      return "Bundled";
  }
}
