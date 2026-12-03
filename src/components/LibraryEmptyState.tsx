import { useCallback, useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useSetupPathsActions } from "../hooks/useSetupPathsActions";
import { dispatchNavigateModelHub, EVENTS } from "../lib/events";
import type { GpuInfo, HfModelInfo, SystemInfo } from "../lib/types";
import styles from "./LibraryEmptyState.module.css";

const STARTER_REPO_ID = "unsloth/LFM2.5-1.2B-Thinking-GGUF";
const STARTER_FILE_NAME = "LFM2.5-1.2B-Thinking-UD-Q4_K_XL.gguf";
const STARTER_QUANT_LABEL = "UD-Q4_K_XL";

interface LibraryEmptyStateProps {
  /**
   * A configured path holds `.gguf` files, yet the catalog produced no usable
   * model — different failure from “no folder linked at all”.
   */
  libraryLinked: boolean;
  gpus?: GpuInfo[];
  systemInfo?: SystemInfo | null;
}

function fmtGbFromMib(mib: number): string {
  const gb = mib / 1024;
  return gb >= 100 ? `${gb.toFixed(0)} GB` : `${gb.toFixed(1)} GB`;
}

/**
 * OPERATIONS right pane when the catalog has no launchable model yet.
 *
 * Shows the live hardware readout (proving the rig is detected and ready) plus
 * a 1-click starter model install (~731 MB) and fast jumps to HF Trending or
 * linking an existing GGUF library.
 */
