import type { DownloadHistoryEntry, DownloadStatus, DownloadTask } from './types';
import { isHaltedDownload, queueStatusRank } from './downloadQueue';

export interface ShardBadge {
  index: number;
  total: number;
  /** Compact `3/7` label shown on Queue and History cards. */
  label: string;
}

export interface ShardSetIdentity {
  /** Normalized set key: `<hfModelId>|<stem>|<total>`. */
  key: string;
  /** Filename without the `-0000i-of-0000N.gguf` suffix. */
  stem: string;
  index: number;
  total: number;
}

export type ArtifactRoleTag = 'ENGRAM' | 'VISION' | 'DRAFT' | 'IMATRIX';

const SHARD_RE = /-(?:part-)?0*(\d+)-of-0*(\d+)(?:\.[^./\\]+)?$/i;

/**
 * Parse `-00003-of-00007.gguf` (or `-part-00003-of-00007.gguf`) from a download filename.
 */
export function parseShardBadge(fileName?: string | null): ShardBadge | null {
  if (!fileName) return null;
  const leaf = fileName.split(/[\\/]/).pop() ?? fileName;
  const m = leaf.match(SHARD_RE);
  if (!m) return null;
  const index = Number.parseInt(m[1], 10);
  const total = Number.parseInt(m[2], 10);
  if (!Number.isFinite(index) || !Number.isFinite(total) || index <= 0 || total <= 1 || index > total) {
    return null;
  }
  return { index, total, label: `${index}/${total}` };
}

/**
 * Derive a sharded model set's identity from repo id + shard filename so shards of the
 * same quant pack group together in Queue and History while companion files (Engram,
 * Draft, Vision) stay separate.
 */
export function shardSetIdentity(
  hfModelId?: string | null,
  fileName?: string | null,
): ShardSetIdentity | null {
  if (!fileName) return null;
  const leaf = fileName.split(/[\\/]/).pop() ?? fileName;
  const m = leaf.match(SHARD_RE);
  if (!m || m.index == null) return null;
  const index = Number.parseInt(m[1], 10);
  const total = Number.parseInt(m[2], 10);
  if (!Number.isFinite(index) || !Number.isFinite(total) || index <= 0 || total <= 1 || index > total) {
    return null;
  }
  const stem = leaf.slice(0, m.index).replace(/[-_.\s]+$/, '') || leaf;
  const repo = (hfModelId ?? '').trim().toLowerCase();
  return {
    key: `${repo}|${stem.toLowerCase()}|${total}`,
    stem,
    index,
    total,
  };
}

/**
 * Identify non-main artifact roles from the downloaded filename / quant tag so History
 * and Queue cards clearly distinguish Engram tables, vision projectors, and draft heads
 * from model-weight shards.
 */
export function parseArtifactRoleTag(
  fileName?: string | null,
  quantType?: string | null,
): ArtifactRoleTag | null {
  const leaf = (fileName?.split(/[\\/]/).pop() ?? '').toLowerCase();
  const quant = (quantType ?? '').trim().toLowerCase();
  if (!leaf && !quant) return null;

  if (leaf.includes('mmproj') || quant.startsWith('mmproj')) return 'VISION';
  if (leaf.includes('imatrix') || quant.includes('imatrix')) return 'IMATRIX';
  if (
    leaf.endsWith('.gguf_file')
    || /(?:^|[-_.])(?:engram|ple)(?:[-_.]|$)/.test(leaf)
    || quant === 'engram'
    || quant === 'ple'
  ) {
    return 'ENGRAM';
  }
  if (
    /(?:^|[-_.])(?:dspark|dflash2?|eagle3?|lilicorr|mtp)(?:[-_.]|$)/.test(leaf)
    || quant === 'draft'
  ) {
    return 'DRAFT';
  }
  return null;
}

/**
 * Split a long filename into a truncatable head and a fixed tail so narrow panes
 * (`~320px`) keep the distinguishing suffix (`-00003-of-00007.gguf`, `-engram-Q8_0.gguf_file`)
 * visible instead of clipping it behind an ellipsis.
 */
