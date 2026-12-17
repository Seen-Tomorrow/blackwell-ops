import { useEffect, useMemo, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { DownloadTask, DownloadHistoryEntry } from '@/lib/types';
import { isHaltedDownload, isQueueDownload, queueStatusRank } from '@/lib/downloadQueue';
import DownloadProgressRow from './DownloadProgressRow';

type SizeSort = 'default' | 'size-desc' | 'size-asc';

interface ModelHubDownloadsProps {
  downloads: DownloadTask[];
}

export default function ModelHubDownloads({ downloads }: ModelHubDownloadsProps) {
  const activeDownloads = useMemo(
    () => downloads.filter(isQueueDownload),
    [downloads],
  );
  const haltedDownloads = useMemo(
    () => activeDownloads.filter(isHaltedDownload),
    [activeDownloads],
  );
  const [actionError, setActionError] = useState<string | null>(null);
  const [sizeSort, setSizeSort] = useState<SizeSort>('default');
  const [recoveryBusy, setRecoveryBusy] = useState(false);
  const [retryAllBusy, setRetryAllBusy] = useState(false);
  const [pane, setPane] = useState<'queue' | 'history'>('queue');
  const [history, setHistory] = useState<DownloadHistoryEntry[]>([]);

  // Only re-fetch history when opening the HISTORY pane or when the task set/terminal statuses change,
  // not on every 500 ms byte-progress tick of an active download.
  const finishedSig = useMemo(
    () =>
      `${downloads.length}|${downloads
        .filter((d) => d.status === 'completed' || d.status === 'failed')
        .map((d) => `${d.id}:${d.status}`)
        .join('|')}`,
    [downloads],
  );

  useEffect(() => {
    if (pane !== 'history') return;
    let cancelled = false;
    void invoke<DownloadHistoryEntry[]>('get_download_history')
      .then((rows) => {
        if (!cancelled) setHistory(rows.slice().reverse());
      })
      .catch(() => {
        if (!cancelled) setHistory([]);
      });
    return () => {
      cancelled = true;
    };
  }, [pane, finishedSig]);

  const handleRecover = async () => {
    setRecoveryBusy(true);
    setActionError(null);
    try {
      await invoke('recover_orphaned_batch_parts');
    } catch (err) {
      const msg = typeof err === 'string' ? err : 'Recovery failed';
      setActionError(msg);
    } finally {
      setRecoveryBusy(false);
    }
  };

  const handleRetryAll = async () => {
    if (haltedDownloads.length === 0) return;
    setRetryAllBusy(true);
    setActionError(null);
    const results = await Promise.allSettled(
      haltedDownloads.map((task) => invoke('resume_download', { taskId: task.id })),
    );
    const errors: string[] = [];
    for (const res of results) {
      if (res.status === 'rejected') {
        const err = res.reason;
        errors.push(typeof err === 'string' ? err : 'retry failed');
      }
    }
    if (errors.length > 0) {
      setActionError(`RETRY FAILED: ${errors[0]}`);
    }
    setRetryAllBusy(false);
  };

  // Execution order within a status group: priority ASC, then FIFO id ASC.
  const queueOrderCompare = (a: DownloadTask, b: DownloadTask): number => {
    const pa = a.priority ?? 100;
    const pb = b.priority ?? 100;
    if (pa !== pb) return pa - pb;
    return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
  };

  // Real position inside each movable status group (queued / paused) so ▲ / ▼
  // reflect true bounds regardless of active downloads or size sort.
  const moveBounds = useMemo(() => {
    const map = new Map<string, { canMoveUp: boolean; canMoveDown: boolean }>();
    for (const status of ['queued', 'paused'] as const) {
      const group = activeDownloads
        .filter((d) => d.status === status)
        .sort(queueOrderCompare);
      group.forEach((task, idx) => {
        map.set(task.id, {
          canMoveUp: idx > 0,
          canMoveDown: idx + 1 < group.length,
        });
      });
    }
    return map;
  }, [activeDownloads]);

  const sorted = useMemo(() => {
    if (sizeSort === 'default') {
      // Match execution/attention order: running on top, halted/errored immediately below
      // so connectivity drops are never buried, then queued (priority ASC, FIFO id ASC),
      // then paused at the bottom.
      return [...activeDownloads].sort((a, b) => {
        const ra = queueStatusRank(a.status);
        const rb = queueStatusRank(b.status);
        if (ra !== rb) return ra - rb;
        if (ra <= 1) return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
        return queueOrderCompare(a, b);
      });
    }
    const mul = sizeSort === 'size-desc' ? -1 : 1;
    return [...activeDownloads].sort((a, b) => {
      const da = a.totalBytes || 0;
      const db = b.totalBytes || 0;
      if (da !== db) return (da - db) * mul;
      return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
    });
  }, [activeDownloads, sizeSort]);

  const cycleSizeSort = () => {
    setSizeSort((s) =>
      s === 'default' ? 'size-desc' : s === 'size-desc' ? 'size-asc' : 'default',
    );
  };

  const sortLabel =
    sizeSort === 'size-desc' ? 'SIZE ↓' : sizeSort === 'size-asc' ? 'SIZE ↑' : 'SIZE';

  return (
    <div className="flex h-full min-h-0 flex-col px-3 py-2.5">
      {actionError && (
        <div className="dl-mgr-error mb-2 truncate font-mono">
          {actionError}
        </div>
      )}
      <div className="dl-mgr-heading mb-2 flex items-center gap-2 font-mono tracking-wider uppercase">
        <span>Download manager</span>
        {activeDownloads.length > 0 && pane === 'queue' && (
          <span
            className={
              haltedDownloads.length === activeDownloads.length
                ? 'dl-row-status--danger'
                : 'dl-mgr-active'
            }
          >
            {haltedDownloads.length === activeDownloads.length
              ? `${haltedDownloads.length} halted`
              : haltedDownloads.length > 0
                ? `${activeDownloads.length} active · ${haltedDownloads.length} err`
                : `${activeDownloads.length} active`}
          </span>
        )}
        <button
          type="button"
          onClick={() => setPane('queue')}
          className={`dl-mgr-tab value-chip px-1.5 py-0 font-mono rounded-sm ${pane === 'queue' ? 'value-chip-active' : ''}`}
        >
          QUEUE
        </button>
        <button
          type="button"
          onClick={() => setPane('history')}
          className={`dl-mgr-tab value-chip px-1.5 py-0 font-mono rounded-sm ${pane === 'history' ? 'value-chip-active' : ''}`}
        >
          HISTORY
        </button>
        {pane === 'queue' && haltedDownloads.length >= 2 && (
          <button
            type="button"
            onClick={() => { void handleRetryAll(); }}
            disabled={retryAllBusy}
            className="dl-mgr-tab value-chip px-1.5 py-0 font-mono rounded-sm transition-colors disabled:opacity-50"
            title="Retry all halted downloads from their on-disk progress"
          >
            {retryAllBusy ? 'RETRYING…' : 'RETRY ALL'}
          </button>
        )}
        {pane === 'queue' && (
          <button
            type="button"
            onClick={cycleSizeSort}
            className={`dl-mgr-tab ml-auto value-chip px-1.5 py-0 font-mono rounded-sm transition-colors ${
              sizeSort !== 'default' ? 'value-chip-active' : ''
            }`}
            title="Sort by total size — click to cycle: default (newest) → largest → smallest"
          >
            {sortLabel}
          </button>
        )}
      </div>
      <p className="dl-mgr-caption mb-2 font-mono leading-snug">
        Models · app updates · engine packs · toolchain
      </p>

      <div className="min-h-0 flex-1 space-y-1.5 overflow-y-auto">
        {pane === 'history' ? (
          history.length === 0 ? (
            <div className="dl-mgr-empty py-6 text-center font-mono">
              NO DOWNLOAD HISTORY
            </div>
          ) : (
            history.map((row) => (
              <div key={row.id} className="dl-mgr-history rounded-sm border px-2 py-1.5">
                <div className="flex items-center justify-between gap-2">
                  <span className="dl-mgr-history-name truncate font-mono">
                    {row.hfModelId || row.file_name}
                  </span>
                  <span className={`dl-mgr-history-kind shrink-0 font-mono ${
                    row.kind === 'xet-delta' || row.kind === 'header' ? 'dl-mgr-history-kind--header' : 'dl-mgr-history-kind--full'
                  }`}>
                    {row.kind === 'xet-delta' ? 'XET' : row.kind === 'header' ? 'HEADER' : 'FULL'}
                  </span>
                </div>
                <div className="dl-mgr-history-meta mt-0.5 flex items-center justify-between font-mono">
                  <span>{row.status}{row.quantType ? ` · ${row.quantType}` : ''}</span>
                  <span>{row.bytes > 0 ? `${(row.bytes / 1_048_576).toFixed(2)} MB` : ''}</span>
                </div>
              </div>
            ))
          )
        ) : sorted.length === 0 ? (
          <div className="py-6 text-center">
            <div className="dl-mgr-empty mb-3 text-center font-mono">
              NO ACTIVE DOWNLOADS
            </div>
            <button
              type="button"
              onClick={handleRecover}
              disabled={recoveryBusy}
              className="dl-mgr-recover inline-flex items-center gap-1.5 rounded-sm border px-2 py-1 font-mono transition-colors disabled:opacity-50"
              title="Reconcile persisted batch manifests with on-disk .part files. Use if a multi-shard download disappeared from the queue after a restart."
            >
              {recoveryBusy ? 'SCANNING...' : 'RECOVER LOST SHARDS'}
            </button>
          </div>
        ) : (
          sorted.map((task) => {
            const bounds = moveBounds.get(task.id);
            return (
              <DownloadProgressRow
                key={task.id}
                task={task}
                onActionError={setActionError}
                canMoveUp={bounds?.canMoveUp}
                canMoveDown={bounds?.canMoveDown}
              />
            );
          })
        )}
      </div>
    </div>
  );
}
