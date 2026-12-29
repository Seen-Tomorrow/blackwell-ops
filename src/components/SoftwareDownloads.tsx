//! DOWNLOADS -> SOFTWARE.
//!
//! The single canonical home for installing and updating software: application updates
//! (with "What's new" release notes), published engine packs, CUDA runtimes + Foundry SDK,
//! and active transfers. State comes from `SoftwareUpdatesContext` (shared with the header
//! UPDATE indicator and CONFIG -> ENGINE).

import { useCallback, useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

import TabPageHeader from "./TabPageHeader";
import styles from "./SoftwareDownloads.module.css";

import { useDownloadTasks } from "../hooks/useDownloadTasks";
import { useSoftwareUpdates } from "../context/SoftwareUpdatesContext";
import { packDownloadAction } from "../lib/engineOverview";
import { ReleaseNotesBody } from "../lib/releaseNotes";
import EngineVersionLabel from "./EngineVersionLabel";
import { DEFAULT_PROVIDER_ID } from "../lib/types";
import type { DownloadTask } from "../lib/types";
import SdkComponentsPanel from "./SdkComponentsPanel";
import { IconApp, IconDownload, IconEngine, IconRefresh } from "./UiIcons";

const ACTIVE_STATUSES = ["queued", "downloading", "paused", "scanning"];

function formatSize(bytes: number): string {
  if (!bytes) return "";
  const mb = Math.round(bytes / (1024 * 1024));
  if (mb >= 1024) return `${(mb / 1024).toFixed(1)} GB`;
  if (mb >= 1) return `${mb} MB`;
  return `${Math.round(bytes / 1024)} KB`;
}

function isActive(task: DownloadTask): boolean {
  return ACTIVE_STATUSES.includes(task.status);
}

export default function SoftwareDownloads() {
  const {
    offerings,
    toolchain,
    overview,
    hasAppUpdate,
    engineUpdateCount,
    enginesChecked,
    enginesError,
    refreshing,
    error: contextError,
    refresh,
  } = useSoftwareUpdates();

  const [actionError, setActionError] = useState<string | null>(null);
  const [startingKeys, setStartingKeys] = useState<Set<string>>(() => new Set());
  const providerTasks = useDownloadTasks("provider");
  const toolchainTasks = useDownloadTasks("toolchain");
  const appTasks = useDownloadTasks("app");

  useEffect(() => {
    void refresh({ force: false });
  }, [refresh]);

  const foundryReady = Boolean(
    toolchain &&
      toolchain.profiles_ready > 0 &&
      !toolchain.pack_outdated,
  );

  const allSoftwareTasks = [...appTasks, ...providerTasks, ...toolchainTasks];
  const inFlight = allSoftwareTasks.filter(isActive);
  const failedTasks = allSoftwareTasks.filter(
    (t) => t.status === "failed" && t.error !== "Cancelled",
  );
  const activeAppTask = appTasks.find(isActive);

  const publishedModes = useMemo(
    () => (overview?.modes ?? []).filter((m) => m.id !== "exp"),
    [overview],
  );

  const appOffering = offerings?.appOnly ?? null;
  const appChecked = Boolean(offerings && appOffering && appOffering.version);
  const appSizeText = appOffering?.sizeBytes ? formatSize(appOffering.sizeBytes) : "";
  const error = actionError ?? contextError ?? enginesError;

  const run = useCallback(
    async (key: string, fn: () => Promise<unknown>) => {
      setActionError(null);
      setStartingKeys((prev) => {
        const next = new Set(prev);
        next.add(key);
        return next;
      });
      try {
        await fn();
        await refresh({ force: false });
      } catch (e) {
        setActionError(typeof e === "string" ? e : "Action failed");
      } finally {
        setStartingKeys((prev) => {
          const next = new Set(prev);
          next.delete(key);
          return next;
        });
      }
    },
    [refresh],
  );

  return (
    <div className="flex flex-col h-full min-h-0 overflow-hidden" data-software-page>
      <TabPageHeader title="SOFTWARE" />

      <div className={styles.pageBody}>
        {/* Top status strip matching ModelHub's slim bar */}
        <div className={`${styles.topStrip} industrial-panel-face`}>
          <div className={styles.summaryRow}>
            <span className={styles.summaryLabel}>STATUS</span>
            <div className={styles.summaryPills}>
              {offerings && (
                <span
                  className={`${styles.summaryPill} ${
                    hasAppUpdate
                      ? styles.summaryPillWarn
                      : appChecked
                        ? styles.summaryPillOk
                        : contextError
                          ? styles.summaryPillDanger
                          : ""
                  }`}
                >
                  APP {offerings.currentVersion}
                  {hasAppUpdate && appOffering?.version ? ` → ${appOffering.version}` : ""}
                </span>
              )}
              <span
                className={`${styles.summaryPill} ${
                  engineUpdateCount > 0
                    ? styles.summaryPillWarn
                    : enginesChecked
                      ? styles.summaryPillOk
                      : enginesError
                        ? styles.summaryPillDanger
                        : ""
                }`}
              >
                {engineUpdateCount > 0
                  ? `${engineUpdateCount} ENGINE UPDATE${engineUpdateCount > 1 ? "S" : ""}`
                  : enginesChecked
                    ? "ENGINES CURRENT"
                    : enginesError
                      ? "ENGINES CHECK FAILED"
                      : "ENGINES UNCHECKED"}
              </span>
              <span className={`${styles.summaryPill} ${foundryReady ? styles.summaryPillOk : ""}`}>
                FOUNDRY {foundryReady ? "READY" : "NOT INSTALLED"}
              </span>
              {inFlight.length > 0 && (
                <span className={`${styles.summaryPill} ${styles.summaryPillWarn}`}>
                  {inFlight.length} ACTIVE
                </span>
              )}
              {failedTasks.length > 0 && (
                <span className={`${styles.summaryPill} ${styles.summaryPillDanger}`}>
                  {failedTasks.length} FAILED
                </span>
              )}
            </div>
          </div>

          <button
            type="button"
            onClick={() => void refresh({ force: true, manual: true })}
            disabled={refreshing}
            className={styles.refreshBtn}
            title="Check GitHub release channels for application and engine pack updates"
          >
            <IconRefresh />
            <span>{refreshing ? "CHECKING" : "CHECK UPDATES"}</span>
          </button>
        </div>

        <div className={`${styles.scrollArea} eink-scrollbar`}>
          {/* Application */}
          <section className={`industrial-panel-face ${styles.section}`}>
            <div className={styles.sectionHead}>
              <span className={styles.sectionTitle}>
                <span className={styles.sectionIcon}><IconApp /></span>
                Application
              </span>
              {offerings && (
                <span className={styles.sectionMeta}>v{offerings.currentVersion}</span>
              )}
            </div>
            <div className={styles.rowList}>
              <div className={`${styles.row} ${hasAppUpdate ? styles.rowUpdate : ""}`}>
                <div className={styles.rowMain}>
                  <div className={styles.rowTitleLine}>
                    <span className={styles.itemName}>Blackwell Ops</span>
                    {offerings && (
                      <span className={styles.versionChip}>v{offerings.currentVersion}</span>
                    )}
                    <span
                      className={`${styles.statusBadge} ${
                        !appChecked
                          ? contextError
                            ? styles.statusDanger
                            : styles.statusMuted
                          : hasAppUpdate
                            ? styles.statusWarn
                            : styles.statusOk
                      }`}
                    >
                      {!appChecked
                        ? contextError
                          ? "CHECK FAILED"
                          : "UNCHECKED"
                        : hasAppUpdate && appOffering
                          ? `v${appOffering.version} AVAILABLE`
                          : "UP TO DATE"}
                    </span>
                  </div>
                  <div className={styles.subLine}>
                    {!appChecked
                      ? contextError
                        ? "Could not reach release channel — click CHECK UPDATES to retry"
                        : "Click CHECK UPDATES to query release channels"
                      : hasAppUpdate && appOffering
                        ? `Version ${appOffering.version} is ready to install — keeps your engines and configs intact`
                        : "Running the latest release"}
                  </div>
                  {appOffering?.releaseNotes && (
                    <details className={styles.changelogBox} open={hasAppUpdate}>
                      <summary className={styles.changelogSummary}>
                        What's new{appOffering.version ? ` in v${appOffering.version}` : ""}
                      </summary>
                      <div className={`${styles.changelogBody} eink-scrollbar`}>
                        <ReleaseNotesBody text={appOffering.releaseNotes} />
                      </div>
                    </details>
                  )}
                </div>
                {hasAppUpdate && appOffering && (
                  <div className={styles.rowActions}>
                    <button
                      type="button"
                      disabled={Boolean(activeAppTask) || startingKeys.has("app")}
                      className={`${styles.actionBtn} ${styles.actionWarn}`}
                      onClick={() =>
                        void run("app", () => invoke("install_app_update"))
                      }
                    >
                      <IconDownload />
                      <span>
                        {activeAppTask ? "DOWNLOADING…" : `UPDATE v${appOffering.version}`}
                      </span>
                      {!activeAppTask && appSizeText && (
                        <span className={styles.actionSize}>{appSizeText}</span>
                      )}
                    </button>
                  </div>
                )}
              </div>
            </div>
          </section>

          {/* Engine packs */}
          <section className={`industrial-panel-face ${styles.section}`}>
            <div className={styles.sectionHead}>
              <span className={styles.sectionTitle}>
                <span className={styles.sectionIcon}><IconEngine /></span>
                Engine{overview?.label ? ` · ${overview.label}` : ""}
              </span>
              <span className={styles.sectionMeta}>
                {publishedModes.length} PROFILES
              </span>
            </div>
            <div className={styles.rowList}>
              {publishedModes.map((mode) => {
                const task = providerTasks.find(
                  (t) =>
                    t.hfAuthor === DEFAULT_PROVIDER_ID &&
                    (t.quantType === mode.id || t.quantType === `${DEFAULT_PROVIDER_ID}:${mode.id}`) &&
                    isActive(t),
                );
                const runtimeTask = toolchainTasks.find(
                  (t) =>
                    isActive(t) &&
                    (t.quantType === `runtime-${mode.cuda}` ||
                      t.quantType === `build-${mode.id}` ||
                      ((mode.id === "blackwell" || mode.id === "vanilla") &&
                        (t.quantType === "build" || t.quantType === "build-blackwell"))),
                );
                const activeModeTask = task ?? (mode.runtimeMissing ? runtimeTask : undefined);
                const modeStarting = startingKeys.has(`engine:${mode.id}`);
                const catalog = mode.sources.find((s) => s.id === "catalog");
                const action = packDownloadAction(mode.packVersion, catalog?.version ?? null);
                const driverBlocked = mode.state === "driver";
                const needsRuntimeOnly = !driverBlocked && mode.runtimeMissing && !mode.engineMissing;
                const isUpdate = !driverBlocked && mode.packAvailable && (mode.updateAvailable || action === "update");
                const isCurrent = !driverBlocked && !needsRuntimeOnly && mode.packAvailable && action === "redownload";
                const sizeText = formatSize(
                  needsRuntimeOnly ? mode.sizeBytes : mode.downloadSizeBytes,
                );

                return (
                  <div
                    key={mode.id}
                    className={`${styles.row} ${isUpdate ? styles.rowUpdate : ""}`}
                  >
                    <div className={styles.rowMain}>
                      <div className={styles.rowTitleLine}>
                        <span className={styles.itemName}>{mode.label}</span>
                        <span className={styles.itemTagline}>{mode.tagline}</span>
                        {driverBlocked ? (
                          <span className={`${styles.statusBadge} ${styles.statusDanger}`}>
                            DRIVER TOO OLD
                          </span>
                        ) : isUpdate ? (
                          <span className={`${styles.statusBadge} ${styles.statusWarn}`}>
                            UPDATE AVAILABLE
                          </span>
                        ) : needsRuntimeOnly ? (
                          <span className={`${styles.statusBadge} ${styles.statusWarn}`}>
                            RUNTIME MISSING
                          </span>
                        ) : isCurrent ? (
                          <span className={`${styles.statusBadge} ${styles.statusOk}`}>
                            CURRENT
                          </span>
                        ) : !catalog?.available ? (
                          <span className={`${styles.statusBadge} ${styles.statusMuted}`}>
                            NOT DOWNLOADED
                          </span>
                        ) : null}
                      </div>

                      {driverBlocked && mode.driverFloor ? (
                        <div className={styles.subLine}>
                          CUDA {mode.cuda || "—"} requires NVIDIA driver {mode.driverFloor}+
                          {mode.driverMajor ? ` (installed ${mode.driverMajor})` : ""}. Update your NVIDIA GPU driver.
                        </div>
                      ) : (
                        <div className={styles.metaStack}>
                          <div className={styles.metaRow}>
                            <span className={styles.metaKey}>Published</span>
                            {mode.packAvailable ? (
                              <>
                                <EngineVersionLabel version={mode.packVersion} />
                                {sizeText && (
                                  <>
                                    <span className={styles.metaSep}>·</span>
                                    <span>{sizeText}</span>
                                  </>
                                )}
                              </>
                            ) : !enginesChecked && enginesError ? (
                              <span>Could not reach engines channel — click CHECK UPDATES to retry</span>
                            ) : (
                              <span>No published pack yet</span>
                            )}
                          </div>
                          <div className={styles.metaRow}>
                            <span className={styles.metaKey}>Downloaded</span>
                            {catalog?.available ? (
                              <>
                                <EngineVersionLabel version={catalog.version} />
                                {catalog.buildDate && (
                                  <>
                                    <span className={styles.metaSep}>·</span>
                                    <span>{catalog.buildDate}</span>
                                  </>
                                )}
                              </>
                            ) : (
                              <span>Not downloaded</span>
                            )}
                          </div>
                        </div>
                      )}
                    </div>

                    <div className={styles.rowActions}>
                      {activeModeTask ? (
                        <span className={styles.taskStatus}>{activeModeTask.status}</span>
                      ) : driverBlocked ? (
                        <span className={styles.subLine}>Driver {mode.driverFloor}+ required</span>
                      ) : !mode.packAvailable && !needsRuntimeOnly ? (
                        <span className={styles.subLine}>Not published yet</span>
                      ) : (
                        <button
                          type="button"
                          disabled={modeStarting}
                          className={`${styles.actionBtn} ${
                            isUpdate
                              ? styles.actionWarn
                              : needsRuntimeOnly
                                ? styles.actionPrimary
                                : action === "redownload"
                                  ? styles.actionMuted
                                  : styles.actionPrimary
                          }`}
                          onClick={() =>
                            void run(`engine:${mode.id}`, () =>
                              invoke("download_binary_update", {
                                providerId: DEFAULT_PROVIDER_ID,
                                profile: mode.id,
                                runtimeOnly: needsRuntimeOnly,
                              }),
                            )
                          }
                        >
                          <IconDownload />
                          <span>
                            {needsRuntimeOnly
                              ? "INSTALL RUNTIME"
                              : isUpdate
                                ? "UPDATE"
                                : action === "redownload"
                                  ? "RE-DOWNLOAD"
                                  : "DOWNLOAD"}
                          </span>
                          {sizeText && <span className={styles.actionSize}>{sizeText}</span>}
                        </button>
                      )}
                    </div>
                  </div>
                );
              })}
            </div>
          </section>

          {/* Unified CUDA Runtimes + Foundry Build Tools (sole home) */}
          <SdkComponentsPanel toolchain={toolchain} onRefresh={() => void refresh({ force: false })} />

          {/* Active & failed transfers */}
          {(inFlight.length > 0 || failedTasks.length > 0) && (
            <section className={`industrial-panel-face ${styles.section}`}>
              <div className={styles.sectionHead}>
                <span className={styles.sectionTitle}>
                  <span className={styles.sectionIcon}><IconDownload /></span>
                  {inFlight.length > 0 && failedTasks.length === 0 ? "In progress" : "Transfers"}
                </span>
                <span className={styles.sectionMeta}>
                  {[
                    inFlight.length > 0 ? `${inFlight.length} ACTIVE` : "",
                    failedTasks.length > 0 ? `${failedTasks.length} FAILED` : "",
                  ]
                    .filter(Boolean)
                    .join(" · ")}
                </span>
              </div>
              <div className={styles.rowList}>
                {inFlight.map((task) => {
                  const pct =
                    task.totalBytes > 0
                      ? Math.min(100, Math.round((task.downloadedBytes / task.totalBytes) * 100))
                      : null;
                  const speedMb =
                    task.speedBps > 0 ? `${(task.speedBps / (1024 * 1024)).toFixed(1)} MB/s` : "";
                  const eta =
                    task.etaSeconds > 0
                      ? task.etaSeconds < 60
                        ? `${task.etaSeconds}s`
                        : `${Math.floor(task.etaSeconds / 60)}m ${task.etaSeconds % 60}s`
                      : "";
                  return (
                    <div key={task.id} className={styles.row}>
                      <div className={styles.rowMain}>
                        <div className={styles.rowTitleLine}>
                          <span className={styles.itemName}>{task.fileName || task.id}</span>
                          <span className={styles.taskStatus}>
                            {task.status}
                            {pct !== null ? ` · ${pct}%` : ""}
                            {speedMb ? ` · ${speedMb}` : ""}
                            {eta ? ` · ${eta} left` : ""}
                          </span>
                        </div>
                        {task.statusMessage && (
                          <div className={styles.subLine}>{task.statusMessage}</div>
                        )}
                        {pct !== null && (
                          <div className={styles.progressTrack}>
                            <div className={styles.progressFill} style={{ width: `${pct}%` }} />
                          </div>
                        )}
                      </div>
                      <div className={styles.rowActions}>
                        <button
                          type="button"
                          disabled={startingKeys.has(`cancel:${task.id}`)}
                          className={`${styles.actionBtn} ${styles.actionMuted}`}
                          onClick={() =>
                            void run(`cancel:${task.id}`, () =>
                              invoke("cancel_download", { taskId: task.id }),
                            )
                          }
                        >
                          CANCEL
                        </button>
                      </div>
                    </div>
                  );
                })}
                {failedTasks.map((task) => (
                  <div key={task.id} className={`${styles.row} ${styles.rowFailed}`}>
                    <div className={styles.rowMain}>
                      <div className={styles.rowTitleLine}>
                        <span className={styles.itemName}>
                          {task.fileName || task.hfModelId || task.id}
                        </span>
                        <span className={`${styles.statusBadge} ${styles.statusDanger}`}>
                          FAILED
                        </span>
                      </div>
                      <div className={styles.subLineDanger}>
                        {task.error || "Download failed — check network or logs and retry"}
                      </div>
                    </div>
                    <div className={styles.rowActions}>
                      <button
                        type="button"
                        disabled={startingKeys.has(`retry:${task.id}`)}
                        className={`${styles.actionBtn} ${styles.actionWarn}`}
                        onClick={() =>
                          void run(`retry:${task.id}`, () =>
                            invoke("resume_download", { taskId: task.id }),
                          )
                        }
                      >
                        RETRY
                      </button>
                      <button
                        type="button"
                        disabled={startingKeys.has(`dismiss:${task.id}`)}
                        className={`${styles.actionBtn} ${styles.actionMuted}`}
                        onClick={() =>
                          void run(`dismiss:${task.id}`, () =>
                            invoke("cancel_download", { taskId: task.id }),
                          )
                        }
                      >
                        DISMISS
                      </button>
                    </div>
                  </div>
                ))}
              </div>
            </section>
          )}

          {error && <div className={styles.errorBanner}>{error}</div>}
        </div>
      </div>
    </div>
  );
}
