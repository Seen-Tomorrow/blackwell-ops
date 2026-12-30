import { useCallback, useEffect, useMemo, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { DownloadTask, DownloadHistoryEntry } from '@/lib/types';
import { isHaltedDownload, isQueueDownload } from '@/lib/downloadQueue';
import {
  displayQuantTag,
  formatHistoryTimestamp,
  formatTransferSize,
  groupHistoryEntries,
  groupQueueTasks,
  parseArtifactRoleTag,
  parseShardBadge,
  splitFileNameTail,
  type QueueSizeSort,
} from '@/lib/downloadMeta';
import DownloadGroupRow from './DownloadGroupRow';
import DownloadProgressRow from './DownloadProgressRow';
import styles from './ModelHubDownloads.module.css';

type HistoryFilter = 'all' | 'done' | 'issues';

function historyStatusTone(status: string): string {
  if (status === 'completed' || status === 'patched') return styles.histOk;
  if (status === 'failed') return styles.histDanger;
  if (status === 'cancelled') return styles.histWarn;
  return '';
}

function roleTagTone(roleTag: string): string {
  switch (roleTag.toLowerCase()) {
    case 'engram': return styles.tagEngram;
    case 'draft': return styles.tagDraft;
    case 'vision': return styles.tagVision;
    case 'imatrix': return styles.tagImatrix;
    default: return '';
  }
}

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
  const [sizeSort, setSizeSort] = useState<QueueSizeSort>('default');
  const [recoveryBusy, setRecoveryBusy] = useState(false);
  const [retryAllBusy, setRetryAllBusy] = useState(false);
  const [pane, setPane] = useState<'queue' | 'history'>('queue');
  const [history, setHistory] = useState<DownloadHistoryEntry[]>([]);
  const [historyFilter, setHistoryFilter] = useState<HistoryFilter>('all');
  const [expandedGroups, setExpandedGroups] = useState<Set<string>>(() => new Set());

  const toggleGroup = useCallback((id: string) => {
    setExpandedGroups((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }, []);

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

  const queueItems = useMemo(
    () => groupQueueTasks(activeDownloads, sizeSort),
    [activeDownloads, sizeSort],
  );

  const cycleSizeSort = () => {
    setSizeSort((s) =>
      s === 'default' ? 'size-desc' : s === 'size-desc' ? 'size-asc' : 'default',
    );
  };

  const cycleHistoryFilter = () => {
    setHistoryFilter((f) => (f === 'all' ? 'done' : f === 'done' ? 'issues' : 'all'));
  };

  const filteredHistory = useMemo(() => {
    if (historyFilter === 'all') return history;
    if (historyFilter === 'done') {
      return history.filter((r) => r.status === 'completed' || r.status === 'patched');
    }
    return history.filter((r) => r.status === 'cancelled' || r.status === 'failed');
  }, [history, historyFilter]);

  const historyItems = useMemo(
    () => groupHistoryEntries(filteredHistory),
    [filteredHistory],
  );

  const historyFilterLabel =
    historyFilter === 'done'
      ? `DONE (${filteredHistory.length})`
      : historyFilter === 'issues'
        ? `CXL/ERR (${filteredHistory.length})`
        : `ALL (${history.length})`;

  const sortLabel =
    sizeSort === 'size-desc' ? 'SIZE ↓' : sizeSort === 'size-asc' ? 'SIZE ↑' : 'SIZE';

  return (
    <div className={styles.panel}>
      {actionError && (
        <div className={styles.actionError}>
          {actionError}
        </div>
      )}
      <div className={styles.heading}>
        <span>Download manager</span>
        {activeDownloads.length > 0 && pane === 'queue' && (
          <span
            className={
              haltedDownloads.length === activeDownloads.length
                ? styles.haltedCount
                : styles.activeCount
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
          className={`${styles.tabBtn} value-chip ${pane === 'queue' ? 'value-chip-active' : ''}`}
        >
          QUEUE
        </button>
        <button
          type="button"
          onClick={() => setPane('history')}
          className={`${styles.tabBtn} value-chip ${pane === 'history' ? 'value-chip-active' : ''}`}
        >
          HISTORY
        </button>
        {pane === 'queue' && haltedDownloads.length >= 2 && (
          <button
            type="button"
            onClick={() => { void handleRetryAll(); }}
            disabled={retryAllBusy}
            className={`${styles.tabBtn} value-chip`}
            title="Retry all halted downloads from their on-disk progress"
          >
            {retryAllBusy ? 'RETRYING…' : 'RETRY ALL'}
          </button>
        )}
        {pane === 'queue' && (
          <button
            type="button"
            onClick={cycleSizeSort}
            className={`${styles.tabBtn} ${styles.tabBtnRight} value-chip ${
              sizeSort !== 'default' ? 'value-chip-active' : ''
            }`}
            title="Sort by total size — click to cycle: default (newest) → largest → smallest"
          >
            {sortLabel}
          </button>
        )}
        {pane === 'history' && history.length > 0 && (
          <button
            type="button"
            onClick={cycleHistoryFilter}
            className={`${styles.tabBtn} ${styles.tabBtnRight} value-chip ${
              historyFilter !== 'all' ? 'value-chip-active' : ''
            }`}
            title="Filter history — click to cycle: all → completed → cancelled/failed"
          >
            {historyFilterLabel}
          </button>
        )}
      </div>
      <p className={styles.caption}>
        Models · app updates · engine packs · toolchain
      </p>

      <div className={styles.list}>
        {pane === 'history' ? (
          historyItems.length === 0 ? (
            <div className={styles.emptyText}>
              {history.length === 0 ? 'NO DOWNLOAD HISTORY' : 'NO MATCHING HISTORY'}
            </div>
          ) : (
            historyItems.map((item) => {
              if (item.kind === 'group') {
                const isExpanded = expandedGroups.has(item.id);
                const allDone =
                  item.completedCount === item.totalShards
                  && item.failedCount === 0
                  && item.cancelledCount === 0;
                const pillLabel =
                  item.completedCount > 0
                    ? `${item.completedCount}/${item.totalShards} DONE`
                    : `${item.rows.length}/${item.totalShards}`;
                const sizeLabel = formatTransferSize(item.bytes);
                const ts = formatHistoryTimestamp(item.latestFinishedAt);
                const title = item.hfModelId || item.stem;
                const showStem = Boolean(item.stem && item.stem !== title);

                return (
                  <div key={item.id} className={`${styles.historyCard} ${styles.historyGroup}`}>
                    <button
                      type="button"
                      onClick={() => toggleGroup(item.id)}
                      aria-expanded={isExpanded}
                      className={styles.groupTrigger}
                      title={isExpanded ? 'Collapse shards' : 'Expand shards in this model set'}
                    >
                      <div className={styles.rowBetween}>
                        <span className={styles.rowLeft}>
                          <span className={styles.groupChevron} aria-hidden="true">
                            {isExpanded ? '▾' : '▸'}
                          </span>
                          <span className={styles.historyName} title={title}>
                            {title}
                          </span>
                        </span>
                        <span
                          className={`${styles.tag} ${allDone ? styles.tagDone : styles.tagShard}`}
                          title={`${item.completedCount} completed of ${item.totalShards} shards`}
                        >
                          {pillLabel}
                        </span>
                      </div>
                      {showStem && (
                        <div className={`${styles.historyFile} ${styles.historyFileTruncate}`} title={item.stem}>
                          {item.stem}
                        </div>
                      )}
                      <div className={styles.historyMeta}>
                        <span className={styles.historyMetaTruncate}>
                          {item.failedCount === 0 && item.cancelledCount === 0 ? (
                            <span className={styles.histOk}>completed</span>
                          ) : (
                            <>
                              {item.completedCount > 0 && (
                                <span className={styles.histOk}>{item.completedCount} done</span>
                              )}
                              {item.failedCount > 0 && (
                                <>
                                  {item.completedCount > 0 ? ' · ' : ''}
                                  <span className={styles.histDanger}>{item.failedCount} failed</span>
                                </>
                              )}
                              {item.cancelledCount > 0 && (
                                <>
                                  {item.completedCount > 0 || item.failedCount > 0 ? ' · ' : ''}
                                  <span className={styles.histWarn}>{item.cancelledCount} cancelled</span>
                                </>
                              )}
                            </>
                          )}
                          {item.quantType ? ` · ${item.quantType}` : ''}
                          {ts.short ? (
                            <span className={styles.historyTime} title={ts.full}>
                              {` · ${ts.short}`}
                            </span>
                          ) : null}
                        </span>
                        {sizeLabel && (
                          <span
                            className={styles.historyMetaSize}
                            title={`${item.bytes.toLocaleString()} bytes${
                              item.allBytes !== item.bytes
                                ? ` (${item.allBytes.toLocaleString()} total transferred)`
                                : ''
                            }`}
                          >
                            {sizeLabel}
                          </span>
                        )}
                      </div>
                    </button>

                    {isExpanded && (
                      <div className={styles.groupChildren}>
                        {item.rows.map((row) => {
                          const shard = parseShardBadge(row.file_name);
                          const splitName = splitFileNameTail(row.file_name);
                          const rowSize = formatTransferSize(row.bytes);
                          const rowTs = formatHistoryTimestamp(row.finishedAt);
                          return (
                            <div key={row.id} className={styles.histChild}>
                              <div className={styles.rowBetween}>
                                <span className={`${styles.rowLeft} ${styles.rowLeftWide}`}>
                                  {shard && (
                                    <span className={`${styles.tag} ${styles.tagShard}`}>
                                      {shard.label}
                                    </span>
                                  )}
                                  <span className={`${styles.historyFile} ${styles.fileSplit}`} title={row.file_name}>
                                    <span className={styles.fileSplitHead}>{splitName.head}</span>
                                    {splitName.tail && (
                                      <span className={styles.fileSplitTail}>{splitName.tail}</span>
                                    )}
                                  </span>
                                </span>
                                {rowSize && (
                                  <span
                                    className={`${styles.historyMeta} ${styles.historyMetaNoTop} ${styles.historyMetaSize}`}
                                    title={`${row.bytes.toLocaleString()} bytes`}
                                  >
                                    {rowSize}
                                  </span>
                                )}
                              </div>
                              <div className={styles.historyMeta}>
                                <span className={styles.historyMetaTruncate}>
                                  <span className={historyStatusTone(row.status)}>{row.status}</span>
                                  {rowTs.short ? (
                                    <span className={styles.historyTime} title={rowTs.full}>
                                      {` · ${rowTs.short}`}
                                    </span>
                                  ) : null}
                                </span>
                                <span
                                  className={`${styles.historyKind} ${
                                    row.kind === 'xet-delta' || row.kind === 'header'
                                      ? styles.historyKindHeader
                                      : styles.historyKindFull
                                  }`}
                                >
                                  {row.kind === 'xet-delta' ? 'XET' : row.kind === 'header' ? 'HEADER' : 'FULL'}
                                </span>
                              </div>
                            </div>
                          );
                        })}
                      </div>
                    )}
                  </div>
                );
              }

              const { row } = item;
              const shard = parseShardBadge(row.file_name);
              const roleTag = parseArtifactRoleTag(row.file_name, row.quantType);
              const quantTag = displayQuantTag(row.quantType, roleTag);
              const showFileLine = Boolean(
                row.file_name && row.hfModelId && row.file_name !== row.hfModelId,
              );
              const splitName = showFileLine ? splitFileNameTail(row.file_name) : null;
              const sizeLabel = formatTransferSize(row.bytes);
              const ts = formatHistoryTimestamp(row.finishedAt);
              const statusTone = historyStatusTone(row.status);
              return (
                <div key={row.id} className={styles.historyCard}>
                  <div className={styles.rowBetween}>
                    <span
                      className={styles.historyName}
                      title={row.hfModelId || row.file_name}
                    >
                      {row.hfModelId || row.file_name}
                    </span>
                    <div className={styles.rowRight}>
                      {shard && (
                        <span
                          className={`${styles.tag} ${styles.tagShard}`}
                          title={`Shard ${shard.index} of ${shard.total}`}
                        >
                          {shard.label}
                        </span>
                      )}
                      {roleTag && (
                        <span
                          className={`${styles.tag} ${roleTagTone(roleTag)}`}
                          title={`${roleTag} file`}
                        >
                          {roleTag}
                        </span>
                      )}
                      <span
                        className={`${styles.historyKind} ${
                          row.kind === 'xet-delta' || row.kind === 'header'
                            ? styles.historyKindHeader
                            : styles.historyKindFull
                        }`}
                      >
                        {row.kind === 'xet-delta' ? 'XET' : row.kind === 'header' ? 'HEADER' : 'FULL'}
                      </span>
                    </div>
                  </div>
                  {splitName && (
                    <div className={`${styles.historyFile} ${styles.fileSplit}`} title={row.file_name}>
                      <span className={styles.fileSplitHead}>{splitName.head}</span>
                      {splitName.tail && (
                        <span className={styles.fileSplitTail}>{splitName.tail}</span>
                      )}
                    </div>
                  )}
                  <div className={styles.historyMeta}>
                    <span className={styles.historyMetaTruncate}>
                      <span className={statusTone}>{row.status}</span>
                      {quantTag ? ` · ${quantTag}` : ''}
                      {ts.short ? (
                        <span className={styles.historyTime} title={ts.full}>
                          {` · ${ts.short}`}
                        </span>
                      ) : null}
                    </span>
                    {sizeLabel && (
                      <span
                        className={styles.historyMetaSize}
                        title={`${row.bytes.toLocaleString()} bytes`}
                      >
                        {sizeLabel}
                      </span>
                    )}
                  </div>
                </div>
              );
            })
          )
        ) : queueItems.length === 0 ? (
          <div className={styles.emptyWrap}>
            <div className={`${styles.emptyText} ${styles.emptyTextCompact}`}>
              NO ACTIVE DOWNLOADS
            </div>
            <button
              type="button"
              onClick={handleRecover}
              disabled={recoveryBusy}
              className={styles.recoverBtn}
              title="Reconcile persisted batch manifests with on-disk .part files. Use if a multi-shard download disappeared from the queue after a restart."
            >
              {recoveryBusy ? 'SCANNING...' : 'RECOVER LOST SHARDS'}
            </button>
          </div>
        ) : (
          queueItems.map((item) => {
            if (item.kind === 'group') {
              return (
                <DownloadGroupRow
                  key={item.id}
                  group={item}
                  expanded={expandedGroups.has(item.id)}
                  onToggleExpand={() => toggleGroup(item.id)}
                  onActionError={setActionError}
                  moveBounds={moveBounds}
                />
              );
            }
            const bounds = moveBounds.get(item.task.id);
            return (
              <DownloadProgressRow
                key={item.task.id}
                task={item.task}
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