export default function LibraryEmptyState({
  libraryLinked,
  gpus = [],
  systemInfo,
}: LibraryEmptyStateProps) {
  const {
    migrating,
    browsing,
    creating,
    actionError,
    browseModelLibrary,
    createNewLibrary,
    migrateFromLmStudio,
    reportActionError,
    clearActionError,
  } = useSetupPathsActions();

  const [defaultPath, setDefaultPath] = useState<string>("");
  const [installingStarter, setInstallingStarter] = useState(false);

  const refreshDefaultPath = useCallback(() => {
    invoke<string>("get_default_download_path")
      .then((p) => setDefaultPath(p || ""))
      .catch(() => setDefaultPath(""));
  }, []);

  useEffect(() => {
    refreshDefaultPath();
    window.addEventListener(EVENTS.modelPathsChanged, refreshDefaultPath);
    return () => window.removeEventListener(EVENTS.modelPathsChanged, refreshDefaultPath);
  }, [refreshDefaultPath]);

  const totalVramMib = useMemo(
    () => gpus.reduce((sum, g) => sum + (g.memory_total_manufactured || g.memory_total || 0), 0),
    [gpus],
  );
  const totalRamMib =
    systemInfo?.total_memory_manufactured_mib || systemInfo?.total_memory_mib || 0;

  const busy = migrating || browsing || creating || installingStarter;

  const handleInstallStarter = useCallback(async () => {
    setInstallingStarter(true);
    clearActionError();
    try {
      let targetPath = await invoke<string>("get_default_download_path");
      if (!targetPath || !targetPath.trim()) {
        const picked = await createNewLibrary();
        if (!picked) {
          setInstallingStarter(false);
          return;
        }
        targetPath = picked;
        setDefaultPath(picked);
      }

      const info = await invoke<HfModelInfo>("get_hf_model_info", {
        modelId: STARTER_REPO_ID,
      });
      const match = (info.gguf_files || []).find((f) => {
        const fname = (f.url.split("/").pop() || "").toLowerCase();
        return (
          fname === STARTER_FILE_NAME.toLowerCase()
          || f.shards?.some((s) => s.fileName.toLowerCase() === STARTER_FILE_NAME.toLowerCase())
          || f.type.toUpperCase().includes(STARTER_QUANT_LABEL)
        );
      });
      if (!match) {
        reportActionError(`Could not locate ${STARTER_FILE_NAME} in ${STARTER_REPO_ID}.`);
        return;
      }

      await invoke<string[]>("start_quant_download", {
        hfModelId: STARTER_REPO_ID,
        hfAuthor: "unsloth",
        quantType: match.type || STARTER_QUANT_LABEL,
        ggufFile: match,
      });
      dispatchNavigateModelHub();
    } catch (err) {
      const msg = typeof err === "string" ? err : "Could not queue starter model download.";
      reportActionError(msg);
    } finally {
      setInstallingStarter(false);
    }
  }, [clearActionError, createNewLibrary, reportActionError]);

  return (
    <div className={`${styles.root} font-mono`}>
      <div className={`${styles.stack} config-empty-enter`}>
        {/* Live hardware readout — proves the rig is detected and ready */}
        {(gpus.length > 0 || totalRamMib > 0) && (
          <div className={styles.hwCard}>
            <div className={styles.hwHeader}>
              <span className={styles.hwTitle}>
                <span className={styles.hwDot} aria-hidden />
                HARDWARE READY · {gpus.length} {gpus.length === 1 ? "GPU" : "GPUS"} DETECTED
              </span>
              <div className={styles.hwTotals}>
                {totalVramMib > 0 && (
                  <span className={styles.hwPill}>{fmtGbFromMib(totalVramMib)} VRAM</span>
                )}
                {totalRamMib > 0 && (
                  <span className={`${styles.hwPill} ${styles.hwPillMuted}`}>
                    {fmtGbFromMib(totalRamMib)} RAM
                  </span>
                )}
              </div>
            </div>

            {gpus.length > 0 && (
              <div className={styles.gpuGrid}>
                {gpus.map((gpu) => {
                  const total = gpu.memory_total || 1;
                  const usedPct = Math.min(100, Math.max(0, Math.round((gpu.memory_used / total) * 100)));
                  return (
                    <div key={gpu.index} className={styles.gpuTile}>
                      <div className={styles.gpuTop}>
                        <span className={styles.gpuName} title={gpu.name}>
                          GPU-{gpu.index} · {gpu.name.replace(/^NVIDIA\s+/i, "")}
                        </span>
                        <span className={styles.gpuMem}>
                          {fmtGbFromMib(gpu.memory_free)} free
                        </span>
                      </div>
                      <div className={styles.gpuTrack}>
                        <div className={styles.gpuFill} style={{ width: `${usedPct}%` }} />
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        )}

        {/* First-model launchpad */}
        <div className={styles.heroCard}>
          <div className={styles.heroTop}>
            <span className={styles.heroEyebrow}>EMPTY MODEL CATALOG</span>
            <h2 className={styles.heroHeading}>Ready for your first model</h2>
            <p className={styles.heroSub}>
              {libraryLinked
                ? "Your linked folder has no launchable GGUF models yet. Download a model below or link another library folder."
                : totalVramMib > 0
                  ? `${fmtGbFromMib(totalVramMib)} VRAM is standing by — grab the quick starter model, browse trending GGUFs on Hugging Face, or link an existing library.`
                  : "Grab the quick starter model, browse trending GGUFs on Hugging Face, or link an existing GGUF folder."}
            </p>
          </div>

          {/* Active download target status */}
          <div className={styles.pathStrip}>
            <span className={styles.pathLabel}>DOWNLOAD LIBRARY</span>
            {defaultPath ? (
              <span className={styles.pathVal} title={defaultPath}>
                {defaultPath}
              </span>
            ) : (
              <span className={`${styles.pathVal} ${styles.pathWarn}`}>
                No library folder set yet — pick or create one before downloading
              </span>
            )}
            {!defaultPath && (
              <button
                type="button"
                onClick={() => void createNewLibrary()}
                disabled={busy}
                className="eng-empty__btn"
              >
                {creating ? "SETTING…" : "+ SET FOLDER"}
              </button>
            )}
          </div>

          {/* Direct 1-click starter model */}
          <div className={styles.starterBox}>
            <div className={styles.starterInfo}>
              <div className={styles.starterBadgeRow}>
                <span className={styles.starterBadge}>STARTER MODEL · 731 MB</span>
                <span className={styles.starterName}>LFM2.5-1.2B-Thinking</span>
              </div>
              <span className={styles.starterMeta}>
                {STARTER_REPO_ID} · {STARTER_QUANT_LABEL} — fast, compact thinking model to test your stack right away
              </span>
            </div>
            <button
              type="button"
              onClick={() => void handleInstallStarter()}
              disabled={busy}
              className="eng-empty__btn eng-empty__btn--primary"
              title={`Download ${STARTER_FILE_NAME} (~731 MB) from Hugging Face`}
            >
              {installingStarter ? "QUEUEING…" : "INSTALL STARTER (731 MB)"}
            </button>
          </div>

          {/* Primary + secondary actions */}
          <div className={styles.actionsRow}>
            <button
              type="button"
              onClick={() => dispatchNavigateModelHub()}
              disabled={busy}
              className="eng-empty__btn eng-empty__btn--primary"
              title="Browse trending GGUF models on Hugging Face"
            >
              BROWSE TRENDING MODELS
            </button>
            <div className={styles.spacer} />
            <button
              type="button"
              onClick={() => void migrateFromLmStudio()}
              disabled={busy}
              className="eng-empty__btn eng-empty__btn--cyan"
              title="Link the LM Studio models folder"
            >
              {migrating ? "LINKING…" : "LM STUDIO"}
            </button>
            <button
              type="button"
              onClick={() => void browseModelLibrary()}
              disabled={busy}
              className="eng-empty__btn"
              title="Link an existing folder that already contains GGUF models"
            >
              {browsing ? "BROWSING…" : "LINK EXISTING FOLDER"}
            </button>
          </div>

          {actionError && <p className={styles.error}>{actionError}</p>}
        </div>
      </div>
    </div>
  );
}
