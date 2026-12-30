import { useCallback, useEffect, useRef, useState, type MouseEvent as ReactMouseEvent } from 'react';
import { createPortal } from 'react-dom';
import { invoke } from '@tauri-apps/api/core';
import type { DownloadStatus } from '@/lib/types';
import { isHaltedDownload } from '@/lib/downloadQueue';
import { formatTransferSize, type QueueGroup } from '@/lib/downloadMeta';
import DownloadProgressRow from './DownloadProgressRow';
import styles from './DownloadRow.module.css';

type ConfirmPlacement = 'above' | 'below';
interface ConfirmAnchor {
  top: number;
  right: number;
  placement: ConfirmPlacement;
}

const CONFIRM_CARD_HEIGHT = 190;

function statusColor(status: DownloadStatus): string {
  switch (status) {
    case 'downloading':
      return styles.statusActive;
    case 'paused':
      return styles.statusWarn;
    case 'failed':
      return styles.statusDanger;
    case 'scanning':
      return styles.statusInfo;
    default:
      return styles.statusIdle;
  }
}

function progressColor(status: DownloadStatus): string {
  switch (status) {
    case 'downloading':
      return styles.fillActive;
    case 'paused':
      return styles.fillWarn;
    case 'failed':
      return styles.fillDanger;
    case 'scanning':
      return styles.fillInfo;
    default:
      return styles.fillIdle;
  }
}

function formatSpeed(bps: number): string {
  if (bps < 1024 * 1024) return `${Math.round(bps / 1024)} KB`;
  return `${(bps / (1024 * 1024)).toFixed(1)} MB`;
}

function formatETA(seconds: number): string {
  if (seconds === 0 || seconds > 36000) return '—';
  if (seconds < 60) return `${seconds}s`;
  const m = Math.floor(seconds / 60);
  const s = seconds % 60;
  return `${m}m ${s}s`;
}

function aggregateStatusLabel(group: QueueGroup): string {
  if (group.aggregateStatus === 'failed') return 'error';
  return group.aggregateStatus;
}

interface DownloadGroupRowProps {
  group: QueueGroup;
  expanded: boolean;
  onToggleExpand: () => void;
  onActionError?: (msg: string | null) => void;
  moveBounds: Map<string, { canMoveUp: boolean; canMoveDown: boolean }>;
}

