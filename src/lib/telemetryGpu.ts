import type { GpuInfo, VramManifest } from "./types";

function bucketGpuMib(mib: number, bucketMib: number): number {
  if (bucketMib <= 0) return mib;
  return Math.round(mib / bucketMib);
}

/**
 * Skip React state churn when NVML noise is within bucket/tolerance.
 *
 * This is the **background** gate (catalog / forecast / idle tabs). The HW monitor's fast
 * tier deliberately bypasses it: there the display is the product, and any threshold here
 * shows up as "the monitor only updates 2-4 times a second" no matter how fast it polls.
 */
export function gpuScanSnapshotEqual(
  prev: GpuInfo[],
  next: GpuInfo[],
  vramBucketMib: number,
): boolean {
  if (prev.length !== next.length) return false;
  for (let i = 0; i < prev.length; i++) {
    const a = prev[i];
    const b = next[i];
    if (a.index !== b.index || a.name !== b.name) return false;
    if (a.memory_total !== b.memory_total) return false;
    if (a.memory_total_manufactured !== b.memory_total_manufactured) return false;
    if (bucketGpuMib(a.memory_used, vramBucketMib) !== bucketGpuMib(b.memory_used, vramBucketMib)) {
      return false;
    }
    if (bucketGpuMib(a.memory_free, vramBucketMib) !== bucketGpuMib(b.memory_free, vramBucketMib)) {
      return false;
    }
    if (Math.abs(a.temperature_gpu - b.temperature_gpu) > 2) return false;
    const hotA = a.temperature_hot_spot ?? -1;
    const hotB = b.temperature_hot_spot ?? -1;
    if (hotA >= 0 && hotB >= 0 && Math.abs(hotA - hotB) > 2) return false;
    if (Math.round(a.power_draw) !== Math.round(b.power_draw)) return false;
    if (Math.abs(a.utilization_gpu - b.utilization_gpu) > 2) return false;
    if (Math.abs(a.utilization_memory - b.utilization_memory) > 2) return false;
    // PCIe has no other trigger: without these the tile only re-rendered when util/mem/power
    // moved, so a throughput-only spike was dropped before the peak tracker saw it.
    if (Math.round(a.pcie_rx_mib_per_s ?? 0) !== Math.round(b.pcie_rx_mib_per_s ?? 0)) return false;
    if (Math.round(a.pcie_tx_mib_per_s ?? 0) !== Math.round(b.pcie_tx_mib_per_s ?? 0)) return false;
    if (a.pcie_gen !== b.pcie_gen || a.pcie_width !== b.pcie_width) return false;
    // Memory clock and throttle reasons describe the thermal/power state; a 100 MHz bucket
    // keeps the row responsive without a render per MHz of drift.
    if (Math.round((a.core_clock_mhz ?? 0) / 100) !== Math.round((b.core_clock_mhz ?? 0) / 100)) return false;
    if (Math.round((a.mem_clock_mhz ?? 0) / 100) !== Math.round((b.mem_clock_mhz ?? 0) / 100)) return false;
    if (a.throttle_reasons !== b.throttle_reasons) return false;
  }
  return true;
}

export function gpuMemoryBucketKey(gpus: GpuInfo[], bucketMib: number): string {
  if (gpus.length === 0) return "0";
  return gpus.map((g) => bucketGpuMib(g.memory_used, bucketMib)).join(",");
}

