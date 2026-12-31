import { aliasRole } from "../../lib/harnessBinding";
import type { HarnessThreadState } from "../../lib/harnessTypes";
import type { FusionUpdate, SlotCtxInfo, StackEntry } from "../../lib/types";

export type SwarmLanePhase = "TG" | "PP" | "TOOL" | "IDLE";

export interface SwarmLaneSnapshot {
  key: string;
  engineSlotIdx: number;
  engineAlias: string;
  engineRole: "brain" | "worker" | "engine";
  port: number;
  physicalSlot: number;
  slotTag: string;
  isRoot: boolean;
  phase: SwarmLanePhase;
  genTps: number;
  ppTps: number;
  ppProgress: number;
  cacheRatio: number;
  ctxPct: number;
  agentLabel: string | null;
  toolName: string | null;
  threadId: string | null;
  threadActive: boolean;
}

export interface SwarmSummary {
  lanes: SwarmLaneSnapshot[];
  totalTgTps: number;
  brainTgTps: number;
  workerTgTps: number;
  totalPpTps: number;
  activeSlots: number;
  decodingSlots: number;
  prefillingSlots: number;
  toolSlots: number;
  totalSlots: number;
  avgCacheHitPct: number | null;
}

function normalizeEngineRole(alias: string): "brain" | "worker" | "engine" {
  const r = aliasRole(alias);
  if (r === "brain" || r === "worker") return r;
  return "engine";
}

function roleSortRank(role: "brain" | "worker" | "engine"): number {
  if (role === "brain") return 0;
  if (role === "worker") return 1;
  return 2;
}

function isBrainChildThread(t: HarnessThreadState): boolean {
  if (t.agentRole?.toLowerCase() === "specialist") return true;
  const seat = t.seatId.toLowerCase();
  return seat.includes("brain") || seat === "seat:0";
}

function extractInProgressTool(thread: HarnessThreadState): string | null {
  if (thread.status !== "active") return null;
  for (let i = thread.items.length - 1; i >= 0; i--) {
    const item = thread.items[i];
    if (item.type !== "commandExecution") continue;
    const st = (item.status ?? "").toLowerCase();
    if (st === "completed" || st === "failed" || st === "declined" || st === "cancelled") {
      return null;
    }
    const raw = (item.command ?? "tool").trim();
    const head = raw.split(" · ")[0].trim();
    const cleaned = head.startsWith("blackwell.") ? head.slice("blackwell.".length) : head;
    if (cleaned.startsWith('"') || cleaned.toLowerCase().includes("pwsh")) return "pwsh";
    const tok = cleaned.split(/\s+/)[0] || "tool";
    return tok.length > 16 ? tok.slice(0, 16) : tok;
  }
  return null;
}

function slotGpuState(
  slot: SlotCtxInfo | undefined,
  fusion: FusionUpdate | undefined,
  parallel: number,
): {
  gpuPhase: "IDLE" | "PP" | "TG";
  genTps: number;
  ppTps: number;
  ppProgress: number;
  cacheRatio: number;
  ctxPct: number;
} {
  const isProcessing = slot?.is_processing ?? false;
  const gpuPhase: "IDLE" | "PP" | "TG" =
    slot?.phase ?? (isProcessing ? (fusion?.phase === "PP" ? "PP" : "TG") : "IDLE");

  let genTps = 0;
  if (gpuPhase === "TG") {
    if (slot?.genTps && slot.genTps > 0) {
      genTps = slot.genTps;
    } else if (fusion && (fusion.genTpsPerSlotInstant ?? 0) > 0) {
      genTps = fusion.genTpsPerSlotInstant ?? 0;
    } else if (fusion && parallel === 1 && (fusion.genTpsInstant ?? 0) > 0) {
      genTps = fusion.genTpsInstant ?? 0;
    }
  }

  let ppTps = 0;
  if (gpuPhase === "PP") {
    const promptTotalForFloor = slot?.promptTokens ?? 0;
    const promptCacheForFloor = slot?.promptTokensCache ?? 0;
    const uncachedBudget = Math.max(0, promptTotalForFloor - promptCacheForFloor);
    const tinyPrefill = promptTotalForFloor > 0 && uncachedBudget < 1024;
    if (!tinyPrefill) {
      if (slot?.ppTps && slot.ppTps > 0) {
        ppTps = slot.ppTps;
      } else if (fusion && (fusion.prefillTpsInstant ?? 0) > 0) {
        ppTps = fusion.prefillTpsInstant ?? 0;
      }
    }
  }

  const promptTotal = slot?.promptTokens ?? 0;
  const promptProcessed = slot?.promptTokensProcessed ?? 0;
  const promptCache = slot?.promptTokensCache ?? 0;

  const ppProgress =
    gpuPhase === "PP" && promptTotal > 0
      ? Math.min(1, Math.max(0, promptProcessed / promptTotal))
      : 0;

  const cacheRatio =
    promptTotal > 0 && promptCache > 0
      ? Math.min(1, Math.max(0, promptCache / promptTotal))
      : 0;

  const cap =
    (slot?.nCtxSlot && slot.nCtxSlot > 0 ? slot.nCtxSlot : 0) ||
    (fusion?.ctxPerSlot && fusion.ctxPerSlot > 0 ? fusion.ctxPerSlot : 0) ||
    (fusion?.ctxTotal && fusion.ctxTotal > 0 ? Math.floor(fusion.ctxTotal / Math.max(1, parallel)) : 0);

  const used = slot?.sessionNDecoded ?? 0;
  const ctxPct = cap > 0 && used > 0 ? Math.min(100, (used / cap) * 100) : 0;

  return { gpuPhase, genTps, ppTps, ppProgress, cacheRatio, ctxPct };
}

