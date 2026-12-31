import { beforeEach, describe, expect, it } from "vitest";
import type { HarnessThreadState } from "./harnessTypes";
import type { SwarmSummary } from "../components/harness/swarmTelemetry";
import {
  SWARM_HISTORY_COLS,
  SWARM_PEAK_HOLD_MS,
  SWARM_PULSE_DURATION_MS,
  SWARM_SPARK_HISTORY,
  getSwarmHistory,
  recordSwarmThreadTransitions,
  resetSwarmHistory,
  sampleSwarmHistory,
  syncSwarmEngines,
} from "./swarmHistoryStore";

function makeSummary(overrides: Partial<SwarmSummary> = {}): SwarmSummary {
  return {
    lanes: [
      {
        key: "0:0",
        engineSlotIdx: 0,
        engineAlias: "BRAIN",
        engineRole: "brain",
        port: 8888,
        physicalSlot: 0,
        slotTag: "B·S1",
        isRoot: true,
        phase: "TG",
        genTps: 64,
        ppTps: 0,
        ppProgress: 0,
        cacheRatio: 0,
        ctxPct: 30,
        agentLabel: "ROOT",
        toolName: null,
        threadId: "root",
        threadActive: true,
      },
      {
        key: "1:0",
        engineSlotIdx: 1,
        engineAlias: "WORKER",
        engineRole: "worker",
        port: 8889,
        physicalSlot: 0,
        slotTag: "W·S1",
        isRoot: false,
        phase: "PP",
        genTps: 0,
        ppTps: 2100,
        ppProgress: 0.5,
        cacheRatio: 0.8,
        ctxPct: 20,
        agentLabel: "w1",
        toolName: null,
        threadId: "c1",
        threadActive: true,
      },
    ],
    totalTgTps: 180,
    brainTgTps: 64,
    workerTgTps: 116,
    totalPpTps: 2100,
    activeSlots: 2,
    decodingSlots: 1,
    prefillingSlots: 1,
    toolSlots: 0,
    totalSlots: 2,
    avgCacheHitPct: 80,
    ...overrides,
  };
}

function makeThread(
  id: string,
  status: HarnessThreadState["status"],
  parentThreadId: string | null = "root",
): HarnessThreadState {
  return {
    id,
    cwd: ".",
    seatId: "seat:worker",
    status,
    parentThreadId,
    activeTurnId: status === "active" ? "turn-1" : undefined,
    items: [],
  };
}

describe("swarmHistoryStore", () => {
  beforeEach(() => {
    resetSwarmHistory();
  });

  it("accumulates samples persistently and caps lane + sparkline ring buffers", () => {
    syncSwarmEngines("0:8888:1|1:8889:1");
    const totalSamples = SWARM_HISTORY_COLS + 25;
    for (let i = 0; i < totalSamples; i++) {
      sampleSwarmHistory(makeSummary({ totalTgTps: 100 + i }), i * 100);
    }

    const hist = getSwarmHistory();
    expect(hist.laneHistory.get("0:0")?.length).toBe(SWARM_HISTORY_COLS);
    expect(hist.laneHistory.get("1:0")?.length).toBe(SWARM_HISTORY_COLS);
    expect(hist.laneHistory.get("0:0")?.[SWARM_HISTORY_COLS - 1]?.tps).toBe(64);
    expect(hist.laneHistory.get("1:0")?.[SWARM_HISTORY_COLS - 1]?.tps).toBe(2100);
    expect(hist.sparkHistory.length).toBe(SWARM_SPARK_HISTORY);
    expect(hist.heldHero.value).toBe(100 + totalSamples - 1);
  });

  it("holds peak hero value within SWARM_PEAK_HOLD_MS", () => {
    sampleSwarmHistory(makeSummary({ totalTgTps: 212 }), 1000);
    sampleSwarmHistory(makeSummary({ totalTgTps: 0 }), 1000 + SWARM_PEAK_HOLD_MS - 100);
    const hist = getSwarmHistory();
    expect(hist.heldHero.value).toBe(212);
    expect(hist.heldHero.at).toBe(1000);
  });

  it("emits spawn and done pulses and expires stale pulses on sampling", () => {
    const sum = makeSummary();
    recordSwarmThreadTransitions(
      sum,
      {
        root: makeThread("root", "active", null),
        c1: makeThread("c1", "active", "root"),
      },
      1000,
    );
    expect(getSwarmHistory().pulses).toEqual([
      { laneKey: "1:0", startedAt: 1000, kind: "spawn" },
    ]);

    recordSwarmThreadTransitions(
      sum,
      {
        root: makeThread("root", "active", null),
        c1: makeThread("c1", "idle", "root"),
      },
      1200,
    );
    expect(getSwarmHistory().pulses).toHaveLength(2);
    expect(getSwarmHistory().pulses[1]).toEqual({
      laneKey: "1:0",
      startedAt: 1200,
      kind: "done",
    });

    sampleSwarmHistory(sum, 1000 + SWARM_PULSE_DURATION_MS + 50);
    expect(getSwarmHistory().pulses).toHaveLength(1);
    sampleSwarmHistory(sum, 1200 + SWARM_PULSE_DURATION_MS + 50);
    expect(getSwarmHistory().pulses).toHaveLength(0);
  });

  it("clears all buffers when live engines stop", () => {
    syncSwarmEngines("0:8888:1|1:8889:1");
    sampleSwarmHistory(makeSummary(), 500);
    expect(getSwarmHistory().sparkHistory).toHaveLength(1);

    syncSwarmEngines("");
    const hist = getSwarmHistory();
    expect(hist.laneHistory.size).toBe(0);
    expect(hist.sparkHistory).toHaveLength(0);
    expect(hist.pulses).toHaveLength(0);
    expect(hist.heldHero.value).toBe(0);
  });
});
