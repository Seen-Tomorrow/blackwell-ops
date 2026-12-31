import type { HarnessThreadState } from "./harnessTypes";
import type { SwarmLanePhase, SwarmSummary } from "../components/harness/swarmTelemetry";

export interface SwarmTraceSample {
  phase: SwarmLanePhase;
  intensity: number;
  cacheRatio: number;
  tps?: number;
}

export interface SwarmPulseEvent {
  laneKey: string;
  startedAt: number;
  kind: "spawn" | "done";
}

export interface SwarmHistoryState {
  laneHistory: Map<string, SwarmTraceSample[]>;
  sparkHistory: Array<{ brain: number; worker: number }>;
  pulses: SwarmPulseEvent[];
  prevThreadActive: Map<string, boolean>;
  heldHero: { value: number; at: number };
  lastSampleAt: number;
  engineSignature: string;
}

export const SWARM_HISTORY_COLS = 300;
export const SWARM_SAMPLE_INTERVAL_MS = 100;
export const SWARM_SPARK_HISTORY = 64;
export const SWARM_PEAK_HOLD_MS = 2200;
export const SWARM_PULSE_DURATION_MS = 700;

function createEmptyState(): SwarmHistoryState {
  return {
    laneHistory: new Map(),
    sparkHistory: [],
    pulses: [],
    prevThreadActive: new Map(),
    heldHero: { value: 0, at: -SWARM_PEAK_HOLD_MS },
    lastSampleAt: -SWARM_SAMPLE_INTERVAL_MS,
    engineSignature: "",
  };
}

let state: SwarmHistoryState = createEmptyState();
const swarmHistoryListeners = new Set<() => void>();

export function subscribeSwarmHistory(cb: () => void): () => void {
  swarmHistoryListeners.add(cb);
  return () => {
    swarmHistoryListeners.delete(cb);
  };
}

function notifySwarmHistory(): void {
  for (const cb of swarmHistoryListeners) cb();
}

export function getSwarmHistory(): Readonly<SwarmHistoryState> {
  return state;
}

export function resetSwarmHistory(): void {
  state = createEmptyState();
  notifySwarmHistory();
}

export function touchSwarmHeldHero(totalTgTps: number, nowMs: number): void {
  if (totalTgTps > 0) {
    state.heldHero = { value: totalTgTps, at: nowMs };
  }
}

/** Keep matching lane histories when live engines stay up; wipe only when all engines stop. */
export function syncSwarmEngines(engineSignature: string): void {
  if (engineSignature === "") {
    state.laneHistory.clear();
    state.sparkHistory = [];
    state.pulses = [];
    state.prevThreadActive.clear();
    state.heldHero = { value: 0, at: -SWARM_PEAK_HOLD_MS };
    state.lastSampleAt = -SWARM_SAMPLE_INTERVAL_MS;
    state.engineSignature = "";
    return;
  }
  state.engineSignature = engineSignature;
}

export function sampleSwarmHistory(summary: SwarmSummary, nowMs: number): void {
  touchSwarmHeldHero(summary.totalTgTps, nowMs);

  const activeKeys = new Set<string>();
  for (const lane of summary.lanes) {
    activeKeys.add(lane.key);
    let buf = state.laneHistory.get(lane.key);
    if (!buf) {
      buf = [];
      state.laneHistory.set(lane.key, buf);
    }
    const intensity =
      lane.phase === "TG"
        ? Math.min(1, Math.max(0.32, lane.genTps / 180))
        : lane.phase === "PP"
          ? 0.9
          : lane.phase === "TOOL"
            ? 0.45
            : 0;
    const tps =
      lane.phase === "TG" ? lane.genTps : lane.phase === "PP" ? lane.ppTps : 0;
    buf.push({
      phase: lane.phase,
      intensity,
      cacheRatio: lane.cacheRatio,
      tps,
    });
    if (buf.length > SWARM_HISTORY_COLS) {
      buf.shift();
    }
  }

  if (summary.lanes.length > 0) {
    for (const key of state.laneHistory.keys()) {
      if (!activeKeys.has(key)) {
        state.laneHistory.delete(key);
      }
    }
  }

  state.sparkHistory.push({ brain: summary.brainTgTps, worker: summary.workerTgTps });
  if (state.sparkHistory.length > SWARM_SPARK_HISTORY) {
    state.sparkHistory.shift();
  }

  state.pulses = state.pulses.filter((p) => nowMs - p.startedAt < SWARM_PULSE_DURATION_MS);
  state.lastSampleAt = nowMs;
  notifySwarmHistory();
}

export function recordSwarmThreadTransitions(
  summary: SwarmSummary,
  threads: Record<string, HarnessThreadState>,
  nowMs: number,
): void {
  const prev = state.prevThreadActive;
  const next = new Map<string, boolean>();
  const laneByThread = new Map<string, string>();
  for (const lane of summary.lanes) {
    if (lane.threadId) {
      laneByThread.set(lane.threadId, lane.key);
    }
  }
  for (const t of Object.values(threads)) {
    const isAct = t.status === "active";
    next.set(t.id, isAct);
    if (t.parentThreadId == null) continue;
    const wasAct = prev.get(t.id);
    if (wasAct === undefined && isAct) {
      const key = laneByThread.get(t.id);
      if (key) state.pulses.push({ laneKey: key, startedAt: nowMs, kind: "spawn" });
    } else if (wasAct === true && !isAct) {
      const key = laneByThread.get(t.id);
      if (key) state.pulses.push({ laneKey: key, startedAt: nowMs, kind: "done" });
    }
  }
  state.prevThreadActive = next;
  if (state.pulses.length > 0) notifySwarmHistory();
}
