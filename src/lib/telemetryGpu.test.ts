import { describe, expect, it } from "vitest";
import type { GpuInfo, VramManifest } from "./types";
import { gpuScanSnapshotEqual, vramManifestSnapshotEqual } from "./telemetryGpu";

function gpu(overrides: Partial<GpuInfo> = {}): GpuInfo {
  return {
    index: 0,
    name: "Test GPU",
    memory_total: 98_304,
    memory_total_manufactured: 98_304,
    memory_reserved: 0,
      memory_used: 1_024,
    memory_free: 97_280,
    temperature_gpu: 40,
    temperature_hot_spot: null,
    temperature_memory: null,
    power_draw: 100,
    power_limit: 600,
    utilization_gpu: 10,
    utilization_memory: 5,
    pcie_gen: 5,
    pcie_gen_max: 5,
    pcie_width: 8,
    pcie_width_max: 16,
    pcie_rx_mib_per_s: 1,
    pcie_tx_mib_per_s: 0.5,
    mem_clock_mhz: 9_501,
    throttle_reasons: 0,
    ...overrides,
  };
}

describe("gpuScanSnapshotEqual", () => {
  it("treats a PCIe-only change as a new snapshot", () => {
    const a = [gpu({ pcie_rx_mib_per_s: 14 })];
    const b = [gpu({ pcie_rx_mib_per_s: 56 })];
    expect(gpuScanSnapshotEqual(a, b, 64)).toBe(false);
  });

  it("does not churn on sub-MiB PCIe noise", () => {
    const a = [gpu({ pcie_rx_mib_per_s: 14.2 })];
    const b = [gpu({ pcie_rx_mib_per_s: 14.4 })];
    expect(gpuScanSnapshotEqual(a, b, 64)).toBe(true);
  });

  it("treats a link-width change as a new snapshot", () => {
    const a = [gpu({ pcie_width: 8 })];
    const b = [gpu({ pcie_width: 16 })];
    expect(gpuScanSnapshotEqual(a, b, 64)).toBe(false);
  });

  it("treats a throttle-reason change as a new snapshot", () => {
    const a = [gpu({ throttle_reasons: 0 })];
    const b = [gpu({ throttle_reasons: 0x40 })];
    expect(gpuScanSnapshotEqual(a, b, 64)).toBe(false);
  });

  it("treats a 1 GHz memory-clock change as a new snapshot", () => {
    const a = [gpu({ mem_clock_mhz: 9_501 })];
    const b = [gpu({ mem_clock_mhz: 10_501 })];
    expect(gpuScanSnapshotEqual(a, b, 64)).toBe(false);
  });
});

describe("vramManifestSnapshotEqual", () => {
  const baseManifest = (): VramManifest => ({
    scenario: "AUTO_FIT",
    style: {
      titleColor: "",
      gpuBarColor: "",
      borderColor: "",
      bgTint: "",
      badgeBg: "",
      icon: "",
      label: "FITS",
      uiTemplate: {
        heroText: "Fits",
        gpuLayerText: "",
        ramLayerText: "",
        showRamBar: true,
      },
    },
    vramWeightsGb: 150,
    vramTotalGb: 180,
    ramSpillGb: 30,
    ramTotalGb: 30,
    ramManufacturedGb: 256,
    ramAvailableGb: 200,
    gpuAllocations: [],
    fits: true,
    recommendation: "",
  });

  it("detects AUTO -> MANUAL cache toggle even when cache size is unchanged", () => {
    const autoDirect: VramManifest = {
      ...baseManifest(),
      ncmoeTrim: { layers: 8, offloadedGb: 30.5, cacheGb: 14.0, autoCache: true, coveragePct: 46 },
    };
    const manualDirect: VramManifest = {
      ...baseManifest(),
      ncmoeTrim: { layers: 8, offloadedGb: 30.5, cacheGb: 14.0, autoCache: false, coveragePct: 46 },
    };
    expect(vramManifestSnapshotEqual(autoDirect, manualDirect)).toBe(false);

    const autoOd: VramManifest = {
      ...baseManifest(),
      moeOverdrive: { active: true, autoCache: true, cacheMib: 14336, baseVramGb: 12, hostExpertsGb: 180, coveragePct: 8 },
    };
    const manualOd: VramManifest = {
      ...baseManifest(),
      moeOverdrive: { active: true, autoCache: false, cacheMib: 14336, baseVramGb: 12, hostExpertsGb: 180, coveragePct: 8 },
    };
    expect(vramManifestSnapshotEqual(autoOd, manualOd)).toBe(false);
  });
});
