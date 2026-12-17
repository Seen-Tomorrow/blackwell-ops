import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { frontendPollEnabled } from "./debugFlags";
import type { LogBatch, SystemEvent } from "./types";
import {
  LOAD_PHASE_ORDER,
  type LoadPhaseId,
  maxPhase,
  parseLoadLogLine,
} from "./fusionLoadParser";

const PHASE_DWELL_MS = 750;
const DWELL_PHASES: LoadPhaseId[] = ["server", "ready"];

export interface BooterSession {
  slotIdx: number;
  port: number;
  logPhase: LoadPhaseId;
  phase: LoadPhaseId;
  tickerLines: string[];
  layerCurrent: number;
  layerTotal: number;
  /** 0..1 from GET /models/sse when available; -1 = unknown */
  loadProgress01: number;
  loadStage: string;
  /** Where phase/progress is coming from right now */
  progressSource: "none" | "sse" | "logs";
  pingAttempts: number;
  startedAt: number;
  phaseSince: number;
  diskReadMibPerS: number;
  logGpuIndices: number[];
  loadFailed: boolean;
  loadErrorReason: string;
  vramBaseline: Record<number, number>;
  baselineCaptured: boolean;
  revision: number;
}

function createSession(slotIdx: number, port: number, modelLayerTotal: number): BooterSession {
  const now = Date.now();
  return {
    slotIdx,
    port,
    logPhase: "spawn",
    phase: "spawn",
    tickerLines: [],
    layerCurrent: 0,
    layerTotal: modelLayerTotal,
    loadProgress01: -1,
    loadStage: "",
    progressSource: "none",
    pingAttempts: 0,
    startedAt: now,
    phaseSince: now,
    diskReadMibPerS: 0,
    logGpuIndices: [],
    loadFailed: false,
    loadErrorReason: "",
    vramBaseline: {},
    baselineCaptured: false,
    revision: 0,
  };
}

const sessions = new Map<number, BooterSession>();
const subscribers = new Map<number, Set<() => void>>();

function notify(slotIdx: number) {
  subscribers.get(slotIdx)?.forEach((cb) => cb());
}

function bump(session: BooterSession) {
  session.revision += 1;
  notify(session.slotIdx);
}

function applyLogPhase(session: BooterSession, incoming: LoadPhaseId) {
  session.logPhase = maxPhase(session.logPhase, incoming);
}

function markLoadFailed(session: BooterSession, reason: string) {
  session.loadFailed = true;
  session.loadErrorReason = reason.trim() || "Model load failed";
  bump(session);
}

function processLogText(session: BooterSession, text: string, notifyNow = true): boolean {
  const parsed = parseLoadLogLine(text);
  let changed = false;

  if (parsed.tickerLine) {
    session.tickerLines = [...session.tickerLines.slice(-2), parsed.tickerLine];
    changed = true;
  }
  if (parsed.phase) {
    const prev = session.logPhase;
    applyLogPhase(session, parsed.phase);
    if (session.logPhase !== prev) {
      changed = true;
      if (session.progressSource !== "sse") {
        session.progressSource = "logs";
      }
    }
  }
  if (parsed.loadFailed) {
    markLoadFailed(session, parsed.loadErrorReason ?? text);
    return false;
  }
  if (parsed.layerCurrent != null) {
    const next = Math.max(session.layerCurrent, parsed.layerCurrent);
    if (next !== session.layerCurrent) {
      session.layerCurrent = next;
      changed = true;
      if (session.progressSource !== "sse") session.progressSource = "logs";
    }
  }
  if (parsed.layerTotal != null) {
    const next = Math.max(session.layerTotal, parsed.layerTotal);
    if (next !== session.layerTotal) {
      session.layerTotal = next;
      changed = true;
    }
  }
  if (parsed.gpuIndex != null && !session.logGpuIndices.includes(parsed.gpuIndex)) {
    session.logGpuIndices = [...session.logGpuIndices, parsed.gpuIndex].sort((a, b) => a - b);
    changed = true;
  }

  if (changed && notifyNow) bump(session);
  return changed;
}

