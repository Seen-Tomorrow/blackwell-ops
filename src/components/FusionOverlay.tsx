import { useState, useEffect, useMemo, useRef, useCallback } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { FusionUpdate } from "../lib/types";
import { FUSION_HERO_ROW_PX } from "../lib/benchPanelLayout";import {
  getBenchPortState,
  notifyBenchPortStore,
  subscribeBenchPortStore,
} from "../lib/benchPortStore";
import BenchWidget, { type BenchHeroPatch, type BenchSessionMode } from "./BenchWidget";
import FusionBooter from "./FusionBooter";
import type { FusionShareLaunchConfig } from "../lib/fusionShareCapture";
import FusionBenchTrayLatch from "./FusionBenchTrayLatch";
import SlotCtxBars, { formatTokenCount, fusionSlotColumnLayout } from "./SlotCtxBars";
import { aliasRole } from "../lib/harnessBinding";
import { useHarnessRunning } from "../lib/harnessRunningStore";
import FusionHeroSparkline from "./FusionHeroSparkline";
import FusionMicroReadout from "./FusionMicroReadout";
import type { GpuInfo } from "../lib/types";
import { useFusionBenchTray } from "../hooks/useFusionBenchTray";
import { useFusionHeroTpsMode } from "../hooks/useFusionHeroTpsMode";
import { useEngineReasoning } from "../hooks/useEngineReasoning";
import { useTauriListen } from "../hooks/useTauriListen";

interface FusionOverlayProps {
  alias?: string;
  enginePort?: number;
  fusion: FusionUpdate | null;
  supportsFusion?: boolean;
  /** Stack status when fusion is off (RUNNING, LOADING, ERROR, …). */
  engineStatus?: string;
  slotIdx?: number;
  gpus?: GpuInfo[];
  gpuMask?: string;
  vramTargetMib?: number;
  modelLayerTotal?: number;
  gpuLoadTargetsMib?: Record<number, number>;
  modelName?: string;
  modelQuant?: string;
  providerName?: string;
  providerBuildVersion?: string;
  profileLabel?: string;
  cudaVersion?: string;
  launchConfig?: FusionShareLaunchConfig;
  hwTopo?: string;
  /** Dual secondary pane — no bench tray (primary owns tray height). */
  hideBenchTray?: boolean;
  /** Dual-mode boot sync: hold boot screen until both engines are ready. */
  holdBoot?: boolean;
  /** Concurrency chip values from this engine's provider template `parallel` param. */
  benchParallelOptions?: number[];

}

function formatMs(ms: number): string {
  if (ms < 1) return "<1ms";
  if (ms < 1000) return ms < 100 ? `${ms.toFixed(1)}ms` : `${ms.toFixed(0)}ms`;
  return `${(ms / 1000).toFixed(1)}s`;
}

function formatK(n: number): string {
  if (n >= 1000000) return `${(n / 1000000).toFixed(1)}M`;
  if (n >= 1000) return `${Math.floor(n / 1000)}K`;
  return n.toString();
}

function shortEffort(level: string): string {
  switch (level.toLowerCase()) {
    case "minimal": return "MIN";
    case "medium": return "MED";
    default: return level.toUpperCase();
  }
}

/** SSE carries acceptance totals but no draft family; fall back to the launch spec type. */
function specModeLabelFor(launchSpecType: string | undefined): string {
  const raw = (launchSpecType ?? "mtp").toLowerCase();
  if (raw.includes("ngram")) return "NGRAM";
  if (raw.includes("dflash2")) return "DFLASH2";
  if (raw.includes("dspark")) return "DSPARK";
  if (raw.includes("lilicorr")) return "LILICORR";
  if (raw.includes("dflash")) return "DFLASH";
  if (raw.includes("mtp")) return "MTP";
  const bare = raw.replace(/^draft-/, "").trim();
  return bare ? bare.toUpperCase() : "MTP";
}

interface LastRequestStats {
  genTokensSlots: number;
  prefillMs: string | null;
  decodeTtftMs: string | null;
  elapsedMs: string;
}

function fusionTimingStats(fusion: FusionUpdate): Pick<LastRequestStats, "prefillMs" | "decodeTtftMs"> {
  return {
    prefillMs: fusion.prefillMs != null ? formatMs(fusion.prefillMs) : null,
    decodeTtftMs: fusion.decodeTtftMs != null ? formatMs(fusion.decodeTtftMs) : null,
  };
}

/** Matches backend inter-request hold — micro-stats must not flicker on brief /slots idle. */
const MICRO_STATS_IDLE_HOLD_MS = 1500;

interface MicroStatsLatch {
  genTokens: number;
  prefillMs: string | null;
  decodeTtftMs: string | null;
  elapsedMs: string;
  sessionOpen: boolean;
  lastBusyAt: number;
  /** Last seen requestElapsedMs — detect rewound clocks on consecutive benches. */
  lastElapsedRaw: number;
  /** Last applied fusion.meterSeq — edge-triggered wipe on NewPrompt / bench reset. */
  lastMeterSeq: number;
}

