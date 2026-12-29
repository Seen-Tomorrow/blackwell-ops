/**
 * Pure A/B comparison math for dual Fusion panes (e.g. VANILLA vs BLACKWELL).
 *
 * Prefers pinned benchmark results from `benchPortStore` when available, falling
 * back to live/frozen `FusionUpdate` metrics so comparison stays live even during
 * non-bench or mid-run workloads.
 */
import type { FusionUpdate, GpuInfo, StackEntry } from "./types";
import type { BenchPortState } from "./benchPortStore";

export type AbLabel = "A" | "B";
export type AbVramSource = "nvml" | "ledger";

export interface AbPaneSnapshot {
  label: AbLabel;
  profileLabel?: string;
  vramMib?: number;
  vramSource?: AbVramSource;
  fusion: FusionUpdate | null;
  bench: Pick<BenchPortState, "tgResult" | "ppResult" | "tgRunMeta" | "ppRunMeta"> | null;
}

interface AbRateDelta {
  base: number;
  cand: number;
  pct: number;
  ratio: number;
  delta: number;
  source: "bench" | "live";
}

interface AbItlDelta {
  baseMs: number;
  candMs: number;
  /** Negative means faster (lower inter-token latency). */
  pct: number;
}

interface AbVramDelta {
  baseGib: number;
  candGib: number;
  /** Candidate minus baseline in GiB (negative = candidate uses less VRAM). */
  deltaGib: number;
  pct: number;
  source: AbVramSource;
}

export interface AbCompareSummary {
  baseline: AbLabel;
  candidate: AbLabel;
  baseProfile: string | null;
  candProfile: string | null;
  tg: AbRateDelta | null;
  itl: AbItlDelta | null;
  pp: AbRateDelta | null;
  /** Speculative acceptance delta in percentage points (`cand - base`). */
  specDeltaPp: number | null;
  /** Actual VRAM comparison in GiB (`cand - base`), always populated when both panes report VRAM. */
  vram: AbVramDelta | null;
  /** Non-null when both panes have TG bench results from incompatible recipes (e.g. ×48 vs ×24). */
  tgMismatch: string | null;
  /** Non-null when both panes have PP bench results from incompatible recipes (e.g. 8K vs 32K). */
  ppMismatch: string | null;
  /** Compact shared bench recipe label (e.g. `CODE`, `PROSE · @4K`) when bench metrics match. */
  recipeTag: string | null;
  winner: AbLabel | "tie" | null;
}

function parseGpuMaskIndices(mask: string | undefined | null): number[] {
  if (!mask) return [];
  const seen = new Set<number>();
  const out: number[] = [];
  for (const part of mask.split(",")) {
    const cleaned = part.trim().replace(/^GPU-/i, "");
    if (!/^\d+$/.test(cleaned)) continue;
    const idx = Number.parseInt(cleaned, 10);
    if (Number.isInteger(idx) && idx >= 0 && !seen.has(idx)) {
      seen.add(idx);
      out.push(idx);
    }
  }
  return out;
}

/**
 * Resolve true live VRAM for one engine seat.
 *
 * Prefers live NVML `memory_used` (the exact same `nvmlMemory_v2_t.used` figure Memory Log
 * records, which captures post-launch allocations such as Blackwell's lazy MXFP8 repack cache
 * and CUDA graphs) whenever the engine's GPU(s) are not shared with another active seat.
 * Falls back to the launch-time `/memory` ledger (`vram_mib`) when GPUs are shared or NVML
 * is unavailable.
 */
