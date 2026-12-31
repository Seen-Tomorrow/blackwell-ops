//! Unified SDK Components panel — CUDA Runtimes + Foundry Build Tools (always last).
//!
//! Shared across Downloads -> Software, Config -> Engines, and Foundry so all three
//! surfaces show identical status, progress, and safeguards.

import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-shell";

import { useDownloadTasks } from "../hooks/useDownloadTasks";
import { useTauriListen } from "../hooks/useTauriListen";
import {
  DEFAULT_BINARY_PROFILE,
  MS_VS_LICENSE_URL,
  MS_WINSDK_LICENSE_URL,
  NVIDIA_CUDA_EULA_URL,
} from "../lib/foundry_constants";
import type { DownloadTask } from "../lib/types";
import styles from "./SdkComponentsPanel.module.css";
import { IconDownload, IconEngine, IconEye, IconFoundry } from "./UiIcons";

export interface ProfileCheck {
  id: string;
  cuda: string;
  vs_label: string;
  msvc?: string;
  ready: boolean;
  missing: string[];
}

export interface RuntimeVersion {
  id: string;
  label: string;
  cuda: string;
  ready: boolean;
  min_driver_major?: number | null;
  driver_major?: number | null;
  driver_ok: boolean;
}

export interface PackOffering {
  id: string;
  kind: string;
  cuda?: string | null;
  asset: string;
  size_bytes: number;
  installed: boolean;
}

export interface ToolchainInstallInfo {
  app_root: string;
  toolchain_dir: string;
  manifest_present: boolean;
  runtime_ready: boolean;
  runtime_versions: RuntimeVersion[];
  packs: PackOffering[];
  msvc_crt_ready: boolean;
  msvc_crt_error?: string | null;
  profiles_ready: number;
  profiles_total: number;
  all_ready: boolean;
  profile_checks: ProfileCheck[];
  pack_installed_version: number;
  pack_expected_version: number;
  pack_outdated: boolean;
  ffmpeg_ready?: boolean;
  ffmpeg_version?: string | null;
  ffmpeg_size_bytes?: number;
}

interface SdkComponentsPanelProps {
  /** Optional parent-supplied snapshot; when omitted, this component fetches & polls itself. */
  toolchain?: ToolchainInstallInfo | null;
  onRefresh?: () => void;
  /** Compact ready strip when the required Foundry profile is installed (Foundry page). */
  compact?: boolean;
  /** Whether to render the CUDA Runtimes section (default true; Foundry shows them in its top header). */
  showRuntimes?: boolean;
  requiredProfile?: string;
  expCudaVersion?: string;
  expMsvcPrefix?: string;
  onReadyChange?: (ready: boolean) => void;
}

const ACTIVE_STATUSES = ["queued", "downloading", "paused", "scanning"];

function formatSize(bytes: number): string {
  if (!bytes) return "";
  const mb = Math.round(bytes / (1024 * 1024));
  return mb >= 1024 ? `${(mb / 1024).toFixed(1)} GB` : `${mb} MB`;
}

function formatSpeed(bps: number): string {
  if (!bps || bps <= 0) return "";
  const mbps = bps / (1024 * 1024);
  return mbps >= 10 ? `${mbps.toFixed(1)} MB/s` : `${mbps.toFixed(2)} MB/s`;
}

function formatEta(seconds: number): string {
  if (!seconds || seconds <= 0) return "";
  if (seconds < 60) return `${seconds}s`;
  const m = Math.floor(seconds / 60);
  const s = seconds % 60;
  return `${m}m ${s}s`;
}

function taskPct(task: DownloadTask | undefined): number | null {
  if (!task || !task.totalBytes || task.totalBytes <= 0) return null;
  return Math.min(100, Math.round((task.downloadedBytes / task.totalBytes) * 100));
}

function isActive(task: DownloadTask | undefined): boolean {
  return Boolean(task && ACTIVE_STATUSES.includes(task.status));
}

