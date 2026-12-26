import { afterEach, describe, expect, it } from "vitest";
import { subscribeUiTicker, uiTickerSubscriberCount } from "./uiTicker";

describe("uiTicker", () => {
  const origRaf = globalThis.requestAnimationFrame;
  const origCancel = globalThis.cancelAnimationFrame;

  afterEach(() => {
    globalThis.requestAnimationFrame = origRaf;
    globalThis.cancelAnimationFrame = origCancel;
  });

  it("locks 120 Hz vsyncs cleanly to 30 Hz (4:1), batches subscribers, and cancels when empty", () => {
    const queued = new Map<number, FrameRequestCallback>();
    let nextId = 1;
    let canceled = 0;

    globalThis.requestAnimationFrame = (cb) => {
      const id = nextId++;
      queued.set(id, cb);
      return id;
    };
    globalThis.cancelAnimationFrame = (id) => {
      if (queued.delete(id)) canceled += 1;
    };

    const stepFrame = (nowMs: number) => {
      const entries = Array.from(queued.entries());
      queued.clear();
      for (const [, cb] of entries) cb(nowMs);
    };

    const callsA: number[] = [];
    const callsB: number[] = [];
    const unsubA = subscribeUiTicker((t) => callsA.push(t));
    const unsubB = subscribeUiTicker((t) => callsB.push(t));
    expect(uiTickerSubscriberCount()).toBe(2);
    expect(queued.size).toBe(1);

    // 120 Hz cadence (8.33 ms steps): fires every 4th vsync (0, 33.33, 66.67).
    stepFrame(1000.0);
    stepFrame(1008.33);
    stepFrame(1016.67);
    stepFrame(1025.0);
    stepFrame(1033.33);
    stepFrame(1041.67);
    stepFrame(1050.0);
    stepFrame(1058.33);
    stepFrame(1066.67);

    expect(callsA).toEqual([1000.0, 1033.33, 1066.67]);
    expect(callsB).toEqual([1000.0, 1033.33, 1066.67]);

    unsubA();
    stepFrame(1075.0);
    stepFrame(1083.33);
    stepFrame(1091.67);
    stepFrame(1100.0);
    expect(callsA).toHaveLength(3);
    expect(callsB).toEqual([1000.0, 1033.33, 1066.67, 1100.0]);

    unsubB();
    expect(uiTickerSubscriberCount()).toBe(0);
    expect(queued.size).toBe(0);
    expect(canceled).toBe(1);
  });
});
