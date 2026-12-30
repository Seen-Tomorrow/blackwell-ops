import type { SlotCtxInfo } from "../../lib/types";

export interface SlotRenderItem {
  index: number;
  isProcessing: boolean;
  speculative: boolean;
  isRoot: boolean;
  phase: "IDLE" | "PP" | "TG";
  genTps: number;
  ppTps: number;
  pct: number;
  capacity: number;
  sessionDecoded: number;
  promptTokens: number;
  promptProcessed: number;
  promptCache: number;
  nRemain: number | null;
}

export interface SlotBankSummary {
  total: number;
  activeCount: number;
  ppCount: number;
  tgCount: number;
  cachedCount: number;
  idleCount: number;
  peakPct: number;
  perSlotBudget: number;
}

export interface SlotRenderModel {
  items: SlotRenderItem[];
  summary: SlotBankSummary;
}

export interface SlotGridLayout {
  cols: number;
  rows: number;
}

export function formatTokenCount(n: number): string {
  // Binary K/M (÷1024) — matches the app's own `750k` -> 750*1024 = 768,000 token
  // convention (see parse_ctx_token_str). A 768,000-token ctx displays as "750K".
  if (n >= 1024 * 1024) {
    const v = n / (1024 * 1024);
    return Number.isInteger(v) ? `${v}M` : `${v.toFixed(1)}M`;
  }
  if (n >= 1024) {
    const v = n / 1024;
    return Number.isInteger(v) ? `${v}K` : `${v.toFixed(1)}K`;
  }
  return n.toString();
}

/** Left hero-column width so 16–128 banks stay legible without crowding TG/PP heroes. */
export function fusionSlotColumnLayout(parallel: number): { widthPct: number; minWidth: number } {
  const n = Math.max(1, parallel || 1);
  if (n <= 8) return { widthPct: 26, minWidth: 144 };
  if (n <= 16) return { widthPct: 32, minWidth: 184 };
  if (n <= 32) return { widthPct: 36, minWidth: 212 };
  return { widthPct: 40, minWidth: 244 };
}

/**
 * Balanced silicon-die core grid for 1–128 slots.
 * Every factory parallel stop (1, 2, 4, 8, 16, 24, 32, 48, 64, 96, 128) fills cleanly
 * with zero empty pad cells.
 */
export function computeDieGrid(numSlots: number): SlotGridLayout {
  const n = Math.max(1, Math.floor(numSlots));
  if (n === 1) return { cols: 1, rows: 1 };
  if (n === 2) return { cols: 2, rows: 1 };
  if (n <= 4) return { cols: n, rows: 1 };
  if (n <= 8) return { cols: 4, rows: Math.ceil(n / 4) };
  if (n <= 32) return { cols: 8, rows: Math.ceil(n / 8) };
  if (n <= 48) return { cols: 12, rows: Math.ceil(n / 12) };
  return { cols: 16, rows: Math.ceil(n / 16) };
}

/**
 * Tall vertical VU spectrum bank geometry for 2–128 slots:
 * - 2..64: single full-height sweeping row of vertical bars.
 * - 65..128: two stacked tall rows (48/row at x96, 64/row at x128).
 */
export function computeSpecGrid(numSlots: number): SlotGridLayout {
  const n = Math.max(1, Math.floor(numSlots));
  if (n <= 64) return { cols: n, rows: 1 };
  const rows = Math.ceil(n / 64);
  return { cols: Math.ceil(n / rows), rows };
}

function slotCapacity(
  slot: SlotCtxInfo | undefined,
  ctxPerSlot: number,
  ctxTotal: number,
  numSlots: number,
  unifiedKv?: boolean,
): number {
  const fairShare =
    numSlots > 1 && ctxTotal > 0 ? Math.max(1, Math.floor(ctxTotal / numSlots)) : ctxTotal;
  const raw =
    slot?.nCtxSlot && slot.nCtxSlot > 0
      ? slot.nCtxSlot
      : ctxPerSlot > 0
        ? ctxPerSlot
        : fairShare;
  // Under --kv-unified, llama-server reports min(ctxTotal, n_ctx_train) as every
  // slot's n_ctx. Normalize to the fair per-slot share (ctxTotal / parallel) so a full
  // concurrent wave fills bars to 100% instead of capping at 100/N %.
  if (
    numSlots > 1
    && fairShare > 0
    && ctxTotal > 0
    && ((unifiedKv && raw > fairShare) || raw >= ctxTotal)
  ) {
    return fairShare;
  }
  return raw;
}

function slotUsage(slot: SlotCtxInfo | undefined, capacity: number): { pct: number; tokenBase: number } {
  const liveSum = (slot?.promptTokensProcessed ?? 0) + (slot?.n_decoded ?? 0);
  const tokenBase = Math.max(slot?.sessionNDecoded ?? 0, liveSum);
  const denom = capacity > 0 ? capacity : 0;
  const pct = denom > 0 ? Math.min((tokenBase / denom) * 100, 100) : 0;
  return { pct, tokenBase };
}

