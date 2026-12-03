//! DOWNLOADS -> SOFTWARE.
//!
//! The only place software arrives: app update, engine modes, Foundry. Transfers in flight are
//! listed underneath; models stay in the MODELS tab of the same page.

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

import TabPageHeader from "./TabPageHeader";
import styles from "./SoftwareDownloads.module.css";

import { useDownloadTasks } from "../hooks/useDownloadTasks";
import { useTauriListen } from "../hooks/useTauriListen";
import { buildEngineOverview, packDownloadAction } from "../lib/engineOverview";
import EngineVersionLabel from "./EngineVersionLabel";
import { DEFAULT_PROVIDER_ID } from "../lib/types";
import type { BinaryUpdateInfo, DownloadTask, ProviderConfig } from "../lib/types";
import type { ToolchainInstallInfo } from "./FoundryToolchainPanel";

interface AppUpdateInfo {
  available: boolean;
  version: string;
  currentVersion: string;
  releaseNotes: string | null;
}

const ACTIVE_STATUSES = ["queued", "downloading", "paused", "scanning"];

function formatSize(bytes: number): string {
  if (!bytes) return "";
  const mb = Math.round(bytes / (1024 * 1024));
  return mb >= 1024 ? `${(mb / 1024).toFixed(1)} GB` : `${mb} MB`;
}

function active(task: DownloadTask): boolean {
  return ACTIVE_STATUSES.includes(task.status);
}

/* Monochrome inline SVGs — inherit currentColor across all themes */
function IconRefresh() {
  return (
    <svg width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M13.5 8a5.5 5.5 0 1 1-1.4-3.7" />
      <path d="M13.5 2.5v2.8h-2.8" />
    </svg>
  );
}

function IconApp() {
  return (
    <svg width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <rect x="2.2" y="2.5" width="11.6" height="11" rx="1.8" />
      <path d="M2.2 6h11.6" />
      <path d="M5 4.25h.01M7.4 4.25h.01" />
    </svg>
  );
}

function IconEngine() {
  return (
    <svg width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <rect x="4" y="4" width="8" height="8" rx="1.2" />
      <path d="M6.5 1.8V4M9.5 1.8V4M6.5 12v2.2M9.5 12v2.2M1.8 6.5H4M1.8 9.5H4M12 6.5h2.2M12 9.5h2.2" />
    </svg>
  );
}

function IconFoundry() {
  return (
    <svg width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M10.4 2.6a3.2 3.2 0 0 0-3.9 4.2L2.4 10.9a1.4 1.4 0 0 0 2 2l4.1-4.1a3.2 3.2 0 0 0 4.2-3.9l-1.9 1.9-1.7-1.7 1.3-2.5z" />
    </svg>
  );
}

function IconDownload() {
  return (
    <svg width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M8 2.5v8M4.8 7.5 8 10.8l3.2-3.3M3 13.2h10" />
    </svg>
  );
}