/** Manufactured-GB fingerprint for LEARNED keys — not GPU index / arch. */
export function vramTopoTag(gpus: GpuInfo[], device: unknown): string {
  const raw = String(device ?? "GPU-0");
  const idxs = raw
    .split(/[/+,|]/)
    .map((s) => parseInt(s.replace(/\D/g, ""), 10))
    .filter((n) => !Number.isNaN(n));
  const use = idxs.length > 0 ? idxs : [0];
  const gbs = [
    ...new Set(
      use.map((i) => {
        const g = gpus.find((x) => x.index === i) ?? gpus[i];
        const mib = g?.memory_total_manufactured || g?.memory_total || 0;
        return Math.round(mib / 1024);
      }).filter((n) => n > 0),
    ),
  ].sort((a, b) => a - b);
  return gbs.join("+");
}
/** Skip manifest state replace when scenario output is unchanged for UI. */
export function vramManifestSnapshotEqual(
  prev: VramManifest | null,
  next: VramManifest | null,
): boolean {
  if (prev === next) return true;
  if (!prev || !next) return false;
  if (
    prev.scenario !== next.scenario
    || prev.fits !== next.fits
    || prev.recommendation !== next.recommendation
    || prev.validatedVramMib !== next.validatedVramMib
    || prev.fitProbeMeasuredAt !== next.fitProbeMeasuredAt
    || prev.learnedFromPreviousRun !== next.learnedFromPreviousRun
    || prev.autoLayerSplit !== next.autoLayerSplit
    || prev.memorySource?.kind !== next.memorySource?.kind
    || prev.memorySource?.detail !== next.memorySource?.detail
    || prev.memorySource?.breakdown !== next.memorySource?.breakdown
    || prev.memorySource?.breakdownSecondary !== next.memorySource?.breakdownSecondary
    || prev.style.label !== next.style.label
  ) {
    return false;
  }
  const nums = (a: number, b: number, eps = 0.05) => Math.abs(a - b) < eps;
  if (
    !nums(prev.vramTotalGb, next.vramTotalGb)
    || !nums(prev.vramWeightsGb, next.vramWeightsGb)
    || !nums(prev.ramTotalGb, next.ramTotalGb)
  ) {
    return false;
  }
  if (prev.gpuAllocations.length !== next.gpuAllocations.length) return false;
  for (let i = 0; i < prev.gpuAllocations.length; i++) {
    const a = prev.gpuAllocations[i];
    const b = next.gpuAllocations[i];
    if (a.gpuIndex !== b.gpuIndex) return false;
    if (!nums(a.projectedLoadGb, b.projectedLoadGb)) return false;
    if (!nums(a.vramAvailableGb, b.vramAvailableGb)) return false;
    if (!nums(a.vramManufacturedGb, b.vramManufacturedGb)) return false;
    if (a.runningEngines.length !== b.runningEngines.length) return false;
    for (let j = 0; j < a.runningEngines.length; j++) {
      const ra = a.runningEngines[j];
      const rb = b.runningEngines[j];
      if (ra.slotAlias !== rb.slotAlias || ra.modelShort !== rb.modelShort) return false;
      if (Math.abs(ra.vramUsedMib - rb.vramUsedMib) >= 64) return false;
    }
  }
  if (
    prev.moeOverdrive?.active !== next.moeOverdrive?.active
    || prev.moeOverdrive?.autoCache !== next.moeOverdrive?.autoCache
    || prev.moeOverdrive?.cacheMib !== next.moeOverdrive?.cacheMib
    || prev.moeOverdrive?.ssdPaged !== next.moeOverdrive?.ssdPaged
    || prev.ncmoeTrim?.layers !== next.ncmoeTrim?.layers
    || prev.ncmoeTrim?.autoCache !== next.ncmoeTrim?.autoCache
    || prev.ncmoeTrim?.ssdPaged !== next.ncmoeTrim?.ssdPaged
    || !nums(prev.ncmoeTrim?.cacheGb ?? 0, next.ncmoeTrim?.cacheGb ?? 0, 0.01)
    || !nums(prev.ncmoeTrim?.offloadedGb ?? 0, next.ncmoeTrim?.offloadedGb ?? 0, 0.05)
  ) {
    return false;
  }
  const prevUi = prev.style.uiTemplate;
  const nextUi = next.style.uiTemplate;
  if (
    prevUi.showRamBar !== nextUi.showRamBar
    || prevUi.heroText !== nextUi.heroText
    || prevUi.heroSubtext !== nextUi.heroSubtext
    || prevUi.gpuLayerText !== nextUi.gpuLayerText
    || prevUi.ramLayerText !== nextUi.ramLayerText
  ) {
    return false;
  }
  return true;
}