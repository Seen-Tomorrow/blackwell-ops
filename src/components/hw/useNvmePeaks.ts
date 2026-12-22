import { useMemo } from "react";
import type { NvmeDriveInfo } from "../../lib/types";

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

const HISTORY_LIMIT = 48;

/**
 * Session NVMe throughput peaks & rolling sparkline history kept outside React state.
 *
 * Mirrors `usePciePeaks`: flipping FULL/COMPACT or toggling the per-drive drawer
 * never drops the recorded session peak or resets the live I/O sparkline.
 */
const drivePeaks = new Map<number, NvmePeak>();
let totalPeak: NvmePeak = { read: 0, write: 0 };
let historyBuf: NvmeTracePoint[] = [];

export function useNvmePeaks(drives: NvmeDriveInfo[]): NvmePeakMap {
  return useMemo(() => {
    let sumRead = 0;
    let sumWrite = 0;
    const byDrive: Record<number, NvmePeak> = {};
    for (const d of drives) {
      const r = Number.isFinite(d.read_mib_per_s) ? Math.max(0, d.read_mib_per_s) : 0;
      const w = Number.isFinite(d.write_mib_per_s) ? Math.max(0, d.write_mib_per_s) : 0;
      sumRead += r;
      sumWrite += w;
      const prev = drivePeaks.get(d.index) ?? { read: 0, write: 0 };
      const next: NvmePeak = {
        read: Math.max(prev.read, r),
        write: Math.max(prev.write, w),
      };
      drivePeaks.set(d.index, next);
      byDrive[d.index] = next;
    }
    totalPeak = {
      read: Math.max(totalPeak.read, sumRead),
      write: Math.max(totalPeak.write, sumWrite),
    };
    if (drives.length > 0) {
      historyBuf = [...historyBuf.slice(-(HISTORY_LIMIT - 1)), { read: sumRead, write: sumWrite }];
    }
    return { total: totalPeak, byDrive, history: historyBuf };
  }, [drives]);
}
