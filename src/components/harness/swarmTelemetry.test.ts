import { describe, expect, it } from "vitest";
import type { HarnessThreadState } from "../../lib/harnessTypes";
import type { FusionUpdate, StackEntry } from "../../lib/types";
import { buildSwarmSummary } from "./swarmTelemetry";

function makeEntry(idx: number, alias: string, port: number, parallel: number): StackEntry {
  return {
    idx,
    alias,
    model_name: alias,
    port,
    gpu: "0",
    status: "RUNNING",
    parallel,
  };
}

function makeFusion(
  slotIdx: number,
  alias: string,
  port: number,
  parallel: number,
  slotCtx: FusionUpdate["slotCtx"],
): FusionUpdate {
  return {
    alias,
    slotIdx,
    port,
    engine_state: "ACTIVE",
    phase: slotCtx.some((s) => s.phase === "PP") ? "PP" : "TG",
    prefillTpsSession: 0,
    prefillTpsInstant: 0,
    prefillProgress: 0,
    prefillTokens: 0,
    prefillTokensTotal: 0,
    genTps: 0,
    genTpsInstant: 0,
    genTokensPerRequestSlots: 0,
    genTokensPerSession: 0,
    ctxUsedSession: 0,
    ctxFillPct: 0,
    ctxTotal: parallel * 102400,
    ctxPerSlot: 102400,
    requestElapsedMs: 0,
    slotCtx,
    parallel,
    unified_kv: false,
  };
}

function makeThread(
  overrides: Partial<HarnessThreadState> & Pick<HarnessThreadState, "id">,
): HarnessThreadState {
  return {
    cwd: ".",
    seatId: "seat:worker",
    status: "active",
    activeTurnId: "t1",
    items: [],
    ...overrides,
  };
}

