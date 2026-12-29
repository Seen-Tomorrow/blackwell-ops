/**
 * Pure A/B comparison math for dual Fusion panes (e.g. VANILLA vs BLACKWELL).
 *
 * Prefers pinned benchmark results from `benchPortStore` when available, falling
 * back to live/frozen `FusionUpdate` metrics so comparison stays live even during
 * non-bench or mid-run workloads.
 */
import type { FusionUpdate } from "./types";
import type { BenchPortState } from "./benchPortStore";

export type AbLabel = "A" | "B";

export interface AbPaneSnapshot {
  label: AbLabel;
  profileLabel?: string;
  vramMib?: number;
  fusion: FusionUpdate | null;
  bench: Pick<BenchPortState, "tgResult" | "ppResult"> | null;
}

export interface AbRateDelta {
  base: number;
  cand: number;
  pct: number;
  ratio: number;
  delta: number;
  source: "bench" | "live";
}

export interface AbItlDelta {
  baseMs: number;
  candMs: number;
  /** Negative means faster (lower inter-token latency). */
  pct: number;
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
  /** VRAM delta in GiB (`cand - base`), omitted when below 0.05 GiB. */
  vramDeltaGib: number | null;
  winner: AbLabel | "tie" | null;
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
  const tg: AbRateDelta | null =
    baseTg && candTg
      ? {
          base: baseTg.rate,
          cand: candTg.rate,
          pct: ((candTg.rate - baseTg.rate) / baseTg.rate) * 100,
          ratio: candTg.rate / baseTg.rate,
          delta: candTg.rate - baseTg.rate,
          source: baseTg.source === "bench" && candTg.source === "bench" ? "bench" : "live",
        }
      : null;

  const itl: AbItlDelta | null =
    baseTg?.itlMs != null && candTg?.itlMs != null && baseTg.itlMs > 0
      ? {
          baseMs: baseTg.itlMs,
          candMs: candTg.itlMs,
          pct: ((candTg.itlMs - baseTg.itlMs) / baseTg.itlMs) * 100,
        }
      : null;

  const basePp = resolvePp(basePane);
  const candPp = resolvePp(candPane);
  const pp: AbRateDelta | null =
    basePp && candPp
      ? {
          base: basePp.rate,
          cand: candPp.rate,
          pct: ((candPp.rate - basePp.rate) / basePp.rate) * 100,
          ratio: candPp.rate / basePp.rate,
          delta: candPp.rate - basePp.rate,
          source: basePp.source === "bench" && candPp.source === "bench" ? "bench" : "live",
        }
      : null;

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

  const vramDeltaGib =
    basePane.vramMib != null
    && candPane.vramMib != null
    && basePane.vramMib > 0
    && candPane.vramMib > 0
      ? (() => {
          const gib = (candPane.vramMib! - basePane.vramMib!) / 1024;
          return Math.abs(gib) >= 0.05 ? gib : null;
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
    vramDeltaGib,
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
