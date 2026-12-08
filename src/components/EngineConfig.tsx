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
import type { Env } from "../lib/foundry_constants";
import EngineVersionLabel from "./EngineVersionLabel";
import { DEFAULT_PROVIDER_ID } from "../lib/types";
import type { BinaryUpdateInfo, DownloadTask, ProviderConfig } from "../lib/types";
import type { ToolchainInstallInfo } from "./SdkComponentsPanel";
import SdkComponentsPanel from "./SdkComponentsPanel";
import ConfigTabShell, { configShellStyles } from "./ConfigTabShell";
import { IconChevronDown, IconDownload, IconEngine, IconFoundry, IconRefresh } from "./UiIcons";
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

export default function EngineConfig({ providers: external, onProvidersChange }: EngineConfigProps) {
  const [providers, setProviders] = useState<ProviderConfig[]>(external ?? []);
  const [updates, setUpdates] = useState<BinaryUpdateInfo[]>([]);
  const [toolchain, setToolchain] = useState<ToolchainInstallInfo | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [startingModes, setStartingModes] = useState<Set<string>>(() => new Set());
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
      setStartingModes((prev) => {
        const next = new Set(prev);
        next.add(profile);
        return next;
      });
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
      } finally {
        setStartingModes((prev) => {
          const next = new Set(prev);
          next.delete(profile);
          return next;
        });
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

  const foundryReady = Boolean(
    toolchain &&
      toolchain.profiles_ready > 0 &&
      !toolchain.pack_outdated,
  );

  return (
    <ConfigTabShell
      kicker="ENGINE"
      left={
        <div className={configShellStyles.pills}>
          <span className={configShellStyles.pill}>
            {(overview?.label ?? "GGML Master").toUpperCase()}
          </span>
          {modes.map((mode) => (
            <span
              key={mode.id}
              className={`${configShellStyles.pill} ${
                mode.updateAvailable
                  ? configShellStyles.pillWarn
                  : mode.state === "ready"
                    ? configShellStyles.pillOk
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
          <span className={`${configShellStyles.pill} ${foundryReady ? configShellStyles.pillOk : ""}`}>
            FOUNDRY {foundryReady ? "READY" : "NOT INSTALLED"}
          </span>
        </div>
      }
      actions={
        <button
          type="button"
          onClick={() => void refresh(true)}
          disabled={refreshing}
          className={configShellStyles.btn}
          title="Check for engine updates and refresh installed builds"
        >
          <IconRefresh />
          <span>{refreshing ? "CHECKING" : "CHECK UPDATES"}</span>
        </button>
      }
      banner={
        error ? <div className={`${configShellStyles.banner} ${configShellStyles.bannerError}`}>{error}</div> : null
      }
    >
      {/* Engine mode cards */}
      <div className={`${styles.modeGrid} ${modes.length >= 3 ? styles.modeGridThree : ""}`}>
            {modes.map((mode) => {
              const providerTask = taskForProfile(providerTasks, DEFAULT_PROVIDER_ID, mode.id);
              const runtimeTask = mode.runtimeMissing
                ? toolchainTasks.find(
                    (t) =>
                      ACTIVE_STATUSES.includes(t.status) &&
                      (t.quantType === `runtime-${mode.cuda}` ||
                        t.quantType === `build-${mode.id}` ||
                        (mode.id === "edge" && t.quantType === "build")),
                  )
                : undefined;
              const task = providerTask ?? runtimeTask;
              const modeStarting = startingModes.has(mode.id);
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

              const isExp = mode.id === "exp";
              return (
                <article
                  key={mode.id}
                  className={`industrial-panel-face ${styles.section} ${isExp ? styles.sectionExp : ""}`}
                >
                  <header className={`${styles.sectionHead} ${isExp ? styles.sectionHeadExp : ""}`}>
                    <span className={styles.sectionTitle}>
                      <span className={`${styles.sectionIcon} ${isExp ? styles.sectionIconExp : ""}`}>
                        <IconEngine />
                      </span>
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
                      <span
                        className={`${styles.compatChip} ${
                          isExp ? styles.compatChipWarn : styles.compatChipAccent
                        }`}
                      >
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
                            disabled={modeStarting}
                            className={`${styles.actionBtn} ${styles.actionPrimary}`}
                            onClick={() =>
                              void installMode(mode.id, mode.runtimeMissing && !mode.engineMissing)
                            }
                          >
                            <IconDownload />
                            <span>
                              {modeStarting
                                ? "STARTING…"
                                : mode.engineMissing
                                  ? "INSTALL"
                                  : "INSTALL RUNTIME"}
                            </span>
                            {!modeStarting && sizeText && (
                              <span className={styles.actionSize}>{sizeText}</span>
                            )}
                          </button>
                        )
                      ) : mode.updateAvailable ? (
                        <button
                          type="button"
                          disabled={modeStarting}
                          className={`${styles.actionBtn} ${styles.actionWarn}`}
                          onClick={() => void installMode(mode.id)}
                        >
                          <IconDownload />
                          <span>{modeStarting ? "STARTING…" : "UPDATE"}</span>
                          {!modeStarting && sizeText && (
                            <span className={styles.actionSize}>{sizeText}</span>
                          )}
                        </button>
                      ) : null}

                      <button
                        type="button"
                        className={`${styles.actionBtn} ${styles.actionMuted}`}
                        title="Build this mode from source with Foundry"
                        onClick={() => openFoundryBuild(DEFAULT_PROVIDER_ID, mode.id as Env)}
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
                          <IconChevronDown />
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

          {/* Unified CUDA Runtimes + Foundry Build Tools (last) */}
          <SdkComponentsPanel toolchain={toolchain} onRefresh={() => void refresh()} />
    </ConfigTabShell>
  );
}