export function resolveEngineLiveVramMib(
  slotIdx: number | null | undefined,
  gpuMask: string | undefined,
  ledgerVramMib: number | undefined,
  gpus: readonly GpuInfo[],
  stack: readonly Pick<StackEntry, "idx" | "status" | "gpu">[],
): { mib: number; source: AbVramSource } | null {
  const mine = parseGpuMaskIndices(gpuMask);
  if (mine.length > 0 && gpus.length > 0) {
    const otherActive = stack.filter(
      (s) => s.idx !== slotIdx && (s.status === "RUNNING" || s.status === "LOADING"),
    );
    const otherGpuSet = new Set<number>();
    let otherUnknownMask = false;
    for (const s of otherActive) {
      const indices = parseGpuMaskIndices(s.gpu);
      if (indices.length === 0) {
        otherUnknownMask = true;
      } else {
        for (const i of indices) otherGpuSet.add(i);
      }
    }
    const sharesGpu =
      (otherUnknownMask && gpus.length <= 1) || mine.some((idx) => otherGpuSet.has(idx));
    if (!sharesGpu) {
      let sumMib = 0;
      let allMatched = true;
      for (const idx of mine) {
        const g = gpus.find((item) => item.index === idx);
        if (!g || !Number.isFinite(g.memory_used) || g.memory_used <= 0) {
          allMatched = false;
          break;
        }
        sumMib += g.memory_used;
      }
      if (allMatched && sumMib > 0) {
        return { mib: sumMib, source: "nvml" };
      }
    }
  }

  if (typeof ledgerVramMib === "number" && Number.isFinite(ledgerVramMib) && ledgerVramMib > 0) {
    return { mib: ledgerVramMib, source: "ledger" };
  }
  return null;
}

const MAX_VALID_TPS = 200_000;

function validRate(n: number | null | undefined): number | null {
  if (typeof n !== "number" || !Number.isFinite(n)) return null;
  return n > 0 && n < MAX_VALID_TPS ? n : null;
}

function resolveTg(snap: AbPaneSnapshot): { rate: number; itlMs: number | null; source: "bench" | "live" } | null {
  const tgRes = snap.bench?.tgResult;
  if (tgRes?.success) {
    const sys = validRate(
      (tgRes.parallel_requests ?? 1) > 1 && tgRes.aggregate_gen_tps
        ? tgRes.aggregate_gen_tps
        : tgRes.gen_tps,
    );
    if (sys != null) {
      const par = Math.max(1, tgRes.parallel_requests ?? 1);
      const perReq =
        par > 1
          ? validRate(tgRes.per_request_gen_tps) ?? sys / par
          : sys;
      const itlMs =
        tgRes.itl_ms > 0 && Number.isFinite(tgRes.itl_ms)
          ? tgRes.itl_ms
          : perReq > 0
            ? 1000 / perReq
            : null;
      return { rate: sys, itlMs, source: "bench" };
    }
  }

  const f = snap.fusion;
  if (!f) return null;
  const rate =
    (f.requestClosed ? validRate(f.genTps) : null)
    ?? validRate(f.genTpsSession)
    ?? validRate(f.genTps)
    ?? validRate(f.genTpsInstant);
  if (rate == null) return null;

  const perSlot =
    validRate(f.genTpsPerSlot)
    ?? validRate(f.genTpsPerSlotInstant)
    ?? rate / Math.max(1, f.concurrentSlots ?? 1);
  return {
    rate,
    itlMs: perSlot > 0 ? 1000 / perSlot : null,
    source: "live",
  };
}

function resolvePp(snap: AbPaneSnapshot): { rate: number; source: "bench" | "live" } | null {
  const ppRes = snap.bench?.ppResult;
  if (ppRes?.success) {
    const r = validRate(ppRes.bench_prefill_tps);
    if (r != null) return { rate: r, source: "bench" };
  }
  const f = snap.fusion;
  if (!f) return null;
  const r = validRate(f.prefillTpsSession) ?? validRate(f.prefillTpsInstant);
  return r != null ? { rate: r, source: "live" } : null;
}

function shortProfile(raw: string | undefined): string | null {
  const t = (raw ?? "").trim();
  if (!t) return null;
  return t.split(/\s+/)[0]!.toUpperCase();
}

function formatCompactK(n: number): string {
  return n >= 1024 && n % 1024 === 0
    ? `${n / 1024}K`
    : n >= 1000
      ? `${Math.floor(n / 1000)}K`
      : String(n);
}

