import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { DownloadTask } from "@/lib/types";
import { useDownloadTasks } from "@/hooks/useDownloadTasks";
import { useSoftwareUpdates } from "@/context/SoftwareUpdatesContext";
import { BINARY_UPDATES_ENABLED } from "@/lib/foundry_constants";
import { dispatchNavigateConfig } from "@/lib/events";
import { ReleaseNotesBody } from "@/lib/releaseNotes";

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
    refreshOfferings,
  } = useSoftwareUpdates();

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
      await invoke("install_app_update", { channel: "app_only" });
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

  if (!BINARY_UPDATES_ENABLED) {
    return null;
  }

  return (
    <div ref={rootRef} className="relative flex-shrink-0">
      <button
        type="button"
        onClick={() => {
          const next = !open;
          setOpen(next);
          if (next) void refreshOfferings(false);
        }}
        className={`app-header-update-btn app-chrome-control-btn px-1.5 type-tiny font-mono tracking-wider uppercase transition-colors leading-none relative ${
          highlight ? "upd-menu-btn--active" : "upd-menu-btn--idle"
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
        {highlight && (
          <span
            className="absolute -top-0.5 -right-0.5 w-1.5 h-1.5 rounded-full upd-menu-dot animate-pulse"
            aria-hidden
          />
        )}
      </button>

      {open && (
        <div className="app-update-menu-popover absolute top-full right-0 mt-1.5 w-[340px] z-[9999] rounded-sm border upd-bord--warn30 shadow-2xl p-3 space-y-3">
          <div className="space-y-0.5">
            <div className="type-body font-mono upd-popover-title tracking-wider uppercase">
              {hasAnyUpdate ? "Updates available" : "Software updates"}
            </div>
            <p className="type-label font-mono upd-popover-sub leading-relaxed">
              {offerings
                ? `Running v${offerings.currentVersion}${
                    !offerings.enginesAvailable ? " · no engines on disk" : ""
                  }`
                : "Checking release channels…"}
            </p>
          </div>

          {appOffering && (appOffering.available || appOffering.version) ? (
            <div
              className={`rounded-sm border p-2.5 space-y-2 ${
                appOffering.available ? "upd-offer--available" : "upd-offer--idle"
              }`}
            >
              <div className="flex items-start justify-between gap-2">
                <div className="min-w-0 space-y-0.5">
                  <span className="type-body font-mono font-bold uppercase tracking-wider upd-offer-title">
                    {appOffering.label}
                  </span>
                  <p className="type-label font-mono upd-popover-sub leading-relaxed">
                    {appOffering.summary}
                  </p>
                </div>
                {appOffering.available && (
                  <span className="shrink-0 type-label font-mono upd-offer-version tabular-nums">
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
                  className="w-full value-chip-active type-label font-mono uppercase tracking-wider px-2 py-1.5 rounded-sm disabled:opacity-40"
                >
                  {activeAppTask ? "Downloading App update…" : `Download v${appOffering.version}`}
                </button>
              ) : (
                <p className="type-label font-mono upd-offer-up-to-date">
                  App is up to date (v{appOffering.version})
                </p>
              )}

              {appOffering.releaseNotes && (
                <details className="group" open={hasAppUpdate}>
                  <summary className="type-tiny font-mono upd-popover-rn cursor-pointer uppercase tracking-wider">
                    What's new{appOffering.version ? ` in v${appOffering.version}` : ""}
                  </summary>
                  <div className="mt-1.5 pt-1.5 border-t upd-bord--a6 max-h-44 overflow-y-auto eink-scrollbar">
                    <ReleaseNotesBody text={appOffering.releaseNotes} />
                  </div>
                </details>
              )}
            </div>
          ) : (
            <p className="type-label font-mono upd-popover-sub py-1">
              No release data yet. Try again when online.
            </p>
          )}

          {pendingEngineUpdates.length > 0 && (
            <div className="rounded-sm border p-2 space-y-1 upd-offer--available">
              <div className="type-tiny font-mono font-bold uppercase tracking-wider upd-offer-title">
                Engine updates available
              </div>
              <p className="type-label font-mono upd-popover-sub leading-relaxed">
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
            className="w-full text-left rounded-sm border upd-catalog-link px-2.5 py-2 type-label font-mono transition-colors uppercase tracking-wider"
            title="DOWNLOADS → SOFTWARE — app updates, engine packs, CUDA runtimes & Foundry SDK"
          >
            Open Software Updates →
          </button>

          {error && <p className="type-label font-mono upd-error--popover">{error}</p>}
        </div>
      )}
    </div>
  );
}
