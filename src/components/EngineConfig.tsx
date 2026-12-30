//! CONFIG -> ENGINE.
//!
//! Runtime selection and local source switching (`bundled` / `downloaded` / `foundry`).
//! Software installs, updates, and CUDA/Foundry SDK downloads live exclusively in
//! `DOWNLOADS -> SOFTWARE`; cards here link straight there when an install or update is pending.

import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

import { useFoundryActions } from "../hooks/useFoundry";
import { useSoftwareUpdates } from "../context/SoftwareUpdatesContext";
import { modeSourceLabel } from "../lib/engineOverview";
import { dispatchNavigateConfig } from "../lib/events";
import type { Env } from "../lib/foundry_constants";
import EngineVersionLabel from "./EngineVersionLabel";
import { DEFAULT_PROVIDER_ID } from "../lib/types";
import ConfigTabShell, { configShellStyles } from "./ConfigTabShell";
import { IconChevronDown, IconDownload, IconEngine, IconFoundry, IconRefresh } from "./UiIcons";
import styles from "./EngineConfig.module.css";

export default function EngineConfig() {
  const {
    overview,
    toolchain,
    refreshing,
    error: contextError,
    enginesError,
    refresh,
  } = useSoftwareUpdates();

  const [actionError, setActionError] = useState<string | null>(null);
  const [manage, setManage] = useState<string | null>(null);
  const { openFoundryBuild } = useFoundryActions();

  useEffect(() => {
    void refresh({ force: false });
  }, [refresh]);

  const modes = overview?.modes ?? [];
  const error = actionError ?? contextError ?? enginesError;

  const setSource = useCallback(
    async (profile: string, source: "bundled" | "catalog" | "foundry") => {
      setActionError(null);
      try {
        await invoke("set_profile_binary_source", {
          providerId: DEFAULT_PROVIDER_ID,
          profile,
          source,
        });
        await refresh({ force: false });
      } catch (e) {
        setActionError(typeof e === "string" ? e : "Could not switch the source");
      }
    },
    [refresh],
  );

  const openSoftwareUpdates = useCallback(() => {
    dispatchNavigateConfig({ downloadsView: "software" });
  }, []);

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
        <>
          <button
            type="button"
            onClick={openSoftwareUpdates}
            className={configShellStyles.btn}
            title="Install or update engines, CUDA runtimes, and Foundry SDK in DOWNLOADS → SOFTWARE"
          >
            <IconDownload />
            <span>SOFTWARE UPDATES →</span>
          </button>
          <button
            type="button"
            onClick={() => void refresh({ force: true, manual: true })}
            disabled={refreshing}
            className={configShellStyles.btn}
            title="Re-scan installed engine binaries and check for updates"
          >
            <IconRefresh />
            <span>{refreshing ? "CHECKING" : "REFRESH"}</span>
          </button>
        </>
      }
      banner={
        error ? <div className={`${configShellStyles.banner} ${configShellStyles.bannerError}`}>{error}</div> : null
      }
    >
      {/* Engine mode cards */}
      <div className={`${styles.modeGrid} ${modes.length >= 3 ? styles.modeGridThree : ""}`}>
        {modes.map((mode) => {
          const manageOpen = manage === mode.id;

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
                        <EngineVersionLabel version={mode.version} badgeSize="tiny" />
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
                  {mode.state === "driver" ? (
                    <span className={styles.blurb}>
                      Update your NVIDIA driver to use this mode.
                    </span>
                  ) : mode.state === "install" && !isExp ? (
                    <button
                      type="button"
                      className={`${styles.actionBtn} ${styles.actionPrimary}`}
                      onClick={openSoftwareUpdates}
                      title="Open DOWNLOADS → SOFTWARE to install this engine or CUDA runtime"
                    >
                      <IconDownload />
                      <span>
                        {mode.engineMissing ? "INSTALL IN SOFTWARE →" : "INSTALL RUNTIME →"}
                      </span>
                    </button>
                  ) : mode.updateAvailable ? (
                    <button
                      type="button"
                      className={`${styles.actionBtn} ${styles.actionWarn}`}
                      onClick={openSoftwareUpdates}
                      title="Open DOWNLOADS → SOFTWARE to download this engine update"
                    >
                      <IconDownload />
                      <span>UPDATE IN SOFTWARE →</span>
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
                                <EngineVersionLabel version={source.version} badgeSize="micro" />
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
    </ConfigTabShell>
  );
}
