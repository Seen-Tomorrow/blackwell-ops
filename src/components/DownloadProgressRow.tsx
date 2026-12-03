import { useCallback, useEffect, useRef, useState, type MouseEvent as ReactMouseEvent } from "react";
import { createPortal } from "react-dom";
import { invoke } from "@tauri-apps/api/core";
import type { DownloadStatus, DownloadTask } from "@/lib/types";

type ConfirmPlacement = "above" | "below";
interface ConfirmAnchor {
  top: number;
  right: number;
  placement: ConfirmPlacement;
}

/** Rough rendered height of the confirm card — only used to decide flip side. */
const CONFIRM_CARD_HEIGHT = 190;

function statusColor(status: DownloadStatus): string {
  switch (status) {
    case "downloading":
      return "dl-row-status--active";
    case "paused":
      return "dl-row-status--warn";
    case "failed":
      return "dl-row-status--danger";
    case "scanning":
      return "dl-row-status--info";
    default:
      return "dl-row-status--idle";
  }
}

function progressColor(status: DownloadStatus): string {
  switch (status) {
    case "downloading":
      return "dl-progress-fill--active";
    case "paused":
      return "dl-progress-fill--warn";
    case "failed":
      return "dl-progress-fill--danger";
    case "scanning":
      return "dl-progress-fill--info animate-pulse";
    default:
      return "dl-progress-fill--idle";
  }
}

function formatSpeed(bps: number): string {
  if (bps < 1024 * 1024) return `${Math.round(bps / 1024)} KB`;
  return `${(bps / (1024 * 1024)).toFixed(1)} MB`;
}

function formatETA(seconds: number): string {
  if (seconds === 0 || seconds > 36000) return "—";
  if (seconds < 60) return `${seconds}s`;
  const m = Math.floor(seconds / 60);
  const s = seconds % 60;
  return `${m}m ${s}s`;
}

function formatSize(bytes: number): string {
  const gb = bytes / (1024 * 1024 * 1024);
  if (gb >= 1) return `${gb.toFixed(1)} GB`;
  const mb = bytes / (1024 * 1024);
  return `${mb.toFixed(0)} MB`;
}

function statusLabel(task: DownloadTask): string {
  if (task.status === "scanning" && task.taskKind === "toolchain") {
    return "extracting";
  }
  if (task.status === "scanning" && task.taskKind === "provider") {
    return "extracting";
  }
  if (task.status === "scanning" && task.taskKind === "app") {
    return "installing";
  }
  return task.status;
}

interface DownloadProgressRowProps {
  task: DownloadTask;
  onActionError?: (msg: string | null) => void;
  /** Stacked card (Model Hub). */
  compact?: boolean;
  /** Single horizontal row for tab page header — no name truncation. */
  inline?: boolean;
}

