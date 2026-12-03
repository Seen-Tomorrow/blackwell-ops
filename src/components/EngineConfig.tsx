//! CONFIG -> ENGINE.
//!
//! One engine, two modes. Everything a user needs to know about "which engine am I running,
//! and how do I get the other one" is here; runtime packs, sources and build tools are
//! implementation detail behind "Manage" and the Foundry card.

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

import { useDownloadTasks } from "../hooks/useDownloadTasks";
import { useFoundry } from "../hooks/useFoundry";
import { useTauriListen } from "../hooks/useTauriListen";
import { buildEngineOverview, modeSourceLabel } from "../lib/engineOverview";
import EngineVersionLabel from "./EngineVersionLabel";
import { DEFAULT_PROVIDER_ID } from "../lib/types";
import type { BinaryUpdateInfo, DownloadTask, ProviderConfig } from "../lib/types";
import type { ToolchainInstallInfo } from "./FoundryToolchainPanel";
import styles from "./EngineConfig.module.css";

interface EngineConfigProps {
  providers?: ProviderConfig[];
  onProvidersChange?: (providers: ProviderConfig[]) => void;
}

const ACTIVE_STATUSES = ["queued", "downloading", "paused", "scanning"];

function formatSize(bytes: number): string {
  if (!bytes) return "";
  const mb = Math.round(bytes / (1024 * 1024));
  return mb >= 1024 ? `${(mb / 1024).toFixed(1)} GB` : `${mb} MB`;
}

function taskForProfile(
  tasks: DownloadTask[],
  providerId: string,
  profile: string,
): DownloadTask | undefined {
  return tasks.find(
    (t) =>
      t.hfAuthor === providerId &&
      (t.quantType === profile || t.quantType === `${providerId}:${profile}`) &&
      ACTIVE_STATUSES.includes(t.status),
  );
}