function childShortLabel(thread: HarnessThreadState): string {
  const nick = thread.agentNickname?.trim();
  if (nick) return nick.replace(/^\/root\//, "");
  const title = thread.title?.trim();
  if (title) return title;
  return thread.id.slice(0, 8);
}

/**
 * Combine live per-slot GPU telemetry from active engines with Harness thread
 * activity so the SWARM monitor renders every physical slot's state accurately
 * without cross-slot cancellation when PP and TG overlap.
 */
export function buildSwarmSummary(
  entries: StackEntry[],
  snapshotsBySlot: Map<number, FusionUpdate>,
  threads: Record<string, HarnessThreadState>,
  activeThreadId: string | null,
): SwarmSummary {
  const orderedEntries = entries
    .slice()
    .sort((a, b) => {
      const ra = roleSortRank(normalizeEngineRole(a.alias));
      const rb = roleSortRank(normalizeEngineRole(b.alias));
      if (ra !== rb) return ra - rb;
      return a.idx - b.idx;
    });

  const allThreads = Object.values(threads);
  const rootThread =
    allThreads.find((t) => !t.parentThreadId && t.status === "active") ??
    (activeThreadId && threads[activeThreadId] && !threads[activeThreadId].parentThreadId
      ? threads[activeThreadId]
      : null);

  const childBelongsToRoot = (t: HarnessThreadState) =>
    !rootThread || t.parentThreadId === rootThread.id;

  const activeChildren = allThreads
    .filter((t) => t.parentThreadId != null && t.status === "active" && childBelongsToRoot(t))
    .sort((a, b) => {
      const dt = (b.updatedAt ?? 0) - (a.updatedAt ?? 0);
      return dt !== 0 ? dt : a.id.localeCompare(b.id);
    });

  const inactiveChildren = allThreads
    .filter((t) => t.parentThreadId != null && t.status !== "active" && childBelongsToRoot(t))
    .sort((a, b) => {
      const dt = (b.updatedAt ?? 0) - (a.updatedAt ?? 0);
      return dt !== 0 ? dt : a.id.localeCompare(b.id);
    });

  const remainingActiveBrain = new Set(activeChildren.filter(isBrainChildThread).map((t) => t.id));
  const remainingActiveWorker = new Set(
    activeChildren.filter((t) => !isBrainChildThread(t)).map((t) => t.id),
  );
  const byId = new Map(activeChildren.map((t) => [t.id, t]));

  const lanes: SwarmLaneSnapshot[] = [];
  let brainTgTps = 0;
  let workerTgTps = 0;
  let totalTgTps = 0;
  let totalPpTps = 0;
  let activeSlots = 0;
  let decodingSlots = 0;
  let prefillingSlots = 0;
  let toolSlots = 0;
  let cacheRatioSum = 0;
  let cacheRatioCount = 0;

  for (const entry of orderedEntries) {
    const role = normalizeEngineRole(entry.alias);
    const fusion = snapshotsBySlot.get(entry.idx);
    const parallel = Math.max(1, fusion?.parallel ?? entry.parallel ?? 1);
    const slotMap = new Map<number, SlotCtxInfo>();
    for (const s of fusion?.slotCtx ?? []) {
      slotMap.set(s.id, s);
    }

    // Bind active child threads in GPU-active-first order so busy slots get names first.
    const slotIndices = Array.from({ length: parallel }, (_, i) => i);
    const nonRootOrder = slotIndices
      .filter((i) => !(role === "brain" && i === 0))
      .sort((a, b) => {
        const aBusy = slotMap.get(a)?.is_processing ? 1 : 0;
        const bBusy = slotMap.get(b)?.is_processing ? 1 : 0;
        if (bBusy !== aBusy) return bBusy - aBusy;
        return a - b;
      });

    const boundThreadBySlot = new Map<number, HarnessThreadState | null>();
    if (role === "brain") {
      boundThreadBySlot.set(0, rootThread);
    }

    // Pass 1a: bind active children with exact matching physical slotId first.
    const roleMatches = (t: HarnessThreadState) =>
      role === "brain" ? isBrainChildThread(t) : role === "worker" ? !isBrainChildThread(t) : false;
    const roleActivePool =
      role === "brain" ? remainingActiveBrain : role === "worker" ? remainingActiveWorker : null;

    if (roleActivePool) {
      for (const idx of nonRootOrder) {
        for (const id of roleActivePool) {
          const cand = byId.get(id);
          if (cand && cand.slotId === idx && roleMatches(cand)) {
            boundThreadBySlot.set(idx, cand);
            roleActivePool.delete(id);
            break;
          }
        }
      }
      // Pass 1b: fallback for active children without an explicit/matched slotId (busy-slot-first).
      for (const idx of nonRootOrder) {
        if (boundThreadBySlot.has(idx)) continue;
        const nextId = roleActivePool.values().next().value;
        if (nextId) {
          boundThreadBySlot.set(idx, byId.get(nextId) ?? null);
          roleActivePool.delete(nextId);
        }
      }
      // Pass 2: retain the most recent completed child on any still-idle slot for click-to-inspect.
      for (const idx of nonRootOrder) {
        if (boundThreadBySlot.has(idx)) continue;
        const recent = inactiveChildren.find((t) => t.slotId === idx && roleMatches(t)) ?? null;
        if (recent) {
          boundThreadBySlot.set(idx, recent);
        }
      }
    }

    for (let phys = 0; phys < parallel; phys++) {
      const slot = slotMap.get(phys);
      const state = slotGpuState(slot, fusion, parallel);
      const isRoot = role === "brain" && phys === 0;
      const boundThread = boundThreadBySlot.get(phys) ?? null;
      const threadActive = Boolean(boundThread && boundThread.status === "active");

      let phase: SwarmLanePhase = state.gpuPhase;
      let toolName: string | null = null;
      if (phase === "IDLE" && threadActive && boundThread) {
        const tool = extractInProgressTool(boundThread);
        if (tool) {
          phase = "TOOL";
          toolName = tool;
        }
      }

      const slotTag =
        role === "brain"
          ? `B·S${phys + 1}`
          : role === "worker"
            ? `W·S${phys + 1}`
            : `E${entry.idx}·S${phys + 1}`;

      const agentLabel = isRoot
        ? "ROOT"
        : boundThread
          ? childShortLabel(boundThread)
          : null;

      if (phase === "TG") {
        decodingSlots += 1;
        activeSlots += 1;
        totalTgTps += state.genTps;
        if (role === "brain") brainTgTps += state.genTps;
        else if (role === "worker") workerTgTps += state.genTps;
      } else if (phase === "PP") {
        prefillingSlots += 1;
        activeSlots += 1;
        totalPpTps += state.ppTps;
        if (state.cacheRatio > 0) {
          cacheRatioSum += state.cacheRatio;
          cacheRatioCount += 1;
        }
      } else if (phase === "TOOL") {
        toolSlots += 1;
        activeSlots += 1;
      }

      lanes.push({
        key: `${entry.idx}:${phys}`,
        engineSlotIdx: entry.idx,
        engineAlias: entry.alias || entry.model_name,
        engineRole: role,
        port: entry.port,
        physicalSlot: phys,
        slotTag,
        isRoot,
        phase,
        genTps: state.genTps,
        ppTps: state.ppTps,
        ppProgress: state.ppProgress,
        cacheRatio: state.cacheRatio,
        ctxPct: state.ctxPct,
        agentLabel,
        toolName,
        threadId: boundThread?.id ?? null,
        threadActive,
      });
    }
  }

  return {
    lanes,
    totalTgTps,
    brainTgTps,
    workerTgTps,
    totalPpTps,
    activeSlots,
    decodingSlots,
    prefillingSlots,
    toolSlots,
    totalSlots: lanes.length,
    avgCacheHitPct: cacheRatioCount > 0 ? Math.round((cacheRatioSum / cacheRatioCount) * 100) : null,
  };
}
