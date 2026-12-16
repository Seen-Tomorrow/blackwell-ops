import type { DownloadStatus, DownloadTask } from '@/lib/types';

type TaskStatusView = Pick<DownloadTask, 'status' | 'error'>;

/** Explicit user cancellation — removed from the active queue and not resumable. */
export function isCancelledDownload(task: TaskStatusView): boolean {
  return task.status === 'failed' && task.error === 'Cancelled';
}

/** Halted by an error (e.g. internet dropout) — stays in queue so the user can RETRY or CANCEL. */
export function isHaltedDownload(task: TaskStatusView): boolean {
  return task.status === 'failed' && !isCancelledDownload(task);
}

/** Tasks that belong in the live download queue (excludes completed and user-cancelled). */
export function isQueueDownload(task: TaskStatusView): boolean {
  return (
    task.status === 'downloading' ||
    task.status === 'queued' ||
    task.status === 'paused' ||
    task.status === 'scanning' ||
    isHaltedDownload(task)
  );
}

/** Execution/attention ordering inside the queue rail: running -> halted -> queued -> paused. */
export function queueStatusRank(status: DownloadStatus): number {
  if (status === 'downloading' || status === 'scanning') return 0;
  if (status === 'failed') return 1;
  if (status === 'queued') return 2;
  return 3;
}
