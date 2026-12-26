import { beforeEach, describe, expect, it } from "vitest";
import type { NvmeDriveInfo } from "../../lib/types";
import {
  NVME_PEAK_WINDOW_MS,
  resetNvmePeaks,
  sampleNvmePeaks,
} from "./useNvmePeaks";

function drive(index: number, read: number, write: number): NvmeDriveInfo {
  return {
    index,
    name: `NVMe ${index}`,
    bus: "NVMe",
    read_mib_per_s: read,
    write_mib_per_s: write,
    active_percent: 10,
    size_gb: 2000,
    volume_used_gb: 800,
    volume_total_gb: 2000,
    temp_c: 40,
    letters: index === 0 ? "C:" : "D:",
  };
}

describe("useNvmePeaks 5s rolling window", () => {
  beforeEach(() => {
    resetNvmePeaks();
  });

  it("decays total and per-drive peaks after 5s while preserving live history", () => {
    const t0 = 10_000;
    const burst = sampleNvmePeaks([drive(0, 4_200, 1_800), drive(1, 2_100, 500)], t0);
    expect(burst.total).toEqual({ read: 6_300, write: 2_300 });
    expect(burst.byDrive[0]).toEqual({ read: 4_200, write: 1_800 });
    expect(burst.byDrive[1]).toEqual({ read: 2_100, write: 500 });

    const idle = sampleNvmePeaks([drive(0, 2, 1), drive(1, 0, 0)], t0 + 2_000);
    expect(idle.total).toEqual({ read: 6_300, write: 2_300 });
    expect(idle.nextDecayMs).toBe(NVME_PEAK_WINDOW_MS - 2_000);

    const expired = sampleNvmePeaks([drive(0, 2, 1), drive(1, 0, 0)], t0 + NVME_PEAK_WINDOW_MS);
    expect(expired.total).toEqual({ read: 2, write: 1 });
    expect(expired.byDrive[0]).toEqual({ read: 2, write: 1 });
    expect(expired.byDrive[1]).toEqual({ read: 0, write: 0 });
    expect(expired.nextDecayMs).toBe(0);
    expect(expired.history).toHaveLength(3);
  });
});
