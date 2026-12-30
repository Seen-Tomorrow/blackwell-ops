import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { DownloadTask } from "@/lib/types";
import { useDownloadTasks } from "@/hooks/useDownloadTasks";
import { useSoftwareUpdates } from "@/context/SoftwareUpdatesContext";
import { dispatchNavigateConfig } from "@/lib/events";
import { ReleaseNotesBody } from "@/lib/releaseNotes";
import styles from "./AppUpdateMenu.module.css";

const ACTIVE_STATUSES = ["queued", "downloading", "paused", "scanning"];

function formatSize(bytes: number): string {
  const mb = bytes / (1024 * 1024);
  if (mb >= 1024) return `${(mb / 1024).toFixed(1)} GB`;
  if (mb >= 1) return `${Math.round(mb)} MB`;
  return `${Math.round(bytes / 1024)} KB`;
}

function isActiveTask(task: DownloadTask): boolean {
  return ACTIVE_STATUSES.includes(task.status);
}

/** Header triage popover: shows App + Engine update status and links to DOWNLOADS → SOFTWARE. */
export default function AppUpdateMenu() {
  const [open, setOpen] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const rootRef = useRef<HTMLDivElement>(null);

  const {
    offerings,
    hasAppUpdate,
    pendingEngineUpdates,
    hasAnyUpdate,
    error: contextError,
    refreshOfferings,
  } = useSoftwareUpdates();
  const displayError = error ?? contextError;

  const appDownloads = useDownloadTasks("app");
  const providerDownloads = useDownloadTasks("provider");
  const toolchainDownloads = useDownloadTasks("toolchain");
  const activeAppTask = appDownloads.find(isActiveTask);
  const anyActiveTask =
    Boolean(activeAppTask) ||
    providerDownloads.some(isActiveTask) ||
    toolchainDownloads.some(isActiveTask);

  const appOffering = offerings?.appOnly;
  const highlight = hasAnyUpdate || anyActiveTask;

  const handleInstall = useCallback(async () => {
    setError(null);
    try {
      await invoke("install_app_update");
      setOpen(false);
    } catch (err) {
      const msg = typeof err === "string" ? err : "Update failed";
      setError(msg);
      console.error("App update install failed:", err);
    }
  }, []);

  useEffect(() => {
    if (!open) return;
    const onDoc = (e: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    document.addEventListener("mousedown", onDoc);
    return () => document.removeEventListener("mousedown", onDoc);
  }, [open]);

  return (
    <div ref={rootRef} className={styles.root}>
      <button
        type="button"
        onClick={() => {
          const next = !open;
          setOpen(next);
          if (next) void refreshOfferings(true);
        }}
        className={`app-header-update-btn app-chrome-control-btn ${styles.trigger} ${
          highlight ? styles.triggerActive : styles.triggerIdle
        }`}
        title={
          anyActiveTask
            ? "Software update in progress — open DOWNLOADS → SOFTWARE for details"
            : highlight
              ? "Updates available — click for summary or open DOWNLOADS → SOFTWARE"
              : "Software updates (App, Engines, CUDA Runtimes)"
        }
      >
        {anyActiveTask ? "UPDATING…" : "UPDATE"}
        {highlight && <span className={styles.dot} aria-hidden />}
      </button>

      {open && (
        <div className={styles.popover}>
          <div className={styles.head}>
            <div className={styles.title}>
              {hasAnyUpdate ? "Updates available" : "Software updates"}
            </div>
            <p className={styles.sub}>
              {offerings
                ? `Running v${offerings.currentVersion}${
                    !offerings.enginesAvailable ? " · no engines on disk" : ""
                  }`
                : "Checking release channels…"}
            </p>
          </div>

          {appOffering && (appOffering.available || appOffering.version) ? (
            <div
              className={`${styles.offer} ${
                appOffering.available ? styles.offerAvailable : styles.offerIdle
              }`}
            >
              <div className={styles.offerRow}>
                <div className={styles.offerInfo}>
                  <span className={styles.offerTitle}>
                    {appOffering.label}
                  </span>
                  <p className={styles.sub}>
                    {appOffering.summary}
                  </p>
                </div>
                {appOffering.available && (
                  <span className={styles.offerVersion}>
                    v{appOffering.version}
                    {appOffering.sizeBytes > 0 ? ` · ${formatSize(appOffering.sizeBytes)}` : ""}
                  </span>
                )}
              </div>

              {hasAppUpdate ? (
                <button
                  type="button"
                  disabled={Boolean(activeAppTask)}
                  onClick={() => void handleInstall()}
                  className={`value-chip-active ${styles.installBtn}`}
                >
                  {activeAppTask ? "Downloading App update…" : `Download v${appOffering.version}`}
                </button>
              ) : (
                <p className={styles.upToDate}>
                  App is up to date (v{appOffering.version})
                </p>
              )}

              {appOffering.releaseNotes && (
                <details open={hasAppUpdate}>
                  <summary className={styles.notesSummary}>
                    What's new{appOffering.version ? ` in v${appOffering.version}` : ""}
                  </summary>
                  <div className={`${styles.notesBody} eink-scrollbar`}>
                    <ReleaseNotesBody text={appOffering.releaseNotes} />
                  </div>
                </details>
              )}
            </div>
          ) : (
            <p className={`${styles.sub} ${styles.emptySub}`}>
              No release data yet. Try again when online.
            </p>
          )}

          {pendingEngineUpdates.length > 0 && (
            <div className={styles.engineBox}>
              <div className={styles.engineTitle}>
                Engine updates available
              </div>
              <p className={styles.sub}>
                {pendingEngineUpdates
                  .map((m) => `${m.label}${m.packVersion ? ` (${m.packVersion})` : ""}`)
                  .join(" · ")}
              </p>
            </div>
          )}

          <button
            type="button"
            onClick={() => {
              setOpen(false);
              dispatchNavigateConfig({ downloadsView: "software" });
            }}
            className={styles.catalogLink}
            title="DOWNLOADS → SOFTWARE — app updates, engine packs, CUDA runtimes & Foundry SDK"
          >
            Open Software Updates →
          </button>

          {displayError && <p className={styles.errorText}>{displayError}</p>}
        </div>
      )}
    </div>
  );
}