export default function DownloadProgressRow({
  task,
  onActionError,
  compact = false,
  inline = false,
}: DownloadProgressRowProps) {
  const pct =
    task.totalBytes > 0
      ? Math.round((task.downloadedBytes / task.totalBytes) * 100)
      : 0;
  const speedStr = formatSpeed(task.speedBps);
  const etaStr = formatETA(task.etaSeconds);
  // Explicit user cancellation (backend sets error = "Cancelled") is NOT resumable — the
  // partial file is deleted and the task is meant to go away, not be picked back up.
  const isCancelled = task.status === "failed" && task.error === "Cancelled";
  const canResume =
    task.status === "paused" ||
    ((task.taskKind === "toolchain" || task.taskKind === "app" || task.taskKind === "provider") &&
      task.status === "failed" &&
      !isCancelled);

  const reportActionError = useCallback(
    (action: string, e: unknown) => {
      console.error(`Failed to ${action} download:`, e);
      const detail = typeof e === "string" ? e : "unknown error";
      onActionError?.(`${action.toUpperCase()} FAILED: ${detail}`);
    },
    [onActionError],
  );

  const handlePause = useCallback(async (e?: ReactMouseEvent) => {
    e?.stopPropagation();
    onActionError?.(null);
    try {
      await invoke("pause_download", { taskId: task.id });
    } catch (err) {
      reportActionError("pause", err);
    }
  }, [task.id, onActionError, reportActionError]);

  const handleResume = useCallback(async (e?: ReactMouseEvent) => {
    e?.stopPropagation();
    onActionError?.(null);
    try {
      await invoke("resume_download", { taskId: task.id });
    } catch (err) {
      reportActionError("resume", err);
    }
  }, [task.id, onActionError, reportActionError]);

  const handleCancel = useCallback(async (e?: ReactMouseEvent) => {
    e?.stopPropagation();
    onActionError?.(null);
    try {
      await invoke("cancel_download", { taskId: task.id });
    } catch (err) {
      reportActionError("cancel", err);
    }
  }, [task.id, onActionError, reportActionError]);

  const [confirmCancel, setConfirmCancel] = useState(false);
  const [confirmAnchor, setConfirmAnchor] = useState<ConfirmAnchor | null>(null);
  const cancelBtnRef = useRef<HTMLButtonElement | null>(null);
  const title = task.hfModelId || task.fileName;
  const showProgress =
    task.status === "downloading" ||
    task.status === "paused" ||
    task.status === "failed" ||
    task.status === "scanning";

  /**
   * Anchor the confirm dialog under the CANCEL button that opened it. The dialog
   * is portalled to body, so these are viewport coordinates; `right` keeps the
   * card's right edge on the button's, and it flips above when the button sits
   * near the bottom (Model Hub cards scroll).
   */
  const placeConfirm = useCallback(() => {
    const el = cancelBtnRef.current;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    const margin = 8;
    const gap = 6;
    const below = rect.bottom + gap;
    const above = rect.top - CONFIRM_CARD_HEIGHT - gap;
    const placement: ConfirmPlacement =
      below + CONFIRM_CARD_HEIGHT > window.innerHeight - margin && above >= margin
        ? "above"
        : "below";
    setConfirmAnchor({
      top:
        placement === "below"
          ? Math.min(below, window.innerHeight - margin - CONFIRM_CARD_HEIGHT)
          : above,
      right: Math.max(margin, window.innerWidth - rect.right),
      placement,
    });
  }, []);

  const handleCancelClick = useCallback((e?: ReactMouseEvent) => {
    e?.stopPropagation();
    // Ask first — PAUSE and CANCEL sit side by side, and cancel deletes the partial file.
    placeConfirm();
    setConfirmCancel(true);
  }, [placeConfirm]);

  // The anchor lives in the header (or in a scrolling card): keep the dialog on it.
  useEffect(() => {
    if (!confirmCancel) return;
    const reposition = () => placeConfirm();
    window.addEventListener("resize", reposition);
    window.addEventListener("scroll", reposition, true);
    return () => {
      window.removeEventListener("resize", reposition);
      window.removeEventListener("scroll", reposition, true);
    };
  }, [confirmCancel, placeConfirm]);

  const priority = task.priority ?? 100;
  const canReprioritize = task.status === "queued" || task.status === "paused";

  const handlePriorityUp = useCallback(async (e?: ReactMouseEvent) => {
    e?.stopPropagation();
    try {
      await invoke("move_download_up", { taskId: task.id });
    } catch (err) {
      reportActionError("reprioritize", err);
    }
  }, [task.id, reportActionError]);

  const handlePriorityDown = useCallback(async (e?: ReactMouseEvent) => {
    e?.stopPropagation();
    try {
      await invoke("move_download_down", { taskId: task.id });
    } catch (err) {
      reportActionError("reprioritize", err);
    }
  }, [task.id, reportActionError]);

  const actionBtns = (
    <>
      {canReprioritize && (
        <button
          type="button"
          onClick={(e) => { void handlePriorityUp(e); }}
          disabled={priority <= 0}
          className="dl-row-btn dl-row-btn--idle rounded-sm border px-1 py-0.5 font-mono transition-all whitespace-nowrap disabled:opacity-25 disabled:cursor-not-allowed"
          title={`Move up in queue (higher priority) — current priority ${priority}`}
        >
          ▲
        </button>
      )}
      {canReprioritize && (
        <button
          type="button"
          onClick={(e) => { void handlePriorityDown(e); }}
          disabled={priority >= 1000}
          className="dl-row-btn dl-row-btn--idle rounded-sm border px-1 py-0.5 font-mono transition-all whitespace-nowrap disabled:opacity-25 disabled:cursor-not-allowed"
          title={`Move down in queue (lower priority) — current priority ${priority}`}
        >
          ▼
        </button>
      )}
      {task.status === "downloading" && (
        <button
          type="button"
          onClick={(e) => { void handlePause(e); }}
          className="dl-row-btn dl-row-btn--warn rounded-sm border transition-all whitespace-nowrap"
        >
          PAUSE
        </button>
      )}
      {canResume && (
        <button
          type="button"
          onClick={(e) => { void handleResume(e); }}
          className="dl-row-btn dl-row-btn--active rounded-sm border transition-all whitespace-nowrap"
        >
          RESUME
        </button>
      )}
      {(task.status === "downloading" ||
        task.status === "paused" ||
        task.status === "queued") && (
        <button
          ref={cancelBtnRef}
          type="button"
          onClick={(e) => { handleCancelClick(e); }}
          className="dl-row-btn dl-row-btn--danger rounded-sm border transition-all whitespace-nowrap"
        >
          CANCEL
        </button>
      )}
    </>
  );

  // Portal to body: the header strip (and any other host) may sit inside a
  // hover-opacity ancestor, and `opacity < 1` makes that ancestor the containing
  // block for `position: fixed`. The overlay would then cover only the strip —
  // and hovering it would toggle the ancestor's `:hover` every frame, flickering
  // the whole dialog. Portalling keeps the scrim viewport-anchored and inert.
  const confirmModal = confirmCancel ? createPortal(
    <div
      className={`download-confirm-overlay${confirmAnchor ? " download-confirm-overlay--anchored" : ""}`}
      onClick={(e) => { e.stopPropagation(); setConfirmCancel(false); }}
    >
      <div
        className={`download-confirm${confirmAnchor ? " download-confirm--anchored" : ""}`}
        data-placement={confirmAnchor?.placement}
        style={confirmAnchor ? { top: confirmAnchor.top, right: confirmAnchor.right } : undefined}
        onClick={(e) => e.stopPropagation()}
      >
        <p className="download-confirm__title">Cancel this download?</p>
        <p className="download-confirm__body">
          This will remove the unfinished download from disk. Pause keeps your progress instead.
        </p>
        <div className="download-confirm__actions">
          <button
            type="button"
            className="download-confirm__btn download-confirm__btn--no"
            onClick={(e) => { e.stopPropagation(); setConfirmCancel(false); }}
          >
            NO — KEEP IT
          </button>
          <button
            type="button"
            className="download-confirm__btn download-confirm__btn--yes"
            onClick={(e) => {
              e.stopPropagation();
              setConfirmCancel(false);
              void handleCancel(e);
            }}
          >
            YES — REMOVE
          </button>
        </div>
      </div>
    </div>,
    document.body,
  ) : null;

  if (inline) {
    return (
      <>
      <div className="download-progress-inline flex items-center gap-2 min-w-0 font-mono">
        <span className="download-progress-inline__name dl-row-name whitespace-nowrap">
          {title}
        </span>
        {task.fileName && task.hfModelId && task.fileName !== task.hfModelId ? (
          <span className="dl-row-file whitespace-nowrap">{task.fileName}</span>
        ) : null}
        <span className="dl-row-size whitespace-nowrap tabular-nums">
          {formatSize(task.downloadedBytes)}/{formatSize(task.totalBytes)}
        </span>
        {task.status === "downloading" ? (
          <>
            <span className="dl-row-speed whitespace-nowrap">{speedStr}/s</span>
            <span className="dl-row-eta whitespace-nowrap">{etaStr}</span>
          </>
        ) : null}
        <span className={`dl-row-status uppercase whitespace-nowrap ${statusColor(task.status)}`}>
          {statusLabel(task)}
          {task.status !== "scanning" && task.totalBytes > 0 ? ` ${pct}%` : ""}
        </span>
        {showProgress ? (
          <div className="download-progress-inline__bar dl-row-bar overflow-hidden rounded-full h-1.5 flex-shrink-0">
            <div
              className={`h-full transition-all duration-300 ${progressColor(task.status)}`}
              style={{ width: `${task.status === "scanning" ? 100 : pct}%` }}
            />
          </div>
        ) : null}
        <div className="flex items-center gap-1 flex-shrink-0">{actionBtns}</div>
        {task.status === "failed" && task.error ? (
          <span className="dl-row-error whitespace-nowrap" title={task.error}>
            {task.error}
          </span>
        ) : null}
        {task.retryCount && task.retryCount > 0 && (
          <span className="dl-row-retry whitespace-nowrap"
            title={`Retried ${task.retryCount} time(s) due to transient network errors`}>
            RETRY×{task.retryCount}
          </span>
        )}
      </div>
      {confirmModal}
      </>
    );
  }

  return (
    <>
    <div
      className={`dl-row-card rounded-sm border ${
        compact ? "dl-row-card--compact" : ""
      }`}
    >
      <div className="dl-row-identity">
        <div className={`dl-row-head flex items-center justify-between gap-2 ${compact ? 'dl-row-head--compact' : 'dl-row-head--full'}`}>
          <span className="dl-row-title truncate" title={title}>{title}</span>
          <span className={`dl-row-status shrink-0 uppercase font-mono tabular-nums ${statusColor(task.status)}`}>
            {statusLabel(task)}
            {task.status !== "scanning" && task.totalBytes > 0 ? ` ${pct}%` : ""}
          </span>
        </div>
        {/* Shard name under the repo id: five rows of one repo are five different files. */}
        {task.fileName && task.hfModelId && task.fileName !== task.hfModelId ? (
          <p className="dl-row-file font-mono" title={task.fileName}>{task.fileName}</p>
        ) : null}
      </div>

      {showProgress && (
        <div className={`dl-row-bar overflow-hidden rounded-full ${compact ? "h-1" : "h-1.5"}`}>
          <div
            className={`h-full transition-all duration-300 ${progressColor(task.status)}`}
            style={{
              width: `${task.status === "scanning" ? 100 : pct}%`,
            }}
          />
        </div>
      )}

      {task.status === "scanning" && task.taskKind === "toolchain" && (
        <p className={`dl-row-scan font-mono ${compact ? 'dl-row-scan--compact' : 'dl-row-scan--full'}`}>
          {task.statusMessage ?? task.error ?? "Extracting toolchain…"} (~4 GB, may take a few minutes)
        </p>
      )}
      {task.status === "scanning" && task.taskKind === "app" && (
        <p className={`dl-row-scan font-mono ${compact ? 'dl-row-scan--compact' : 'dl-row-scan--full'}`}>
          {task.statusMessage ?? task.error ?? "Applying app update…"} (app will restart)
        </p>
      )}
      {task.status === "scanning" && task.taskKind === "provider" && (
        <p className={`dl-row-scan font-mono ${compact ? 'dl-row-scan--compact' : 'dl-row-scan--full'}`}>
          {task.statusMessage ?? task.error ?? "Extracting engine pack…"}
        </p>
      )}
      {task.status === "scanning" &&
        task.taskKind !== "toolchain" &&
        task.taskKind !== "app" &&
        task.taskKind !== "provider" &&
        (task.statusMessage || task.error) && (
        <p className={`dl-row-statusmsg font-mono ${compact ? 'dl-row-statusmsg--compact' : 'dl-row-statusmsg--full'}`}>
          {task.statusMessage ?? task.error}
        </p>
      )}
      {/* Non-scanning status messages (e.g. "Verifying integrity…", "Retrying…"). */}
      {task.status !== "scanning" && task.statusMessage && (
        <p className={`dl-row-statusmsg font-mono ${compact ? 'dl-row-statusmsg--compact' : 'dl-row-statusmsg--full'}`}>
          {task.statusMessage}
        </p>
      )}

      <div className="dl-row-footer">
        <div className="dl-row-stats font-mono tabular-nums">
          {!compact && task.totalBytes > 0 && (
            <span className="dl-row-size">
              {formatSize(task.downloadedBytes)} / {formatSize(task.totalBytes)}
            </span>
          )}
          {task.status === "downloading" && !compact && (
            <>
              <span className="dl-row-speed">{speedStr}/s</span>
              <span className="dl-row-eta">{etaStr}</span>
            </>
          )}
        </div>
        <div className="dl-row-actions">{actionBtns}</div>
      </div>

      {task.status === "failed" && task.error && (
        <span className="dl-row-error truncate font-mono" title={task.error}>
          {task.error}
        </span>
      )}
    </div>
    {confirmModal}
    </>
  );
}
