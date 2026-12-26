/**
 * Shared VSync-locked 30 Hz UI animation clock.
 *
 * - Runs a single shared `requestAnimationFrame` loop across all active smooth
 *   readouts (TG/PP/per-slot heroes, PP bar + counters, dual engines) so DOM writes
 *   batch into ONE synchronized compositor frame.
 * - Gates frames at `UI_TICK_MIN_FRAME_MS` (29 ms) so 120 Hz / 60 Hz / 240 Hz displays
 *   lock cleanly onto exact 30 Hz (every 4th / 2nd / 8th vsync) with zero phase judder
 *   while keeping 4K WebView2 SwapChain presents low on integrated GPUs.
 * - Cancels rAF immediately when the last subscriber unsubscribes (0 idle cost) and
 *   skips ticks while `document.hidden` is true.
 */

export type UiTickCallback = (nowMs: number) => void;

/** Frame gate (ms): locks 120 Hz (4:1), 60 Hz (2:1), and 240 Hz (8:1) cleanly onto 30 Hz. */
export const UI_TICK_MIN_FRAME_MS = 29;

const subscribers = new Set<UiTickCallback>();
let rafId: number | null = null;
let fallbackTimerId: ReturnType<typeof setTimeout> | null = null;
let lastFireMs = -Infinity;

function isDocumentHidden(): boolean {
  return typeof document !== "undefined" && document.hidden === true;
}

function scheduleNext(): void {
  if (subscribers.size === 0 || rafId !== null || fallbackTimerId !== null) return;
  if (typeof requestAnimationFrame === "function") {
    rafId = requestAnimationFrame(onFrame);
  } else {
    fallbackTimerId = setTimeout(() => {
      fallbackTimerId = null;
      onFrame(performance.now());
    }, 33);
  }
}

function cancelScheduled(): void {
  if (rafId !== null) {
    if (typeof cancelAnimationFrame === "function") {
      cancelAnimationFrame(rafId);
    }
    rafId = null;
  }
  if (fallbackTimerId !== null) {
    clearTimeout(fallbackTimerId);
    fallbackTimerId = null;
  }
  lastFireMs = -Infinity;
}

function onFrame(nowMs: number): void {
  rafId = null;
  if (subscribers.size === 0) {
    lastFireMs = -Infinity;
    return;
  }
  if (!isDocumentHidden() && nowMs - lastFireMs >= UI_TICK_MIN_FRAME_MS) {
    lastFireMs = nowMs;
    // Snapshot because callbacks may unsubscribe themselves once settled.
    const batch = Array.from(subscribers);
    for (const cb of batch) {
      if (subscribers.has(cb)) {
        cb(nowMs);
      }
    }
  }
  if (subscribers.size > 0) {
    scheduleNext();
  } else {
    lastFireMs = -Infinity;
  }
}

export function subscribeUiTicker(cb: UiTickCallback): () => void {
  subscribers.add(cb);
  scheduleNext();
  return () => {
    subscribers.delete(cb);
    if (subscribers.size === 0) {
      cancelScheduled();
    }
  };
}

export function uiTickerSubscriberCount(): number {
  return subscribers.size;
}
