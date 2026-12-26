import { describe, expect, it } from "vitest";
import { stepSmoothScalar } from "./smoothScalar";

describe("stepSmoothScalar", () => {
  it("glides monotonically toward target without overshoot and settles cleanly", () => {
    let val = 180.0;
    const target = 192.5;
    let settled = false;
    let frames = 0;

    while (!settled && frames < 120) {
      const prev = val;
      const step = stepSmoothScalar(val, target, 16.67, 95, 0.04);
      val = step.value;
      settled = step.settled;
      frames += 1;
      expect(val).toBeGreaterThanOrEqual(prev);
      expect(val).toBeLessThanOrEqual(target);
    }

    expect(settled).toBe(true);
    expect(val).toBe(target);
    expect(frames).toBeGreaterThan(5);
    expect(frames).toBeLessThan(40);
  });

  it("glides downward symmetrically and snaps on large tab-resume dt", () => {
    const down = stepSmoothScalar(16000, 14500, 16.67, 115, 0.4);
    expect(down.settled).toBe(false);
    expect(down.value).toBeLessThan(16000);
    expect(down.value).toBeGreaterThan(14500);

    const resumed = stepSmoothScalar(down.value, 14500, 5000, 115, 0.4);
    expect(resumed).toEqual({ value: 14500, settled: true });
  });

  it("snaps immediately when already within snapEps or tauMs <= 0", () => {
    expect(stepSmoothScalar(184.18, 184.2, 16.67, 95, 0.04)).toEqual({
      value: 184.2,
      settled: true,
    });
    expect(stepSmoothScalar(100, 200, 16.67, 0, 0.04)).toEqual({
      value: 200,
      settled: true,
    });
  });
});
