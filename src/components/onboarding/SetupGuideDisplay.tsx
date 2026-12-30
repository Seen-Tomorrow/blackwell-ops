import { useCallback, useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-shell";
import type { SetupPhase } from "../../lib/setupGuide";
import { dispatchNavigateConfig } from "../../lib/events";
import {
  DEFAULT_BINARY_PROFILE,
  ENV_META,
  getMinDriverMajorForCuda,
  isDriverSufficientForProfile,
  NVIDIA_CUDA_EULA_URL,
  NVIDIA_DRIVERS_URL,
} from "../../lib/foundry_constants";
import { useSetupPathsActions } from "../../hooks/useSetupPathsActions";
import { useDownloadTasks } from "../../hooks/useDownloadTasks";
import { errorMessage } from "../../lib/blackwellError";
import type { DownloadTask } from "../../lib/types";
import type { ToolchainInstallInfo } from "../SdkComponentsPanel";
import styles from "./SetupGuideDisplay.module.css";

interface SetupGuideDisplayProps {
  phase: SetupPhase;
  pathsDone: boolean;
  runtimeReady: boolean;
  runtimeChecked: boolean;
  modelsDeferred: boolean;
  modelsCount: number;
  catalogLoaded: boolean;
  libraryLinked: boolean;
  /** `mark_setup_completed` was rejected — FINISH stays available for a retry. */
  finishError: string | null;
  onDeferModels: () => void;
  onDismiss: () => void;
}

const ACTIVE_STATUSES = ["queued", "downloading", "scanning"];

function formatSize(bytes: number): string {
  if (!bytes || bytes <= 0) return "";
  const mb = Math.round(bytes / (1024 * 1024));
  return mb >= 1024 ? `${(mb / 1024).toFixed(1)} GB` : `${mb} MB`;
}

function formatSpeed(bps: number): string {
  if (!bps || bps <= 0) return "";
  const mbps = bps / (1024 * 1024);
  return mbps >= 10 ? `${mbps.toFixed(1)} MB/s` : `${mbps.toFixed(2)} MB/s`;
}

function taskForPack(tasks: DownloadTask[], packId: string): DownloadTask | undefined {
  return tasks.find(
    (t) =>
      t.quantType === packId ||
      t.quantType === `toolchain:${packId}` ||
      t.quantType === `build-${DEFAULT_BINARY_PROFILE}` ||
      t.quantType === "build",
  );
}

/**
 * First-run setup checklist — contextual 2-column rows.
 *
 * Each step puts its status on the left and its actions directly on the right:
 * 1. Model library (link or defer)
 * 2. Engine runtime (mandatory portable CUDA pack — live progress, cancel, clean retry)
 * 3. NVIDIA driver (checked immediately on mount, re-checkable in place)
 */
export default function SetupGuideDisplay({
  phase,
  pathsDone,
  runtimeReady,
  runtimeChecked,
  modelsDeferred,
  modelsCount,
  catalogLoaded,
  libraryLinked,
  finishError,
  onDeferModels,
  onDismiss,
}: SetupGuideDisplayProps) {
  const {
    migrating,
    browsing,
    creating,
    actionError,
    needsBrowse,
    lmStudioDefaultPath,
    openPaths,
    browseModelLibrary,
    createNewLibrary,
    migrateFromLmStudio,
    clearActionError,
  } = useSetupPathsActions();
  const pathBusy = migrating || browsing || creating;

  // Portable CUDA runtime state & live download tasks
  const runtimeTasks = useDownloadTasks("toolchain");
  const [tcInfo, setTcInfo] = useState<ToolchainInstallInfo | null>(null);
  const [tcLoadError, setTcLoadError] = useState<string | null>(null);
  const [runtimeActionError, setRuntimeActionError] = useState<string | null>(null);
  const [startingPack, setStartingPack] = useState(false);

  const refreshToolchain = useCallback(async () => {
    try {
      const data = await invoke<ToolchainInstallInfo>("foundry_get_toolchain_install_info");
      setTcInfo(data);
      setTcLoadError(null);
    } catch (e) {
      setTcLoadError(errorMessage(e) || "Could not read portable runtime status");
    }
  }, []);

  useEffect(() => {
    void refreshToolchain();
    if (runtimeReady) return;
    const timer = window.setInterval(() => {
      if (document.hidden) return;
      void refreshToolchain();
    }, 6000);
    return () => window.clearInterval(timer);
  }, [refreshToolchain, runtimeReady]);

  // NVIDIA driver check runs immediately on mount (and on RE-CHECK).
  const [driverVersion, setDriverVersion] = useState<string | null>(null);
  const [driverLoading, setDriverLoading] = useState(true);

  const checkDriver = useCallback(async () => {
    setDriverLoading(true);
    try {
      const v = await invoke<string | null>("get_nvidia_driver_version");
      setDriverVersion(v ?? null);
    } catch {
      setDriverVersion(null);
    } finally {
      setDriverLoading(false);
    }
  }, []);

  useEffect(() => {
    void checkDriver();
  }, [checkDriver]);

  const minDriverMajor = getMinDriverMajorForCuda(ENV_META.blackwell.cuda);
  const driverOk = isDriverSufficientForProfile(driverVersion, ENV_META.blackwell.cuda);

  const seedRuntime = useMemo(
    () => tcInfo?.runtime_versions.find((v) => v.id === DEFAULT_BINARY_PROFILE),
    [tcInfo],
  );
  const seedPack = useMemo(
    () => tcInfo?.packs.find((p) => p.kind === "runtime" && p.cuda === seedRuntime?.cuda),
    [tcInfo, seedRuntime],
  );
  const seedTask = useMemo(
    () => (seedPack ? taskForPack(runtimeTasks, seedPack.id) : undefined),
    [runtimeTasks, seedPack],
  );

  const seedInstalled = runtimeReady || Boolean(seedRuntime?.ready || seedPack?.installed);
  const seedBusy = Boolean(!seedInstalled && seedTask && ACTIVE_STATUSES.includes(seedTask.status));
  const seedPaused = Boolean(!seedInstalled && seedTask?.status === "paused");
  const seedFailed = Boolean(!seedInstalled && seedTask?.status === "failed");
  const seedExtracting = Boolean(seedBusy && seedTask?.status === "scanning");
  const packSizeLabel = seedPack ? formatSize(seedPack.size_bytes) : "";

  const progressPct = useMemo(() => {
    if (!seedTask || !seedTask.totalBytes || seedTask.totalBytes <= 0) return null;
    return Math.min(100, Math.max(0, Math.round((seedTask.downloadedBytes / seedTask.totalBytes) * 100)));
  }, [seedTask]);

  const startRuntimeDownload = useCallback(async () => {
    if (!seedPack || startingPack) return;
    setRuntimeActionError(null);
    setStartingPack(true);
    try {
      await invoke("start_toolchain_download", { pack: seedPack.id });
      await refreshToolchain();
    } catch (e) {
      setRuntimeActionError(errorMessage(e) || "Could not start runtime download");
    } finally {
      setStartingPack(false);
    }
  }, [seedPack, startingPack, refreshToolchain]);

  const resumeRuntimeDownload = useCallback(async () => {
    if (!seedTask || startingPack) return;
    setRuntimeActionError(null);
    setStartingPack(true);
    try {
      await invoke("resume_download", { taskId: seedTask.id });
      await refreshToolchain();
    } catch (e) {
      setRuntimeActionError(errorMessage(e) || "Could not resume runtime download");
    } finally {
      setStartingPack(false);
    }
  }, [seedTask, startingPack, refreshToolchain]);

  const cancelRuntimeDownload = useCallback(async () => {
    if (!seedTask) return;
    setRuntimeActionError(null);
    try {
      await invoke("cancel_download", { taskId: seedTask.id });
      await refreshToolchain();
    } catch (e) {
      setRuntimeActionError(errorMessage(e) || "Could not cancel download");
    }
  }, [seedTask, refreshToolchain]);

  const handleDeferModels = useCallback(() => {
    onDeferModels();
    clearActionError();
  }, [onDeferModels, clearActionError]);

  const handleCreateNewLibrary = useCallback(async () => {
    const picked = await createNewLibrary();
    if (picked) {
      onDeferModels();
      clearActionError();
    }
  }, [createNewLibrary, onDeferModels, clearActionError]);

  const requiredDoneCount = (pathsDone ? 1 : 0) + (seedInstalled ? 1 : 0);
  const canFinish = pathsDone && runtimeReady;

  const runtimeDetail = useMemo(() => {
    if (seedInstalled) return `CUDA ${seedRuntime?.cuda ?? ENV_META.blackwell.cuda} installed — bundled BLACKWELL engine is ready.`;
    if (!runtimeChecked && !tcInfo) return "Checking portable CUDA runtime…";
    if (seedBusy && seedTask) {
      if (seedTask.statusMessage) return seedTask.statusMessage;
      if (seedTask.status === "queued") return "Queued — connecting to release host…";
      const dl = formatSize(seedTask.downloadedBytes);
      const tot = formatSize(seedTask.totalBytes) || packSizeLabel;
      const spd = formatSpeed(seedTask.speedBps);
      const parts = [
        dl && tot ? `Downloading ${dl} / ${tot}` : "Downloading runtime…",
        progressPct != null ? `${progressPct}%` : "",
        spd,
      ].filter(Boolean);
      return parts.join(" · ");
    }
    if (seedPaused && seedTask) {
      const dl = formatSize(seedTask.downloadedBytes);
      const tot = formatSize(seedTask.totalBytes) || packSizeLabel;
      return `Paused${dl && tot ? ` at ${dl} / ${tot}` : ""} — click RESUME to continue.`;
    }
    return `Required for the bundled BLACKWELL engine (CUDA ${seedRuntime?.cuda ?? ENV_META.blackwell.cuda}${
      packSizeLabel ? ` · ${packSizeLabel}` : ""
    }).`;
  }, [
    seedInstalled,
    seedRuntime?.cuda,
    runtimeChecked,
    tcInfo,
    seedBusy,
    seedTask,
    packSizeLabel,
    progressPct,
    seedPaused,
  ]);

  const runtimeErrorText =
    runtimeActionError ??
    (seedFailed ? seedTask?.error || "Runtime download failed." : null) ??
    tcLoadError;

  const driverDetail = useMemo(() => {
    if (driverLoading) return "Checking NVIDIA driver via nvidia-smi…";
    if (!driverVersion) {
      return `Driver not detected via nvidia-smi — CUDA ${ENV_META.blackwell.cuda} requires driver ${minDriverMajor}+.`;
    }
    if (driverOk) {
      return `Meets CUDA ${ENV_META.blackwell.cuda} requirement (min ${minDriverMajor}+).`;
    }
    return `Below minimum (${minDriverMajor}+ for CUDA ${ENV_META.blackwell.cuda}) — update NVIDIA driver before launch.`;
  }, [driverLoading, driverVersion, driverOk, minDriverMajor]);

  const libraryDetail = useMemo(() => {
    if (pathsDone && modelsCount > 0) {
      return `${modelsCount} launchable ${modelsCount === 1 ? "model" : "models"} ready in your catalog.`;
    }
    if (pathsDone && modelsDeferred) {
      return "Ready for your first download — grab a starter model or browse Hugging Face once setup finishes.";
    }
    if (!catalogLoaded) return "Scanning model catalog…";
    return "Link an existing GGUF folder (LM Studio or Browse), or create a new empty library folder.";
  }, [pathsDone, modelsCount, modelsDeferred, catalogLoaded]);

  return (
    <div className={styles.guide}>
      {/* Header row */}
      <div className={styles.header}>
        <div className={styles.headerLeft}>
          <span className={styles.title}>BLACKWELL OPS · SETUP</span>
          <span className={styles.eyebrow}>Quick start checklist</span>
        </div>
        <span
          className={`${styles.progressPill}${
            canFinish ? ` ${styles.progressPillReady}` : ""
          }`}
        >
          {canFinish ? "READY TO LAUNCH" : `${requiredDoneCount} / 2 REQUIRED`}
        </span>
      </div>

      {/* Contextual 2-column checklist */}
      <ul className={styles.checklist}>
        {/* 1. MODEL LIBRARY */}
        <li
          className={`${styles.stepRow}${
            pathsDone
              ? ` ${styles.stepRowDone}`
              : phase === "paths"
                ? ` ${styles.stepRowCurrent}`
                : ""
          }`}
        >
          <div className={styles.stepRowInfo}>
            <span className={styles.mark} aria-hidden="true">
              {pathsDone ? "✓" : phase === "paths" ? "▶" : "○"}
            </span>
            <div className={styles.body}>
              <div className={styles.titleLine}>
                <span className={styles.stepTitle}>Model library</span>
                <span className={styles.stepTag}>REQUIRED</span>
              </div>
              <span className={styles.detail}>{libraryDetail}</span>
              {actionError && (
                <p className={`${styles.note} ${styles.noteError}`}>{actionError}</p>
              )}
              {!pathsDone && catalogLoaded && modelsCount === 0 && libraryLinked && (
                <p className={`${styles.note} ${styles.noteAmber}`}>
                  Folder linked, but no launchable GGUF model was found in it — browse to the folder
                  holding your models, or skip for now.
                </p>
              )}
            </div>
          </div>

          <div className={styles.stepRowActions}>
            {pathsDone ? (
              <>
                <span className={`${styles.stepBadge} ${styles.stepBadgeOk}`}>
                  {modelsDeferred ? "DEFERRED" : "✓ LINKED"}
                </span>
                <button
                  type="button"
                  onClick={openPaths}
                  className={`${styles.btn} ${styles.btnNeutral}`}
                >
                  PATHS
                </button>
              </>
            ) : !catalogLoaded ? (
              <span className={styles.stepBadge}>SCANNING…</span>
            ) : (
              <>
                <button
                  type="button"
                  onClick={() => void migrateFromLmStudio()}
                  disabled={pathBusy}
                  title={
                    lmStudioDefaultPath
                      ? `Try default LM Studio folder (${lmStudioDefaultPath})`
                      : "Try default LM Studio models folder"
                  }
                  className={`${styles.btn} ${styles.btnCyan}`}
                >
                  {migrating ? "LINKING…" : "LM STUDIO"}
                </button>
                <button
                  type="button"
                  onClick={() => void browseModelLibrary()}
                  disabled={pathBusy}
                  title="Link an existing folder that already holds GGUF models"
                  className={`${styles.btn} ${
                    needsBrowse ? styles.btnPrimary : styles.btnGreen
                  }`}
                >
                  {browsing ? "BROWSING…" : "LINK EXISTING"}
                </button>
                <button
                  type="button"
                  onClick={() => void handleCreateNewLibrary()}
                  disabled={pathBusy}
                  title="Pick or create an empty folder for future downloads (skips scan)"
                  className={`${styles.btn} ${styles.btnNeutral}`}
                >
                  {creating ? "SETTING…" : "CREATE NEW"}
                </button>
                {modelsCount === 0 && (
                  <button
                    type="button"
                    onClick={handleDeferModels}
                    disabled={pathBusy}
                    title="Skip picking a folder for now"
                    className={`${styles.btn} ${styles.btnNeutral}`}
                  >
                    LATER
                  </button>
                )}
              </>
            )}
          </div>
        </li>

        {/* 2. ENGINE RUNTIME */}
        <li
          className={`${styles.stepRow}${
            seedInstalled
              ? ` ${styles.stepRowDone}`
              : phase === "runtime" || seedBusy || seedFailed
                ? ` ${styles.stepRowCurrent}`
                : ""
          }${seedFailed || runtimeActionError ? ` ${styles.stepRowError}` : ""}`}
        >
          <div className={styles.stepRowInfo}>
            <span className={styles.mark} aria-hidden="true">
              {seedInstalled ? "✓" : seedFailed || runtimeActionError ? "!" : "▶"}
            </span>
            <div className={styles.body}>
              <div className={styles.titleLine}>
                <span className={styles.stepTitle}>Engine runtime</span>
                <span className={`${styles.stepTag} ${styles.stepTagMeta}`}>
                  CUDA {seedRuntime?.cuda ?? ENV_META.blackwell.cuda}
                </span>
                <span className={styles.stepTag}>REQUIRED</span>
              </div>
              <span className={styles.detail}>{runtimeDetail}</span>

              {!seedInstalled && (
                <p className={styles.note}>
                  Downloads directly from NVIDIA. By downloading, you agree to the{" "}
                  <button
                    type="button"
                    onClick={() => void open(NVIDIA_CUDA_EULA_URL)}
                    className={styles.eulaLink}
                  >
                    NVIDIA CUDA EULA
                  </button>
                  .
                </p>
              )}

              {(seedBusy || seedPaused) && (
                <div
                  className={`${styles.runtimeBar}${
                    seedExtracting || progressPct == null ? ` ${styles.runtimeBarIndeterminate}` : ""
                  }`}
                  role="progressbar"
                  aria-valuenow={progressPct ?? undefined}
                  aria-valuemin={0}
                  aria-valuemax={100}
                >
                  <div
                    className={styles.runtimeBarFill}
                    style={{
                      width:
                        seedExtracting || progressPct == null
                          ? "100%"
                          : `${Math.max(3, progressPct)}%`,
                    }}
                  />
                </div>
              )}

              {runtimeErrorText && !seedInstalled && !seedBusy && (
                <p className={`${styles.note} ${styles.noteError}`}>
                  {runtimeErrorText} — check firewall or network access, then click RETRY.
                </p>
              )}
            </div>
          </div>

          <div className={styles.stepRowActions}>
            {seedInstalled ? (
              <span className={`${styles.stepBadge} ${styles.stepBadgeOk}`}>✓ INSTALLED</span>
            ) : seedBusy ? (
              <>
                <span className={`${styles.stepBadge} ${styles.stepBadgeBusy}`}>
                  {seedExtracting
                    ? "EXTRACTING"
                    : progressPct != null
                      ? `${progressPct}%`
                      : "STARTING"}
                </span>
                {!seedExtracting && seedTask && (
                  <button
                    type="button"
                    onClick={() => void cancelRuntimeDownload()}
                    className={`${styles.btn} ${styles.btnNeutral}`}
                  >
                    CANCEL
                  </button>
                )}
              </>
            ) : seedPaused ? (
              <>
                <button
                  type="button"
                  disabled={startingPack}
                  onClick={() => void resumeRuntimeDownload()}
                  className={`${styles.btn} ${styles.btnPrimary}`}
                >
                  {startingPack ? "RESUMING…" : "RESUME"}
                </button>
                <button
                  type="button"
                  disabled={startingPack}
                  onClick={() => void cancelRuntimeDownload()}
                  className={`${styles.btn} ${styles.btnNeutral}`}
                >
                  CANCEL
                </button>
              </>
            ) : tcLoadError && !seedPack ? (
              <button
                type="button"
                onClick={() => void refreshToolchain()}
                className={`${styles.btn} ${styles.btnPrimary}`}
              >
                RETRY CHECK
              </button>
            ) : (
              <button
                type="button"
                disabled={!seedPack || startingPack}
                onClick={() => void startRuntimeDownload()}
                className={`${styles.btn} ${styles.btnPrimary}`}
              >
                {startingPack
                  ? "STARTING…"
                  : seedFailed || runtimeActionError
                    ? `RETRY ${packSizeLabel}`.trim()
                    : `DOWNLOAD ${packSizeLabel}`.trim()}
              </button>
            )}
          </div>
        </li>

        {/* 3. NVIDIA DRIVER */}
        <li
          className={`${styles.stepRow}${
            !driverLoading && driverOk
              ? ` ${styles.stepRowDone}`
              : !driverLoading && !driverOk
                ? ` ${styles.stepRowWarn}`
                : ""
          }`}
        >
          <div className={styles.stepRowInfo}>
            <span className={styles.mark} aria-hidden="true">
              {driverLoading ? "○" : driverOk ? "✓" : "!"}
            </span>
            <div className={styles.body}>
              <div className={styles.titleLine}>
                <span className={styles.stepTitle}>NVIDIA driver</span>
                {driverVersion && (
                  <span
                    className={`${styles.stepTag} ${
                      driverOk ? styles.stepTagOk : styles.stepTagWarn
                    }`}
                  >
                    v{driverVersion}
                  </span>
                )}
                <span className={styles.optional}>check</span>
              </div>
              <span className={styles.detail}>{driverDetail}</span>
            </div>
          </div>

          <div className={styles.stepRowActions}>
            {!driverLoading && driverOk && (
              <span className={`${styles.stepBadge} ${styles.stepBadgeOk}`}>✓ OK</span>
            )}
            {!driverLoading && !driverOk && (
              <button
                type="button"
                onClick={() => void open(NVIDIA_DRIVERS_URL)}
                className={`${styles.btn} ${styles.btnAmber}`}
              >
                GET DRIVER ↗
              </button>
            )}
            <button
              type="button"
              disabled={driverLoading}
              onClick={() => void checkDriver()}
              className={`${styles.btn} ${styles.btnNeutral}`}
              title="Re-check installed NVIDIA driver via nvidia-smi"
            >
              {driverLoading ? "CHECKING…" : "RE-CHECK"}
            </button>
          </div>
        </li>
      </ul>

      {finishError && (
        <p className={`${styles.note} ${styles.noteError}`}>{finishError}</p>
      )}

      {/* Footer: quiet optional HF key left, primary FINISH SETUP right */}
      <div className={styles.footer}>
        <div className={styles.hf}>
          <p className={`${styles.note} ${styles.noteMuted}`}>
            Optional: a Hugging Face token raises Hub rate limits &amp; opens gated repos.
          </p>
          <button
            type="button"
            className={styles.hfBtn}
            onClick={() => dispatchNavigateConfig({ subTab: "secrets" })}
          >
            ADD HF KEY
          </button>
        </div>

        <button
          type="button"
          onClick={onDismiss}
          disabled={!canFinish}
          title={
            !runtimeReady
              ? "Download and install the engine runtime before finishing setup"
              : !pathsDone
                ? "Link your model library or click LATER before finishing setup"
                : "Complete first-run setup"
          }
          className={`${styles.btn} ${styles.btnPrimary} ${styles.btnFinish}`}
        >
          FINISH SETUP
        </button>
      </div>
    </div>
  );
}
