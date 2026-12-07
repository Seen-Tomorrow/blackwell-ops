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
      (DEFAULT_BINARY_PROFILE === "edge" && t.quantType === "build"),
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

  const edgeMin = getMinDriverMajorForCuda(ENV_META.edge.cuda);
  const stableMin = getMinDriverMajorForCuda(ENV_META.stable.cuda);
  const edgeDriverOk = isDriverSufficientForProfile(driverVersion, ENV_META.edge.cuda);
  const driverMajor = driverVersion ? parseInt(driverVersion.split(".")[0] ?? "0", 10) : 0;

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
    if (seedInstalled) return `CUDA ${seedRuntime?.cuda ?? ENV_META.edge.cuda} installed — bundled EDGE engine is ready.`;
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
    return `Required for the bundled EDGE engine (CUDA ${seedRuntime?.cuda ?? ENV_META.edge.cuda}${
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
      return `Driver not detected via nvidia-smi — EDGE requires ${edgeMin}+ (STABLE ${stableMin}+).`;
    }
    if (edgeDriverOk) {
      return `Meets EDGE (CUDA ${ENV_META.edge.cuda}, min ${edgeMin}+) and STABLE (${stableMin}+).`;
    }
    if (driverMajor >= stableMin) {
      return `Below EDGE minimum (${edgeMin}+ for CUDA ${ENV_META.edge.cuda}) — update for EDGE, or run STABLE.`;
    }
    return `Below minimum (${edgeMin}+ for EDGE, ${stableMin}+ for STABLE) — update NVIDIA driver before launch.`;
  }, [driverLoading, driverVersion, edgeDriverOk, edgeMin, stableMin, driverMajor]);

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
    <div className="setup-guide">
      {/* Header row */}
      <div className="setup-guide__header">
        <div className="setup-guide__header-left">
          <span className="setup-guide__title">BLACKWELL OPS · SETUP</span>
          <span className="setup-guide__eyebrow">Quick start checklist</span>
        </div>
        <span
          className={`setup-guide__progress-pill${
            canFinish ? " setup-guide__progress-pill--ready" : ""
          }`}
        >
          {canFinish ? "READY TO LAUNCH" : `${requiredDoneCount} / 2 REQUIRED`}
        </span>
      </div>

      {/* Contextual 2-column checklist */}
      <ul className="setup-checklist">
        {/* 1. MODEL LIBRARY */}
        <li
          className={`setup-step-row${
            pathsDone
              ? " setup-step-row--done"
              : phase === "paths"
                ? " setup-step-row--current"
                : ""
          }`}
        >
          <div className="setup-step-row__info">
            <span className="setup-checklist__mark" aria-hidden="true">
              {pathsDone ? "✓" : phase === "paths" ? "▶" : "○"}
            </span>
            <div className="setup-checklist__body">
              <div className="setup-checklist__title-line">
                <span className="setup-checklist__title">Model library</span>
                <span className="setup-step-tag">REQUIRED</span>
              </div>
              <span className="setup-checklist__detail">{libraryDetail}</span>
              {actionError && (
                <p className="setup-guide__note setup-guide__note--error">{actionError}</p>
              )}
              {!pathsDone && catalogLoaded && modelsCount === 0 && libraryLinked && (
                <p className="setup-guide__note setup-guide__note--amber">
                  Folder linked, but no launchable GGUF model was found in it — browse to the folder
                  holding your models, or skip for now.
                </p>
              )}
            </div>
          </div>

          <div className="setup-step-row__actions">
            {pathsDone ? (
              <>
                <span className="setup-step-badge setup-step-badge--ok">
                  {modelsDeferred ? "DEFERRED" : "✓ LINKED"}
                </span>
                <button
                  type="button"
                  onClick={openPaths}
                  className="setup-guide__btn setup-guide__btn--neutral"
                >
                  PATHS
                </button>
              </>
            ) : !catalogLoaded ? (
              <span className="setup-step-badge">SCANNING…</span>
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
                  className="setup-guide__btn setup-guide__btn--cyan"
                >
                  {migrating ? "LINKING…" : "LM STUDIO"}
                </button>
                <button
                  type="button"
                  onClick={() => void browseModelLibrary()}
                  disabled={pathBusy}
                  title="Link an existing folder that already holds GGUF models"
                  className={`setup-guide__btn ${
                    needsBrowse ? "setup-guide__btn--primary" : "setup-guide__btn--green"
                  }`}
                >
                  {browsing ? "BROWSING…" : "LINK EXISTING"}
                </button>
                <button
                  type="button"
                  onClick={() => void handleCreateNewLibrary()}
                  disabled={pathBusy}
                  title="Pick or create an empty folder for future downloads (skips scan)"
                  className="setup-guide__btn setup-guide__btn--neutral"
                >
                  {creating ? "SETTING…" : "CREATE NEW"}
                </button>
                {modelsCount === 0 && (
                  <button
                    type="button"
                    onClick={handleDeferModels}
                    disabled={pathBusy}
                    title="Skip picking a folder for now"
                    className="setup-guide__btn setup-guide__btn--neutral"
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
          className={`setup-step-row${
            seedInstalled
              ? " setup-step-row--done"
              : phase === "runtime" || seedBusy || seedFailed
                ? " setup-step-row--current"
                : ""
          }${seedFailed || runtimeActionError ? " setup-step-row--error" : ""}`}
        >
          <div className="setup-step-row__info">
            <span className="setup-checklist__mark" aria-hidden="true">
              {seedInstalled ? "✓" : seedFailed || runtimeActionError ? "!" : "▶"}
            </span>
            <div className="setup-checklist__body">
              <div className="setup-checklist__title-line">
                <span className="setup-checklist__title">Engine runtime</span>
                <span className="setup-step-tag setup-step-tag--meta">
                  CUDA {seedRuntime?.cuda ?? ENV_META.edge.cuda}
                </span>
                <span className="setup-step-tag">REQUIRED</span>
              </div>
              <span className="setup-checklist__detail">{runtimeDetail}</span>

              {!seedInstalled && (
                <p className="setup-guide__note">
                  Downloads directly from NVIDIA. By downloading, you agree to the{" "}
                  <button
                    type="button"
                    onClick={() => void open(NVIDIA_CUDA_EULA_URL)}
                    className="underline cursor-pointer"
                  >
                    NVIDIA CUDA EULA
                  </button>
                  .
                </p>
              )}

              {(seedBusy || seedPaused) && (
                <div
                  className={`setup-runtime-bar${
                    seedExtracting || progressPct == null ? " setup-runtime-bar--indeterminate" : ""
                  }`}
                  role="progressbar"
                  aria-valuenow={progressPct ?? undefined}
                  aria-valuemin={0}
                  aria-valuemax={100}
                >
                  <div
                    className="setup-runtime-bar__fill"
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
                <p className="setup-guide__note setup-guide__note--error">
                  {runtimeErrorText} — check firewall or network access, then click RETRY.
                </p>
              )}
            </div>
          </div>

          <div className="setup-step-row__actions">
            {seedInstalled ? (
              <span className="setup-step-badge setup-step-badge--ok">✓ INSTALLED</span>
            ) : seedBusy ? (
              <>
                <span className="setup-step-badge setup-step-badge--busy">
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
                    className="setup-guide__btn setup-guide__btn--neutral"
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
                  className="setup-guide__btn setup-guide__btn--primary"
                >
                  {startingPack ? "RESUMING…" : "RESUME"}
                </button>
                <button
                  type="button"
                  disabled={startingPack}
                  onClick={() => void cancelRuntimeDownload()}
                  className="setup-guide__btn setup-guide__btn--neutral"
                >
                  CANCEL
                </button>
              </>
            ) : tcLoadError && !seedPack ? (
              <button
                type="button"
                onClick={() => void refreshToolchain()}
                className="setup-guide__btn setup-guide__btn--primary"
              >
                RETRY CHECK
              </button>
            ) : (
              <button
                type="button"
                disabled={!seedPack || startingPack}
                onClick={() => void startRuntimeDownload()}
                className="setup-guide__btn setup-guide__btn--primary"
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
          className={`setup-step-row${
            !driverLoading && edgeDriverOk
              ? " setup-step-row--done"
              : !driverLoading && !edgeDriverOk
                ? " setup-step-row--warn"
                : ""
          }`}
        >
          <div className="setup-step-row__info">
            <span className="setup-checklist__mark" aria-hidden="true">
              {driverLoading ? "○" : edgeDriverOk ? "✓" : "!"}
            </span>
            <div className="setup-checklist__body">
              <div className="setup-checklist__title-line">
                <span className="setup-checklist__title">NVIDIA driver</span>
                {driverVersion && (
                  <span
                    className={`setup-step-tag ${
                      edgeDriverOk ? "setup-step-tag--ok" : "setup-step-tag--warn"
                    }`}
                  >
                    v{driverVersion}
                  </span>
                )}
                <span className="setup-checklist__optional">check</span>
              </div>
              <span className="setup-checklist__detail">{driverDetail}</span>
            </div>
          </div>

          <div className="setup-step-row__actions">
            {!driverLoading && edgeDriverOk && (
              <span className="setup-step-badge setup-step-badge--ok">✓ OK</span>
            )}
            {!driverLoading && !edgeDriverOk && (
              <button
                type="button"
                onClick={() => void open(NVIDIA_DRIVERS_URL)}
                className="setup-guide__btn setup-guide__btn--amber"
              >
                GET DRIVER ↗
              </button>
            )}
            <button
              type="button"
              disabled={driverLoading}
              onClick={() => void checkDriver()}
              className="setup-guide__btn setup-guide__btn--neutral"
              title="Re-check installed NVIDIA driver via nvidia-smi"
            >
              {driverLoading ? "CHECKING…" : "RE-CHECK"}
            </button>
          </div>
        </li>
      </ul>

      {finishError && (
        <p className="setup-guide__note setup-guide__note--error">{finishError}</p>
      )}

      {/* Footer: quiet optional HF key left, primary FINISH SETUP right */}
      <div className="setup-guide__footer">
        <div className="setup-guide__hf">
          <p className="setup-guide__note setup-guide__note--muted">
            Optional: a Hugging Face token raises Hub rate limits &amp; opens gated repos.
          </p>
          <button
            type="button"
            className="setup-guide__hf-btn font-mono uppercase"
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
          className="setup-guide__btn setup-guide__btn--primary setup-guide__btn--finish"
        >
          FINISH SETUP
        </button>
      </div>
    </div>
  );
}