export function splitFileNameTail(fileName: string): { head: string; tail: string } {
  const leaf = fileName.split(/[\\/]/).pop() ?? fileName;
  if (leaf.length <= 26) {
    return { head: leaf, tail: '' };
  }

  const shardMatch = leaf.match(SHARD_RE);
  if (shardMatch && shardMatch.index != null && shardMatch.index > 0) {
    return {
      head: leaf.slice(0, shardMatch.index),
      tail: leaf.slice(shardMatch.index),
    };
  }

  const engramIdx = leaf.search(/[-_](?:engram|ple|mmproj|dspark|dflash2?|mtp)[-_]/i);
  if (engramIdx > 0 && leaf.length - engramIdx <= 28) {
    return {
      head: leaf.slice(0, engramIdx),
      tail: leaf.slice(engramIdx),
    };
  }

  const tailLen = 18;
  return {
    head: leaf.slice(0, leaf.length - tailLen),
    tail: leaf.slice(leaf.length - tailLen),
  };
}

/**
 * Binary GiB / MiB / KiB size readout matching `DownloadProgressRow` and the model
 * catalog (`calc_size_str_from_bytes`), avoiding unreadably large MB numbers like `199224.68 MB`.
 */
export function formatTransferSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '';
  const gib = bytes / (1024 * 1024 * 1024);
  if (gib >= 1) return `${gib.toFixed(1)} GB`;
  const mib = bytes / (1024 * 1024);
  if (mib >= 1) return `${mib.toFixed(1)} MB`;
  const kib = bytes / 1024;
  if (kib >= 1) return `${Math.round(kib)} KB`;
  return `${Math.round(bytes)} B`;
}

const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

/** Compact `Dec 19 14:33` stamp + full locale tooltip for a Unix-seconds timestamp. */
export function formatHistoryTimestamp(unixSec?: number | null): { short: string; full: string } {
  if (!unixSec || !Number.isFinite(unixSec) || unixSec <= 0) {
    return { short: '', full: '' };
  }
  const d = new Date(unixSec * 1000);
  if (Number.isNaN(d.getTime())) {
    return { short: '', full: '' };
  }
  const mon = MONTHS[d.getMonth()] ?? '';
  const day = d.getDate();
  const hh = String(d.getHours()).padStart(2, '0');
  const mm = String(d.getMinutes()).padStart(2, '0');
  return {
    short: `${mon} ${day} ${hh}:${mm}`,
    full: d.toLocaleString(),
  };
}

/** Avoid echoing `engram` right beside an `ENGRAM` pill or `mmproj` beside `VISION`. */
export function displayQuantTag(
  quantType?: string | null,
  roleTag?: ArtifactRoleTag | null,
): string {
  const q = (quantType ?? '').trim();
  if (!q) return '';
  const lower = q.toLowerCase();
  if (roleTag === 'ENGRAM' && (lower === 'engram' || lower === 'ple')) return '';
  if (roleTag === 'VISION' && lower === 'mmproj') return '';
  if (roleTag === 'DRAFT' && lower === 'draft') return '';
  return q;
}

export interface HistoryGroup {
  kind: 'group';
  id: string;
  setKey: string;
  hfModelId: string;
  stem: string;
  quantType: string;
  totalShards: number;
  /** Ordered ascending by shard index (`1/7..7/7`). */
  rows: DownloadHistoryEntry[];
  completedCount: number;
  failedCount: number;
  cancelledCount: number;
  /** Sum of completed/patched bytes when any finished, else total transferred bytes. */
  bytes: number;
  /** Total transferred bytes across all rows in this group (including failed/cancelled). */
  allBytes: number;
  latestFinishedAt: number;
}

export type HistoryListItem =
  | { kind: 'single'; row: DownloadHistoryEntry }
  | HistoryGroup;

/**
 * Group sharded model downloads in History (newest-first input) by set key, anchored at
 * each run's newest entry. When a shard index repeats further back in time, a separate
 * historical group starts so earlier attempts never merge into or double-count the latest run.
 * Singleton groups unwrap back into plain single rows.
 */