describe("buildSwarmSummary", () => {
  it("sums simultaneous BRAIN + WORKER decode and prefill across physical slots", () => {
    const entries = [
      makeEntry(1, "WORKER", 8889, 4),
      makeEntry(0, "BRAIN", 8888, 3),
    ];
    const snapshots = new Map<number, FusionUpdate>([
      [
        0,
        makeFusion(0, "BRAIN", 8888, 3, [
          {
            id: 0,
            n_decoded: 10,
            sessionNDecoded: 51200,
            totalTokensLifetime: 51200,
            is_processing: false,
            promptTokens: 0,
            promptTokensProcessed: 0,
            promptTokensCache: 0,
            nCtxSlot: 102400,
            phase: "IDLE",
            genTps: 0,
            ppTps: 0,
          },
          {
            id: 1,
            n_decoded: 40,
            sessionNDecoded: 14000,
            totalTokensLifetime: 14000,
            is_processing: true,
            promptTokens: 10240,
            promptTokensProcessed: 10240,
            promptTokensCache: 0,
            nCtxSlot: 102400,
            phase: "TG",
            genTps: 92.5,
            ppTps: 0,
          },
          {
            id: 2,
            n_decoded: 0,
            sessionNDecoded: 0,
            totalTokensLifetime: 0,
            is_processing: false,
            promptTokens: 0,
            promptTokensProcessed: 0,
            promptTokensCache: 0,
            nCtxSlot: 102400,
            phase: "IDLE",
            genTps: 0,
            ppTps: 0,
          },
        ]),
      ],
      [
        1,
        makeFusion(1, "WORKER", 8889, 4, [
          {
            id: 0,
            n_decoded: 30,
            sessionNDecoded: 13000,
            totalTokensLifetime: 13000,
            is_processing: true,
            promptTokens: 12400,
            promptTokensProcessed: 12400,
            promptTokensCache: 0,
            nCtxSlot: 102400,
            phase: "TG",
            genTps: 140,
            ppTps: 0,
          },
          {
            id: 1,
            n_decoded: 25,
            sessionNDecoded: 13000,
            totalTokensLifetime: 13000,
            is_processing: true,
            promptTokens: 12400,
            promptTokensProcessed: 12400,
            promptTokensCache: 0,
            nCtxSlot: 102400,
            phase: "TG",
            genTps: 135,
            ppTps: 0,
          },
          {
            id: 2,
            n_decoded: 0,
            sessionNDecoded: 11000,
            totalTokensLifetime: 11000,
            is_processing: true,
            promptTokens: 12400,
            promptTokensProcessed: 11000,
            promptTokensCache: 10400,
            nCtxSlot: 102400,
            phase: "PP",
            genTps: 0,
            ppTps: 2450,
          },
          {
            id: 3,
            n_decoded: 0,
            sessionNDecoded: 0,
            totalTokensLifetime: 0,
            is_processing: false,
            promptTokens: 0,
            promptTokensProcessed: 0,
            promptTokensCache: 0,
            nCtxSlot: 102400,
            phase: "IDLE",
            genTps: 0,
            ppTps: 0,
          },
        ]),
      ],
    ]);

    const threads: Record<string, HarnessThreadState> = {
      root: makeThread({ id: "root", seatId: "seat:0", parentThreadId: null }),
      spec1: makeThread({
        id: "spec1",
        seatId: "seat:brain",
        parentThreadId: "root",
        agentRole: "specialist",
        agentNickname: "/root/spec_review",
      }),
      w1: makeThread({
        id: "w1",
        seatId: "seat:worker",
        parentThreadId: "root",
        agentRole: "worker",
        agentNickname: "/root/w1",
      }),
    };

    const summary = buildSwarmSummary(entries, snapshots, threads, "root");
    expect(summary.totalSlots).toBe(7);
    // BRAIN ordered before WORKER
    expect(summary.lanes[0]?.slotTag).toBe("B·S1");
    expect(summary.lanes[0]?.isRoot).toBe(true);
    expect(summary.lanes[0]?.agentLabel).toBe("ROOT");
    expect(summary.lanes[1]?.agentLabel).toBe("spec_review");

    expect(summary.brainTgTps).toBeCloseTo(92.5, 2);
    expect(summary.workerTgTps).toBeCloseTo(275, 2);
    expect(summary.totalTgTps).toBeCloseTo(367.5, 2);
    expect(summary.totalPpTps).toBeCloseTo(2450, 2);
    expect(summary.decodingSlots).toBe(3);
    expect(summary.prefillingSlots).toBe(1);
    expect(summary.activeSlots).toBe(4);
    expect(summary.avgCacheHitPct).toBe(84);
  });

  it("marks idle GPU lanes running an active MCP/shell command as TOOL and protects BRAIN S1 from children", () => {
    const entries = [makeEntry(0, "BRAIN", 8888, 2), makeEntry(1, "WORKER", 8889, 1)];
    const snapshots = new Map<number, FusionUpdate>();
    const threads: Record<string, HarnessThreadState> = {
      spec: makeThread({
        id: "spec",
        seatId: "seat:brain",
        parentThreadId: "root",
        agentRole: "specialist",
        agentNickname: "auditor",
      }),
      w1: makeThread({
        id: "w1",
        seatId: "seat:worker",
        parentThreadId: "root",
        agentRole: "worker",
        agentNickname: "w1",
        items: [
          {
            id: "c1",
            type: "commandExecution",
            text: "",
            command: "blackwell.fs_batch · src/",
            status: "inProgress",
          },
        ],
      }),
    };

    const summary = buildSwarmSummary(entries, snapshots, threads, null);
    expect(summary.lanes[0]?.isRoot).toBe(true);
    expect(summary.lanes[0]?.agentLabel).toBe("ROOT");
    expect(summary.lanes[1]?.agentLabel).toBe("auditor");
    expect(summary.lanes[2]?.phase).toBe("TOOL");
    expect(summary.lanes[2]?.toolName).toBe("fs_batch");
    expect(summary.toolSlots).toBe(1);
  });

  it("binds exact slotId for active subagents and retains the most recent completed subagent on idle slots", () => {
    const entries = [makeEntry(0, "BRAIN", 8888, 1), makeEntry(1, "WORKER", 8889, 2)];
    const snapshots = new Map<number, FusionUpdate>();
    const threads: Record<string, HarnessThreadState> = {
      root: makeThread({ id: "root", seatId: "seat:0", parentThreadId: null, status: "active" }),
      oldW0: makeThread({
        id: "old-w0",
        seatId: "seat:1",
        parentThreadId: "root",
        agentRole: "worker",
        agentNickname: "wave1-zig",
        status: "idle",
        slotId: 0,
        updatedAt: 100,
      }),
      newW0: makeThread({
        id: "new-w0",
        seatId: "seat:1",
        parentThreadId: "root",
        agentRole: "worker",
        agentNickname: "wave2-web",
        status: "idle",
        slotId: 0,
        updatedAt: 200,
      }),
      liveW1: makeThread({
        id: "live-w1",
        seatId: "seat:1",
        parentThreadId: "root",
        agentRole: "worker",
        agentNickname: "live-tools",
        status: "active",
        slotId: 1,
        updatedAt: 300,
      }),
    };

    const summary = buildSwarmSummary(entries, snapshots, threads, "root");
    expect(summary.lanes[1]?.agentLabel).toBe("wave2-web");
    expect(summary.lanes[1]?.threadId).toBe("new-w0");
    expect(summary.lanes[1]?.threadActive).toBe(false);
    expect(summary.lanes[1]?.phase).toBe("IDLE");

    expect(summary.lanes[2]?.agentLabel).toBe("live-tools");
    expect(summary.lanes[2]?.threadId).toBe("live-w1");
    expect(summary.lanes[2]?.threadActive).toBe(true);
  });
});