function freshMicroLatch(): MicroStatsLatch {
  return {
    genTokens: 0,
    prefillMs: null,
    decodeTtftMs: null,
    elapsedMs: "0ms",
    sessionOpen: false,
    lastBusyAt: 0,
    lastElapsedRaw: 0,
    lastMeterSeq: 0,
  };
}

function resetMicroLatch(latch: MicroStatsLatch, keepMeterSeq?: number) {
  const seq = keepMeterSeq ?? latch.lastMeterSeq;
  Object.assign(latch, freshMicroLatch());
  latch.lastMeterSeq = seq;
}

function fusionRequestInFlight(fusion: FusionUpdate): boolean {
  if (fusion.requestClosed === true) return false;
  const tokens = fusion.genTokensPerRequestSlots ?? 0;
  return (
    fusion.phase !== "IDLE"
    || fusion.engine_state === "ACTIVE"
    || tokens > 0
    || (fusion.busySlotCount ?? 0) > 0
  );
}

/** True when backend started a new request / bench phase — wipe latched tok / PP / +1st. */
function fusionNewPromptReset(
  fusion: FusionUpdate,
  latch: MicroStatsLatch,
  overlapTgActive = false,
): boolean {
  const seq = fusion.meterSeq ?? 0;
  if (seq > 0 && seq !== latch.lastMeterSeq) {
    return true;
  }
  const elapsed = fusion.requestElapsedMs ?? 0;
  // Consecutive bench: backend restarts clock → elapsed jumps down while we still show old stats.
  if (
    latch.lastElapsedRaw > 800
    && elapsed + 100 < latch.lastElapsedRaw
    && (latch.genTokens > 0 || latch.prefillMs != null || latch.decodeTtftMs != null)
  ) {
    return true;
  }
  if (overlapTgActive) return false;
  const tokens = fusion.genTokensPerRequestSlots ?? 0;
  return (
    latch.genTokens > 0
    && tokens === 0
    && fusion.phase === "PP"
    && (fusion.prefillProgress ?? 0) < 0.15
  );
}

function updateMicroLatch(
  latch: MicroStatsLatch,
  fusion: FusionUpdate,
  overlapTgActive = false,
) {
  const now = Date.now();
  const seq = fusion.meterSeq ?? 0;
  if (fusionNewPromptReset(fusion, latch, overlapTgActive)) {
    resetMicroLatch(latch, seq > 0 ? seq : latch.lastMeterSeq);
  } else if (seq > 0) {
    latch.lastMeterSeq = seq;
  }
  const timing = fusionTimingStats(fusion);
  const rawTokens = fusion.genTokensPerRequestSlots ?? 0;
  const slotDecoded = overlapTgActive
    ? (fusion.slotCtx ?? []).reduce(
        (sum, s) => sum + (s.phase === "TG" ? (s.n_decoded || 0) : 0),
        0,
      )
    : 0;
  const tokens = rawTokens > 0 ? rawTokens : slotDecoded;
  const elapsed = fusion.requestElapsedMs ?? 0;
  const suppressPpWipe = fusion.phase === "PP" && !overlapTgActive;
  if (fusionRequestInFlight(fusion) || overlapTgActive) {
    latch.sessionOpen = true;
    latch.lastBusyAt = now;
    // Follow token count both ways after a reset (never only ratchet up forever).
    if (tokens >= latch.genTokens || latch.genTokens === 0 || suppressPpWipe) {
      latch.genTokens = tokens;
    } else if (tokens > 0) {
      latch.genTokens = Math.max(latch.genTokens, tokens);
    }
    // Early request or still in PP: clear stale timings until backend reports new values.
    if ((elapsed < 400 || suppressPpWipe) && timing.prefillMs == null) latch.prefillMs = null;
    if ((elapsed < 400 || suppressPpWipe) && timing.decodeTtftMs == null) latch.decodeTtftMs = null;
    if (timing.prefillMs != null) latch.prefillMs = timing.prefillMs;
    if (timing.decodeTtftMs != null) latch.decodeTtftMs = timing.decodeTtftMs;
    latch.elapsedMs = elapsed === 0 && suppressPpWipe ? "--" : formatMs(elapsed);
    latch.lastElapsedRaw = elapsed;
    return;
  }
  latch.lastElapsedRaw = elapsed;
  if (latch.sessionOpen && now - latch.lastBusyAt > MICRO_STATS_IDLE_HOLD_MS) {
    // Engine fully idle past the hold — clear the latched per-request readout
    // (tok / PP / +1st) so the small print deterministically shows `--` instead of
    // non-deterministically keeping stale values from the last bench/request.
    latch.sessionOpen = false;
    latch.genTokens = 0;
    latch.prefillMs = null;
    latch.decodeTtftMs = null;
    latch.elapsedMs = "0ms";
  }
}

