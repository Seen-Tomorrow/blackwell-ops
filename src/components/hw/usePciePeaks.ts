import { useEffect, useMemo, useState } from "react";
import type { GpuInfo } from "../../lib/types";

/**
 * Post-load cooldown so NVML's cached PCIe throughput samples (`PCIE_SAMPLE_TTL = 1000 ms`,
 * refreshed at most one GPU per scan) finish draining before peak capture resumes.
 */
export const PCIE_LOAD_SETTLE_MIN_MS = 2500;

/**
 * Session PCIe peak per GPU, kept outside React state.
 *
 * The tiles unmount when the density flips, so the peak cannot live in a tile;
 * and it must keep tracking while the compact density hides the PCIe block,
 * otherwise switching back to full would show an understated "session peak".
 *
 * Peak updates pause while any engine slot is in `LOADING` plus a brief settle
 * window afterwards so H2D model weight transfers do not shadow inference peaks.
 */
const sessionPeaks = new Map<number, { rx: number; tx: number }>();
let loadActive = false;
let settleUntilMs = 0;
let lastKnownGpuCount = 2;

export type PciePeakMap = Record<number, { rx: number; tx: number }>;

export interface PciePeaksState {
  peaks: PciePeakMap;
  paused: boolean;
}

export function pcieLoadSettleMs(gpuCount = lastKnownGpuCount): number {
  return Math.max(PCIE_LOAD_SETTLE_MIN_MS, Math.max(1, gpuCount) * 1000 + 500);
}

/**
 * Synchronizes model-loading state for PCIe peak suppression.
 * Safe to call from app-level `stack-changed` listeners even while `HwMonitor` is unmounted.
 */
export function syncPciePeakLoadState(
  loading: boolean,
  nowMs = Date.now(),
  gpuCount?: number,
): void {
  if (gpuCount != null && gpuCount > 0) {
    lastKnownGpuCount = gpuCount;
  }
  if (loading) {
    loadActive = true;
    settleUntilMs = 0;
  } else if (loadActive) {
    loadActive = false;
    settleUntilMs = nowMs + pcieLoadSettleMs(lastKnownGpuCount);
  }
}

export function resetPciePeaks(): void {
  sessionPeaks.clear();
  loadActive = false;
  settleUntilMs = 0;
  lastKnownGpuCount = 2;
}

export function samplePciePeaks(
  gpus: GpuInfo[],
  nowMs = Date.now(),
): PciePeaksState & { settleRemainingMs: number } {
  if (gpus.length > 0) {
    lastKnownGpuCount = gpus.length;
  }
  const settleRemainingMs = !loadActive && settleUntilMs > nowMs ? settleUntilMs - nowMs : 0;
  const paused = loadActive || settleRemainingMs > 0;

  const peaks: PciePeakMap = {};
  for (const gpu of gpus) {
    const previous = sessionPeaks.get(gpu.index);
    if (paused) {
      if (previous) {
        peaks[gpu.index] = previous;
      }
      continue;
    }
    const base = previous ?? { rx: 0, tx: 0 };
    const next = {
      rx: Math.max(base.rx, gpu.pcie_rx_mib_per_s ?? 0),
      tx: Math.max(base.tx, gpu.pcie_tx_mib_per_s ?? 0),
    };
    sessionPeaks.set(gpu.index, next);
    peaks[gpu.index] = next;
  }
  return { peaks, paused, settleRemainingMs };
}

export function usePciePeaks(gpus: GpuInfo[], modelLoading = false): PciePeaksState {
  const [settleTick, setSettleTick] = useState(0);

  const sampled = useMemo(
    () => samplePciePeaks(gpus),
    [gpus, modelLoading, settleTick],
  );

  useEffect(() => {
    if (modelLoading || sampled.settleRemainingMs <= 0) return;
    const timer = window.setTimeout(
      () => setSettleTick((n) => n + 1),
      sampled.settleRemainingMs + 25,
    );
    return () => window.clearTimeout(timer);
  }, [modelLoading, sampled.settleRemainingMs]);

  return { peaks: sampled.peaks, paused: modelLoading || sampled.paused };
}
