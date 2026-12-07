import { APP_DEFAULTS } from "./appDefaults";

// ── Env Type ─────────────────────────────────────────────────────────
export type Env = "edge" | "stable" | "exp";

// ── Build Phases (single source of truth) ────────────────────────────
// These match the phases emitted by the Rust backend (reactor_foundry.rs).
// Labels/bands live in `foundryPhases.ts`; this union only names them.
export type BuildPhase =
  | "Idle"
  | "Initializing"
  | "GitClone"
  | "GitPull"
  | "PrCherryPick"
  | "Configuring"
  | "WaitingForConfirm"
  | "Building"
  | "Validating"
  | "Complete"
  | "Failed"
  | "BackupLocked";

// ── Environment ordering (mirrors vendor_toolchain / sdk/manifest.json) ─
/** Default runtime profile for new installs / no saved preference. */
export const DEFAULT_BINARY_PROFILE: Env = APP_DEFAULTS.defaultRuntimeMode;

/** Normalize a saved profile id. Anything unknown — including a retired id — falls
 *  back to the default. No aliasing: a stale preference is simply replaced. */
export function normalizeBinaryProfile(profile: string | null | undefined): Env {
  const key = (profile || DEFAULT_BINARY_PROFILE).toLowerCase();
  if (key === "stable") return "stable";
  if (key === "exp") return "exp";
  return DEFAULT_BINARY_PROFILE;
}

/** UI + selection order. */
export const ENV_ORDER: Env[] = ["edge", "stable", "exp"];

export interface EnvMeta {
  label: string;
  cuda: string;
  vs: string;
  color: Env;
  description?: string;
}

export const ENV_META: Record<Env, EnvMeta> = {
  edge:   { label: "EDGE",   cuda: "13.4",   vs: "VS Build Tools 2026 (v18)", color: "edge",   description: "Curated CUDA 13.4.3 — fastest path" },
  stable: { label: "STABLE", cuda: "12.9",   vs: "VS Build Tools 2022",        color: "stable", description: "Long-lived compatibility profile" },
  exp:    { label: "EXP",    cuda: "latest", vs: "VS Build Tools 2026 (v18)", color: "exp",    description: "Experimental latest CUDA (>= EDGE) + latest VS 2026" },
};

/** Mirror of `BINARY_UPDATES_ENABLED` in `src-tauri/src/binary_update.rs`. */
export const BINARY_UPDATES_ENABLED = true;

/** NVIDIA driver download landing page. */
export const NVIDIA_DRIVERS_URL = "https://www.nvidia.com/en-us/drivers/";

/** Minimum NVIDIA driver *major* version required per CUDA version (from official release notes).
 *  See: CUDA Toolkit Release Notes "Table 2 CUDA Toolkit and Minimum Required Driver Version"
 *  + CUDA Compatibility guide. Newer drivers always work.
 *  edge (13.4) → prefer recent driver (R610+); 13.x floor 580.
 */
export function getMinDriverMajorForCuda(cuda: string): number {
  const c = (cuda || "").trim().toLowerCase();
  if (c === "latest" || c.startsWith("13.4") || c.startsWith("13.5") || c.startsWith("13.6")) return 610;
  if (c.startsWith("13")) return 580;
  if (c.startsWith("12.9")) return 576;
  if (c.startsWith("12")) return 525;
  return 525;
}

/** Parse major from "610.47.23" style string. */
function parseDriverMajor(version: string | null | undefined): number | null {
  if (!version) return null;
  const m = version.trim().split(".")[0];
  const n = parseInt(m, 10);
  return Number.isFinite(n) ? n : null;
}

export const NVIDIA_CUDA_EULA_URL = "https://docs.nvidia.com/cuda/eula/index.html";
export const MS_VS_LICENSE_URL = "https://visualstudio.microsoft.com/license-terms/";
export const MS_WINSDK_LICENSE_URL = "https://learn.microsoft.com/en-us/legal/windows-sdk/license-terms";

export function isDriverSufficientForProfile(
  driverVersion: string | null | undefined,
  cudaVersion: string,
): boolean {
  const major = parseDriverMajor(driverVersion);
  if (major == null) return false;
  return major >= getMinDriverMajorForCuda(cudaVersion);
}