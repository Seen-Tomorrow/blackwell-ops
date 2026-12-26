import { useEffect, useMemo, useRef, useState } from "react";
import type { GpuInfo } from "../../lib/types";
import { HW_PEAK_WINDOW_MS, RollingPeak, minPositiveMs } from "./rollingPeak";

/**
 * Post-load cooldown so NVML's cached PCIe throughput samples (`PCIE_SAMPLE_TTL = 1000 ms`,
 * refreshed at most one GPU per scan) finish draining before peak capture resumes.
 */
export const PCIE_LOAD_SETTLE_MIN_MS = 2500;

/** Rolling hold window before PCIe RX/TX peaks decay back toward live throughput. */
export const PCIE_PEAK_WINDOW_MS = HW_PEAK_WINDOW_MS;

interface GpuPeakChannel {
  rx: RollingPeak;
  tx: RollingPeak;
}

/**
 * Rolling 5-second PCIe peak per GPU, kept outside React state.
 *
 * The tiles unmount when the density flips, so the peak cannot live in a tile;
 * and it must keep tracking while the compact density hides the PCIe block,
 * otherwise switching back to full would briefly lose recent peaks.
 *
 * Peak updates pause while any engine slot is in `LOADING` plus a brief settle
 * window afterwards so H2D model weight transfers do not shadow inference peaks.
 * Outside loads, every peak expires after `PCIE_PEAK_WINDOW_MS` so transient
 * activity never sticks permanently.
 */
const rollingPeaks = new Map<number, GpuPeakChannel>();
let loadActive = false;
let settleUntilMs = 0;
let lastKnownGpuCount = 2;

export type PciePeakMap = Record<number, { rx: number; tx: number }>;

export interface PciePeaksState {
  peaks: PciePeakMap;
  paused: boolean;
}

export interface PcieSampleResult extends PciePeaksState {
  settleRemainingMs: number;
  nextDecayMs: number;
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
  rollingPeaks.clear();
  loadActive = false;
  settleUntilMs = 0;
  lastKnownGpuCount = 2;
}

function getOrCreateChannel(gpuIndex: number): GpuPeakChannel {
  let ch = rollingPeaks.get(gpuIndex);
  if (!ch) {
    ch = {
      rx: new RollingPeak(PCIE_PEAK_WINDOW_MS),
      tx: new RollingPeak(PCIE_PEAK_WINDOW_MS),
    };
    rollingPeaks.set(gpuIndex, ch);
  }
  return ch;
}

export function samplePciePeaks(
  gpus: GpuInfo[],
  nowMs = Date.now(),
  opts?: { recordSamples?: boolean },
): PcieSampleResult {
  if (gpus.length > 0) {
    lastKnownGpuCount = gpus.length;
  }
  const settleRemainingMs = !loadActive && settleUntilMs > nowMs ? settleUntilMs - nowMs : 0;
  const paused = loadActive || settleRemainingMs > 0;
  const recordSamples = opts?.recordSamples !== false;

  const peaks: PciePeakMap = {};
  let nextDecayMs = 0;

  for (const gpu of gpus) {
    const ch = rollingPeaks.get(gpu.index);
    if (paused || !recordSamples) {
      if (!ch) continue;
      ch.rx.prune(nowMs);
      ch.tx.prune(nowMs);
      const rx = ch.rx.current();
      const tx = ch.tx.current();
      if (rx !== undefined || tx !== undefined) {
        peaks[gpu.index] = { rx: rx ?? 0, tx: tx ?? 0 };
        nextDecayMs = minPositiveMs(nextDecayMs, ch.rx.nextDecayMs(nowMs, paused));
        nextDecayMs = minPositiveMs(nextDecayMs, ch.tx.nextDecayMs(nowMs, paused));
      }
      continue;
    }

    const active = ch ?? getOrCreateChannel(gpu.index);
    const rx = active.rx.record(gpu.pcie_rx_mib_per_s ?? 0, nowMs);
    const tx = active.tx.record(gpu.pcie_tx_mib_per_s ?? 0, nowMs);
    peaks[gpu.index] = { rx, tx };
    nextDecayMs = minPositiveMs(nextDecayMs, active.rx.nextDecayMs(nowMs));
    nextDecayMs = minPositiveMs(nextDecayMs, active.tx.nextDecayMs(nowMs));
  }

  return { peaks, paused, settleRemainingMs, nextDecayMs };
}

export function usePciePeaks(gpus: GpuInfo[], modelLoading = false): PciePeaksState {
  const [tick, setTick] = useState(0);
  const lastRecordedGpusRef = useRef<GpuInfo[] | null>(null);
  const wasPausedRef = useRef(false);

  const sampled = useMemo(() => {
    const isNewPoll = gpus !== lastRecordedGpusRef.current;
    return samplePciePeaks(gpus, Date.now(), {
      // Only push live samples when fresh telemetry arrived or pause just ended;
      // expiry timer ticks prune old peaks without re-stamping stale telemetry.
      recordSamples: isNewPoll || wasPausedRef.current,
    });
  }, [gpus, modelLoading, tick]);

  const effectivePaused = modelLoading || sampled.paused;

  useEffect(() => {
    if (!effectivePaused) {
      lastRecordedGpusRef.current = gpus;
    }
    wasPausedRef.current = effectivePaused;
  }, [gpus, effectivePaused]);

  const nextWakeMs = modelLoading
    ? sampled.nextDecayMs
    : minPositiveMs(sampled.settleRemainingMs, sampled.nextDecayMs);

  useEffect(() => {
    if (nextWakeMs <= 0) return;
    const timer = window.setTimeout(
      () => setTick((n) => n + 1),
      nextWakeMs + 25,
    );
    return () => window.clearTimeout(timer);
  }, [nextWakeMs]);

  return { peaks: sampled.peaks, paused: effectivePaused };
}
