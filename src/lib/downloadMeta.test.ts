import { describe, expect, it } from 'vitest';
import type { DownloadHistoryEntry, DownloadTask } from './types';
import {
  displayQuantTag,
  formatHistoryTimestamp,
  formatTransferSize,
  groupHistoryEntries,
  groupQueueTasks,
  parseArtifactRoleTag,
  parseShardBadge,
  shardSetIdentity,
  splitFileNameTail,
} from './downloadMeta';

function histRow(overrides: Partial<DownloadHistoryEntry>): DownloadHistoryEntry {
  return {
    id: '1',
    hfModelId: 'unsloth/DeepSeek-V4.1-Flash-1214-GGUF',
    file_name: 'DeepSeek-V4.1-Flash-1214-UD-Q2_K_XL-00001-of-00007.gguf',
    quantType: 'Q2_K_XL',
    kind: 'full',
    status: 'completed',
    bytes: 1000,
    finishedAt: 100,
    ...overrides,
  };
}

function queueTask(overrides: Partial<DownloadTask>): DownloadTask {
  return {
    id: '1',
    hfModelId: 'unsloth/DeepSeek-V4.1-Flash-1214-GGUF',
    fileName: 'DeepSeek-V4.1-Flash-1214-UD-Q2_K_XL-00001-of-00007.gguf',
    downloadUrl: 'https://huggingface.co/x',
    totalBytes: 10_000,
    downloadedBytes: 0,
    status: 'queued',
    destPath: 'C:/models/x.gguf',
    speedBps: 0,
    pauseOffset: 0,
    etaSeconds: 0,
    quantType: 'Q2_K_XL',
    priority: 100,
    ...overrides,
  };
}

