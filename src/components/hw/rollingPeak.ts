/** Default rolling peak hold window across HW monitor throughput readouts (PCIe + NVMe). */
export const HW_PEAK_WINDOW_MS = 5_000;

interface PeakSample {
  at: number;
  value: number;
}

/**
 * Monotonic decreasing deque over a sliding time window (`windowMs`).
 *
 * - `record(value, nowMs)` evicts expired peaks, drops older lower/equal samples,
 *   and pushes the new sample. The front element is always the rolling window max.
 * - `prune(nowMs)` evicts expired entries without adding a new sample (used while
 *   paused during model loads or when an expiry timer fires between polls).
 * - `nextDecayMs(nowMs, expiresWhenSolo)` returns milliseconds until the current
 *   peak expires when a lower newer sample (or pause state) will replace it, or `0`
 *   when idle at steady state so no background timer is needed.
 */
export class RollingPeak {
  private entries: PeakSample[] = [];
  private readonly windowMs: number;

  constructor(windowMs = HW_PEAK_WINDOW_MS) {
    this.windowMs = windowMs;
  }

  prune(nowMs: number): void {
    const cutoff = nowMs - this.windowMs;
    while (this.entries.length > 0 && this.entries[0].at <= cutoff) {
      this.entries.shift();
    }
  }

  record(rawValue: number, nowMs: number): number {
    const value = Number.isFinite(rawValue) ? Math.max(0, rawValue) : 0;
    this.prune(nowMs);
    while (this.entries.length > 0 && this.entries[this.entries.length - 1].value <= value) {
      this.entries.pop();
    }
    this.entries.push({ at: nowMs, value });
    return this.entries[0].value;
  }

  current(): number | undefined {
    return this.entries.length > 0 ? this.entries[0].value : undefined;
  }

  nextDecayMs(nowMs: number, expiresWhenSolo = false): number {
    if (this.entries.length === 0) return 0;
    if (!expiresWhenSolo && this.entries.length < 2) return 0;
    return Math.max(0, this.entries[0].at + this.windowMs - nowMs);
  }

  clear(): void {
    this.entries.length = 0;
  }
}

export function minPositiveMs(a: number, b: number): number {
  if (a <= 0) return b > 0 ? b : 0;
  if (b <= 0) return a;
  return Math.min(a, b);
}
