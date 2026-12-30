import { DEFAULT_BINARY_PROFILE, ENV_META, type Env } from "../lib/foundry_constants";
import { sanitizeAlias } from "../lib/types";
import styles from "./EngineBanner.module.css";

interface EngineBannerProps {
  slotIndex: number;
  alias?: string;
  providerName?: string;
  providerType?: string;
  binaryProfile?: string;
  status?: string;
  gpuMask?: string;
  buildInfo?: { version: string; buildDate: string; cudaVersion?: string };
}

function runtimeProfileLabel(binaryProfile?: string): string {
  const key = (binaryProfile || DEFAULT_BINARY_PROFILE).toLowerCase() as Env;
  return ENV_META[key]?.label ?? key.toUpperCase();
}

function statusDotClass(status?: string): string {
  switch (status) {
    case "RUNNING": return styles.dotOnline;
    case "LOADING": return styles.dotLoading;
    case "ERROR": return styles.dotError;
    default: return styles.dotOffline;
  }
}

function resolveProviderName(providerName?: string): string | undefined {
  if (providerName && providerName.trim().length > 0) return providerName;
  return undefined;
}

export default function EngineBanner({ slotIndex, alias, providerName, providerType: _providerType, binaryProfile, status, gpuMask, buildInfo }: EngineBannerProps) {
  const displayName = resolveProviderName(providerName);
  const hasProvider = !!displayName && displayName.trim().length > 0;
  const aliasLabel = alias ? sanitizeAlias(alias).toUpperCase() : String(slotIndex + 1).padStart(2, "0");

  return (
    <div className={styles.banner}>
      <span className={`${styles.dot} ${statusDotClass(status)}`} />

      <div className={styles.identity}>
        <span className={styles.slot}>
          SLOT {slotIndex + 1}{gpuMask ? ` · GPU ${gpuMask}` : ""}
        </span>
        <span className={styles.alias} title={aliasLabel}>
          #{aliasLabel}
        </span>
      </div>

      {hasProvider && status !== "IDLE" && (
        <>
          <span className={styles.providerPill} title={displayName}>
            {displayName}
          </span>
          <span
            className={styles.profilePill}
            title={runtimeProfileLabel(binaryProfile)}
          >
            {runtimeProfileLabel(binaryProfile)}
          </span>
        </>
      )}

      <div className={styles.spacer} />

      {hasProvider && status === "RUNNING" && buildInfo && (
        <span className={styles.buildInfo}>
          build {buildInfo.version}
          {buildInfo.cudaVersion ? ` · CUDA ${buildInfo.cudaVersion}` : ""}
        </span>
      )}
    </div>
  );
}