export default function SoftwareDownloads() {
  const [appUpdate, setAppUpdate] = useState<AppUpdateInfo | null>(null);
  const [providers, setProviders] = useState<ProviderConfig[]>([]);
  const [updates, setUpdates] = useState<BinaryUpdateInfo[]>([]);
  const [toolchain, setToolchain] = useState<ToolchainInstallInfo | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const probedRef = useRef(false);
  const providerTasks = useDownloadTasks("provider");
  const toolchainTasks = useDownloadTasks("toolchain");
  const appTasks = useDownloadTasks("app");

  const refresh = useCallback(async (manual = false) => {
    if (manual) setRefreshing(true);
    try {
      const [app, provs, ups, tc] = await Promise.all([
        invoke<AppUpdateInfo>("check_app_update").catch(() => null as AppUpdateInfo | null),
        invoke<ProviderConfig[]>("list_providers").catch(() => [] as ProviderConfig[]),
        invoke<BinaryUpdateInfo[]>("check_binary_updates", {
          providerId: DEFAULT_PROVIDER_ID,
        }).catch(() => [] as BinaryUpdateInfo[]),
        invoke<ToolchainInstallInfo>("foundry_get_toolchain_install_info").catch(() => null as ToolchainInstallInfo | null),
      ]);
      // Identity probe once per mount so rows can show the build, not just "Installed".
      let next = provs;
      const needsProbe = provs.some((p) =>
        Object.values(p.buildInfoPerEnv ?? {}).some((b) =>
          /^(catalog|bundled|downloaded|foundry-artifact|disk-scanned)$/i.test(b.version?.trim() ?? ""),
        ),
      );
      if (needsProbe && !probedRef.current) {
        probedRef.current = true;
        next = await invoke<ProviderConfig[]>("refresh_build_info", {
          providerId: DEFAULT_PROVIDER_ID,
        }).catch(() => provs);
      }
      setAppUpdate(app);
      setProviders(next);
      setUpdates(ups);
      setToolchain(tc);
    } catch (e) {
      setError(typeof e === "string" ? e : "Could not read update state");
    } finally {
      if (manual) setRefreshing(false);
    }
  }, []);

  useTauriListen("binary-update:download-complete", () => {
    probedRef.current = false;
    void refresh();
  });

  useEffect(() => {
    void refresh();
    const timer = window.setInterval(() => {
      if (document.hidden) return;
      void refresh();
    }, 15000);
    return () => window.clearInterval(timer);
  }, [refresh]);

  const overview = useMemo(
    () => buildEngineOverview(providers, updates, toolchain),
    [providers, updates, toolchain],
  );

  const buildPack = toolchain?.packs.find((p) => p.kind === "build");
  const foundryReady = Boolean(
    toolchain &&
      toolchain.profiles_total > 0 &&
      toolchain.profiles_ready >= toolchain.profiles_total &&
      !toolchain.pack_outdated,
  );

  const inFlight = [...appTasks, ...providerTasks, ...toolchainTasks].filter(active);

  const engineUpdateCount = useMemo(() => {
    return (overview?.modes ?? []).filter((mode) => {
      const catalog = mode.sources.find((s) => s.id === "catalog");
      return mode.packAvailable && packDownloadAction(mode.packVersion, catalog?.version ?? null) === "update";
    }).length;
  }, [overview]);

  const run = useCallback(
    async (fn: () => Promise<unknown>) => {
      setError(null);
      try {
        await fn();
        await refresh();
      } catch (e) {
        setError(typeof e === "string" ? e : "Action failed");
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
              {appUpdate && (
                <span className={`${styles.summaryPill} ${appUpdate.available ? styles.summaryPillWarn : styles.summaryPillOk}`}>
                  APP {appUpdate.currentVersion}
                  {appUpdate.available ? ` → ${appUpdate.version}` : ""}
                </span>
              )}
              <span className={`${styles.summaryPill} ${engineUpdateCount > 0 ? styles.summaryPillWarn : styles.summaryPillOk}`}>
                {engineUpdateCount > 0
                  ? `${engineUpdateCount} ENGINE UPDATE${engineUpdateCount > 1 ? "S" : ""}`
                  : "ENGINES CURRENT"}
              </span>
              <span className={`${styles.summaryPill} ${foundryReady ? styles.summaryPillOk : ""}`}>
                FOUNDRY {foundryReady ? "READY" : "NOT INSTALLED"}
              </span>
              {inFlight.length > 0 && (
                <span className={`${styles.summaryPill} ${styles.summaryPillWarn}`}>
                  {inFlight.length} ACTIVE
                </span>
              )}
            </div>
          </div>

          <button
            type="button"
            onClick={() => void refresh(true)}
            disabled={refreshing}
            className={styles.refreshBtn}
            title="Check for application and engine pack updates"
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
              {appUpdate && (
                <span className={styles.sectionMeta}>v{appUpdate.currentVersion}</span>
              )}
            </div>
            <div className={styles.rowList}>
              <div className={`${styles.row} ${appUpdate?.available ? styles.rowUpdate : ""}`}>
                <div className={styles.rowMain}>
                  <div className={styles.rowTitleLine}>
                    <span className={styles.itemName}>Blackwell Ops</span>
                    {appUpdate && (
                      <span className={styles.versionChip}>{appUpdate.currentVersion}</span>
                    )}
                    <span
                      className={`${styles.statusBadge} ${
                        !appUpdate
                          ? styles.statusMuted
                          : appUpdate.available
                            ? styles.statusWarn
                            : styles.statusOk
                      }`}
                    >
                      {!appUpdate
                        ? "UNCHECKED"
                        : appUpdate.available
                          ? `v${appUpdate.version} AVAILABLE`
                          : "UP TO DATE"}
                    </span>
                  </div>
                  <div className={styles.subLine}>
                    {!appUpdate
                      ? "Could not check for updates"
                      : appUpdate.available
                        ? `Version ${appUpdate.version} is ready to install`
                        : "Running the latest release"}
                  </div>
                </div>
                {appUpdate?.available && (
                  <div className={styles.rowActions}>
                    <button
                      type="button"
                      className={`${styles.actionBtn} ${styles.actionWarn}`}
                      onClick={() => void run(() => invoke("install_app_update", { channel: "app_only" }))}
                    >
                      <IconDownload />
                      <span>UPDATE {appUpdate.version}</span>
                    </button>
                  </div>
                )}
              </div>
            </div>
          </section>

          {/* Engine */}
          <section className={`industrial-panel-face ${styles.section}`}>
            <div className={styles.sectionHead}>
              <span className={styles.sectionTitle}>
                <span className={styles.sectionIcon}><IconEngine /></span>
                Engine{overview?.label ? ` · ${overview.label}` : ""}
              </span>
              <span className={styles.sectionMeta}>
                {(overview?.modes ?? []).length} PROFILES
              </span>
            </div>
            <div className={styles.rowList}>
              {(overview?.modes ?? []).map((mode) => {
                const task = providerTasks.find(
                  (t) =>
                    t.hfAuthor === DEFAULT_PROVIDER_ID &&
                    (t.quantType === mode.id || t.quantType === `${DEFAULT_PROVIDER_ID}:${mode.id}`) &&
                    active(t),
                );
                const catalog = mode.sources.find((s) => s.id === "catalog");
                const action = packDownloadAction(mode.packVersion, catalog?.version ?? null);
                const isUpdate = mode.packAvailable && action === "update";
                const isCurrent = mode.packAvailable && action === "redownload";
                const sizeText = formatSize(mode.downloadSizeBytes);

                return (
                  <div
                    key={mode.id}
                    className={`${styles.row} ${isUpdate ? styles.rowUpdate : ""}`}
                  >
                    <div className={styles.rowMain}>
                      <div className={styles.rowTitleLine}>
                        <span className={styles.itemName}>{mode.label}</span>
                        <span className={styles.itemTagline}>{mode.tagline}</span>
                        {isUpdate ? (
                          <span className={`${styles.statusBadge} ${styles.statusWarn}`}>
                            UPDATE AVAILABLE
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
                    </div>

                    <div className={styles.rowActions}>
                      {task ? (
                        <span className={styles.taskStatus}>{task.status}</span>
                      ) : !mode.packAvailable ? (
                        <span className={styles.subLine}>Not published yet</span>
                      ) : (
                        <button
                          type="button"
                          className={`${styles.actionBtn} ${
                            isUpdate
                              ? styles.actionWarn
                              : action === "redownload"
                                ? styles.actionMuted
                                : styles.actionPrimary
                          }`}
                          onClick={() =>
                            void run(() =>
                              invoke("download_binary_update", {
                                providerId: DEFAULT_PROVIDER_ID,
                                profile: mode.id,
                                runtimeOnly: mode.runtimeMissing && !mode.engineMissing,
                              }),
                            )
                          }
                        >
                          <IconDownload />
                          <span>
                            {action === "update"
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

          {/* Foundry */}
          <section className={`industrial-panel-face ${styles.section}`}>
            <div className={styles.sectionHead}>
              <span className={styles.sectionTitle}>
                <span className={styles.sectionIcon}><IconFoundry /></span>
                Foundry
              </span>
              <span className={styles.sectionMeta}>
                {foundryReady ? "TOOLCHAIN READY" : "OPTIONAL"}
              </span>
            </div>
            <div className={styles.rowList}>
              <div className={styles.row}>
                <div className={styles.rowMain}>
                  <div className={styles.rowTitleLine}>
                    <span className={styles.itemName}>Build engines yourself</span>
                    <span
                      className={`${styles.statusBadge} ${
                        foundryReady ? styles.statusOk : styles.statusMuted
                      }`}
                    >
                      {foundryReady ? "INSTALLED" : "NOT INSTALLED"}
                    </span>
                  </div>
                  <div className={styles.subLine}>
                    {foundryReady
                      ? "Portable build toolchain installed and ready"
                      : `Portable compiler & CUDA build pack${buildPack?.size_bytes ? ` · ${formatSize(buildPack.size_bytes)}` : ""}`}
                  </div>
                </div>
                {!foundryReady && (
                  <div className={styles.rowActions}>
                    <button
                      type="button"
                      className={`${styles.actionBtn} ${styles.actionPrimary}`}
                      onClick={() => void run(() => invoke("start_toolchain_download", { pack: "build" }))}
                    >
                      <IconDownload />
                      <span>INSTALL</span>
                      {buildPack?.size_bytes ? (
                        <span className={styles.actionSize}>{formatSize(buildPack.size_bytes)}</span>
                      ) : null}
                    </button>
                  </div>
                )}
              </div>
            </div>
          </section>

          {/* In progress transfers */}
          {inFlight.length > 0 && (
            <section className={`industrial-panel-face ${styles.section}`}>
              <div className={styles.sectionHead}>
                <span className={styles.sectionTitle}>
                  <span className={styles.sectionIcon}><IconDownload /></span>
                  In progress
                </span>
                <span className={styles.sectionMeta}>{inFlight.length} ACTIVE</span>
              </div>
              <div className={styles.rowList}>
                {inFlight.map((task) => {
                  const pct =
                    task.totalBytes > 0
                      ? Math.min(100, Math.round((task.downloadedBytes / task.totalBytes) * 100))
                      : null;
                  return (
                    <div key={task.id} className={styles.row}>
                      <div className={styles.rowMain}>
                        <div className={styles.rowTitleLine}>
                          <span className={styles.itemName}>{task.fileName || task.id}</span>
                          <span className={styles.taskStatus}>
                            {task.status}
                            {pct !== null ? ` · ${pct}%` : ""}
                          </span>
                        </div>
                        {pct !== null && (
                          <div className={styles.progressTrack}>
                            <div className={styles.progressFill} style={{ width: `${pct}%` }} />
                          </div>
                        )}
                      </div>
                      <div className={styles.rowActions}>
                        <button
                          type="button"
                          className={`${styles.actionBtn} ${styles.actionMuted}`}
                          onClick={() => void run(() => invoke("cancel_download", { taskId: task.id }))}
                        >
                          CANCEL
                        </button>
                      </div>
                    </div>
                  );
                })}
              </div>
            </section>
          )}

          {error && <div className={styles.errorBanner}>{error}</div>}
        </div>
      </div>
    </div>
  );
}