export default function FusionOverlay({
  alias,
  enginePort,
  fusion,
  supportsFusion = true,
  engineStatus,
  slotIdx = -1,
  gpus = [],
  gpuMask = "",
  vramTargetMib,
  modelLayerTotal,
  gpuLoadTargetsMib,
  modelName,
  modelQuant,
  providerName,
  providerBuildVersion,
  profileLabel,
  cudaVersion,
  launchConfig,
  hwTopo,
  hideBenchTray = false,
  holdBoot = false,
  benchParallelOptions,
}: FusionOverlayProps) {
  const displayAlias = alias ?? "ENGINE";
  const displayPort = enginePort ?? 9090;
  const reasoningDisabled =
    String(launchConfig?.reasoning ?? "").trim().toLowerCase() === "off";
  const reasoning = useEngineReasoning(
    enginePort,
    !reasoningDisabled && engineStatus !== "LOADING" && engineStatus !== "IDLE",
    modelName ?? displayAlias,
  );

  // Per-engine state stored in a Map keyed by slotIdx — no remounting needed on switch
  interface EngineStateData {
    microLatch: MicroStatsLatch;
  }
  const engineStates = useRef<Map<number, EngineStateData>>(new Map());
  const [isStopping, setIsStopping] = useState(false);
  const stoppingRef = useRef(false);
  const [benchHero, setBenchHero] = useState<{ tg: number | null; pp: number | null }>({
    tg: null,
    pp: null,
  });
  const [benchSessionMode, setBenchSessionMode] = useState<BenchSessionMode>("idle");
  const [, setBenchPortTick] = useState(0);
  useEffect(() => subscribeBenchPortStore(displayPort, () => setBenchPortTick((n) => n + 1)), [displayPort]);
  const benchPort = getBenchPortState(displayPort);
  const { mode: heroTpsMode, setMode: setHeroTpsMode } = useFusionHeroTpsMode();
  const harnessRunning = useHarnessRunning();
  const { open: benchTrayOpen, toggle: toggleBenchTray } = useFusionBenchTray();

  const handleCloseBenchResults = useCallback(() => {
    const ps = getBenchPortState(displayPort);
    ps.showResults = false;
    ps.tgResult = null;
    ps.ppResult = null;
    setBenchSessionMode("idle");
    setBenchHero({ tg: null, pp: null });
    notifyBenchPortStore(displayPort);
  }, [displayPort]);

  useTauriListen<{ slot: number }>("slot-cleared", ({ slot }) => {
    engineStates.current.delete(slot);
    setBenchHero({ tg: null, pp: null });
    setBenchSessionMode("idle");
    if (fusion?.slotIdx === slot) {
      stoppingRef.current = false;
      setIsStopping(false);
    }
  });

  useTauriListen("engines-all-stopped", () => {
    engineStates.current.clear();
    setBenchHero({ tg: null, pp: null });
    setBenchSessionMode("idle");
    stoppingRef.current = false;
    setIsStopping(false);
  });

  const handleStopEngine = useCallback(async () => {
    if (stoppingRef.current) return;
    stoppingRef.current = true;
    setIsStopping(true);
    try {
      if (slotIdx >= 0) {
        await invoke("stop_engine_slot", { slotIdx });
      } else {
        await invoke("stop_engine", { alias: displayAlias });
      }
    } catch (e) {
      console.error("[FUSION] stop_engine failed:", e);
      stoppingRef.current = false;
      setIsStopping(false);
    }
  }, [displayAlias, slotIdx]);

  const isActive =
    fusion != null && fusion.phase !== "IDLE" && fusion.requestClosed !== true;

  const handleBenchHeroPatch = useCallback((patch: BenchHeroPatch) => {
    setBenchHero((prev) => ({
      tg: patch.tg !== undefined ? patch.tg : prev.tg,
      pp: patch.pp !== undefined ? patch.pp : prev.pp,
    }));
  }, []);

  const [isBenchWarmup, setIsBenchWarmup] = useState(false);
  useTauriListen<{ port: number; phase: string }>("bench-tg-progress", (payload) => {
    if (payload.port !== displayPort) return;
    setIsBenchWarmup(payload.phase === "warmup");
  }, [displayPort]);

  const benchHw = useMemo(
    () => ({
      gpus,
      gpuMask,
      splitMode: launchConfig?.splitMode,
    }),
    [gpus, gpuMask, launchConfig?.splitMode],
  );

  // Frozen TG speed for share card — only changes when bench hero updates or engine settles idle,
  // preventing 40 Hz re-renders of the memoized 1,140-LOC BenchWidget during active generation.
  const shareTgTps =
    benchHero.tg ??
    (fusion && fusion.phase === "IDLE" && (fusion.genTps ?? 0) > 0 ? fusion.genTps : null);

  const shareMeta = useMemo(
    () => ({
      alias: displayAlias,
      providerName,
      providerBuildVersion,
      modelName,
      modelQuant,
      profileLabel,
      cudaVersion,
      launchConfig,
      hwTopo,
      shareGpus: gpus,
      shareGpuMask: gpuMask,
      shareSplitMode: launchConfig?.splitMode,
      tgTps: shareTgTps,
    }),
    [
      displayAlias,
      providerName,
      providerBuildVersion,
      modelName,
      modelQuant,
      profileLabel,
      cudaVersion,
      launchConfig,
      hwTopo,
      gpus,
      gpuMask,
      shareTgTps,
    ],
  );

  // ── Engine `-lv` lives in CONFIG → RUNTIME now (CLI; restart to apply) ──

  if (!supportsFusion) {
    const isLaunching = holdBoot || engineStatus === "LOADING";

    if (isLaunching && slotIdx >= 0) {
      return (
        <div className="relative w-full h-full overflow-hidden">
          <FusionBooter
            slotIdx={slotIdx}
            alias={displayAlias}
            port={displayPort}
            gpus={gpus}
            gpuMask={gpuMask}
            vramTargetMib={vramTargetMib}
            modelLayerTotal={modelLayerTotal}
            gpuLoadTargetsMib={gpuLoadTargetsMib}
            readyWaiting={holdBoot && engineStatus !== "LOADING"}
            onStop={handleStopEngine}
            stopPending={isStopping}
          />
        </div>
      );
    }

    const statusLabel = engineStatus === "RUNNING"
      ? "ENGINE RUNNING"
      : engineStatus === "ERROR"
        ? "ENGINE ERROR"
        : engineStatus === "LOADING"
          ? "ENGINE LOADING"
          : "ENGINE ACTIVE";

    return (
      <div className="relative flex flex-col w-full h-full px-2 py-1 gap-2 overflow-hidden">
        <div className="flex items-center flex-shrink-0 gap-2">
          <span className="type-label font-mono fusion-overlay-status tracking-widest flex-1 truncate">
            {statusLabel}
          </span>
          <span className="type-md font-mono fusion-overlay-status tracking-wider truncate" title={displayAlias}>
            {displayAlias.toUpperCase()}
          </span>
          <span className="type-body font-mono fusion-overlay-port">:{displayPort}</span>
          <button
            type="button"
            onClick={handleStopEngine}
            disabled={isStopping}
            className={`type-micro font-bold tracking-wider px-1.5 py-0.5 rounded fusion-overlay-stop select-none ${
              isStopping
                ? "fusion-overlay-stop--stopping cursor-wait animate-pulse"
                : "fusion-overlay-stop--idle cursor-pointer"
            }`}
          >
            {isStopping ? "STOPPING…" : "STOP"}
          </button>
        </div>
        <div className="flex flex-1 flex-col items-center justify-center gap-2 px-4 text-center min-h-0">
          <span className="type-label font-mono fusion-overlay-note tracking-wider">FUSION MONITORING OFF</span>
          <span className="type-tiny font-mono fusion-overlay-detail leading-relaxed max-w-[280px]">
            Live /slots telemetry is not enabled for this provider. Engine stop is still available here.
          </span>
        </div>
      </div>
    );
  }

  if (!fusion) {
    return (
      <div className="flex flex-col items-center justify-center gap-2 w-full h-full px-4 text-center">
        <span className="type-xl font-mono fusion-overlay-detail tracking-widest">{displayAlias}</span>
        <span className="type-label font-mono fusion-overlay-sync tracking-wider animate-pulse">
          SYNCING FUSION…
        </span>
        <span className="type-tiny font-mono fusion-overlay-detail leading-relaxed">
          Telemetry link lost (remount or idle dedup). Restores within a few seconds.
        </span>
        <span className="type-tiny font-mono fusion-overlay-port">PORT {displayPort}</span>
      </div>
    );
  }

  const isLaunching = holdBoot || fusion.engine_state === "LOADING";
  const ctxTotal = fusion.ctxTotal || 0;
  const ctxPerSlot = fusion.ctxPerSlot || 0;

  const MAX_HERO_TPS = 200_000;
  const clampHeroTps = (n: number) => (n > 0 && n < MAX_HERO_TPS ? n : 0);

  const ppTpsAvg = clampHeroTps(fusion.prefillTpsSession ?? 0);
  const ppTpsLive = clampHeroTps(fusion.prefillTpsInstant ?? 0);
  const ppTpsPick = heroTpsMode === "live" && ppTpsAvg > 0 ? ppTpsAvg : ppTpsLive;
  const ppTpsValue = ppTpsPick > 0 ? ppTpsPick.toFixed(0) : "--";

  // "both" sequence: hide PP hero only during TG; show live PP bar once PP bench starts.
  const suppressPrefillHero =
    benchSessionMode === "tg" ||
    (benchSessionMode === "both" && benchHero.pp == null && !benchPort.ppRunning);
  const suppressTgHero = benchSessionMode === "pp";
  const ppHeroTps = benchHero.pp;
  const ppHeroDisplay = suppressPrefillHero
    ? "--"
    : ppHeroTps != null
      ? ppHeroTps.toFixed(0)
      : ppTpsValue;
  const ppHeroActive = !suppressPrefillHero && (ppHeroTps != null ? ppHeroTps > 0 : ppTpsValue !== "--");

  const benchActive =
    benchSessionMode !== "idle" || benchPort.ppRunning || benchPort.tgRunning;
  const tgSlots = (fusion.slotCtx ?? []).filter((s) => s.phase === "TG");
  const ppSlots = (fusion.slotCtx ?? []).filter((s) => s.phase === "PP");
  const slotSumTgTps = clampHeroTps(
    tgSlots.reduce((sum, s) => sum + (s.genTps ?? 0), 0),
  );
  const overlapDualPhase = !benchActive && tgSlots.length > 0 && ppSlots.length > 0;
  const overlapTgActive = overlapDualPhase && slotSumTgTps > 0;

  const isParallelLane = fusion.meterLane === "parallel";
  const fusionTgLive = clampHeroTps(fusion.genTpsInstant ?? 0);
  // Prefer pinned genTps after request end (frozen) — genTpsSession can still spike briefly.
  const fusionTgAvgRaw = fusion.requestClosed
    ? (fusion.genTps ?? fusion.genTpsSession ?? 0)
    : isParallelLane
      ? (fusion.genTpsSession ?? fusion.genTps ?? 0)
      : ((fusion.genTpsSession ?? 0) > 0 ? (fusion.genTpsSession ?? 0) : (fusion.genTps ?? 0));
  const fusionTgAvg = clampHeroTps(fusionTgAvgRaw);
  const fusionTgPick = clampHeroTps(
    heroTpsMode === "live" ? fusionTgAvg : fusionTgLive,
  );

  const parallelSlotFallbackTg =
    !benchActive &&
    (fusion.parallel ?? 1) > 1 &&
    tgSlots.length > 0 &&
    slotSumTgTps > 0 &&
    fusionTgPick === 0;
  const liveSlotTgActive = overlapTgActive || parallelSlotFallbackTg;

  const tgTpsLive = clampHeroTps(liveSlotTgActive ? slotSumTgTps : fusionTgLive);
  const tgTpsPick = clampHeroTps(liveSlotTgActive ? slotSumTgTps : fusionTgPick);
  const tgTpsValue = tgTpsPick > 0 ? tgTpsPick.toFixed(1) : "--";
  const tgHeroTps = benchHero.tg;
  const tgHeroDisplay = suppressTgHero
    ? "--"
    : tgHeroTps != null
      ? tgHeroTps.toFixed(1)
      : tgTpsValue;
  const tgHeroActive = !suppressTgHero && (tgHeroTps != null ? tgHeroTps > 0 : tgTpsPick > 0);

  // Parallel “per agent” meter — system tok/s ÷ concurrent slots (LIVE vs AVG follows hero toggle).
  const concurrentSlots = liveSlotTgActive
    ? tgSlots.length
    : Math.max(
        fusion.concurrentSlots ?? 0,
        fusion.busySlotCount ?? 0,
        isParallelLane ? 2 : 0,
      );
  const showPerSlotMeter =
    !suppressTgHero
    && concurrentSlots > 1
    && (liveSlotTgActive || isParallelLane || (fusion.busySlotCount ?? 0) > 1 || (fusion.concurrentSlots ?? 0) > 1);
  const perSlotFromFusion = clampHeroTps(
    liveSlotTgActive
      ? (tgSlots.length > 0 ? slotSumTgTps / tgSlots.length : 0)
      : heroTpsMode === "avg"
        ? (fusion.genTpsPerSlotInstant ?? fusion.genTpsPerSlot ?? 0)
        : (fusion.genTpsPerSlot ?? fusion.genTpsPerSlotInstant ?? 0),
  );
  // If hero is bench-patched, derive per-slot from that system number.
  const perSlotTps =
    tgHeroTps != null && concurrentSlots > 1
      ? clampHeroTps(tgHeroTps / concurrentSlots)
      : perSlotFromFusion;
  const perSlotLabel =
    showPerSlotMeter && perSlotTps > 0
      ? perSlotTps >= 100
        ? perSlotTps.toFixed(0)
        : perSlotTps.toFixed(1)
      : null;

  // Micro-stats latch, updated during render.
  //
  // This used to run in a useEffect that mutated the latch and then called
  // setMicroLatchTick to force a second pass. The latch lives in a ref and is read
  // below in this same render, so the effect existed only to make the new values
  // visible — one wasted render per 25 ms tick, per engine. `updateMicroLatch` is a
  // pure function of `fusion`, so a render React later discards just leaves the latch
  // at a value the next committed render reproduces.
  const microLatch = (() => {
    if (fusion.slotIdx < 0) return freshMicroLatch();
    let engState = engineStates.current.get(fusion.slotIdx);
    if (!engState) {
      engState = { microLatch: freshMicroLatch() };
      engineStates.current.set(fusion.slotIdx, engState);
    }
    updateMicroLatch(engState.microLatch, fusion, overlapTgActive);
    return engState.microLatch;
  })();
  const microReadoutLive = microLatch.sessionOpen || isActive;
  const microTokenText = microLatch.genTokens > 0 ? `${microLatch.genTokens} tok` : "--";

  const specSlotActive = fusion.slotCtx?.some((s) => s.speculative) ?? false;
  const mtpAcceptPct =
    fusion.specDraftAcceptRate != null && fusion.specDraftAcceptRate > 0
      ? (fusion.specDraftAcceptRate * 100).toFixed(1)
      : null;
  // Draft family suffix — from `common_specu` log line; MTP is the fallback when only
  // the `print_timing draft acceptance` rate is seen (baked-in nextn emits no spec line).
  const specModeLabel = specModeLabelFor(launchConfig?.specType);
  const mtpAcceptLabel = `ACC ${specModeLabel}`;
  const mtpAcceptTitle =
    fusion.specDraftAcceptedLast != null && fusion.specDraftGeneratedLast != null
      ? `Last: ${fusion.specDraftAcceptedLast}/${fusion.specDraftGeneratedLast} accepted · Session: ${fusion.specDraftAccepted ?? 0}/${fusion.specDraftGenerated ?? 0}`
      : fusion.specDraftGenerated
        ? `Session: ${fusion.specDraftAccepted ?? 0}/${fusion.specDraftGenerated} draft tokens accepted`
        : `${specModeLabel} draft acceptance (updates when a request completes)`;

  // Primary prefill progress/tokens from /slots poll (reliable); LP log is red comparison fallback
  const prefillTotal = fusion.prefillTokensTotal ?? 0;
  // Belt: ACTIVE without TG = still prefill (fixes /slots lag during bench + WebUI text)
  const isPrefillPhase =
    ppSlots.length > 0 ||
    fusion.phase === "PP" ||
    (fusion.engine_state === "ACTIVE" && fusion.phase !== "TG");
  const tgPhaseLive = fusion.phase === "TG" || liveSlotTgActive;
  const primaryPrefillProgress = fusion.prefillProgress ?? 0;
  const primaryPrefillTokens = fusion.prefillTokens ?? 0;
  const showPrefillProgress =
    !suppressPrefillHero && isPrefillPhase && (prefillTotal > 0 || primaryPrefillProgress > 0);
  const slotCol = fusionSlotColumnLayout(fusion.parallel);

  return (
    <div className="relative w-full h-full overflow-hidden">
      {isLaunching && slotIdx >= 0 ? (
        <div
          key="launching"
          className="absolute inset-0 w-full h-full"
          style={{ animation: "fadeIn 0.2s ease" }}
        >
          <FusionBooter
            slotIdx={slotIdx}
            alias={displayAlias}
            port={displayPort}
            gpus={gpus}
            gpuMask={gpuMask}
            vramTargetMib={vramTargetMib}
            modelLayerTotal={modelLayerTotal}
            gpuLoadTargetsMib={gpuLoadTargetsMib}
            readyWaiting={holdBoot && engineStatus !== "LOADING" && fusion.engine_state !== "LOADING"}
            onStop={handleStopEngine}
            stopPending={isStopping}
          />
        </div>
      ) : isLaunching ? (
        <div
          key="launching-fallback"
          className="flex flex-col items-center justify-center gap-2 w-full h-full absolute inset-0"
        >
          <span className="type-body font-mono fusion-overlay-boot tracking-widest animate-pulse">FUSION BOOT</span>
          <span className="type-tiny font-mono fusion-overlay-detail">{displayAlias} : {displayPort}</span>
        </div>
      ) : (
        <div
          key="dashboard"
          className="fusion-dashboard flex flex-col w-full h-full px-2 py-1 gap-0 overflow-hidden absolute inset-0"
          style={{ animation: "fadeIn 0.2s ease" }}
        >
          {/* ═══ IDENTITY RAIL ═══════════════════════════════════════════ */}
          <div className="fusion-identity-rail flex items-center flex-shrink-0 mb-1 gap-2">
            <div className="flex items-center flex-1 min-w-0 justify-start gap-1.5">
              <span className="fusion-identity-rail__label">CONTEXT</span>
              {ctxTotal > 0 && (
                <>
                  <span className="fusion-identity-rail__rule" aria-hidden>
                    │
                  </span>
                  <span
                    className="fusion-identity-rail__meta whitespace-nowrap flex-shrink-0"
                    title={
                      fusion.parallel > 1 && ctxPerSlot > 0
                        ? `${formatTokenCount(ctxTotal)} total · ${formatTokenCount(ctxPerSlot)} per slot`
                        : `${formatTokenCount(ctxTotal)} total context`
                    }
                  >
                    {formatTokenCount(ctxTotal)}
                    {fusion.parallel > 1 ? ` · ×${fusion.parallel}` : ""}
                  </span>
                </>
              )}
              {(reasoningDisabled || (reasoning && reasoning.levels.length > 0)) && (
                <>
                  <span className="fusion-identity-rail__rule" aria-hidden>
                    │
                  </span>
                  <span
                    className="fusion-identity-rail__reasoning truncate"
                    title={
                      reasoningDisabled
                        ? "Launch --reasoning off — clients cannot set a reasoning effort level"
                        : `Client reasoning_effort values: ${reasoning?.levels.join(", ") ?? ""}`
                    }
                  >
                    {reasoningDisabled
                      ? "EFFORT DISABLED"
                      : `EFFORT ${reasoning?.levels.map(shortEffort).join("·") ?? ""}`}
                  </span>
                </>
              )}
            </div>
            <div className="flex items-center gap-1.5 flex-1 min-w-0 justify-end">
              <span className="fusion-identity-rail__alias truncate" title={displayAlias}>
                {displayAlias.toUpperCase()}
              </span>
              <span className="fusion-identity-rail__port">:{displayPort}</span>
              <button
                type="button"
                onClick={handleStopEngine}
                disabled={isStopping}
                className={`fusion-ops-chip fusion-ops-chip--stop ${isStopping ? "is-stopping" : ""}`}
              >
                {isStopping ? "STOPPING…" : "STOP"}
              </button>
            </div>
          </div>

          {/* ═══ INSTRUMENT ROW — slots · TG · PP (fixed height) ═════════ */}
          <div
            className="fusion-instrument-row flex gap-2 flex-shrink-0 items-stretch"
            style={{ height: FUSION_HERO_ROW_PX, minHeight: FUSION_HERO_ROW_PX }}
          >
            <div
              className="fusion-instrument-slots flex-shrink-0 self-stretch min-h-0 min-w-0"
              style={{ width: `${slotCol.widthPct}%`, minWidth: slotCol.minWidth }}
            >
              <SlotCtxBars
                slotCtx={fusion.slotCtx}
                ctxTotal={ctxTotal}
                ctxPerSlot={ctxPerSlot}
                parallel={fusion.parallel}
                rootSlotIndex={
                  harnessRunning && aliasRole(alias) === "brain" && (fusion.parallel || 1) >= 2
                    ? 0
                    : undefined
                }
              />
            </div>

            <div className="fusion-instrument-meters flex gap-2 flex-1 min-w-0">
              {/* ── TG INSTRUMENT ── */}
              <div
                className={`fusion-instrument fusion-instrument--tg relative h-full min-h-0 min-w-0 ${
                  !suppressTgHero && tgPhaseLive
                    ? "fusion-instrument--live"
                    : ""
                } ${tgHeroActive ? "fusion-instrument--hot" : ""}`}
                style={{ flex: "1 1 48%" }}
                data-phase={
                  tgPhaseLive ? "tg" : isPrefillPhase ? "pp" : "idle"
                }
              >
                {showPerSlotMeter && (
                  <div
                    className="fusion-per-slot-meter absolute top-1 right-1.5 z-[1] flex flex-col items-end leading-none select-none pointer-events-none"
                    title={`Per-agent TG ≈ ${perSlotLabel ?? "—"} tok/s (system ÷ concurrent slots). Big number = total system throughput.`}
                  >
                    <span
                      className={`fusion-per-slot-meter__value font-mono font-bold tracking-tight ${
                        perSlotLabel ? "is-hot" : "is-ghost"
                      }`}
                    >
                      {perSlotLabel ?? "--"}
                    </span>
                    <span className="fusion-per-slot-meter__unit">/slot</span>
                  </div>
                )}

                <div
                  className={`fusion-instrument__chrome flex items-center gap-1.5 w-full min-w-0 ${
                    showPerSlotMeter ? "pr-12" : ""
                  }`}
                >
                  <span
                    className={`fusion-instrument__phase ${
                      tgPhaseLive
                        ? "fusion-instrument__phase--tg"
                        : isPrefillPhase
                          ? "fusion-instrument__phase--pp"
                          : fusion.phase === "IDLE" && fusion.engine_state !== "ACTIVE"
                            ? "fusion-instrument__phase--idle"
                            : "fusion-instrument__phase--tg-dim"
                    }`}
                  >
                    {overlapTgActive
                      ? `GENERATION · ${tgSlots.length}T+${ppSlots.length}P`
                      : liveSlotTgActive
                        ? "GENERATION"
                        : isPrefillPhase
                          ? "PROMPT PROCESSING"
                          : fusion.phase === "IDLE" && fusion.engine_state !== "ACTIVE"
                            ? "AWAITING REQUEST"
                            : "GENERATION"}
                  </span>
                  <div className="fusion-mode-seg" role="group" aria-label="Hero TPS mode">
                    <button
                      type="button"
                      onClick={() => setHeroTpsMode("live")}
                      title="Hero TPS: live (per chunk)"
                      className={`fusion-mode-seg__btn ${heroTpsMode === "live" ? "is-active" : ""}`}
                    >
                      LIVE
                    </button>
                    <button
                      type="button"
                      onClick={() => setHeroTpsMode("avg")}
                      title="Hero TPS: session average (bench)"
                      className={`fusion-mode-seg__btn ${heroTpsMode === "avg" ? "is-active" : ""}`}
                    >
                      AVG
                    </button>
                  </div>
                </div>

                <div className="fusion-instrument__figure">
                  <span
                    className={`fusion-tg-hero-value fusion-instrument__value ${
                      tgHeroActive ? "is-hot" : "is-ghost"
                    }`}
                  >
                    {tgHeroDisplay}
                  </span>
                  <span className="fusion-instrument__unit">tok/s</span>
                </div>

                <div className="fusion-instrument__spark">
                  <FusionHeroSparkline
                    value={!suppressTgHero && tgTpsLive > 0 ? tgTpsLive : 0}
                    active={tgHeroActive && tgPhaseLive}
                  />
                </div>

                <FusionMicroReadout
                  live={microReadoutLive}
                  tokensText={microTokenText}
                  prefillMs={microLatch.prefillMs}
                  decodeTtftMs={microLatch.decodeTtftMs}
                  elapsedMs={microLatch.elapsedMs}
                  mtpAcceptPct={
                    (specSlotActive || mtpAcceptPct != null) && mtpAcceptPct != null
                      ? mtpAcceptPct
                      : null
                  }
                  mtpAcceptTitle={mtpAcceptTitle}
                  mtpAcceptLabel={mtpAcceptLabel}
                />
              </div>

              {/* ── PP INSTRUMENT ── */}
              <div
                className={`fusion-instrument fusion-instrument--pp h-full min-h-0 min-w-0 ${
                  !suppressPrefillHero && isPrefillPhase ? "fusion-instrument--live" : ""
                } ${ppHeroActive ? "fusion-instrument--hot" : ""}`}
                style={{ flex: "1 1 36%" }}
                data-phase={isPrefillPhase ? "pp" : "idle"}
              >
                <div className="fusion-instrument__chrome flex items-center justify-between w-full gap-1">
                  <span className="fusion-instrument__phase fusion-instrument__phase--pp-label">
                    PREFILL
                  </span>
                  {showPrefillProgress && (
                    <span className="fusion-instrument__pct fusion-readout-emphasis">
                      {(primaryPrefillProgress * 100).toFixed(0)}%
                    </span>
                  )}
                </div>

                <div className="fusion-instrument__figure">
                  <span
                    className={`fusion-prefill-hero-value fusion-instrument__value ${
                      ppHeroActive
                        ? "fusion-prefill-hero-value--active is-hot"
                        : "fusion-prefill-hero-value--idle is-ghost"
                    }`}
                  >
                    {ppHeroDisplay}
                  </span>
                  <span className="fusion-instrument__unit">tok/s</span>
                </div>

                <div className="fusion-instrument__pp-foot flex flex-col justify-end flex-1 w-full min-h-0 mt-auto">
                  <div
                    className="fusion-pp-progress"
                    style={{ visibility: showPrefillProgress ? "visible" : "hidden" }}
                    aria-hidden={!showPrefillProgress}
                  >
                    <div className="fusion-pp-progress__track">
                      <div
                        className={`fusion-pp-progress__fill${isPrefillPhase ? " is-active" : ""}`}
                        style={{ transform: `scaleX(${primaryPrefillProgress ?? 0})` }}
                      />
                    </div>
                  </div>
                  <span
                    className="fusion-instrument__prompt-meta"
                    title="Prompt tokens processed / estimated task size"
                    style={{
                      visibility:
                        !suppressPrefillHero && isPrefillPhase && primaryPrefillTokens > 0
                          ? "visible"
                          : "hidden",
                    }}
                    aria-hidden={
                      suppressPrefillHero || !isPrefillPhase || primaryPrefillTokens <= 0
                    }
                  >
                    {primaryPrefillTokens > 0
                      ? prefillTotal > 0 && primaryPrefillTokens < prefillTotal
                        ? `${primaryPrefillTokens.toLocaleString()} / ${prefillTotal.toLocaleString()} prompt tok`
                        : `${primaryPrefillTokens.toLocaleString()} prompt tok`
                      : "--"}
                  </span>
                </div>
              </div>
            </div>
          </div>

          {!benchTrayOpen && <div className="flex-1 min-h-0" aria-hidden />}

          {/* ═══ BENCHMARK TRAY — session-only open/stowed; knobs persist ═══ */}
          {!hideBenchTray && fusion.engine_state !== "LOADING" && (
            <div className="flex-shrink-0 flex flex-col">
              <FusionBenchTrayLatch open={benchTrayOpen} onToggle={toggleBenchTray} />
              {benchTrayOpen && (
                <BenchWidget
                  port={displayPort}
                  footerDocked
                  maxPpTokens={ctxPerSlot > 0 ? ctxPerSlot : ctxTotal > 0 ? ctxTotal : undefined}
                  engineParallel={fusion.parallel > 0 ? fusion.parallel : undefined}
                  parallelOptions={benchParallelOptions}
                  onHeroPatch={handleBenchHeroPatch}
                  onBenchSessionChange={setBenchSessionMode}
                  onCloseResults={handleCloseBenchResults}
                  shareMeta={shareMeta}
                  benchHw={benchHw}
                />
              )}
            </div>
          )}
        </div>
      )}
    </div>
  );
}