describe('downloadMeta', () => {
  it('extracts shard index/total from standard and part-prefixed shard names', () => {
    expect(parseShardBadge('DeepSeek-V4.1-Flash-1214-UD-Q2_K_XL-00003-of-00007.gguf')).toEqual({
      index: 3,
      total: 7,
      label: '3/7',
    });
    expect(parseShardBadge('model-part-00002-of-00004.gguf')).toEqual({
      index: 2,
      total: 4,
      label: '2/4',
    });
    expect(parseShardBadge('DeepSeek-V4.1-Flash-1214-engram-Q8_0.gguf_file')).toBeNull();
    expect(parseShardBadge('single-00001-of-00001.gguf')).toBeNull();
  });

  it('detects ENGRAM, VISION, DRAFT, and IMATRIX artifact tags', () => {
    expect(parseArtifactRoleTag('DeepSeek-V4.1-Flash-1214-engram-Q8_0.gguf_file', 'Q8_0')).toBe('ENGRAM');
    expect(parseArtifactRoleTag('Qwen4-35B-A3B-engram-BF16.gguf_file', 'engram')).toBe('ENGRAM');
    expect(parseArtifactRoleTag('mmproj-F16.gguf', 'mmproj-F16')).toBe('VISION');
    expect(parseArtifactRoleTag('dspark-DeepSeek-V4.1-Flash-1214-BF16.gguf', 'BF16')).toBe('DRAFT');
    expect(parseArtifactRoleTag('dflash2-Qwen4-35B-A3B-Q8_0.gguf', 'Q8_0')).toBe('DRAFT');
    expect(parseArtifactRoleTag('mtp-Qwen4-35B-A3B-Q8_0.gguf', 'Q8_0')).toBe('DRAFT');
    expect(parseArtifactRoleTag('DeepSeek-V4.1-Flash-1214-UD-Q2_K_XL-00002-of-00007.gguf', 'Q2_K_XL')).toBeNull();
  });

  it('keeps shard suffix and engram tail intact when splitting long filenames', () => {
    expect(splitFileNameTail('DeepSeek-V4.1-Flash-1214-UD-Q2_K_XL-00007-of-00007.gguf')).toEqual({
      head: 'DeepSeek-V4.1-Flash-1214-UD-Q2_K_XL',
      tail: '-00007-of-00007.gguf',
    });
    expect(splitFileNameTail('DeepSeek-V4.1-Flash-1214-engram-Q8_0.gguf_file')).toEqual({
      head: 'DeepSeek-V4.1-Flash-1214',
      tail: '-engram-Q8_0.gguf_file',
    });
    expect(splitFileNameTail('mmproj-F16.gguf')).toEqual({
      head: 'mmproj-F16.gguf',
      tail: '',
    });
  });

  it('formats transfer sizes in human-readable GB/MB/KB', () => {
    expect(formatTransferSize(208_902_215_392)).toBe('194.6 GB');
    expect(formatTransferSize(49_896_202_912)).toBe('46.5 GB');
    expect(formatTransferSize(67_834_268)).toBe('64.7 MB');
    expect(formatTransferSize(5_782_365)).toBe('5.5 MB');
    expect(formatTransferSize(0)).toBe('');
  });

  it('suppresses redundant quant tags when the role pill already names them', () => {
    expect(displayQuantTag('Q8_0', 'ENGRAM')).toBe('Q8_0');
    expect(displayQuantTag('engram', 'ENGRAM')).toBe('');
    expect(displayQuantTag('mmproj', 'VISION')).toBe('');
    expect(displayQuantTag('mmproj-F16', 'VISION')).toBe('mmproj-F16');
  });

  it('formats unix timestamps cleanly and tolerates zero', () => {
    expect(formatHistoryTimestamp(0)).toEqual({ short: '', full: '' });
    const ts = formatHistoryTimestamp(1797687321);
    expect(ts.short).toMatch(/^[A-Z][a-z]{2} \d{1,2} \d{2}:\d{2}$/);
    expect(ts.full.length).toBeGreaterThan(0);
  });

  it('derives shard set identity only for multi-shard filenames', () => {
    expect(
      shardSetIdentity(
        'unsloth/DeepSeek-V4.1-Flash-1214-GGUF',
        'DeepSeek-V4.1-Flash-1214-UD-Q2_K_XL-00005-of-00007.gguf',
      ),
    ).toEqual({
      key: 'unsloth/deepseek-v4.1-flash-1214-gguf|deepseek-v4.1-flash-1214-ud-q2_k_xl|7',
      stem: 'DeepSeek-V4.1-Flash-1214-UD-Q2_K_XL',
      index: 5,
      total: 7,
    });
    expect(
      shardSetIdentity(
        'unsloth/DeepSeek-V4.1-Flash-1214-GGUF',
        'DeepSeek-V4.1-Flash-1214-engram-Q8_0.gguf_file',
      ),
    ).toBeNull();
  });

  it('groups history shards by run without merging separate historical attempts or companions', () => {
    // Mirrors real history (newest first): Dec 19 run (1..6 done + 7 cxl, with engram interleaved),
    // followed by an earlier Dec 18 aborted run (1 done + 7 cxl).
    const rows: DownloadHistoryEntry[] = [
      histRow({ id: 'd19-7', file_name: 'DeepSeek-V4.1-Flash-1214-UD-Q2_K_XL-00007-of-00007.gguf', status: 'cancelled', bytes: 67_000_000, finishedAt: 900 }),
      histRow({ id: 'd19-eng', file_name: 'DeepSeek-V4.1-Flash-1214-engram-Q8_0.gguf_file', quantType: 'Q8_0', status: 'completed', bytes: 208_000_000_000, finishedAt: 850 }),
      histRow({ id: 'd19-5', file_name: 'DeepSeek-V4.1-Flash-1214-UD-Q2_K_XL-00005-of-00007.gguf', status: 'completed', bytes: 50_000_000_000, finishedAt: 800 }),
      histRow({ id: 'd19-1', file_name: 'DeepSeek-V4.1-Flash-1214-UD-Q2_K_XL-00001-of-00007.gguf', status: 'completed', bytes: 5_000_000, finishedAt: 700 }),
      histRow({ id: 'd18-mm', file_name: 'mmproj-F16.gguf', quantType: 'mmproj-F16', status: 'completed', bytes: 970_000_000, finishedAt: 300 }),
      histRow({ id: 'd18-7', file_name: 'DeepSeek-V4.1-Flash-1214-UD-Q2_K_XL-00007-of-00007.gguf', status: 'cancelled', bytes: 0, finishedAt: 200 }),
      histRow({ id: 'd18-1', file_name: 'DeepSeek-V4.1-Flash-1214-UD-Q2_K_XL-00001-of-00007.gguf', status: 'completed', bytes: 5_000_000, finishedAt: 100 }),
    ];

    const grouped = groupHistoryEntries(rows);
    expect(grouped).toHaveLength(4);

    // 1. Latest run anchored at top, shards ordered 1, 5, 7, bytes = completed shards only.
    expect(grouped[0].kind).toBe('group');
    if (grouped[0].kind === 'group') {
      expect(grouped[0].rows.map((r) => r.id)).toEqual(['d19-1', 'd19-5', 'd19-7']);
      expect(grouped[0].completedCount).toBe(2);
      expect(grouped[0].cancelledCount).toBe(1);
      expect(grouped[0].bytes).toBe(50_005_000_000);
      expect(grouped[0].latestFinishedAt).toBe(900);
    }

    // 2. Interleaved Engram stays standalone.
    expect(grouped[1].kind).toBe('single');
    if (grouped[1].kind === 'single') expect(grouped[1].row.id).toBe('d19-eng');

    // 3. Vision projector stays standalone.
    expect(grouped[2].kind).toBe('single');
    if (grouped[2].kind === 'single') expect(grouped[2].row.id).toBe('d18-mm');

    // 4. Earlier Dec 18 attempt becomes its own group (triggered when shard 7 repeated).
    expect(grouped[3].kind).toBe('group');
    if (grouped[3].kind === 'group') {
      expect(grouped[3].rows.map((r) => r.id)).toEqual(['d18-1', 'd18-7']);
      expect(grouped[3].completedCount).toBe(1);
      expect(grouped[3].cancelledCount).toBe(1);
      expect(grouped[3].bytes).toBe(5_000_000);
    }
  });

  it('unwraps a single-shard history entry instead of creating a 1-item group', () => {
    const grouped = groupHistoryEntries([
      histRow({ id: 'only-7', file_name: 'DeepSeek-V4.1-Flash-1214-UD-Q2_K_XL-00007-of-00007.gguf' }),
    ]);
    expect(grouped).toHaveLength(1);
    expect(grouped[0].kind).toBe('single');
  });

  it('groups queue shards with aggregate bytes, speed, ETA, and status ordering', () => {
    const tasks: DownloadTask[] = [
      queueTask({ id: 't3', fileName: 'Model-Q4-00003-of-00004.gguf', status: 'queued', totalBytes: 1000, downloadedBytes: 0, priority: 100 }),
      queueTask({ id: 't1', fileName: 'Model-Q4-00001-of-00004.gguf', status: 'downloading', totalBytes: 1000, downloadedBytes: 500, speedBps: 250, priority: 100 }),
      queueTask({ id: 't2', fileName: 'Model-Q4-00002-of-00004.gguf', status: 'paused', totalBytes: 1000, downloadedBytes: 250, priority: 100 }),
      queueTask({ id: 'eng', fileName: 'Model-engram-Q8_0.gguf_file', status: 'queued', totalBytes: 5000, downloadedBytes: 0, priority: 50 }),
    ];

    const byDefault = groupQueueTasks(tasks, 'default');
    expect(byDefault).toHaveLength(2);
    expect(byDefault[0].kind).toBe('group');
    if (byDefault[0].kind === 'group') {
      expect(byDefault[0].tasks.map((t) => t.id)).toEqual(['t1', 't2', 't3']);
      expect(byDefault[0].aggregateStatus).toBe('downloading');
      expect(byDefault[0].downloadedBytes).toBe(750);
      expect(byDefault[0].totalBytes).toBe(3000);
      expect(byDefault[0].speedBps).toBe(250);
      expect(byDefault[0].etaSeconds).toBe(9);
      expect(byDefault[0].activeCount).toBe(1);
      expect(byDefault[0].queuedCount).toBe(1);
      expect(byDefault[0].pausedCount).toBe(1);
    }
    expect(byDefault[1].kind).toBe('single');

    // Size descending puts the 5000 B engram ahead of the 3000 B shard group.
    const bySizeDesc = groupQueueTasks(tasks, 'size-desc');
    expect(bySizeDesc[0].kind).toBe('single');
    expect(bySizeDesc[1].kind).toBe('group');
  });
});