export function groupHistoryEntries(rows: DownloadHistoryEntry[]): HistoryListItem[] {
  interface Acc {
    setKey: string;
    hfModelId: string;
    stem: string;
    totalShards: number;
    rows: Array<{ row: DownloadHistoryEntry; index: number }>;
    seenIndices: Set<number>;
  }

  const slots: Array<{ kind: 'single'; row: DownloadHistoryEntry } | { kind: 'acc'; acc: Acc }> = [];
  const activeByKey = new Map<string, Acc>();

  for (const row of rows) {
    const ident = shardSetIdentity(row.hfModelId, row.file_name);
    if (!ident) {
      slots.push({ kind: 'single', row });
      continue;
    }
    const existing = activeByKey.get(ident.key);
    if (existing && !existing.seenIndices.has(ident.index)) {
      existing.rows.push({ row, index: ident.index });
      existing.seenIndices.add(ident.index);
    } else {
      const acc: Acc = {
        setKey: ident.key,
        hfModelId: row.hfModelId,
        stem: ident.stem,
        totalShards: ident.total,
        rows: [{ row, index: ident.index }],
        seenIndices: new Set([ident.index]),
      };
      activeByKey.set(ident.key, acc);
      slots.push({ kind: 'acc', acc });
    }
  }

  return slots.map((slot): HistoryListItem => {
    if (slot.kind === 'single') return slot;
    const { acc } = slot;
    if (acc.rows.length === 1) {
      return { kind: 'single', row: acc.rows[0].row };
    }
    const sortedRows = [...acc.rows]
      .sort((a, b) => a.index - b.index || b.row.finishedAt - a.row.finishedAt)
      .map((x) => x.row);

    let completedCount = 0;
    let failedCount = 0;
    let cancelledCount = 0;
    let completedBytes = 0;
    let allBytes = 0;
    let latestFinishedAt = 0;
    let quantType = '';

    for (const r of sortedRows) {
      allBytes += r.bytes || 0;
      if (r.finishedAt > latestFinishedAt) latestFinishedAt = r.finishedAt;
      if (!quantType && r.quantType) quantType = r.quantType;
      if (r.status === 'completed' || r.status === 'patched') {
        completedCount += 1;
        completedBytes += r.bytes || 0;
      } else if (r.status === 'failed') {
        failedCount += 1;
      } else if (r.status === 'cancelled') {
        cancelledCount += 1;
      }
    }

    return {
      kind: 'group',
      id: `${acc.setKey}:${latestFinishedAt}:${sortedRows[0].id}`,
      setKey: acc.setKey,
      hfModelId: acc.hfModelId,
      stem: acc.stem,
      quantType,
      totalShards: acc.totalShards,
      rows: sortedRows,
      completedCount,
      failedCount,
      cancelledCount,
      bytes: completedCount > 0 ? completedBytes : allBytes,
      allBytes,
      latestFinishedAt,
    };
  });
}

export type QueueSizeSort = 'default' | 'size-desc' | 'size-asc';

export interface QueueGroup {
  kind: 'group';
  id: string;
  setKey: string;
  hfModelId: string;
  stem: string;
  quantType: string;
  totalShards: number;
  /** Ordered ascending by shard index (`1/7..7/7`). */
  tasks: DownloadTask[];
  downloadedBytes: number;
  totalBytes: number;
  speedBps: number;
  etaSeconds: number;
  activeCount: number;
  haltedCount: number;
  queuedCount: number;
  pausedCount: number;
  aggregateStatus: DownloadStatus;
  firstError?: string;
  minRank: number;
  minPriority: number;
  minId: string;
}

export type QueueListItem =
  | { kind: 'single'; task: DownloadTask }
  | QueueGroup;

/**
 * Group active queue tasks that belong to the same sharded model set (`>= 2` shards
 * currently in the queue), and sort groups alongside single-file downloads using the
 * selected sort mode (execution/attention order or aggregate size).
 */