export default function DownloadGroupRow({
  group,
  expanded,
  onToggleExpand,
  onActionError,
  moveBounds,
}: DownloadGroupRowProps) {
  const [busy, setBusy] = useState(false);
  const [confirmCancel, setConfirmCancel] = useState(false);
  const [confirmAnchor, setConfirmAnchor] = useState<ConfirmAnchor | null>(null);
  const cancelBtnRef = useRef<HTMLButtonElement | null>(null);

  const pct =
    group.totalBytes > 0
      ? Math.round((group.downloadedBytes / group.totalBytes) * 100)
      : 0;
  const title = group.hfModelId || group.stem;
  const shardPill =
    group.tasks.length === group.totalShards
      ? `${group.totalShards} SHARDS`
      : `${group.tasks.length}/${group.totalShards} SHARDS`;

  const downloadingTasks = group.tasks.filter(
    (t) => t.status === 'downloading' && t.taskKind !== 'toolchain',
  );
  const queuedTasks = group.tasks.filter(
    (t) => t.status === 'queued' && t.taskKind !== 'toolchain',
  );
  const resumableTasks = group.tasks.filter(
    (t) => t.status === 'paused' || isHaltedDownload(t),
  );
  const allResumableHalted =
    resumableTasks.length > 0 && resumableTasks.every(isHaltedDownload);

  const stateParts: string[] = [];
  if (group.quantType) stateParts.push(group.quantType);
  else if (group.stem && group.stem !== title) stateParts.push(group.stem);
  if (group.activeCount > 0) stateParts.push(`${group.activeCount} active`);
  if (group.haltedCount > 0) stateParts.push(`${group.haltedCount} err`);
  if (group.queuedCount > 0) stateParts.push(`${group.queuedCount} queued`);
  if (group.pausedCount > 0) stateParts.push(`${group.pausedCount} paused`);

  const showProgress =
    group.downloadedBytes > 0
    || group.aggregateStatus === 'downloading'
    || group.aggregateStatus === 'paused'
    || group.aggregateStatus === 'failed'
    || group.aggregateStatus === 'scanning';

  const handlePauseGroup = useCallback(async (e: ReactMouseEvent) => {
    e.stopPropagation();
    onActionError?.(null);
    setBusy(true);
    try {
      // Pause queued shards first so the scheduler cannot grab the next shard the instant
      // an active shard pauses (older binaries reject pausing queued tasks; ignore that).
      await Promise.allSettled(
        queuedTasks.map((t) => invoke('pause_download', { taskId: t.id })),
      );
      const results = await Promise.allSettled(
        downloadingTasks.map((t) => invoke('pause_download', { taskId: t.id })),
      );
      const firstErr = results.find((r): r is PromiseRejectedResult => r.status === 'rejected');
      if (firstErr) {
        onActionError?.(
          `PAUSE FAILED: ${typeof firstErr.reason === 'string' ? firstErr.reason : 'unknown error'}`,
        );
      }
    } finally {
      setBusy(false);
    }
  }, [downloadingTasks, queuedTasks, onActionError]);

  const handleResumeGroup = useCallback(async (e: ReactMouseEvent) => {
    e.stopPropagation();
    onActionError?.(null);
    setBusy(true);
    try {
      const results = await Promise.allSettled(
        resumableTasks.map((t) => invoke('resume_download', { taskId: t.id })),
      );
      const firstErr = results.find((r): r is PromiseRejectedResult => r.status === 'rejected');
      if (firstErr) {
        onActionError?.(
          `RESUME FAILED: ${typeof firstErr.reason === 'string' ? firstErr.reason : 'unknown error'}`,
        );
      }
    } finally {
      setBusy(false);
    }
  }, [resumableTasks, onActionError]);

  const handleCancelGroup = useCallback(async () => {
    onActionError?.(null);
    setBusy(true);
    try {
      const results = await Promise.allSettled(
        group.tasks.map((t) => invoke('cancel_download', { taskId: t.id })),
      );
      // Cancelling one shard of a batch may already mark sibling shards cancelled.
      const realErr = results.find(
        (r): r is PromiseRejectedResult =>
          r.status === 'rejected'
          && !(typeof r.reason === 'string' && r.reason.toLowerCase().includes('not found')),
      );
      if (realErr) {
        onActionError?.(
          `CANCEL FAILED: ${typeof realErr.reason === 'string' ? realErr.reason : 'unknown error'}`,
        );
      }
    } finally {
      setBusy(false);
    }
  }, [group.tasks, onActionError]);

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
        ? 'above'
        : 'below';
    setConfirmAnchor({
      top:
        placement === 'below'
          ? Math.min(below, window.innerHeight - margin - CONFIRM_CARD_HEIGHT)
          : above,
      right: Math.max(margin, window.innerWidth - rect.right),
      placement,
    });
  }, []);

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
    window.addEventListener('resize', reposition);
    window.addEventListener('scroll', reposition, true);
    return () => {
      if (rafId) cancelAnimationFrame(rafId);
      window.removeEventListener('resize', reposition);
      window.removeEventListener('scroll', reposition, true);
    };
  }, [confirmCancel, placeConfirm]);

  const confirmModal = confirmCancel ? createPortal(
    <div
      className={`download-confirm-overlay${confirmAnchor ? ' download-confirm-overlay--anchored' : ''}`}
      onClick={(e) => { e.stopPropagation(); setConfirmCancel(false); }}
    >
      <div
        className={`download-confirm${confirmAnchor ? ' download-confirm--anchored' : ''}`}
        data-placement={confirmAnchor?.placement}
        style={confirmAnchor ? { top: confirmAnchor.top, right: confirmAnchor.right } : undefined}
        onClick={(e) => e.stopPropagation()}
      >
        <p className="download-confirm__title">
          Cancel all {group.tasks.length} shards in this set?
        </p>
        <p className="download-confirm__body">
          This will remove unfinished downloads in this set from disk. Pause keeps your progress instead.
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
              void handleCancelGroup();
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
      <div className={styles.card}>
        <button
          type="button"
          onClick={onToggleExpand}
          aria-expanded={expanded}
          className={styles.groupTrigger}
          title={expanded ? 'Collapse shards' : 'Expand individual shards'}
        >
          <div className={styles.identity}>
            <div className={styles.head}>
              <span className={styles.headLeft}>
                <span className={styles.groupChevron} aria-hidden="true">
                  {expanded ? '▾' : '▸'}
                </span>
                <span className={styles.title} title={title}>{title}</span>
              </span>
              <div className={styles.headRight}>
                <span className={`${styles.tag} ${styles.tagShard}`}>
                  {shardPill}
                </span>
                <span className={`${styles.status} ${statusColor(group.aggregateStatus)}`}>
                  {aggregateStatusLabel(group)}
                  {group.aggregateStatus !== 'scanning' && group.totalBytes > 0 ? ` ${pct}%` : ''}
                </span>
              </div>
            </div>
            {stateParts.length > 0 && (
              <p className={`${styles.file} ${styles.fileTruncate}`} title={group.stem}>
                {stateParts.join(' · ')}
              </p>
            )}
          </div>
        </button>

        {showProgress && (
          <div className={styles.bar}>
            <div
              className={`${styles.fill} ${progressColor(group.aggregateStatus)}`}
              style={{
                transform: `scaleX(${(group.aggregateStatus === 'scanning' ? 100 : pct) / 100})`,
              }}
            />
          </div>
        )}

        <div className={styles.footer}>
          <div className={styles.stats}>
            {group.totalBytes > 0 && (
              <span className={styles.size}>
                {formatTransferSize(group.downloadedBytes) || '0 MB'} / {formatTransferSize(group.totalBytes)}
              </span>
            )}
            {group.speedBps > 0 && (
              <>
                <span className={styles.speed}>{formatSpeed(group.speedBps)}/s</span>
                <span className={styles.eta}>{formatETA(group.etaSeconds)}</span>
              </>
            )}
          </div>
          <div className={styles.actions}>
            {downloadingTasks.length > 0 && (
              <button
                type="button"
                disabled={busy}
                onClick={(e) => { void handlePauseGroup(e); }}
                className={`${styles.btn} ${styles.btnWarn}`}
              >
                PAUSE
              </button>
            )}
            {resumableTasks.length > 0 && (
              <button
                type="button"
                disabled={busy}
                onClick={(e) => { void handleResumeGroup(e); }}
                className={`${styles.btn} ${styles.btnActive}`}
              >
                {allResumableHalted ? 'RETRY' : 'RESUME'}
              </button>
            )}
            <button
              ref={cancelBtnRef}
              type="button"
              disabled={busy}
              onClick={(e) => {
                e.stopPropagation();
                placeConfirm();
                setConfirmCancel(true);
              }}
              className={`${styles.btn} ${styles.btnDanger}`}
            >
              CANCEL
            </button>
          </div>
        </div>

        {!expanded && group.haltedCount > 0 && group.firstError && (
          <span className={styles.error} title={group.firstError}>
            {group.firstError}
          </span>
        )}

        {expanded && (
          <div className={styles.groupChildren}>
            {group.tasks.map((task) => {
              const bounds = moveBounds.get(task.id);
              return (
                <DownloadProgressRow
                  key={task.id}
                  task={task}
                  nested
                  onActionError={onActionError}
                  canMoveUp={bounds?.canMoveUp}
                  canMoveDown={bounds?.canMoveDown}
                />
              );
            })}
          </div>
        )}
      </div>
      {confirmModal}
    </>
  );
}