function tgBenchMismatch(basePane: AbPaneSnapshot, candPane: AbPaneSnapshot): string | null {
  const bRes = basePane.bench?.tgResult;
  const cRes = candPane.bench?.tgResult;
  if (!bRes?.success || !cRes?.success) return null;
  const bMeta = basePane.bench?.tgRunMeta;
  const cMeta = candPane.bench?.tgRunMeta;
  const diffs: string[] = [];

  const bPar = bMeta?.parallel ?? bRes.parallel_requests ?? 1;
  const cPar = cMeta?.parallel ?? cRes.parallel_requests ?? 1;
  if (bPar !== cPar) diffs.push(`×${bPar} vs ×${cPar}`);

  if (bMeta && cMeta) {
    if (bMeta.promptMode !== cMeta.promptMode) {
      diffs.push(`${bMeta.promptMode} vs ${cMeta.promptMode}`);
    }
    if (bMeta.nPredict !== cMeta.nPredict) {
      diffs.push(`${formatCompactK(bMeta.nPredict)} vs ${formatCompactK(cMeta.nPredict)} tok`);
    }
    if (bMeta.prefillTokens !== cMeta.prefillTokens) {
      diffs.push(`@${formatCompactK(bMeta.prefillTokens)} vs @${formatCompactK(cMeta.prefillTokens)}`);
    }
  }
  return diffs.length > 0 ? diffs.join(" · ") : null;
}

function ppBenchMismatch(basePane: AbPaneSnapshot, candPane: AbPaneSnapshot): string | null {
  const bRes = basePane.bench?.ppResult;
  const cRes = candPane.bench?.ppResult;
  if (!bRes?.success || !cRes?.success) return null;
  const bMeta = basePane.bench?.ppRunMeta;
  const cMeta = candPane.bench?.ppRunMeta;
  const diffs: string[] = [];

  if (bMeta && cMeta) {
    if (bMeta.promptMode !== cMeta.promptMode) {
      diffs.push(`${bMeta.promptMode} vs ${cMeta.promptMode}`);
    }
    if (bMeta.targetTokens !== cMeta.targetTokens) {
      diffs.push(`${formatCompactK(bMeta.targetTokens)} vs ${formatCompactK(cMeta.targetTokens)}`);
    }
  } else if (bRes.bench_prompt_tokens_actual > 0 && cRes.bench_prompt_tokens_actual > 0) {
    const hi = Math.max(bRes.bench_prompt_tokens_actual, cRes.bench_prompt_tokens_actual);
    const tol = Math.max(64, hi * 0.05);
    if (Math.abs(bRes.bench_prompt_tokens_actual - cRes.bench_prompt_tokens_actual) > tol) {
      diffs.push(
        `${formatCompactK(bRes.bench_prompt_tokens_actual)} vs ${formatCompactK(cRes.bench_prompt_tokens_actual)}`,
      );
    }
  }
  return diffs.length > 0 ? diffs.join(" · ") : null;
}