/** Map llama-server SSE load progress → boot phases (prefer over pure stderr). */
function applySseProgress(
  session: BooterSession,
  payload: {
    status?: string;
    stage?: string;
    stages?: string[];
    value?: number | null;
  },
) {
  let changed = false;
  const status = (payload.status ?? "").toLowerCase();
  const stage = (payload.stage ?? "").trim();
  const valueRaw = payload.value;
  const value =
    typeof valueRaw === "number" && Number.isFinite(valueRaw)
      ? Math.min(1, Math.max(0, valueRaw))
      : null;

  if (session.progressSource !== "sse") {
    session.progressSource = "sse";
    changed = true;
  }

  const pctLabel = value != null ? `${(value * 100).toFixed(0)}%` : null;
  if (stage || pctLabel) {
    const tick = stage
      ? pctLabel
        ? `SSE ${stage} ${pctLabel}`
        : `SSE ${stage}`
      : `SSE load ${pctLabel}`;
    const last = session.tickerLines[session.tickerLines.length - 1];
    if (last !== tick) {
      session.tickerLines = [...session.tickerLines.slice(-2), tick];
      changed = true;
    }
  }
  if (stage && stage !== session.loadStage) {
    session.loadStage = stage;
    changed = true;
  }

  if (value != null && value !== session.loadProgress01) {
    session.loadProgress01 = value;
    changed = true;
    if (session.layerTotal > 0) {
      const nextLayer = Math.max(
        session.layerCurrent,
        Math.min(session.layerTotal, Math.round(value * session.layerTotal)),
      );
      if (nextLayer !== session.layerCurrent) {
        session.layerCurrent = nextLayer;
      }
    }
  }

  let incoming: LoadPhaseId | null = null;
  if (status === "loaded" || status === "ready") {
    incoming = "ready";
  } else if (status === "failed") {
    markLoadFailed(session, stage || "Model load failed");
    return;
  } else if (status === "loading" || value != null || stage) {
    const stageL = stage.toLowerCase();
    if (stageL.includes("kv") || stageL.includes("cache")) {
      incoming = "kv";
    } else if (value != null && value >= 0.97) {
      incoming = "server";
    } else if (value != null && value >= 0.02) {
      incoming = "weights";
    } else if (stageL.includes("mmproj") || stageL.includes("text") || stageL.includes("model")) {
      incoming = "weights";
    } else if (value != null && value >= 0) {
      incoming = value > 0 ? "weights" : "spawn";
    }
  }

  if (incoming) {
    const prev = session.logPhase;
    applyLogPhase(session, incoming);
    if (session.logPhase !== prev) changed = true;
  }

  if (changed) bump(session);
}

function hasActiveBootingSession(): boolean {
  for (const session of sessions.values()) {
    if (!session.loadFailed && session.phase !== "ready") return true;
  }
  return false;
}

let ladderTimer: ReturnType<typeof setInterval> | null = null;
let pingTimer: ReturnType<typeof setInterval> | null = null;
const unlisteners: UnlistenFn[] = [];

function stopBootTimers() {
  if (ladderTimer !== null) {
    clearInterval(ladderTimer);
    ladderTimer = null;
  }
  if (pingTimer !== null) {
    clearInterval(pingTimer);
    pingTimer = null;
  }
}

function syncBootTimers() {
  if (!frontendPollEnabled() || !hasActiveBootingSession()) {
    stopBootTimers();
    return;
  }
  if (ladderTimer === null) {
    ladderTimer = setInterval(tickPhaseLadder, 40);
  }
  if (pingTimer === null) {
    pingTimer = setInterval(() => {
      if (typeof document !== "undefined" && document.hidden) return;
      for (const session of sessions.values()) {
        if (session.loadFailed || session.phase === "ready") continue;
        session.pingAttempts += 1;
        bump(session);
      }
      if (!hasActiveBootingSession()) stopBootTimers();
    }, 500);
  }
}

function tickPhaseLadder() {
  const now = Date.now();
  let anyActive = false;
  for (const session of sessions.values()) {
    if (session.loadFailed || session.phase === "ready") continue;
    anyActive = true;

    const logIdx = LOAD_PHASE_ORDER.indexOf(session.logPhase);
    const dispIdx = LOAD_PHASE_ORDER.indexOf(session.phase);
    if (dispIdx >= logIdx) continue;

    if (DWELL_PHASES.includes(session.phase) && now - session.phaseSince < PHASE_DWELL_MS) {
      continue;
    }

    session.phase = LOAD_PHASE_ORDER[dispIdx + 1];
    session.phaseSince = now;
    bump(session);
  }
  if (!anyActive || !hasActiveBootingSession()) {
    stopBootTimers();
  }
}

let listenersReady = false;

function registerListener<T>(event: string, handler: (e: { payload: T }) => void) {
  void listen<T>(event, handler)
    .then((fn) => {
      if (!listenersReady) {
        fn();
      } else {
        unlisteners.push(fn);
      }
    })
    .catch(() => {});
}

