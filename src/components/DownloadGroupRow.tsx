import { useCallback, useEffect, useRef, useState, type MouseEvent as ReactMouseEvent } from 'react';
import { createPortal } from 'react-dom';
import { invoke } from '@tauri-apps/api/core';
import type { DownloadStatus } from '@/lib/types';
import { isHaltedDownload } from '@/lib/downloadQueue';
import { formatTransferSize, type QueueGroup } from '@/lib/downloadMeta';
import DownloadProgressRow from './DownloadProgressRow';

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
      return 'dl-row-status--active';
    case 'paused':
      return 'dl-row-status--warn';
    case 'failed':
      return 'dl-row-status--danger';
    case 'scanning':
      return 'dl-row-status--info';
    default:
      return 'dl-row-status--idle';
  }
}

function progressColor(status: DownloadStatus): string {
  switch (status) {
    case 'downloading':
      return 'dl-progress-fill--active';
    case 'paused':
      return 'dl-progress-fill--warn';
    case 'failed':
      return 'dl-progress-fill--danger';
    case 'scanning':
      return 'dl-progress-fill--info animate-pulse';
    default:
      return 'dl-progress-fill--idle';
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
      <div className="dl-row-card rounded-sm border">
        <button
          type="button"
          onClick={onToggleExpand}
          aria-expanded={expanded}
          className="dl-group-trigger text-left"
          title={expanded ? 'Collapse shards' : 'Expand individual shards'}
        >
          <div className="dl-row-identity">
            <div className="dl-row-head dl-row-head--full flex items-center justify-between gap-1.5">
              <span className="flex min-w-0 items-center gap-1">
                <span className="dl-group-chevron font-mono" aria-hidden="true">
                  {expanded ? '▾' : '▸'}
                </span>
                <span className="dl-row-title truncate" title={title}>{title}</span>
              </span>
              <div className="flex shrink-0 items-center gap-1">
                <span className="dl-tag dl-tag--shard font-mono tabular-nums">
                  {shardPill}
                </span>
                <span className={`dl-row-status shrink-0 uppercase font-mono tabular-nums ${statusColor(group.aggregateStatus)}`}>
                  {aggregateStatusLabel(group)}
                  {group.aggregateStatus !== 'scanning' && group.totalBytes > 0 ? ` ${pct}%` : ''}
                </span>
              </div>
            </div>
            {stateParts.length > 0 && (
              <p className="dl-row-file truncate font-mono" title={group.stem}>
                {stateParts.join(' · ')}
              </p>
            )}
          </div>
        </button>

        {showProgress && (
          <div className="dl-row-bar overflow-hidden rounded-full h-1.5">
            <div
              className={`h-full w-full origin-left transition-transform duration-300 ${progressColor(group.aggregateStatus)}`}
              style={{
                transform: `scaleX(${(group.aggregateStatus === 'scanning' ? 100 : pct) / 100})`,
              }}
            />
          </div>
        )}

        <div className="dl-row-footer">
          <div className="dl-row-stats font-mono tabular-nums">
            {group.totalBytes > 0 && (
              <span className="dl-row-size">
                {formatTransferSize(group.downloadedBytes) || '0 MB'} / {formatTransferSize(group.totalBytes)}
              </span>
            )}
            {group.speedBps > 0 && (
              <>
                <span className="dl-row-speed">{formatSpeed(group.speedBps)}/s</span>
                <span className="dl-row-eta">{formatETA(group.etaSeconds)}</span>
              </>
            )}
          </div>
          <div className="dl-row-actions">
            {downloadingTasks.length > 0 && (
              <button
                type="button"
                disabled={busy}
                onClick={(e) => { void handlePauseGroup(e); }}
                className="dl-row-btn dl-row-btn--warn rounded-sm border transition-colors whitespace-nowrap disabled:opacity-50"
              >
                PAUSE
              </button>
            )}
            {resumableTasks.length > 0 && (
              <button
                type="button"
                disabled={busy}
                onClick={(e) => { void handleResumeGroup(e); }}
                className="dl-row-btn dl-row-btn--active rounded-sm border transition-colors whitespace-nowrap disabled:opacity-50"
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
              className="dl-row-btn dl-row-btn--danger rounded-sm border transition-colors whitespace-nowrap disabled:opacity-50"
            >
              CANCEL
            </button>
          </div>
        </div>

        {!expanded && group.haltedCount > 0 && group.firstError && (
          <span className="dl-row-error font-mono break-words" title={group.firstError}>
            {group.firstError}
          </span>
        )}

        {expanded && (
          <div className="dl-group-children">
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
