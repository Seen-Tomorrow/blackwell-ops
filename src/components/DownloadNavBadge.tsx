import { useEffect, useRef } from "react";
import type { DownloadTask } from "@/lib/types";
import { isHaltedDownload, isQueueDownload } from "@/lib/downloadQueue";
import { useDownloadTasks } from "@/hooks/useDownloadTasks";
import { dispatchAppEvent, EVENTS } from "@/lib/events";
import styles from "./NavBadge.module.css";

/** Prefer an actively downloading task, then a halted/errored task, else most recent queued/paused. */
function pickPrimary(tasks: DownloadTask[]): DownloadTask | undefined {
  const active = tasks.filter(isQueueDownload);
  if (active.length === 0) return undefined;
  const downloading = active.filter((t) => t.status === "downloading" || t.status === "scanning");
  if (downloading.length > 0) {
    return downloading.reduce((best, t) => (t.id > best.id ? t : best));
  }
  const halted = active.filter(isHaltedDownload);
  const pool = halted.length > 0 ? halted : active;
  return pool.reduce((best, t) => (t.id > best.id ? t : best));
}

function fmtSpeed(bps: number): string {
  if (!bps || bps <= 0) return "";
  const mb = bps / 1_048_576;
  if (mb >= 1) return `${mb >= 100 ? mb.toFixed(0) : mb.toFixed(1)} MB/s`;
  return `${Math.round(bps / 1024)} KB/s`;
}

function shortTaskLabel(t: DownloadTask): string {
  if (t.hfModelId) {
    const repo = t.hfModelId.split("/").pop() || t.hfModelId;
    return repo.replace(/-GGUF$/i, "");
  }
  return t.fileName.replace(/\.gguf$/i, "");
}

/**
 * Rich DOWNLOAD primary-nav segment content (mirrors FoundryNavBadge).
 * Relays HF / Xet download completion so the model catalog refreshes everywhere.
 */
export default function DownloadNavBadge() {
  const downloads = useDownloadTasks();
  const completedRefs = useRef(new Set<string>());

  useEffect(() => {
    for (const t of downloads) {
      if (t.status !== "completed" || completedRefs.current.has(t.id)) continue;
      completedRefs.current.add(t.id);
      if (!t.taskKind || t.taskKind === "hf" || t.taskKind === "xet") {
        dispatchAppEvent(EVENTS.downloadCompleted);
      }
    }
  }, [downloads]);

  const active = downloads.filter(isQueueDownload);
  const haltedCount = active.filter(isHaltedDownload).length;
  const primary = pickPrimary(downloads);

  if (!primary) {
    return (
      <span className={`${styles.badge} ${styles.idle} ${styles.idleCenter}`}>
        <span className={styles.name}>DOWNLOAD</span>
      </span>
    );
  }

  const percent =
    primary.totalBytes > 0
      ? Math.max(0, Math.min(100, (primary.downloadedBytes / primary.totalBytes) * 100))
      : 0;
  const isHalted = isHaltedDownload(primary);
  const isPaused = primary.status === "paused";
  const isQueued = primary.status === "queued";
  const toneClass = isHalted
    ? styles.toneError
    : isPaused || isQueued
      ? styles.tonePaused
      : styles.toneActive;
  const speed = !isHalted && !isPaused && !isQueued ? fmtSpeed(primary.speedBps) : "";
  const stateLabel = isHalted
    ? "ERR"
    : isPaused
      ? "PAUSED"
      : isQueued
        ? "QUEUED"
        : primary.status === "scanning"
          ? "VERIFY"
          : speed || "DL";
  const extraCount = active.length > 1 ? `+${active.length - 1}` : null;
  const label = shortTaskLabel(primary);

  return (
    <span
      className={`${styles.badge} ${toneClass}`}
      title={[
        primary.hfModelId || primary.fileName,
        isHalted ? (primary.error || "ERROR") : (primary.statusMessage || primary.status.toUpperCase()),
        `${Math.round(percent)}%`,
        speed || null,
        haltedCount > 0 && !isHalted ? `${haltedCount} halted` : null,
        extraCount ? `${extraCount} more in queue` : null,
      ]
        .filter(Boolean)
        .join(" · ")}
    >
      <span className={styles.top}>
        <span className={styles.mark} aria-hidden>⬇</span>
        <span className={styles.stage}>{label}</span>
        {extraCount && <span className={styles.env}>{extraCount}</span>}
        <span className={styles.pct}>{Math.round(percent)}%</span>
      </span>
      <span className={styles.bottom}>
        <span
          className={styles.track}
          role="progressbar"
          aria-label="Download progress"
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={Math.round(percent)}
        >
          <span className={styles.fill} style={{ width: `${percent}%` }} />
        </span>
        <span className={styles.timer}>{stateLabel}</span>
      </span>
    </span>
  );
}