export function computeAbCompare(
  paneA: AbPaneSnapshot,
  paneB: AbPaneSnapshot,
  baseline: AbLabel = "A",
): AbCompareSummary {
  const basePane = baseline === "A" ? paneA : paneB;
  const candPane = baseline === "A" ? paneB : paneA;
  const candidate: AbLabel = baseline === "A" ? "B" : "A";

  const baseTg = resolveTg(basePane);
  const candTg = resolveTg(candPane);
  // Never mix a pinned bench score on one pane with live SSE on the other.
  const tgSameKind = baseTg != null && candTg != null && baseTg.source === candTg.source;
  const tgMismatch =
    tgSameKind && baseTg.source === "bench" ? tgBenchMismatch(basePane, candPane) : null;
  const tg: AbRateDelta | null =
    tgSameKind && !tgMismatch
      ? {
          base: baseTg.rate,
          cand: candTg.rate,
          pct: ((candTg.rate - baseTg.rate) / baseTg.rate) * 100,
          ratio: candTg.rate / baseTg.rate,
          delta: candTg.rate - baseTg.rate,
          source: baseTg.source,
        }
      : null;

  const itl: AbItlDelta | null =
    tg != null && baseTg?.itlMs != null && candTg?.itlMs != null && baseTg.itlMs > 0
      ? {
          baseMs: baseTg.itlMs,
          candMs: candTg.itlMs,
          pct: ((candTg.itlMs - baseTg.itlMs) / baseTg.itlMs) * 100,
        }
      : null;

  const basePp = resolvePp(basePane);
  const candPp = resolvePp(candPane);
  const ppSameKind = basePp != null && candPp != null && basePp.source === candPp.source;
  const ppMismatch =
    ppSameKind && basePp.source === "bench" ? ppBenchMismatch(basePane, candPane) : null;
  const pp: AbRateDelta | null =
    ppSameKind && !ppMismatch
      ? {
          base: basePp.rate,
          cand: candPp.rate,
          pct: ((candPp.rate - basePp.rate) / basePp.rate) * 100,
          ratio: candPp.rate / basePp.rate,
          delta: candPp.rate - basePp.rate,
          source: basePp.source,
        }
      : null;

  const recipeParts: string[] = [];
  const matchedPromptMode =
    (tg?.source === "bench" ? basePane.bench?.tgRunMeta?.promptMode : undefined)
    ?? (pp?.source === "bench" ? basePane.bench?.ppRunMeta?.promptMode : undefined);
  if (matchedPromptMode) recipeParts.push(matchedPromptMode.toUpperCase());
  const matchedPrefill =
    tg?.source === "bench" ? basePane.bench?.tgRunMeta?.prefillTokens : undefined;
  if (matchedPrefill != null && matchedPrefill > 512) {
    recipeParts.push(`@${formatCompactK(matchedPrefill)}`);
  }
  const recipeTag = recipeParts.length > 0 ? recipeParts.join(" · ") : null;

  const baseSpec =
    basePane.fusion?.specDraftAcceptRateLast != null
    && (basePane.fusion.specDraftGeneratedLast ?? 0) > 0
      ? basePane.fusion.specDraftAcceptRateLast * 100
      : null;
  const candSpec =
    candPane.fusion?.specDraftAcceptRateLast != null
    && (candPane.fusion.specDraftGeneratedLast ?? 0) > 0
      ? candPane.fusion.specDraftAcceptRateLast * 100
      : null;
  const specDeltaPp = baseSpec != null && candSpec != null ? candSpec - baseSpec : null;

  const vram: AbVramDelta | null =
    basePane.vramMib != null
    && candPane.vramMib != null
    && basePane.vramMib > 0
    && candPane.vramMib > 0
      ? (() => {
          const baseGib = basePane.vramMib! / 1024;
          const candGib = candPane.vramMib! / 1024;
          const deltaGib = candGib - baseGib;
          return {
            baseGib,
            candGib,
            deltaGib,
            pct: baseGib > 0 ? (deltaGib / baseGib) * 100 : 0,
            source:
              basePane.vramSource === "nvml" && candPane.vramSource === "nvml"
                ? "nvml"
                : "ledger",
          };
        })()
      : null;

  const headline = tg ?? pp;
  const winner: AbLabel | "tie" | null =
    headline == null
      ? null
      : Math.abs(headline.pct) < 0.5
        ? "tie"
        : headline.pct > 0
          ? candidate
          : baseline;

  return {
    baseline,
    candidate,
    baseProfile: shortProfile(basePane.profileLabel),
    candProfile: shortProfile(candPane.profileLabel),
    tg,
    itl,
    pp,
    specDeltaPp,
    vram,
    tgMismatch,
    ppMismatch,
    recipeTag,
    winner,
  };
}

export function formatSignedPct(pct: number): string {
  const sign = pct > 0.05 ? "+" : pct < -0.05 ? "\u2212" : "";
  return `${sign}${Math.abs(pct).toFixed(1)}%`;
}

export function formatSignedTps(delta: number): string {
  const sign = delta > 0.05 ? "+" : delta < -0.05 ? "\u2212" : "";
  const abs = Math.abs(delta);
  return `${sign}${abs >= 1000 ? abs.toFixed(0) : abs.toFixed(1)}`;
}
