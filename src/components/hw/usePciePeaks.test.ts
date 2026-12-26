import { beforeEach, describe, expect, it } from "vitest";
import type { GpuInfo } from "../../lib/types";
import {
  PCIE_LOAD_SETTLE_MIN_MS,
  PCIE_PEAK_WINDOW_MS,
  pcieLoadSettleMs,
  resetPciePeaks,
  samplePciePeaks,
  syncPciePeakLoadState,
} from "./usePciePeaks";

function gpu(index: number, rx: number, tx: number): GpuInfo {
  return {
    index,
    name: `GPU ${index}`,
    memory_total: 97_444,
    memory_total_manufactured: 97_444,
    memory_used: 1_000,
    memory_reserved: 0,
    memory_free: 96_444,
    temperature_gpu: 45,
    temperature_hot_spot: 50,
    temperature_memory: 50,
    power_draw: 80,
    power_limit: 600,
    utilization_gpu: 10,
    utilization_memory: 10,
    pcie_rx_mib_per_s: rx,
    pcie_tx_mib_per_s: tx,
  };
}

describe("usePciePeaks model-load pause", () => {
  beforeEach(() => {
    resetPciePeaks();
  });

  it("ignores load-time spikes and stale post-load NVML samples until the settle window expires", () => {
    const t0 = 10_000;
    const pre = samplePciePeaks([gpu(0, 120, 40), gpu(1, 90, 30)], t0);
    expect(pre.paused).toBe(false);
    expect(pre.peaks[0]).toEqual({ rx: 120, tx: 40 });
    expect(pre.peaks[1]).toEqual({ rx: 90, tx: 30 });

    // During model load: 19 GB/s H2D transfers must not pollute the peak.
    syncPciePeakLoadState(true, t0 + 1_000);
    const loading = samplePciePeaks([gpu(0, 19_500, 10_800), gpu(1, 15_700, 12_100)], t0 + 1_000);
    expect(loading.paused).toBe(true);
    expect(loading.peaks[0]).toEqual({ rx: 120, tx: 40 });
    expect(loading.peaks[1]).toEqual({ rx: 90, tx: 30 });

    // Right after LOADING -> RUNNING: cached NVML PCIe samples can still hold load spikes.
    const settleMs = pcieLoadSettleMs(2);
    expect(settleMs).toBeGreaterThanOrEqual(PCIE_LOAD_SETTLE_MIN_MS);
    syncPciePeakLoadState(false, t0 + 2_000);
    const settling = samplePciePeaks(
      [gpu(0, 19_500, 10_800), gpu(1, 15_700, 12_100)],
      t0 + 2_000,
    );
    expect(settling.paused).toBe(true);
    expect(settling.settleRemainingMs).toBe(settleMs);
    expect(settling.peaks[0]).toEqual({ rx: 120, tx: 40 });

    const stillSettling = samplePciePeaks(
      [gpu(0, 14_000, 8_000), gpu(1, 12_000, 7_000)],
      t0 + 2_000 + settleMs - 1,
    );
    expect(stillSettling.paused).toBe(true);
    expect(stillSettling.peaks[0]).toEqual({ rx: 120, tx: 40 });

    // Once settled, real inference/P2P traffic updates peaks normally.
    const post = samplePciePeaks(
      [gpu(0, 1_480, 1_520), gpu(1, 1_220, 1_490)],
      t0 + 2_000 + settleMs,
    );
    expect(post.paused).toBe(false);
    expect(post.peaks[0]).toEqual({ rx: 1_480, tx: 1_520 });
    expect(post.peaks[1]).toEqual({ rx: 1_220, tx: 1_490 });
  });

  it("holds the settle cooldown even when the load transition occurred while HwMonitor was unmounted", () => {
    const t0 = 50_000;
    syncPciePeakLoadState(true, t0);
    syncPciePeakLoadState(false, t0 + 3_000);

    // HwMonitor mounts 500 ms after load completed while NVML cache still holds load rates.
    const opened = samplePciePeaks([gpu(0, 18_000, 9_000)], t0 + 3_500);
    expect(opened.paused).toBe(true);
    expect(opened.peaks[0]).toBeUndefined();

    const after = samplePciePeaks([gpu(0, 620, 410)], t0 + 3_000 + pcieLoadSettleMs(2));
    expect(after.paused).toBe(false);
    expect(after.peaks[0]).toEqual({ rx: 620, tx: 410 });
  });

  it("decays transient spikes after the 5s rolling window without needing a model load", () => {
    const t0 = 100_000;
    const spike = samplePciePeaks([gpu(0, 14_310, 10_240)], t0);
    expect(spike.peaks[0]).toEqual({ rx: 14_310, tx: 10_240 });
    expect(spike.nextDecayMs).toBe(0);

    // Mid-window lower burst followed by idle: peak still holds the 14.31 GB/s spike.
    const mid = samplePciePeaks([gpu(0, 2_400, 1_100)], t0 + 2_000);
    expect(mid.peaks[0]).toEqual({ rx: 14_310, tx: 10_240 });
    expect(mid.nextDecayMs).toBe(PCIE_PEAK_WINDOW_MS - 2_000);

    const idle = samplePciePeaks([gpu(0, 0.5, 0.8)], t0 + 3_000);
    expect(idle.peaks[0]).toEqual({ rx: 14_310, tx: 10_240 });

    // Once the t0 spike ages out at t0 + 5s, peak steps down to the t0+2s burst.
    const stepped = samplePciePeaks([gpu(0, 0.5, 0.8)], t0 + PCIE_PEAK_WINDOW_MS);
    expect(stepped.peaks[0]).toEqual({ rx: 2_400, tx: 1_100 });
    expect(stepped.nextDecayMs).toBe(2_000);

    // Once the t0+2s burst ages out too, peak settles cleanly to idle with no timer left.
    const settled = samplePciePeaks([gpu(0, 0.5, 0.8)], t0 + 2_000 + PCIE_PEAK_WINDOW_MS);
    expect(settled.peaks[0]).toEqual({ rx: 0.5, tx: 0.8 });
    expect(settled.nextDecayMs).toBe(0);
  });

  it("expires stale peaks on prune-only timer ticks without re-stamping old telemetry", () => {
    const t0 = 200_000;
    samplePciePeaks([gpu(0, 16_000, 8_000)], t0);
    samplePciePeaks([gpu(0, 1, 2)], t0 + 1_000);

    // Timer tick fires at t0 + 5s while gpus reference is unchanged: prune-only drops the spike.
    const pruned = samplePciePeaks([gpu(0, 16_000, 8_000)], t0 + PCIE_PEAK_WINDOW_MS, {
      recordSamples: false,
    });
    expect(pruned.peaks[0]).toEqual({ rx: 1, tx: 2 });
    expect(pruned.nextDecayMs).toBe(0);
  });

  it("expires stale pre-load peaks during long model loads while still ignoring load spikes", () => {
    const t0 = 300_000;
    samplePciePeaks([gpu(0, 500, 300)], t0);
    syncPciePeakLoadState(true, t0 + 1_000);

    const longLoad = samplePciePeaks([gpu(0, 19_000, 12_000)], t0 + PCIE_PEAK_WINDOW_MS + 1_000);
    expect(longLoad.paused).toBe(true);
    expect(longLoad.peaks[0]).toBeUndefined();
  });
});
