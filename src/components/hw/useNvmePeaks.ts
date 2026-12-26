import { useEffect, useMemo, useRef, useState } from "react";
import type { NvmeDriveInfo } from "../../lib/types";
import { HW_PEAK_WINDOW_MS, RollingPeak, minPositiveMs } from "./rollingPeak";

export interface NvmePeak {
  read: number;
  write: number;
}

export interface NvmeTracePoint {
  read: number;
  write: number;
}

export interface NvmePeakMap {
  total: NvmePeak;
  byDrive: Record<number, NvmePeak>;
  history: NvmeTracePoint[];
}

export interface NvmeSampleResult extends NvmePeakMap {
  nextDecayMs: number;
}

export const NVME_PEAK_WINDOW_MS = HW_PEAK_WINDOW_MS;
const HISTORY_LIMIT = 48;

interface DrivePeakChannel {
  read: RollingPeak;
  write: RollingPeak;
}

/**
 * Rolling 5-second NVMe throughput peaks & sparkline history kept outside React state.
 *
 * Mirrors `usePciePeaks`: flipping FULL/COMPACT or toggling the per-drive drawer
 * preserves recent peaks and the live I/O sparkline, while peaks decay after
 * `NVME_PEAK_WINDOW_MS` so transient bursts do not stick permanently.
 */
const driveChannels = new Map<number, DrivePeakChannel>();
const totalChannel: DrivePeakChannel = {
  read: new RollingPeak(NVME_PEAK_WINDOW_MS),
  write: new RollingPeak(NVME_PEAK_WINDOW_MS),
};
let historyBuf: NvmeTracePoint[] = [];

function getOrCreateDriveChannel(index: number): DrivePeakChannel {
  let ch = driveChannels.get(index);
  if (!ch) {
    ch = {
      read: new RollingPeak(NVME_PEAK_WINDOW_MS),
      write: new RollingPeak(NVME_PEAK_WINDOW_MS),
    };
    driveChannels.set(index, ch);
  }
  return ch;
}

export function resetNvmePeaks(): void {
  driveChannels.clear();
  totalChannel.read.clear();
  totalChannel.write.clear();
  historyBuf = [];
}

export function sampleNvmePeaks(
  drives: NvmeDriveInfo[],
  nowMs = Date.now(),
  opts?: { recordSamples?: boolean },
): NvmeSampleResult {
  const recordSamples = opts?.recordSamples !== false;
  let sumRead = 0;
  let sumWrite = 0;
  const byDrive: Record<number, NvmePeak> = {};
  let nextDecayMs = 0;

  if (!recordSamples) {
    for (const d of drives) {
      const ch = driveChannels.get(d.index);
      if (!ch) {
        byDrive[d.index] = { read: 0, write: 0 };
        continue;
      }
      ch.read.prune(nowMs);
      ch.write.prune(nowMs);
      byDrive[d.index] = {
        read: ch.read.current() ?? 0,
        write: ch.write.current() ?? 0,
      };
      nextDecayMs = minPositiveMs(nextDecayMs, ch.read.nextDecayMs(nowMs));
      nextDecayMs = minPositiveMs(nextDecayMs, ch.write.nextDecayMs(nowMs));
    }
    totalChannel.read.prune(nowMs);
    totalChannel.write.prune(nowMs);
    nextDecayMs = minPositiveMs(nextDecayMs, totalChannel.read.nextDecayMs(nowMs));
    nextDecayMs = minPositiveMs(nextDecayMs, totalChannel.write.nextDecayMs(nowMs));
    return {
      total: {
        read: totalChannel.read.current() ?? 0,
        write: totalChannel.write.current() ?? 0,
      },
      byDrive,
      history: historyBuf,
      nextDecayMs,
    };
  }

  for (const d of drives) {
    const r = Number.isFinite(d.read_mib_per_s) ? Math.max(0, d.read_mib_per_s) : 0;
    const w = Number.isFinite(d.write_mib_per_s) ? Math.max(0, d.write_mib_per_s) : 0;
    sumRead += r;
    sumWrite += w;
    const ch = getOrCreateDriveChannel(d.index);
    const read = ch.read.record(r, nowMs);
    const write = ch.write.record(w, nowMs);
    byDrive[d.index] = { read, write };
    nextDecayMs = minPositiveMs(nextDecayMs, ch.read.nextDecayMs(nowMs));
    nextDecayMs = minPositiveMs(nextDecayMs, ch.write.nextDecayMs(nowMs));
  }

  const total: NvmePeak =
    drives.length > 0
      ? {
          read: totalChannel.read.record(sumRead, nowMs),
          write: totalChannel.write.record(sumWrite, nowMs),
        }
      : (() => {
          totalChannel.read.prune(nowMs);
          totalChannel.write.prune(nowMs);
          return {
            read: totalChannel.read.current() ?? 0,
            write: totalChannel.write.current() ?? 0,
          };
        })();

  nextDecayMs = minPositiveMs(
    nextDecayMs,
    totalChannel.read.nextDecayMs(nowMs, drives.length === 0),
  );
  nextDecayMs = minPositiveMs(
    nextDecayMs,
    totalChannel.write.nextDecayMs(nowMs, drives.length === 0),
  );

  if (drives.length > 0) {
    historyBuf = [...historyBuf.slice(-(HISTORY_LIMIT - 1)), { read: sumRead, write: sumWrite }];
  }

  return { total, byDrive, history: historyBuf, nextDecayMs };
}

export function useNvmePeaks(drives: NvmeDriveInfo[]): NvmePeakMap {
  const [tick, setTick] = useState(0);
  const lastRecordedDrivesRef = useRef<NvmeDriveInfo[] | null>(null);

  const sampled = useMemo(() => {
    const isNewPoll = drives !== lastRecordedDrivesRef.current;
    return sampleNvmePeaks(drives, Date.now(), {
      recordSamples: isNewPoll,
    });
  }, [drives, tick]);

  useEffect(() => {
    lastRecordedDrivesRef.current = drives;
  }, [drives]);

  useEffect(() => {
    if (sampled.nextDecayMs <= 0) return;
    const timer = window.setTimeout(
      () => setTick((n) => n + 1),
      sampled.nextDecayMs + 25,
    );
    return () => window.clearTimeout(timer);
  }, [sampled.nextDecayMs]);

  return {
    total: sampled.total,
    byDrive: sampled.byDrive,
    history: sampled.history,
  };
}