export function groupQueueTasks(
  tasks: DownloadTask[],
  sizeSort: QueueSizeSort,
): QueueListItem[] {
  const buckets = new Map<string, { ident: ShardSetIdentity; items: Array<{ task: DownloadTask; index: number }> }>();
  const singles: QueueListItem[] = [];

  for (const task of tasks) {
    const ident = shardSetIdentity(task.hfModelId, task.fileName);
    if (!ident) {
      singles.push({ kind: 'single', task });
      continue;
    }
    const existing = buckets.get(ident.key);
    if (existing) {
      existing.items.push({ task, index: ident.index });
    } else {
      buckets.set(ident.key, { ident, items: [{ task, index: ident.index }] });
    }
  }

  const out: QueueListItem[] = [...singles];
  for (const { ident, items } of buckets.values()) {
    if (items.length === 1) {
      out.push({ kind: 'single', task: items[0].task });
      continue;
    }
    const sortedTasks = [...items]
      .sort((a, b) => a.index - b.index || (a.task.id < b.task.id ? -1 : a.task.id > b.task.id ? 1 : 0))
      .map((x) => x.task);

    let downloadedBytes = 0;
    let totalBytes = 0;
    let speedBps = 0;
    let activeCount = 0;
    let haltedCount = 0;
    let queuedCount = 0;
    let pausedCount = 0;
    let hasDownloading = false;
    let hasScanning = false;
    let firstError: string | undefined;
    let quantType = '';
    let minRank = Infinity;
    let minPriority = Infinity;
    let minId = sortedTasks[0].id;

    for (const t of sortedTasks) {
      downloadedBytes += t.downloadedBytes || 0;
      totalBytes += t.totalBytes || 0;
      if (t.status === 'downloading') {
        hasDownloading = true;
        activeCount += 1;
        speedBps += t.speedBps || 0;
      } else if (t.status === 'scanning') {
        hasScanning = true;
        activeCount += 1;
      } else if (isHaltedDownload(t)) {
        haltedCount += 1;
        if (!firstError && t.error) firstError = t.error;
      } else if (t.status === 'queued') {
        queuedCount += 1;
      } else if (t.status === 'paused') {
        pausedCount += 1;
      }
      if (!quantType && t.quantType) quantType = t.quantType;
      const r = queueStatusRank(t.status);
      if (r < minRank) minRank = r;
      const p = t.priority ?? 100;
      if (p < minPriority) minPriority = p;
      if (t.id < minId) minId = t.id;
    }

    const aggregateStatus: DownloadStatus = hasDownloading
      ? 'downloading'
      : hasScanning
        ? 'scanning'
        : haltedCount > 0
          ? 'failed'
          : queuedCount > 0
            ? 'queued'
            : 'paused';

    const remaining = Math.max(0, totalBytes - downloadedBytes);
    const etaSeconds = speedBps > 0 ? Math.round(remaining / speedBps) : 0;

    out.push({
      kind: 'group',
      id: `qgrp:${ident.key}`,
      setKey: ident.key,
      hfModelId: sortedTasks[0].hfModelId,
      stem: ident.stem,
      quantType,
      totalShards: ident.total,
      tasks: sortedTasks,
      downloadedBytes,
      totalBytes,
      speedBps,
      etaSeconds,
      activeCount,
      haltedCount,
      queuedCount,
      pausedCount,
      aggregateStatus,
      firstError,
      minRank,
      minPriority,
      minId,
    });
  }

  const itemMeta = (item: QueueListItem) =>
    item.kind === 'group'
      ? {
          rank: item.minRank,
          priority: item.minPriority,
          id: item.minId,
          totalBytes: item.totalBytes,
        }
      : {
          rank: queueStatusRank(item.task.status),
          priority: item.task.priority ?? 100,
          id: item.task.id,
          totalBytes: item.task.totalBytes || 0,
        };

  return out.sort((a, b) => {
    const ma = itemMeta(a);
    const mb = itemMeta(b);
    if (sizeSort === 'default') {
      if (ma.rank !== mb.rank) return ma.rank - mb.rank;
      if (ma.rank <= 1) return ma.id < mb.id ? -1 : ma.id > mb.id ? 1 : 0;
      if (ma.priority !== mb.priority) return ma.priority - mb.priority;
      return ma.id < mb.id ? -1 : ma.id > mb.id ? 1 : 0;
    }
    const mul = sizeSort === 'size-desc' ? -1 : 1;
    if (ma.totalBytes !== mb.totalBytes) return (ma.totalBytes - mb.totalBytes) * mul;
    return ma.id < mb.id ? -1 : ma.id > mb.id ? 1 : 0;
  });
}