export function buildSlotRenderModel(
  slotCtx: SlotCtxInfo[],
  parallel: number,
  ctxPerSlot: number,
  ctxTotal: number,
  rootSlotIndex?: number,
  unifiedKv?: boolean,
): SlotRenderModel {
  const numSlots = Math.max(1, Math.floor(parallel || 1));
  const byId = new Map<number, SlotCtxInfo>();
  for (const s of slotCtx) {
    byId.set(s.id, s);
  }

  const items: SlotRenderItem[] = new Array(numSlots);
  let activeCount = 0;
  let ppCount = 0;
  let tgCount = 0;
  let cachedCount = 0;
  let idleCount = 0;
  let peakPct = 0;

  for (let i = 0; i < numSlots; i++) {
    const slot = byId.get(i);
    const capacity = slotCapacity(slot, ctxPerSlot, ctxTotal, numSlots, unifiedKv);
    const { pct, tokenBase } = slotUsage(slot, capacity);
    const isProcessing = slot?.is_processing ?? false;
    const phase: "IDLE" | "PP" | "TG" = slot?.phase ?? (isProcessing ? "TG" : "IDLE");

    if (phase === "PP") {
      ppCount += 1;
      activeCount += 1;
    } else if (phase === "TG" || isProcessing) {
      tgCount += 1;
      activeCount += 1;
    } else if (pct > 0) {
      cachedCount += 1;
    } else {
      idleCount += 1;
    }
    if (pct > peakPct) peakPct = pct;

    items[i] = {
      index: i,
      isProcessing,
      speculative: slot?.speculative ?? false,
      isRoot: rootSlotIndex === i,
      phase,
      genTps: slot?.genTps ?? 0,
      ppTps: slot?.ppTps ?? 0,
      pct,
      capacity,
      sessionDecoded: tokenBase,
      promptTokens: slot?.promptTokens ?? 0,
      promptProcessed: slot?.promptTokensProcessed ?? 0,
      promptCache: slot?.promptTokensCache ?? 0,
      nRemain: slot?.nRemain != null && slot.nRemain >= 0 ? slot.nRemain : null,
    };
  }

  const fairPerSlotBudget = slotCapacity(undefined, ctxPerSlot, ctxTotal, numSlots, unifiedKv);

  return {
    items,
    summary: {
      total: numSlots,
      activeCount,
      ppCount,
      tgCount,
      cachedCount,
      idleCount,
      peakPct,
      perSlotBudget: fairPerSlotBudget,
    },
  };
}

export function formatSlotHoverReadout(slot: SlotRenderItem): string {
  const head = slot.isRoot ? `S${slot.index + 1}·ROOT` : `S${slot.index + 1}`;
  const parts = [head];
  if (slot.phase === "PP") {
    parts.push(slot.ppTps > 0 ? `PP ${Math.round(slot.ppTps).toLocaleString()} t/s` : "PP");
  } else if (slot.phase === "TG" || slot.isProcessing) {
    parts.push(slot.genTps > 0 ? `TG ${slot.genTps.toFixed(1)} t/s` : "TG");
  } else if (slot.pct > 0) {
    parts.push("CACHED");
  } else {
    parts.push("IDLE");
  }
  const used =
    slot.sessionDecoded > 0
      ? slot.sessionDecoded
      : Math.round((slot.pct / 100) * slot.capacity);
  if (slot.capacity > 0) {
    parts.push(`${formatTokenCount(used)}/${formatTokenCount(slot.capacity)} (${Math.round(slot.pct)}%)`);
  }
  if (slot.promptCache > 0 && slot.promptTokens > 0) {
    parts.push(`CACHE ${Math.round((slot.promptCache / slot.promptTokens) * 100)}%`);
  }
  if (slot.speculative) {
    parts.push("SPEC");
  }
  return parts.join(" · ");
}

export function formatSlotSummaryReadout(summary: SlotBankSummary): string {
  const parts: string[] = [];
  if (summary.ppCount > 0) parts.push(`${summary.ppCount} PP`);
  if (summary.tgCount > 0) parts.push(`${summary.tgCount} TG`);
  if (summary.cachedCount > 0 && summary.activeCount === 0) {
    parts.push(`${summary.cachedCount} CACHED`);
  }
  if (parts.length === 0) {
    parts.push(`IDLE · ${summary.total} SLOTS`);
  }
  if (summary.peakPct > 0) {
    parts.push(`PEAK ${Math.round(summary.peakPct)}%`);
  } else if (summary.perSlotBudget > 0) {
    parts.push(`${formatTokenCount(summary.perSlotBudget)}/SLOT`);
  }
  return parts.join(" · ");
}