function ensureGlobalListeners() {
  if (listenersReady) return;
  listenersReady = true;

  registerListener<LogBatch>("engine-log-batch", (e) => {
    const batch = e.payload;
    const session = sessions.get(batch.slot);
    // Once boot reaches "ready", runtime inference logs have no boot phase to parse.
    if (!session || session.loadFailed || session.phase === "ready") return;
    let changed = false;
    for (const entry of batch.entries) {
      if (session.loadFailed) break;
      if (processLogText(session, entry.text, false)) changed = true;
    }
    if (changed && !session.loadFailed) bump(session);
  });

  registerListener<SystemEvent>("engine-system", (e) => {
    const ev = e.payload;
    const session = sessions.get(ev.slot);
    if (!session || session.loadFailed || session.phase === "ready") return;
    let changed = processLogText(session, ev.text, false);
    if (ev.text.includes("readiness=")) {
      const prev = session.logPhase;
      applyLogPhase(session, "ready");
      if (session.logPhase !== prev) changed = true;
    }
    if (changed && !session.loadFailed) bump(session);
  });

  registerListener<{ slot: number; reason?: string }>("engine-load-failed", (e) => {
    const session = sessions.get(e.payload.slot);
    if (!session) return;
    markLoadFailed(session, e.payload.reason ?? "Model load failed");
    syncBootTimers();
  });

  registerListener<{
    slot: number;
    port?: number;
    status?: string;
    stage?: string;
    stages?: string[];
    value?: number | null;
    event?: string;
  }>("engine-load-progress", (e) => {
    const p = e.payload;
    const session = sessions.get(p.slot);
    if (!session || session.loadFailed || session.phase === "ready") return;
    if (p.port != null && session.port !== p.port) return;
    applySseProgress(session, p);
  });

  registerListener<{ slot: number }>("slot-cleared", (e) => {
    clearBooterSession(e.payload.slot);
  });

  registerListener("engines-all-stopped", () => {
    clearAllBooterSessions();
  });
}

if (import.meta.hot) {
  import.meta.hot.dispose(() => {
    listenersReady = false;
    stopBootTimers();
    while (unlisteners.length > 0) {
      unlisteners.pop()?.();
    }
  });
}

export function subscribeBooterSession(slotIdx: number, cb: () => void): () => void {
  ensureGlobalListeners();
  let set = subscribers.get(slotIdx);
  if (!set) {
    set = new Set();
    subscribers.set(slotIdx, set);
  }
  set.add(cb);
  return () => {
    set?.delete(cb);
    if (set && set.size === 0) subscribers.delete(slotIdx);
  };
}

export function getBooterSession(slotIdx: number): BooterSession | null {
  return sessions.get(slotIdx) ?? null;
}

export function getBooterRevision(slotIdx: number): number {
  return sessions.get(slotIdx)?.revision ?? 0;
}

export function initBooterSession(
  slotIdx: number,
  port: number,
  modelLayerTotal: number,
): BooterSession {
  ensureGlobalListeners();
  const existing = sessions.get(slotIdx);
  if (existing && existing.port === port && !existing.loadFailed) {
    if (modelLayerTotal > existing.layerTotal) {
      existing.layerTotal = modelLayerTotal;
      bump(existing);
    }
    return existing;
  }

  const session = createSession(slotIdx, port, modelLayerTotal);
  sessions.set(slotIdx, session);
  bump(session);
  syncBootTimers();
  return session;
}

export function patchBooterSession(slotIdx: number, patch: Partial<BooterSession>) {
  const session = sessions.get(slotIdx);
  if (!session) return;
  let changed = false;
  for (const [k, v] of Object.entries(patch) as Array<[keyof BooterSession, unknown]>) {
    if (session[k] !== v) {
      changed = true;
      break;
    }
  }
  if (!changed) return;
  Object.assign(session, patch);
  bump(session);
}

function clearBooterSession(slotIdx: number) {
  if (sessions.delete(slotIdx)) {
    notify(slotIdx);
    syncBootTimers();
  }
}

function clearAllBooterSessions() {
  if (sessions.size === 0) return;
  const slots = [...sessions.keys()];
  sessions.clear();
  stopBootTimers();
  slots.forEach(notify);
}

export function elapsedSecForSession(session: BooterSession): number {
  return Math.floor((Date.now() - session.startedAt) / 1000);
}