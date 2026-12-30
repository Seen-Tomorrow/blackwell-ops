import { useCallback, useEffect, useRef, useState, type MouseEvent as ReactMouseEvent } from "react";
import { createPortal } from "react-dom";
import { invoke } from "@tauri-apps/api/core";
import type { DownloadStatus, DownloadTask } from "@/lib/types";
import { isCancelledDownload, isHaltedDownload } from "@/lib/downloadQueue";
import { parseArtifactRoleTag, parseShardBadge, splitFileNameTail } from "@/lib/downloadMeta";
import styles from "./DownloadRow.module.css";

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
      return styles.statusActive;
    case "paused":
      return styles.statusWarn;
    case "failed":
      return styles.statusDanger;
    case "scanning":
      return styles.statusInfo;
    default:
      return styles.statusIdle;
  }
}

function progressColor(status: DownloadStatus): string {
  switch (status) {
    case "downloading":
      return styles.fillActive;
    case "paused":
      return styles.fillWarn;
    case "failed":
      return styles.fillDanger;
    case "scanning":
      return styles.fillInfo;
    default:
      return styles.fillIdle;
  }
}

function roleTagClass(role: string): string {
  switch (role.toLowerCase()) {
    case "engram": return styles.tagEngram;
    case "draft": return styles.tagDraft;
    case "vision": return styles.tagVision;
    case "imatrix": return styles.tagImatrix;
    default: return "";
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
  if (isHaltedDownload(task)) {
    return "error";
  }
  return task.status;
}

interface DownloadProgressRowProps {
  task: DownloadTask;
  /** Compact child row inside an expanded sharded set card (omits redundant repo title). */
  nested?: boolean;
  onActionError?: (msg: string | null) => void;
  canMoveUp?: boolean;
  canMoveDown?: boolean;
}

export default function DownloadProgressRow({
  task,
  nested = false,
  onActionError,
  canMoveUp = true,
  canMoveDown = true,
}: DownloadProgressRowProps) {
  const pct =
    task.totalBytes > 0
      ? Math.round((task.downloadedBytes / task.totalBytes) * 100)
      : 0;
  const speedStr = formatSpeed(task.speedBps);
  const etaStr = formatETA(task.etaSeconds);
  // Explicit user cancellation (backend sets error = "Cancelled") is NOT resumable — the
  // partial file is deleted and the task is meant to go away, not be picked back up.
  // Any other failure (e.g. internet dropout) stays in the queue with RETRY + CANCEL.
  const isCancelled = isCancelledDownload(task);
  const isHalted = isHaltedDownload(task);
  const canResume = task.status === "paused" || isHalted;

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
  const shardBadge = parseShardBadge(task.fileName);
  const roleTag = parseArtifactRoleTag(task.fileName, task.quantType);
  const splitFile =
    task.fileName && task.hfModelId && task.fileName !== task.hfModelId
      ? splitFileNameTail(task.fileName)
      : null;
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
    const nextAnchor = {
      top:
        placement === "below"
          ? Math.min(below, window.innerHeight - margin - CONFIRM_CARD_HEIGHT)
          : above,
      right: Math.max(margin, window.innerWidth - rect.right),
      placement,
    };
    setConfirmAnchor((prev) =>
      prev
      && prev.top === nextAnchor.top
      && prev.right === nextAnchor.right
      && prev.placement === nextAnchor.placement
        ? prev
        : nextAnchor,
    );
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
    let rafId = 0;
    const reposition = () => {
      if (rafId) return;
      rafId = requestAnimationFrame(() => {
        rafId = 0;
        placeConfirm();
      });
    };
    window.addEventListener("resize", reposition);
    window.addEventListener("scroll", reposition, true);
    return () => {
      if (rafId) cancelAnimationFrame(rafId);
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
          disabled={!canMoveUp}
          className={`${styles.btn} ${styles.btnIdle} ${styles.btnMove}`}
          title={`Move up in queue (higher priority) — current priority ${priority}`}
        >
          ▲
        </button>
      )}
      {canReprioritize && (
        <button
          type="button"
          onClick={(e) => { void handlePriorityDown(e); }}
          disabled={!canMoveDown}
          className={`${styles.btn} ${styles.btnIdle} ${styles.btnMove}`}
          title={`Move down in queue (lower priority) — current priority ${priority}`}
        >
          ▼
        </button>
      )}
      {task.status === "downloading" && task.taskKind !== "toolchain" && (
        <button
          type="button"
          onClick={(e) => { void handlePause(e); }}
          className={`${styles.btn} ${styles.btnWarn}`}
        >
          PAUSE
        </button>
      )}
      {canResume && (
        <button
          type="button"
          onClick={(e) => { void handleResume(e); }}
          className={`${styles.btn} ${styles.btnActive}`}
        >
          {task.status === "failed" ? "RETRY" : "RESUME"}
        </button>
      )}
      {(task.status === "downloading" ||
        task.status === "paused" ||
        task.status === "queued" ||
        isHalted) && (
        <button
          ref={cancelBtnRef}
          type="button"
          onClick={(e) => { handleCancelClick(e); }}
          className={`${styles.btn} ${styles.btnDanger}`}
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

  return (
    <>
    <div className={`${styles.card}${nested ? ` ${styles.cardNested}` : ""}`}>
      <div className={styles.identity}>
        <div className={styles.head}>
          {nested && splitFile ? (
            <span className={`${styles.file} ${styles.fileSplit}`} title={task.fileName}>
              <span className={styles.fileSplitHead}>{splitFile.head}</span>
              {splitFile.tail && <span className={styles.fileSplitTail}>{splitFile.tail}</span>}
            </span>
          ) : (
            <span className={styles.title} title={title}>{title}</span>
          )}
          <div className={styles.headRight}>
            {shardBadge && (
              <span
                className={`${styles.tag} ${styles.tagShard}`}
                title={`Shard ${shardBadge.index} of ${shardBadge.total}`}
              >
                {shardBadge.label}
              </span>
            )}
            {roleTag && (
              <span className={`${styles.tag} ${roleTagClass(roleTag)}`}>
                {roleTag}
              </span>
            )}
            <span className={`${styles.status} ${statusColor(task.status)}`}>
              {statusLabel(task)}
              {task.status !== "scanning" && task.totalBytes > 0 ? ` ${pct}%` : ""}
            </span>
          </div>
        </div>
        {/* Shard name under the repo id: middle-preserving so the shard/engram tail stays visible. */}
        {!nested && splitFile ? (
          <p className={`${styles.file} ${styles.fileSplit}`} title={task.fileName}>
            <span className={styles.fileSplitHead}>{splitFile.head}</span>
            {splitFile.tail && <span className={styles.fileSplitTail}>{splitFile.tail}</span>}
          </p>
        ) : null}
      </div>

      {showProgress && (
        <div className={styles.bar}>
          <div
            className={`${styles.fill} ${progressColor(task.status)}`}
            style={{
              transform: `scaleX(${(task.status === "scanning" ? 100 : pct) / 100})`,
            }}
          />
        </div>
      )}

      {task.status === "scanning" && task.taskKind === "toolchain" && (
        <p className={styles.scanMsg}>
          {task.statusMessage ?? task.error ?? "Provisioning SDK…"}
        </p>
      )}
      {task.status === "scanning" && task.taskKind === "app" && (
        <p className={styles.scanMsg}>
          {task.statusMessage ?? task.error ?? "Applying app update…"} (app will restart)
        </p>
      )}
      {task.status === "scanning" && task.taskKind === "provider" && (
        <p className={styles.scanMsg}>
          {task.statusMessage ?? task.error ?? "Extracting engine pack…"}
        </p>
      )}
      {task.status === "scanning" &&
        task.taskKind !== "toolchain" &&
        task.taskKind !== "app" &&
        task.taskKind !== "provider" &&
        (task.statusMessage || task.error) && (
        <p className={styles.statusMsg}>
          {task.statusMessage ?? task.error}
        </p>
      )}
      {/* Non-scanning status messages (e.g. "Verifying integrity…", "Retrying…"). */}
      {task.status !== "scanning" && task.statusMessage && (
        <p className={styles.statusMsg}>
          {task.statusMessage}
        </p>
      )}

      <div className={styles.footer}>
        <div className={styles.stats}>
          {task.totalBytes > 0 && (
            <span className={styles.size}>
              {formatSize(task.downloadedBytes)} / {formatSize(task.totalBytes)}
            </span>
          )}
          {task.status === "downloading" && (
            <>
              <span className={styles.speed}>{speedStr}/s</span>
              <span className={styles.eta}>{etaStr}</span>
            </>
          )}
        </div>
        <div className={styles.actions}>{actionBtns}</div>
      </div>

      {task.status === "failed" && task.error && (
        <span className={styles.error} title={task.error}>
          {task.error}
        </span>
      )}
    </div>
    {confirmModal}
    </>
  );
}