/* Monochrome inline SVGs — same set as SoftwareDownloads.tsx, inherit currentColor */
function IconRefresh() {
  return (
    <svg width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M13.5 8a5.5 5.5 0 1 1-1.4-3.7" />
      <path d="M13.5 2.5v2.8h-2.8" />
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

function IconChevron() {
  return (
    <svg width="10" height="10" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M4 6l4 4 4-4" />
    </svg>
  );
}

export default function EngineConfig({ providers: external, onProvidersChange }: EngineConfigProps) {
  const [providers, setProviders] = useState<ProviderConfig[]>(external ?? []);
  const [updates, setUpdates] = useState<BinaryUpdateInfo[]>([]);
  const [toolchain, setToolchain] = useState<ToolchainInstallInfo | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [manage, setManage] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const { openFoundryBuild } = useFoundry();
  const providerTasks = useDownloadTasks("provider");
  const toolchainTasks = useDownloadTasks("toolchain");
  const probedRef = useRef(false);

  const refresh = useCallback(async (manual = false) => {
    if (manual) setRefreshing(true);
    try {
      const [provs, ups, tc] = await Promise.all([
        invoke<ProviderConfig[]>("list_providers").catch(() => [] as ProviderConfig[]),
        invoke<BinaryUpdateInfo[]>("check_binary_updates", {
          providerId: DEFAULT_PROVIDER_ID,
        }).catch(() => [] as BinaryUpdateInfo[]),
        invoke<ToolchainInstallInfo>("foundry_get_toolchain_install_info").catch(() => null as ToolchainInstallInfo | null),
      ]);
      let next = provs;
      // Inventory scans label unknown binaries "catalog"/"bundled"; probe once so the page
      // shows the real engine identity instead of a source name.
      const needsProbe = provs.some((p) =>
        Object.values(p.buildInfoPerEnv ?? {}).some((b) =>
          /^(catalog|bundled|downloaded|foundry-artifact|disk-scanned)$/i.test(b.version?.trim() ?? ""),
        ),
      );
      if (needsProbe && !probedRef.current) {
        // One probe per mount: an unresolvable binary must not be respawned every poll.
        probedRef.current = true;
        next = await invoke<ProviderConfig[]>("refresh_build_info", {
          providerId: DEFAULT_PROVIDER_ID,
        }).catch(() => provs);
      }
      if (next.length > 0) {
        setProviders(next);
        onProvidersChange?.(next);
      }
      setUpdates(ups);
      setToolchain(tc);
    } catch (e) {
      setError(typeof e === "string" ? e : "Could not read the engine state");
    } finally {
      if (manual) setRefreshing(false);
    }
  }, [onProvidersChange]);

  useEffect(() => {
    if (external && external.length > 0) setProviders(external);
  }, [external]);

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
  const modes = overview?.modes ?? [];

  const installMode = useCallback(
    async (profile: string, runtimeOnly = false) => {
      setError(null);
      try {
        await invoke("download_binary_update", {
          providerId: DEFAULT_PROVIDER_ID,
          profile,
          runtimeOnly,
        });
        // New files may scan as placeholders; allow one fresh probe.
        probedRef.current = false;
        await refresh();
      } catch (e) {
        setError(typeof e === "string" ? e : "Install failed");
      }
    },
    [refresh],
  );

  const setSource = useCallback(
    async (profile: string, source: "bundled" | "catalog" | "foundry") => {
      setError(null);
      try {
        await invoke("set_profile_binary_source", {
          providerId: DEFAULT_PROVIDER_ID,
          profile,
          source,
        });
        probedRef.current = false;
        await refresh();
      } catch (e) {
        setError(typeof e === "string" ? e : "Could not switch the source");
      }
    },
    [refresh],
  );

  const buildPack = toolchain?.packs.find((p) => p.kind === "build");
  const foundryTask = toolchainTasks.find(
    (t) => t.quantType === "build" || t.quantType === "toolchain:build",
  );
  const foundryBusy = Boolean(foundryTask && ACTIVE_STATUSES.includes(foundryTask.status));
  const foundryReady = Boolean(
    toolchain &&
      toolchain.profiles_total > 0 &&
      toolchain.profiles_ready >= toolchain.profiles_total &&
      !toolchain.pack_outdated,
  );

  const installFoundry = useCallback(async () => {
    setError(null);
    try {
      await invoke("start_toolchain_download", { pack: "build" });
      await refresh();
    } catch (e) {
      setError(typeof e === "string" ? e : "Foundry install failed");
    }
  }, [refresh]);

  return (
    <div className="h-full flex flex-col overflow-hidden" data-config-page>
      <div className={styles.pageBody}>
        {/* Top status strip — matches DOWNLOADS / SOFTWARE & MODELS */}
        <div className={`${styles.topStrip} industrial-panel-face`}>
          <div className={styles.summaryRow}>
            <span className={styles.summaryLabel}>ENGINE</span>
            <div className={styles.summaryPills}>
              <span className={styles.summaryPill}>
                {(overview?.label ?? "GGML Master").toUpperCase()}
              </span>
              {modes.map((mode) => (
                <span
                  key={mode.id}
                  className={`${styles.summaryPill} ${
                    mode.updateAvailable
                      ? styles.summaryPillWarn
                      : mode.state === "ready"
                        ? styles.summaryPillOk
                        : ""
                  }`}
                >
                  {mode.label}{" "}
                  {mode.updateAvailable
                    ? "UPDATE"
                    : mode.state === "ready"
                      ? "READY"
                      : mode.state === "driver"
                        ? "DRIVER OLD"
                        : "MISSING"}
                </span>
              ))}
              <span className={`${styles.summaryPill} ${foundryReady ? styles.summaryPillOk : ""}`}>
                FOUNDRY {foundryReady ? "READY" : "NOT INSTALLED"}
              </span>
            </div>
          </div>

          <button
            type="button"
            onClick={() => void refresh(true)}
            disabled={refreshing}
            className={styles.refreshBtn}
            title="Check for engine updates and refresh installed builds"
          >
            <IconRefresh />
            <span>{refreshing ? "CHECKING" : "CHECK UPDATES"}</span>
          </button>
        </div>

        <div className={`${styles.scrollArea} eink-scrollbar`}>
          {/* Two-mode engine cards */}
          <div className={styles.modeGrid}>
            {modes.map((mode) => {
              const task = taskForProfile(providerTasks, DEFAULT_PROVIDER_ID, mode.id);
              const manageOpen = manage === mode.id;
              const sizeText = formatSize(mode.sizeBytes);

              const badgeClass =
                mode.state === "driver"
                  ? styles.statusDanger
                  : mode.updateAvailable
                    ? styles.statusWarn
                    : mode.state === "ready"
                      ? styles.statusOk
                      : styles.statusMuted;

              const badgeLabel =
                mode.state === "driver"
                  ? "DRIVER TOO OLD"
                  : mode.updateAvailable
                    ? "UPDATE AVAILABLE"
                    : mode.state === "ready"
                      ? "READY"
                      : "NOT INSTALLED";

              return (
                <article key={mode.id} className={`industrial-panel-face ${styles.section}`}>
                  <header className={styles.sectionHead}>
                    <span className={styles.sectionTitle}>
                      <span className={styles.sectionIcon}><IconEngine /></span>
                      <span className={styles.sectionTitleStrong}>{mode.label}</span>
                      <span className={styles.sectionTagline}>{mode.tagline}</span>
                    </span>
                    <span className={`${styles.statusBadge} ${badgeClass}`}>
                      {badgeLabel}
                    </span>
                  </header>

                  <div className={styles.cardBody}>
                    <p className={styles.blurb}>{mode.blurb}</p>

                    <div className={styles.compatRow}>
                      <span className={`${styles.compatChip} ${styles.compatChipAccent}`}>
                        CUDA {mode.cuda || "—"}
                      </span>
                      {mode.driverFloor && (
                        <span className={styles.compatChip}>
                          driver {mode.driverFloor}+
                        </span>
                      )}
                      {mode.driverMajor && (
                        <span className={styles.compatChip}>
                          installed {mode.driverMajor}
                        </span>
                      )}
                    </div>

                    <div
                      className={`${styles.activeBox} ${
                        !mode.installed
                          ? styles.activeBoxEmpty
                          : mode.updateAvailable
                            ? styles.activeBoxWarn
                            : ""
                      }`}
                    >
                      <div className={styles.activeHead}>
                        <span className={styles.activeKicker}>ACTIVE ENGINE</span>
                        <span className={styles.activeSource}>
                          {mode.installed ? modeSourceLabel(mode.source) : "NOT INSTALLED"}
                        </span>
                      </div>
                      {mode.installed ? (
                        <>
                          <div className={styles.activeVersion}>
                            <EngineVersionLabel version={mode.version} />
                          </div>
                          <div className={styles.activeMeta}>
                            {mode.sourceBuildDate
                              ? `Built ${mode.sourceBuildDate}`
                              : "Build date unknown"}
                          </div>
                        </>
                      ) : (
                        <div className={styles.activeMeta}>
                          No engine installed for this mode.
                        </div>
                      )}
                    </div>

                    <div className={styles.actionBar}>
                      {task ? (
                        <>
                          <span className={styles.taskStatus}>{task.status}</span>
                          <button
                            type="button"
                            className={`${styles.actionBtn} ${styles.actionMuted}`}
                            onClick={() => void invoke("cancel_download", { taskId: task.id })}
                          >
                            CANCEL
                          </button>
                        </>
                      ) : mode.state === "driver" ? (
                        <span className={styles.blurb}>
                          Update your NVIDIA driver to use this mode.
                        </span>
                      ) : mode.state === "install" ? (
                        mode.engineMissing && !mode.packAvailable ? (
                          <span className={styles.blurb}>
                            Engine build not published yet
                          </span>
                        ) : (
                          <button
                            type="button"
                            className={`${styles.actionBtn} ${styles.actionPrimary}`}
                            onClick={() =>
                              void installMode(mode.id, mode.runtimeMissing && !mode.engineMissing)
                            }
                          >
                            <IconDownload />
                            <span>{mode.engineMissing ? "INSTALL" : "INSTALL RUNTIME"}</span>
                            {sizeText && <span className={styles.actionSize}>{sizeText}</span>}
                          </button>
                        )
                      ) : mode.updateAvailable ? (
                        <button
                          type="button"
                          className={`${styles.actionBtn} ${styles.actionWarn}`}
                          onClick={() => void installMode(mode.id)}
                        >
                          <IconDownload />
                          <span>UPDATE</span>
                          {sizeText && <span className={styles.actionSize}>{sizeText}</span>}
                        </button>
                      ) : null}

                      <button
                        type="button"
                        className={`${styles.actionBtn} ${styles.actionMuted}`}
                        title="Build this mode from source with Foundry"
                        onClick={() => openFoundryBuild(DEFAULT_PROVIDER_ID, mode.id as "edge" | "stable")}
                      >
                        <IconFoundry />
                        <span>BUILD IN FOUNDRY</span>
                      </button>

                      <button
                        type="button"
                        className={`${styles.actionBtn} ${styles.actionMuted} ${styles.actionPushRight}`}
                        onClick={() => setManage(manageOpen ? null : mode.id)}
                        aria-expanded={manageOpen}
                      >
                        <span>{manageOpen ? "HIDE SOURCES" : "SOURCES"}</span>
                        <span className={`${styles.chevron} ${manageOpen ? styles.chevronOpen : ""}`}>
                          <IconChevron />
                        </span>
                      </button>
                    </div>

                    {manageOpen && (
                      <div className={styles.sourcesDrawer}>
                        <div className={styles.sourcesList}>
                          {mode.sources.map((source) => (
                            <div
                              key={source.id}
                              className={`${styles.sourceRow} ${source.active ? styles.sourceRowActive : ""}`}
                            >
                              <div className={styles.sourceMain}>
                                <div className={styles.sourceTitleLine}>
                                  <span className={styles.sourceName}>{source.label}</span>
                                  {source.newest && !source.active && (
                                    <span className={`${styles.statusBadge} ${styles.statusOk}`}>
                                      NEWEST
                                    </span>
                                  )}
                                </div>
                                <div className={styles.sourceIdentity}>
                                  {source.available ? (
                                    <EngineVersionLabel version={source.version} />
                                  ) : (
                                    <span>Not present on disk</span>
                                  )}
                                </div>
                                <div className={styles.sourceMeta}>
                                  Built {source.buildDate ?? "—"}
                                </div>
                              </div>
                              {source.active ? (
                                <span className={`${styles.statusBadge} ${styles.statusOk}`}>
                                  IN USE
                                </span>
                              ) : (
                                <button
                                  type="button"
                                  disabled={!source.available}
                                  className={`${styles.actionBtn} ${styles.actionMuted}`}
                                  onClick={() => void setSource(mode.id, source.id)}
                                >
                                  USE
                                </button>
                              )}
                            </div>
                          ))}
                        </div>
                        <p className={styles.sourcesHint}>
                          Select which installed build source launches for {mode.label}.
                        </p>
                      </div>
                    )}
                  </div>
                </article>
              );
            })}
          </div>

          {/* Foundry pack — matches SoftwareDownloads Foundry section */}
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
            <div className={styles.foundryRow}>
              <div className={styles.foundryMain}>
                <div className={styles.foundryTitleLine}>
                  <span className={styles.foundryName}>Build engines yourself</span>
                  <span
                    className={`${styles.statusBadge} ${
                      foundryBusy
                        ? styles.statusWarn
                        : foundryReady
                          ? styles.statusOk
                          : styles.statusMuted
                    }`}
                  >
                    {foundryBusy
                      ? foundryTask?.status ?? "INSTALLING"
                      : foundryReady
                        ? "INSTALLED"
                        : "NOT INSTALLED"}
                  </span>
                </div>
                <p className={styles.blurb}>
                  {foundryReady
                    ? "Portable compiler and CUDA toolchain installed — compile latest llama.cpp builds directly in Foundry."
                    : `You only need this if you compile engines from source${buildPack?.size_bytes ? ` · ${formatSize(buildPack.size_bytes)}` : ""}.`}
                </p>
              </div>

              <div>
                {foundryBusy ? (
                  foundryTask && (
                    <button
                      type="button"
                      className={`${styles.actionBtn} ${styles.actionMuted}`}
                      onClick={() => void invoke("cancel_download", { taskId: foundryTask.id })}
                    >
                      CANCEL
                    </button>
                  )
                ) : foundryReady ? null : (
                  <button
                    type="button"
                    className={`${styles.actionBtn} ${styles.actionPrimary}`}
                    onClick={() => void installFoundry()}
                    disabled={!buildPack}
                  >
                    <IconDownload />
                    <span>INSTALL</span>
                    {buildPack?.size_bytes ? (
                      <span className={styles.actionSize}>{formatSize(buildPack.size_bytes)}</span>
                    ) : null}
                  </button>
                )}
              </div>
            </div>
          </section>

          {error && <div className={styles.errorBanner}>{error}</div>}
        </div>
      </div>
    </div>
  );
}