export default function SdkComponentsPanel({
  toolchain,
  onRefresh,
  compact = false,
  showRuntimes = true,
  requiredProfile,
  expCudaVersion,
  expMsvcPrefix,
  onReadyChange,
}: SdkComponentsPanelProps) {
  const [localInfo, setLocalInfo] = useState<ToolchainInstallInfo | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [startingPacks, setStartingPacks] = useState<Set<string>>(() => new Set());
  const tasks = useDownloadTasks("toolchain");

  const info = toolchain !== undefined ? toolchain : localInfo;

  const refresh = useCallback(async () => {
    if (onRefresh) {
      onRefresh();
    }
    if (toolchain !== undefined) return;
    try {
      const data = await invoke<ToolchainInstallInfo>("foundry_get_toolchain_install_info");
      setLocalInfo(data);
    } catch (e) {
      setError(typeof e === "string" ? e : "Could not read SDK component status");
    }
  }, [onRefresh, toolchain]);

  useEffect(() => {
    if (toolchain !== undefined) return;
    void refresh();
    const timer = window.setInterval(() => {
      if (document.hidden) return;
      void refresh();
    }, 8000);
    return () => window.clearInterval(timer);
  }, [refresh, toolchain]);

  useTauriListen<{ taskKind?: string }>(
    "download-event",
    (payload) => {
      // When the parent supplies `toolchain`, the parent already handles refreshes.
      if (toolchain !== undefined) return;
      if (!payload?.taskKind || payload.taskKind === "toolchain") {
        void refresh();
      }
    },
    [refresh, toolchain],
  );

  const expMajorMinor = expCudaVersion ? expCudaVersion.split(".").slice(0, 2).join(".") : "";
  const isRequiredReady = useCallback(
    (data: ToolchainInstallInfo): boolean => {
      const req = (requiredProfile ?? "").toLowerCase();
      if (req === "both") {
        const bw = data.profile_checks.find((c) => c.id === "blackwell")?.ready ?? false;
        const van = data.profile_checks.find((c) => c.id === "vanilla")?.ready ?? false;
        return bw && van;
      }
      if (req === "exp") {
        const expCheck = data.profile_checks.find((c) => c.id === "exp");
        if (!expCheck?.ready) return false;
        if (expMajorMinor && expCheck.cuda !== expMajorMinor) return false;
        if (expMsvcPrefix && expCheck.msvc && !expCheck.msvc.startsWith(expMsvcPrefix)) {
          return false;
        }
        return true;
      }
      if (req) {
        return Boolean(data.profile_checks.find((c) => c.id.toLowerCase() === req)?.ready);
      }
      return data.profiles_ready > 0;
    },
    [requiredProfile, expMajorMinor, expMsvcPrefix],
  );

  useEffect(() => {
    if (!info || !onReadyChange) return;
    onReadyChange(isRequiredReady(info));
  }, [info, isRequiredReady, onReadyChange]);

  const startPack = useCallback(
    async (pack: string, cudaVersion?: string, msvcPrefix?: string) => {
      setError(null);
      setStartingPacks((prev) => {
        const next = new Set(prev);
        next.add(pack);
        return next;
      });
      try {
        await invoke("start_toolchain_download", {
          pack,
          cudaVersion: cudaVersion || null,
          msvcPrefix: msvcPrefix || null,
        });
        await refresh();
      } catch (e) {
        setError(typeof e === "string" ? e : "Download failed");
      } finally {
        setStartingPacks((prev) => {
          const next = new Set(prev);
          next.delete(pack);
          return next;
        });
      }
    },
    [refresh],
  );

  const cancelTask = useCallback(
    async (taskId: string) => {
      setError(null);
      try {
        await invoke("cancel_download", { taskId });
        await refresh();
      } catch (e) {
        setError(typeof e === "string" ? e : "Cancel failed");
      }
    },
    [refresh],
  );

  if (!info) {
    return (
      <section className={`industrial-panel-face ${styles.section}`}>
        <div className={styles.row}>
          <span className={styles.subLine}>{error ?? "Reading SDK components…"}</span>
        </div>
      </section>
    );
  }

  const reqKey = (requiredProfile ?? DEFAULT_BINARY_PROFILE).toLowerCase();
  const targetBuildPackId = reqKey === "exp" ? "build-exp" : "build-blackwell";
  const buildPack =
    info.packs.find((p) => p.id === targetBuildPackId) ??
    info.packs.find((p) => p.kind === "build");

  const foundryReady = isRequiredReady(info);
  const readyBadge = foundryReady && !info.pack_outdated;

  if (compact && readyBadge) {
    const readyCheck =
      info.profile_checks.find((c) => c.id.toLowerCase() === reqKey) ??
      info.profile_checks.find((c) => c.ready);
    const msvcShort = readyCheck?.msvc
      ? readyCheck.msvc.split(".").slice(0, 2).join(".")
      : "";
    return (
      <div className={`industrial-panel-face ${styles.readyStrip}`}>
        <span className={styles.readyLabel}>FOUNDRY</span>
        <span className={`${styles.statusBadge} ${styles.statusOk}`}>READY</span>
        {reqKey === "both" ? (
          <span className={styles.readyDetail}>BLACKWELL + VANILLA SDK installed</span>
        ) : readyCheck ? (
          <span className={styles.readyDetail}>
            {readyCheck.vs_label}
            {msvcShort ? ` · MSVC ${msvcShort}` : ""} · CUDA {readyCheck.cuda}
          </span>
        ) : null}
      </div>
    );
  }

  const buildTask = tasks.find(
    (t) =>
      isActive(t) &&
      (t.quantType === targetBuildPackId ||
        t.quantType === "build" ||
        t.quantType === "toolchain:build" ||
        t.quantType?.startsWith("build-")),
  );
  const buildBusy = isActive(buildTask);
  const buildStarting = Boolean(buildPack && startingPacks.has(buildPack.id));
  const buildOutdated = foundryReady && info.pack_outdated;
  const buildPct = taskPct(buildTask);

  const expRuntime = info.runtime_versions.find((v) => v.id === "exp");
  const expCheckReady = info.profile_checks.some((c) => c.id === "exp" && c.ready);
  const showExpRuntime = Boolean(expRuntime?.ready || expCheckReady || reqKey === "exp");

  const runtimeEntries: Array<{ profile: string; label: string }> = [
    { profile: "blackwell", label: "BLACKWELL / VANILLA" },
    ...(showExpRuntime ? [{ profile: "exp", label: "EXP" }] : []),
  ];

  const runtimeTargets = runtimeEntries
    .map(({ profile, label }) => {
      const runtime = info.runtime_versions.find((v) => v.id === profile);
      if (!runtime) return null;
      const pack =
        info.packs.find((p) => p.kind === "runtime" && p.cuda === runtime.cuda) ?? {
          id: `runtime-${runtime.cuda}`,
          kind: "runtime",
          cuda: runtime.cuda,
          asset: `CUDA ${runtime.cuda}`,
          size_bytes: 430_000_000,
          installed: runtime.ready,
        };
      return { profile, label, runtime, pack };
    })
    .filter((x): x is NonNullable<typeof x> => x !== null);

  const runtimesReadyCount = runtimeTargets.filter(
    (r) => r.runtime.ready || r.pack.installed,
  ).length;

  const ffmpegTask = tasks.find((t) => isActive(t) && t.quantType === "ffmpeg");
  const ffmpegBusy = isActive(ffmpegTask);
  const ffmpegReady = Boolean(info.ffmpeg_ready);
  const ffmpegStarting = startingPacks.has("ffmpeg");
  const ffmpegPct = taskPct(ffmpegTask);
  const ffmpegSizeBytes = info.ffmpeg_size_bytes ?? 36_671_021;
  const ffmpegVersion = info.ffmpeg_version || "9.1";

  return (
    <div className={styles.stack}>
      {showRuntimes && runtimeTargets.length > 0 && (
        <section className={`industrial-panel-face ${styles.section}`}>
          <div className={styles.sectionHead}>
            <span className={styles.sectionTitle}>
              <span className={styles.sectionIcon}>
                <IconEngine />
              </span>
              CUDA Runtimes
            </span>
            <span className={styles.sectionMeta}>
              {runtimesReadyCount}/{runtimeTargets.length} INSTALLED
            </span>
          </div>
          <div className={styles.rowList}>
            {runtimeTargets.map(({ profile, label, runtime, pack }) => {
              const ownTask = tasks.find(
                (t) =>
                  isActive(t) &&
                  (t.quantType === pack.id || t.quantType === `toolchain:${pack.id}`),
              );
              const coveredByBuildTask = !ownTask
                ? tasks.find(
                    (t) =>
                      isActive(t) &&
                      (t.quantType === `build-${profile}` ||
                        (profile === "blackwell" &&
                          (t.quantType === "build" || t.quantType === "build-vanilla"))),
                  )
                : undefined;
              const ownBusy = isActive(ownTask);
              const starting = startingPacks.has(pack.id);
              const installed = runtime.ready || pack.installed;
              const isDefault = profile === DEFAULT_BINARY_PROFILE;
              const isExp = profile === "exp";
              const pct = taskPct(ownTask);
              const speed = ownTask ? formatSpeed(ownTask.speedBps) : "";
              const eta = ownTask ? formatEta(ownTask.etaSeconds) : "";

              return (
                <div key={profile} className={`${styles.row} ${isExp ? styles.rowExp : ""}`}>
                  <div className={styles.rowMain}>
                    <div className={styles.rowTitleLine}>
                      <span className={styles.itemName}>{label}</span>
                      <span className={styles.metaText}>CUDA {runtime.cuda}</span>
                      {isDefault && (
                        <span className={`${styles.statusBadge} ${styles.statusMuted}`}>
                          DEFAULT
                        </span>
                      )}
                      {isExp && (
                        <span className={`${styles.statusBadge} ${styles.statusWarn}`}>
                          EXPERIMENTAL
                        </span>
                      )}
                      {ownBusy ? (
                        <span className={`${styles.statusBadge} ${styles.statusWarn}`}>
                          {ownTask?.status === "scanning"
                            ? "EXTRACTING"
                            : `DOWNLOADING${pct !== null ? ` · ${pct}%` : ""}`}
                        </span>
                      ) : coveredByBuildTask ? (
                        <span className={`${styles.statusBadge} ${styles.statusWarn}`}>
                          INCLUDED IN BUILD
                        </span>
                      ) : installed ? (
                        <span className={`${styles.statusBadge} ${styles.statusOk}`}>
                          INSTALLED
                        </span>
                      ) : (
                        <span className={`${styles.statusBadge} ${styles.statusMuted}`}>
                          NOT INSTALLED
                        </span>
                      )}
                    </div>
                    {ownBusy ? (
                      <>
                        <div className={styles.subLine}>
                          {ownTask?.statusMessage || "Downloading runtime…"}
                          {speed ? ` · ${speed}` : ""}
                          {eta ? ` · ${eta} left` : ""}
                        </div>
                        {pct !== null && (
                          <div className={styles.progressTrack}>
                            <div className={styles.progressFill} style={{ width: `${pct}%` }} />
                          </div>
                        )}
                      </>
                    ) : coveredByBuildTask ? (
                      <div className={styles.subLine}>
                        Included in the active Foundry build tools download.
                      </div>
                    ) : null}
                  </div>
                  <div className={styles.rowActions}>
                    {ownBusy && ownTask ? (
                      <button
                        type="button"
                        className={`${styles.actionBtn} ${styles.actionMuted}`}
                        onClick={() => void cancelTask(ownTask.id)}
                      >
                        CANCEL
                      </button>
                    ) : coveredByBuildTask ? (
                      <button
                        type="button"
                        disabled
                        className={`${styles.actionBtn} ${styles.actionMuted}`}
                      >
                        INCLUDED
                      </button>
                    ) : installed ? null : (
                      <button
                        type="button"
                        disabled={starting}
                        className={`${styles.actionBtn} ${styles.actionPrimary}`}
                        onClick={() =>
                          void startPack(
                            isExp ? "runtime-exp" : pack.id,
                            isExp ? expCudaVersion : undefined,
                          )
                        }
                      >
                        <IconDownload />
                        <span>{starting ? "STARTING…" : "INSTALL"}</span>
                        {!starting && pack.size_bytes > 0 && (
                          <span className={styles.actionSize}>{formatSize(pack.size_bytes)}</span>
                        )}
                      </button>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        </section>
      )}

      {/* Media Runtime (portable FFmpeg for llama-server video ingest & REC) */}
      {showRuntimes && (
        <section className={`industrial-panel-face ${styles.section}`}>
          <div className={styles.sectionHead}>
            <span className={styles.sectionTitle}>
              <span className={styles.sectionIcon}>
                <IconEye />
              </span>
              Media Runtime
            </span>
            <span className={styles.sectionMeta}>
              {ffmpegReady ? "INSTALLED" : "OPTIONAL"}
            </span>
          </div>
          <div className={styles.rowList}>
            <div className={styles.row}>
              <div className={styles.rowMain}>
                <div className={styles.rowTitleLine}>
                  <span className={styles.itemName}>FFmpeg</span>
                  <span className={styles.metaText}>{ffmpegVersion}</span>
                  <span
                    className={`${styles.statusBadge} ${
                      ffmpegReady
                        ? styles.statusOk
                        : ffmpegBusy
                          ? styles.statusWarn
                          : styles.statusMuted
                    }`}
                  >
                    {ffmpegBusy
                      ? ffmpegTask?.status === "scanning"
                        ? "EXTRACTING"
                        : `DOWNLOADING${ffmpegPct !== null ? ` · ${ffmpegPct}%` : ""}`
                      : ffmpegReady
                        ? "INSTALLED"
                        : "NOT INSTALLED"}
                  </span>
                </div>
                {ffmpegBusy ? (
                  <>
                    <div className={styles.subLine}>
                      {ffmpegTask?.statusMessage || "Downloading portable FFmpeg…"}
                      {ffmpegTask && formatSpeed(ffmpegTask.speedBps)
                        ? ` · ${formatSpeed(ffmpegTask.speedBps)}`
                        : ""}
                      {ffmpegTask && formatEta(ffmpegTask.etaSeconds)
                        ? ` · ${formatEta(ffmpegTask.etaSeconds)} left`
                        : ""}
                    </div>
                    {ffmpegPct !== null && (
                      <div className={styles.progressTrack}>
                        <div className={styles.progressFill} style={{ width: `${ffmpegPct}%` }} />
                      </div>
                    )}
                  </>
                ) : (
                  <div className={styles.subLine}>
                    Portable FFmpeg (NVDEC + NVENC) for llama-server video ingest and benchmark screen capture (REC).
                  </div>
                )}
              </div>
              <div className={styles.rowActions}>
                {ffmpegBusy && ffmpegTask ? (
                  <button
                    type="button"
                    className={`${styles.actionBtn} ${styles.actionMuted}`}
                    onClick={() => void cancelTask(ffmpegTask.id)}
                  >
                    CANCEL
                  </button>
                ) : ffmpegReady ? null : (
                  <button
                    type="button"
                    disabled={ffmpegStarting}
                    className={`${styles.actionBtn} ${styles.actionPrimary}`}
                    onClick={() => void startPack("ffmpeg")}
                  >
                    <IconDownload />
                    <span>{ffmpegStarting ? "STARTING…" : "INSTALL"}</span>
                    {!ffmpegStarting && ffmpegSizeBytes > 0 && (
                      <span className={styles.actionSize}>{formatSize(ffmpegSizeBytes)}</span>
                    )}
                  </button>
                )}
              </div>
            </div>
          </div>
        </section>
      )}

      {/* Foundry Build Tools — always last */}
      <section className={`industrial-panel-face ${styles.section}`}>
        <div className={styles.sectionHead}>
          <span className={styles.sectionTitle}>
            <span className={styles.sectionIcon}>
              <IconFoundry />
            </span>
            Foundry
          </span>
          <span className={styles.sectionMeta}>
            {readyBadge ? "TOOLCHAIN READY" : "OPTIONAL"}
          </span>
        </div>
        <div className={styles.rowList}>
          <div className={styles.row}>
            <div className={styles.rowMain}>
              <div className={styles.rowTitleLine}>
                <span className={styles.itemName}>Build engines yourself</span>
                <span
                  className={`${styles.statusBadge} ${
                    readyBadge
                      ? styles.statusOk
                      : buildBusy || buildOutdated
                        ? styles.statusWarn
                        : styles.statusMuted
                  }`}
                >
                  {buildBusy
                    ? buildTask?.status === "scanning"
                      ? "EXTRACTING"
                      : `DOWNLOADING${buildPct !== null ? ` · ${buildPct}%` : ""}`
                    : readyBadge
                      ? "INSTALLED"
                      : buildOutdated
                        ? "OUTDATED"
                        : "NOT INSTALLED"}
                </span>
              </div>
              {buildBusy ? (
                <>
                  <div className={styles.subLine}>
                    {buildTask?.statusMessage || "Downloading build SDK…"}
                    {buildTask && formatSpeed(buildTask.speedBps)
                      ? ` · ${formatSpeed(buildTask.speedBps)}`
                      : ""}
                    {buildTask && formatEta(buildTask.etaSeconds)
                      ? ` · ${formatEta(buildTask.etaSeconds)} left`
                      : ""}
                  </div>
                  {buildPct !== null && (
                    <div className={styles.progressTrack}>
                      <div className={styles.progressFill} style={{ width: `${buildPct}%` }} />
                    </div>
                  )}
                </>
              ) : (
                <div className={styles.subLine}>
                  {readyBadge
                    ? "Portable vendor-direct build SDK installed and ready."
                    : `Official NVIDIA CUDA + VS Build Tools + CMake + Ninja${buildPack?.size_bytes ? ` · ${formatSize(buildPack.size_bytes)}` : ""}`}
                </div>
              )}
            </div>
            <div className={styles.rowActions}>
              {buildBusy && buildTask ? (
                <button
                  type="button"
                  className={`${styles.actionBtn} ${styles.actionMuted}`}
                  onClick={() => void cancelTask(buildTask.id)}
                >
                  CANCEL
                </button>
              ) : readyBadge ? null : (
                <button
                  type="button"
                  disabled={!buildPack || buildStarting}
                  className={`${styles.actionBtn} ${
                    buildOutdated ? styles.actionWarn : styles.actionPrimary
                  }`}
                  onClick={() =>
                    buildPack &&
                    void startPack(
                      buildPack.id,
                      reqKey === "exp" ? expCudaVersion : undefined,
                      reqKey === "exp" ? expMsvcPrefix : undefined,
                    )
                  }
                >
                  <IconDownload />
                  <span>
                    {buildStarting
                      ? "STARTING…"
                      : buildOutdated
                        ? "UPDATE"
                        : reqKey === "both"
                          ? "INSTALL CURATED SDK"
                          : reqKey === "exp" && expCudaVersion
                            ? `INSTALL CUDA ${expCudaVersion}${expMsvcPrefix ? ` · ${expMsvcPrefix}` : ""}`
                            : "INSTALL"}
                  </span>
                  {!buildStarting && buildPack?.size_bytes ? (
                    <span className={styles.actionSize}>{formatSize(buildPack.size_bytes)}</span>
                  ) : null}
                </button>
              )}
            </div>
          </div>
        </div>
      </section>

      <p className={styles.licenseNote}>
        Components download directly from official NVIDIA &amp; Microsoft CDNs. By installing, you agree to the{" "}
        <button
          type="button"
          className={styles.licenseLink}
          onClick={() => void open(NVIDIA_CUDA_EULA_URL)}
        >
          NVIDIA CUDA EULA
        </button>
        ,{" "}
        <button
          type="button"
          className={styles.licenseLink}
          onClick={() => void open(MS_VS_LICENSE_URL)}
        >
          Microsoft VS Build Tools
        </button>
        , and{" "}
        <button
          type="button"
          className={styles.licenseLink}
          onClick={() => void open(MS_WINSDK_LICENSE_URL)}
        >
          Windows SDK
        </button>{" "}
        license terms.
      </p>

      {error && <div className={styles.errorBanner}>{error}</div>}
    </div>
  );
}
