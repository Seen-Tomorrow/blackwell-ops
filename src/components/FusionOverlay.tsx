import { useState, useEffect, useLayoutEffect, useMemo, useRef, useCallback, type CSSProperties } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { FusionUpdate } from "../lib/types";
import {
  getBenchPortState,
  notifyBenchPortStore,
  subscribeBenchPortStore,
} from "../lib/benchPortStore";
import BenchWidget, { type BenchHeroPatch, type BenchSessionMode } from "./BenchWidget";
import FusionBooter from "./FusionBooter";
import type { FusionShareLaunchConfig } from "../lib/fusionShareCapture";
import SlotCtxBars, { formatTokenCount, fusionSlotColumnLayout } from "./SlotCtxBars";
import { aliasRole } from "../lib/harnessBinding";
import { useHarnessRunning } from "../lib/harnessRunningStore";
import { EVENTS } from "../lib/events";
import { loadCatalogEndpointsAbCompare } from "../lib/storage";
import FusionHeroSparkline from "./FusionHeroSparkline";
import FusionMicroReadout from "./FusionMicroReadout";
import SmoothHeroValue from "./SmoothHeroValue";
import type { GpuInfo } from "../lib/types";
import { useFusionBenchTray } from "../hooks/useFusionBenchTray";
import { useFusionHeroTpsMode } from "../hooks/useFusionHeroTpsMode";
import { useEngineReasoning } from "../hooks/useEngineReasoning";
import { useTauriListen } from "../hooks/useTauriListen";
import {
  createPpInterpState,
  samplePpInterp,
  syncPpInterpAnchor,
  type PpInterpState,
} from "../lib/ppInterpolation";
import { subscribeUiTicker } from "../lib/uiTicker";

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
  /** A/B comparison badge (`A` or `B`) printed in front of the TG hero. */
  abLabel?: "A" | "B";
}

function formatMs(ms: number): string {
  if (ms < 1) return "<1ms";
  if (ms < 1000) return ms < 100 ? `${ms.toFixed(1)}ms` : `${ms.toFixed(0)}ms`;
  return `${(ms / 1000).toFixed(1)}s`;
}

const formatTgHero = (v: number): string => v.toFixed(1);
const formatPpHero = (v: number): string => v.toFixed(0);
const formatPerSlotHero = (v: number): string => (v >= 100 ? v.toFixed(0) : v.toFixed(1));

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
    elapsedMs: "--",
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
): boolean {
  const now = Date.now();
  const seq = fusion.meterSeq ?? 0;
  const didReset = fusionNewPromptReset(fusion, latch, overlapTgActive);
  if (didReset) {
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
    return didReset;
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
    latch.elapsedMs = "--";
  }
  return didReset;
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
  abLabel,
}: FusionOverlayProps) {
  const [abCompare, setAbCompare] = useState<boolean>(() => loadCatalogEndpointsAbCompare());
  useEffect(() => {
    const sync = (e: Event) => {
      const detail = (e as CustomEvent<{ on?: boolean }>).detail;
      setAbCompare(typeof detail?.on === "boolean" ? detail.on : loadCatalogEndpointsAbCompare());
    };
    window.addEventListener(EVENTS.catalogEndpointsAbCompareChanged, sync);
    return () => window.removeEventListener(EVENTS.catalogEndpointsAbCompareChanged, sync);
  }, []);

  const displayAlias = alias ?? "ENGINE";
  const abCompareOn = Boolean(abLabel) || abCompare;
  // When A/B compare is enabled, hide Endpoints BRAIN/WORKER role aliases in favor
  // of the actual model name (or omit cleanly) so comparison panes never read as role-bound.
  const hideEndpointRoleAlias = abCompareOn && aliasRole(displayAlias) != null;
  const visibleAlias = hideEndpointRoleAlias ? (modelName?.trim() || "") : displayAlias;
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
    peakTgTps: number;
  }
  const engineStates = useRef<Map<number, EngineStateData>>(new Map());
  const [isStopping, setIsStopping] = useState(false);
  const stoppingRef = useRef(false);
  const [benchHero, setBenchHero] = useState<{
    tg: number | null;
    tgParallel: number | null;
    pp: number | null;
  }>({
    tg: null,
    tgParallel: null,
    pp: null,
  });
  const benchHeroMeterSeqRef = useRef<number | null>(null);
  const meterSeqRef = useRef(0);
  meterSeqRef.current = fusion?.meterSeq ?? 0;
  const [benchSessionMode, setBenchSessionMode] = useState<BenchSessionMode>("idle");
  const [, setBenchPortTick] = useState(0);
  useEffect(() => subscribeBenchPortStore(displayPort, () => setBenchPortTick((n) => n + 1)), [displayPort]);
  const benchPort = getBenchPortState(displayPort);
  const { mode: heroTpsMode, setMode: setHeroTpsMode } = useFusionHeroTpsMode();
  const harnessRunning = useHarnessRunning();
  const { open: benchTrayOpen, toggle: toggleBenchTray, setTray: setBenchTray } = useFusionBenchTray();
  const closeBenchDrawer = useCallback(() => setBenchTray("stowed"), [setBenchTray]);

  const restoreBenchFromPort = useCallback((portNum: number) => {
    const state = getBenchPortState(portNum);
    benchHeroMeterSeqRef.current = null;
    if (!state.showResults) {
      setBenchHero({ tg: null, tgParallel: null, pp: null });
      setBenchSessionMode("idle");
      return;
    }
    const tg = state.tgResult?.success && state.tgResult.gen_tps > 0 ? state.tgResult.gen_tps : null;
    const tgParallel = tg != null ? (state.tgResult?.parallel_requests ?? 1) : null;
    const pp =
      state.ppResult?.success && state.ppResult.bench_prefill_tps > 0
        ? state.ppResult.bench_prefill_tps
        : null;
    setBenchHero({ tg, tgParallel, pp });
    setBenchSessionMode(state.sessionMode);
    if (tg != null || pp != null) {
      benchHeroMeterSeqRef.current = meterSeqRef.current;
    }
  }, []);

  useEffect(() => {
    restoreBenchFromPort(displayPort);
  }, [displayPort, restoreBenchFromPort]);

  const currentMeterSeq = fusion?.meterSeq ?? 0;
  useEffect(() => {
    const pinnedSeq = benchHeroMeterSeqRef.current;
    if (
      pinnedSeq != null &&
      currentMeterSeq > 0 &&
      currentMeterSeq !== pinnedSeq &&
      !benchPort.tgRunning &&
      !benchPort.ppRunning
    ) {
      benchHeroMeterSeqRef.current = null;
      setBenchHero({ tg: null, tgParallel: null, pp: null });
    }
  }, [currentMeterSeq, benchPort.tgRunning, benchPort.ppRunning]);

  const handleCloseBenchResults = useCallback(() => {
    const ps = getBenchPortState(displayPort);
    ps.showResults = false;
    ps.tgResult = null;
    ps.ppResult = null;
    setBenchSessionMode("idle");
    // Keep benchHero pinned until a new request/bench starts so hiding results
    // never jumps the hero back to the slightly different SSE wave figure.
    notifyBenchPortStore(displayPort);
  }, [displayPort]);

  useTauriListen<{ slot: number }>("slot-cleared", ({ slot }) => {
    engineStates.current.delete(slot);
    if (slot === slotIdx || slot === fusion?.slotIdx) {
      benchHeroMeterSeqRef.current = null;
      setBenchHero({ tg: null, tgParallel: null, pp: null });
      setBenchSessionMode("idle");
      stoppingRef.current = false;
      setIsStopping(false);
    }
  });

  useTauriListen("engines-all-stopped", () => {
    engineStates.current.clear();
    setBenchHero({ tg: null, tgParallel: null, pp: null });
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
    setBenchHero((prev) => {
      const next = {
        tg: patch.tg !== undefined ? patch.tg : prev.tg,
        tgParallel: patch.tgParallel !== undefined ? patch.tgParallel : prev.tgParallel,
        pp: patch.pp !== undefined ? patch.pp : prev.pp,
      };
      benchHeroMeterSeqRef.current =
        next.tg != null || next.pp != null ? meterSeqRef.current : null;
      return next;
    });
  }, []);

  // Frozen TG speed for share card — only changes when bench hero updates or engine settles idle,
  // preventing 40 Hz re-renders of the memoized BenchWidget during active generation.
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

  // ── Smooth UI interpolation for prefill bar & token readout (0 engine overhead, 0 React re-renders) ──
  // "both" sequence: hide PP hero only during TG; show live PP bar once PP bench starts.
  const suppressPrefillHero =
    benchSessionMode === "tg" ||
    (benchSessionMode === "both" && benchHero.pp == null && !benchPort.ppRunning);
  const prefillTotal = fusion?.prefillTokensTotal ?? 0;
  const primaryPrefillProgress = fusion?.prefillProgress ?? 0;
  const primaryPrefillTokens = fusion?.prefillTokens ?? 0;
  const ppSlots = fusion ? (fusion.slotCtx ?? []).filter((s) => s.phase === "PP") : [];
  // Belt: ACTIVE without TG = still prefill (fixes /slots lag during bench + WebUI text)
  const isPrefillPhase =
    fusion != null &&
    (ppSlots.length > 0 ||
      fusion.phase === "PP" ||
      (fusion.engine_state === "ACTIVE" && fusion.phase !== "TG"));
  const dashboardMounted =
    Boolean(supportsFusion) &&
    fusion != null &&
    !(holdBoot || fusion.engine_state === "LOADING");
  const showPrefillProgress =
    dashboardMounted &&
    !suppressPrefillHero &&
    isPrefillPhase &&
    (prefillTotal > 0 || primaryPrefillProgress > 0);
  const ppInterpRef = useRef<PpInterpState | null>(null);
  if (!ppInterpRef.current) {
    ppInterpRef.current = createPpInterpState();
  }
  const ppPortRef = useRef(displayPort);
  const ppRateRef = useRef(0);
  const rawPpRate =
    (fusion?.prefillTpsSession ?? 0) > 0
      ? (fusion?.prefillTpsSession ?? 0)
      : (fusion?.prefillTpsInstant ?? 0);
  ppRateRef.current = rawPpRate > 0 && rawPpRate < 200_000 ? rawPpRate : 0;
  const ppBarFillRef = useRef<HTMLDivElement | null>(null);
  const ppPctRef = useRef<HTMLSpanElement | null>(null);
  const ppTokRef = useRef<HTMLSpanElement | null>(null);
  const ppDomCacheRef = useRef({
    progress: -1,
    pctText: "",
    tokText: "",
    tokVisible: false,
  });

  useLayoutEffect(() => {
    const state = ppInterpRef.current;
    if (!state) return;
    const now = performance.now();
    if (ppPortRef.current !== displayPort) {
      ppPortRef.current = displayPort;
      syncPpInterpAnchor(state, { active: false, processed: 0, total: 0, nowMs: now });
      ppDomCacheRef.current = { progress: -1, pctText: "", tokText: "", tokVisible: false };
    }
    syncPpInterpAnchor(state, {
      active: showPrefillProgress && prefillTotal > 0,
      processed: primaryPrefillTokens,
      total: prefillTotal,
      nowMs: now,
    });

    const applyPpDom = (tokens: number, progress: number, force: boolean) => {
      const cache = ppDomCacheRef.current;
      const clampedProgress = Math.max(0, Math.min(1, progress));
      const barEl = ppBarFillRef.current;
      if (barEl && (force || Math.abs(clampedProgress - cache.progress) >= 0.0005)) {
        barEl.style.transform = `scaleX(${clampedProgress.toFixed(4)})`;
        cache.progress = clampedProgress;
      }
      const pctEl = ppPctRef.current;
      if (pctEl) {
        const pctText = `${(clampedProgress * 100).toFixed(0)}%`;
        if (force || pctText !== cache.pctText || pctEl.textContent === "") {
          pctEl.textContent = pctText;
          cache.pctText = pctText;
        }
      }
      const tokEl = ppTokRef.current;
      if (tokEl) {
        const tokVisible = !suppressPrefillHero && isPrefillPhase && tokens > 0;
        if (force || tokVisible !== cache.tokVisible) {
          tokEl.style.visibility = tokVisible ? "visible" : "hidden";
          tokEl.setAttribute("aria-hidden", tokVisible ? "false" : "true");
          cache.tokVisible = tokVisible;
        }
        const tokText = tokVisible
          ? prefillTotal > 0 && tokens < prefillTotal
            ? `${tokens.toLocaleString()} / ${prefillTotal.toLocaleString()} prompt tok`
            : `${tokens.toLocaleString()} prompt tok`
          : "--";
        if (force || tokText !== cache.tokText || tokEl.textContent === "") {
          tokEl.textContent = tokText;
          cache.tokText = tokText;
        }
      }
    };

    if (!dashboardMounted) {
      ppDomCacheRef.current = { progress: -1, pctText: "", tokText: "", tokVisible: false };
      return;
    }

    if (!showPrefillProgress) {
      applyPpDom(primaryPrefillTokens, 0, true);
      return;
    }

    if (prefillTotal <= 0) {
      applyPpDom(primaryPrefillTokens, primaryPrefillProgress, true);
      return;
    }

    const immediate = samplePpInterp(state, ppRateRef.current, now);
    applyPpDom(immediate.tokens, immediate.progress, true);
    if (primaryPrefillTokens >= prefillTotal) return;

    return subscribeUiTicker((tickMs) => {
      const next = samplePpInterp(state, ppRateRef.current, tickMs);
      applyPpDom(next.tokens, next.progress, false);
    });
  }, [
    dashboardMounted,
    displayPort,
    showPrefillProgress,
    suppressPrefillHero,
    isPrefillPhase,
    primaryPrefillTokens,
    primaryPrefillProgress,
    prefillTotal,
  ]);

  // ── Engine `-lv` lives in CONFIG → RUNTIME now (CLI; restart to apply) ──

  if (!supportsFusion) {
    const isLaunching = holdBoot || engineStatus === "LOADING";

    if (isLaunching && slotIdx >= 0) {
      return (
        <div className="relative w-full h-full overflow-hidden">
          <FusionBooter
            slotIdx={slotIdx}
            alias={visibleAlias}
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
          {visibleAlias && (
            <span className="type-md font-mono fusion-overlay-status tracking-wider truncate" title={visibleAlias}>
              {visibleAlias.toUpperCase()}
            </span>
          )}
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
        {visibleAlias && (
          <span className="type-xl font-mono fusion-overlay-detail tracking-widest">{visibleAlias}</span>
        )}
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
  const ppTpsPick =
    heroTpsMode === "live"
      ? (ppTpsLive > 0 ? ppTpsLive : ppTpsAvg)
      : (ppTpsAvg > 0 ? ppTpsAvg : ppTpsLive);

  const suppressTgHero = benchSessionMode === "pp";
  const ppHeroTps = benchHero.pp;
  const ppHeroNum = suppressPrefillHero
    ? null
    : ppHeroTps != null
      ? (ppHeroTps > 0 ? ppHeroTps : null)
      : (ppTpsPick > 0 ? ppTpsPick : null);
  const ppHeroActive = ppHeroNum != null;

  const benchActive =
    benchSessionMode !== "idle" || benchPort.ppRunning || benchPort.tgRunning;
  const tgSlots = (fusion.slotCtx ?? []).filter((s) => s.phase === "TG");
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
  // LIVE = instantaneous windowed per-chunk rate (falls back to AVG once idle/closed).
  // AVG  = steady cumulative run/session average (falls back to LIVE during first 500 ms).
  const fusionTgPick = clampHeroTps(
    heroTpsMode === "live"
      ? (fusionTgLive > 0 ? fusionTgLive : fusionTgAvg)
      : (fusionTgAvg > 0 ? fusionTgAvg : fusionTgLive),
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
  const tgHeroTps = benchHero.tg;
  const tgHeroNum = suppressTgHero
    ? null
    : tgHeroTps != null
      ? (tgHeroTps > 0 ? tgHeroTps : null)
      : (tgTpsPick > 0 ? tgTpsPick : null);
  const tgHeroActive = tgHeroNum != null;

  // Parallel “per agent” meter — system tok/s ÷ concurrent slots (LIVE vs AVG follows hero toggle).
  const concurrentSlots =
    tgHeroTps != null && benchHero.tgParallel != null
      ? benchHero.tgParallel
      : liveSlotTgActive
        ? tgSlots.length
        : Math.max(fusion.concurrentSlots ?? 0, fusion.busySlotCount ?? 0);
  const showPerSlotMeter = !suppressTgHero && concurrentSlots > 1;
  const perSlotFromFusion = clampHeroTps(
    liveSlotTgActive
      ? (tgSlots.length > 0 ? slotSumTgTps / tgSlots.length : 0)
      : heroTpsMode === "live"
        ? ((fusion.genTpsPerSlotInstant ?? 0) > 0 ? (fusion.genTpsPerSlotInstant ?? 0) : (fusion.genTpsPerSlot ?? 0))
        : ((fusion.genTpsPerSlot ?? 0) > 0 ? (fusion.genTpsPerSlot ?? 0) : (fusion.genTpsPerSlotInstant ?? 0)),
  );
  // LIVE glides snappily; AVG damps calmly during runs and settles crisply once finished.
  const tgSettling = tgHeroTps != null || fusion.requestClosed === true;
  const heroTauMs = heroTpsMode === "avg" ? (tgSettling ? 160 : 650) : 95;
  // If hero is bench-patched, derive per-slot from that system number.
  const perSlotTps =
    tgHeroTps != null && concurrentSlots > 1
      ? clampHeroTps(tgHeroTps / concurrentSlots)
      : perSlotFromFusion;
  const perSlotNum = showPerSlotMeter && perSlotTps > 0 ? perSlotTps : null;
  const perSlotLabel = perSlotNum != null ? formatPerSlotHero(perSlotNum) : null;

  const tgPhaseLive = fusion.phase === "TG" || liveSlotTgActive;

  // Micro-stats & peak-TG latch, updated during render.
  //
  // This used to run in a useEffect that mutated the latch and then called
  // setMicroLatchTick to force a second pass. The latch lives in a ref and is read
  // below in this same render, so the effect existed only to make the new values
  // visible — one wasted render per 25 ms tick, per engine. `updateMicroLatch` is a
  // pure function of `fusion`, so a render React later discards just leaves the latch
  // at a value the next committed render reproduces.
  const { microLatch, peakTgTps } = (() => {
    if (fusion.slotIdx < 0) return { microLatch: freshMicroLatch(), peakTgTps: 0 };
    let engState = engineStates.current.get(fusion.slotIdx);
    if (!engState) {
      engState = { microLatch: freshMicroLatch(), peakTgTps: 0 };
      engineStates.current.set(fusion.slotIdx, engState);
    }
    const didReset = updateMicroLatch(engState.microLatch, fusion, overlapTgActive);
    if (didReset) {
      engState.peakTgTps = 0;
    }
    if (!suppressTgHero) {
      const liveSampleReady =
        tgPhaseLive && ((fusion.requestElapsedMs ?? 0) >= 500 || liveSlotTgActive);
      if (liveSampleReady && tgTpsLive > engState.peakTgTps) {
        engState.peakTgTps = tgTpsLive;
      }
      if (fusion.requestClosed && fusionTgAvg > engState.peakTgTps) {
        engState.peakTgTps = fusionTgAvg;
      }
      if (tgHeroTps != null && tgHeroTps > engState.peakTgTps) {
        engState.peakTgTps = tgHeroTps;
      }
    }
    return engState;
  })();
  const tgPeakLabel = !suppressTgHero && peakTgTps > 0 ? formatTgHero(peakTgTps) : null;
  const microReadoutLive = microLatch.sessionOpen || isActive;
  const microTokenText = microLatch.genTokens > 0 ? `${microLatch.genTokens} tok` : "--";

  const specSlotActive = fusion.slotCtx?.some((s) => s.speculative) ?? false;
  const hasSpecTelemetry =
    specSlotActive
    || (fusion.specDraftGenerated ?? 0) > 0
    || Boolean(launchConfig?.specType);
  const specAcceptText =
    fusion.specDraftAcceptRateLast != null && (fusion.specDraftGeneratedLast ?? 0) > 0
      ? `${(fusion.specDraftAcceptRateLast * 100).toFixed(1)}%`
      : hasSpecTelemetry
        ? "--"
        : null;
  const specAcceptLabel = "SPEC ACC";
  const specAcceptTitle =
    fusion.specDraftAcceptedLast != null && fusion.specDraftGeneratedLast != null
      ? `Run: ${fusion.specDraftAcceptedLast}/${fusion.specDraftGeneratedLast} accepted · Session: ${fusion.specDraftAccepted ?? 0}/${fusion.specDraftGenerated ?? 0}`
      : fusion.specDraftGenerated
        ? `SPEC acceptance resets each run · Session: ${fusion.specDraftAccepted ?? 0}/${fusion.specDraftGenerated} accepted`
        : "SPEC draft acceptance for the current/last run (updates live during decode)";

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
            alias={visibleAlias}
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
          <span className="type-tiny font-mono fusion-overlay-detail">
            {visibleAlias ? `${visibleAlias} : ${displayPort}` : `:${displayPort}`}
          </span>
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
                        ? fusion.unified_kv
                          ? `${formatTokenCount(ctxTotal)} unified pool · up to ${formatTokenCount(ctxPerSlot)}/slot (${formatTokenCount(Math.floor(ctxTotal / fusion.parallel))} avg)`
                          : `${formatTokenCount(ctxTotal)} total · ${formatTokenCount(ctxPerSlot)} per slot`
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
              {visibleAlias && (
                <span className="fusion-identity-rail__alias truncate" title={visibleAlias}>
                  {visibleAlias.toUpperCase()}
                </span>
              )}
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

          {/* ═══ FULL-HEIGHT INSTRUMENT ROW — slots · TG · PP ═══════════ */}
          <div className="fusion-instrument-row flex gap-2 flex-1 min-h-0 items-stretch">
            <div
              className="fusion-instrument-slots flex-shrink-0 self-stretch min-h-0 min-w-0"
              style={
                {
                  "--slot-col-w": `${slotCol.widthPct}%`,
                  "--slot-col-min": `${slotCol.minWidth}px`,
                } as CSSProperties
              }
            >
              <SlotCtxBars
                slotCtx={fusion.slotCtx}
                ctxTotal={ctxTotal}
                ctxPerSlot={ctxPerSlot}
                parallel={fusion.parallel}
                unifiedKv={fusion.unified_kv}
                rootSlotIndex={
                  harnessRunning && !abCompareOn && aliasRole(alias) === "brain" && (fusion.parallel || 1) >= 2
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
                data-phase={
                  tgPhaseLive ? "tg" : isPrefillPhase ? "pp" : "idle"
                }
              >
                <div className="fusion-instrument__chrome flex items-start justify-between gap-1.5 w-full min-w-0">
                  <div className="flex items-center gap-1.5 min-w-0 flex-1 overflow-hidden">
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
                    {tgHeroTps != null && (
                      <span
                        className="fusion-instrument__bench-lock"
                        title="Pinned benchmark TG score (clears automatically on next run)"
                      >
                        BENCH
                      </span>
                    )}
                  </div>
                  {showPerSlotMeter && (
                    <div
                      className="fusion-per-slot-meter flex flex-col items-end leading-none select-none pointer-events-none flex-shrink-0"
                      title={`Per-agent TG ≈ ${perSlotLabel ?? "—"} tok/s (system ÷ concurrent slots). Big number = total system throughput.`}
                    >
                      <SmoothHeroValue
                        value={perSlotNum}
                        format={formatPerSlotHero}
                        snapEps={0.04}
                        tauMs={heroTauMs}
                        resetKey={displayPort}
                        className={`fusion-per-slot-meter__value font-mono font-bold tracking-tight ${
                          perSlotNum != null ? "is-hot" : "is-ghost"
                        }`}
                      />
                      <span className="fusion-per-slot-meter__unit">/slot</span>
                    </div>
                  )}
                </div>

                <div className="fusion-instrument__center">
                  <div className="fusion-instrument__figure">
                    {abLabel && (
                      <span
                        className={`fusion-instrument__ab-stack fusion-instrument__ab-stack--${abLabel.toLowerCase()}`}
                        aria-label={`Comparison engine ${abLabel}${profileLabel ? ` (${profileLabel})` : ""}`}
                      >
                        <span
                          className={`fusion-instrument__ab-badge fusion-instrument__ab-badge--${abLabel.toLowerCase()}`}
                        >
                          {abLabel}
                        </span>
                        {profileLabel && (
                          <span className="fusion-instrument__ab-profile">
                            {profileLabel}
                          </span>
                        )}
                      </span>
                    )}
                    <span className="fusion-instrument__value-wrap">
                      {tgPeakLabel != null && (
                        <span
                          className="fusion-instrument__peak"
                          title="Peak live TG throughput reached during this run (frozen through drain and idle until next request)"
                        >
                          <span className="fusion-instrument__peak-lab">PEAK</span>
                          <span className="fusion-instrument__peak-val">{tgPeakLabel}</span>
                        </span>
                      )}
                      <SmoothHeroValue
                        value={tgHeroNum}
                        format={formatTgHero}
                        snapEps={0.04}
                        tauMs={heroTauMs}
                        resetKey={displayPort}
                        className={`fusion-tg-hero-value fusion-instrument__value ${
                          tgHeroActive ? "is-hot" : "is-ghost"
                        }`}
                      />
                    </span>
                    <span className="fusion-instrument__unit">tok/s</span>
                  </div>

                  <div className="fusion-instrument__spark">
                    <FusionHeroSparkline
                      value={!suppressTgHero && tgTpsLive > 0 ? tgTpsLive : 0}
                      active={tgHeroActive && tgPhaseLive}
                    />
                  </div>
                </div>

                <FusionMicroReadout
                  live={microReadoutLive}
                  tokensText={microTokenText}
                  prefillMs={microLatch.prefillMs}
                  decodeTtftMs={microLatch.decodeTtftMs}
                  elapsedMs={microLatch.elapsedMs}
                  specAcceptText={specAcceptText}
                  specAcceptTitle={specAcceptTitle}
                  specAcceptLabel={specAcceptLabel}
                />
              </div>

              {/* ── PP INSTRUMENT ── */}
              <div
                className={`fusion-instrument fusion-instrument--pp h-full min-h-0 min-w-0 ${
                  !suppressPrefillHero && isPrefillPhase ? "fusion-instrument--live" : ""
                } ${ppHeroActive ? "fusion-instrument--hot" : ""}`}
                data-phase={isPrefillPhase ? "pp" : "idle"}
              >
                <div className="fusion-instrument__chrome flex items-center justify-between w-full gap-1">
                  <div className="flex items-center gap-1.5 min-w-0">
                    <span className="fusion-instrument__phase fusion-instrument__phase--pp-label">
                      PREFILL
                    </span>
                    {ppHeroTps != null && (
                      <span
                        className="fusion-instrument__bench-lock"
                        title="Pinned benchmark PP score (clears automatically on next run)"
                      >
                        BENCH
                      </span>
                    )}
                  </div>
                  {showPrefillProgress && (
                    <span
                      ref={ppPctRef}
                      className="fusion-instrument__pct fusion-readout-emphasis"
                    />
                  )}
                </div>

                <div className="fusion-instrument__center">
                  <div className="fusion-instrument__figure">
                    <SmoothHeroValue
                      value={ppHeroNum}
                      format={formatPpHero}
                      snapEps={0.4}
                      tauMs={115}
                      resetKey={displayPort}
                      className={`fusion-prefill-hero-value fusion-instrument__value ${
                        ppHeroActive
                          ? "fusion-prefill-hero-value--active is-hot"
                          : "fusion-prefill-hero-value--idle is-ghost"
                      }`}
                    />
                    <span className="fusion-instrument__unit">tok/s</span>
                  </div>
                </div>

                <div className="fusion-instrument__pp-foot flex flex-col justify-end flex-shrink-0 w-full">
                  <div
                    className="fusion-pp-progress"
                    style={{ visibility: showPrefillProgress ? "visible" : "hidden" }}
                    aria-hidden={!showPrefillProgress}
                  >
                    <div className="fusion-pp-progress__track">
                      <div
                        ref={ppBarFillRef}
                        className={`fusion-pp-progress__fill${isPrefillPhase ? " is-active" : ""}`}
                      />
                    </div>
                  </div>
                  <span
                    ref={ppTokRef}
                    className="fusion-instrument__prompt-meta"
                    title="Prompt tokens processed / estimated task size"
                  />
                </div>
              </div>
            </div>
          </div>

          {/* ═══ BENCHMARK COMMAND DOCK + FLOATING CONFIG DRAWER (0 shift) ═══ */}
          {!hideBenchTray && fusion.engine_state !== "LOADING" && (
            <BenchWidget
              port={displayPort}
              slotIdx={slotIdx}
              drawerOpen={benchTrayOpen}
              onToggleDrawer={toggleBenchTray}
              onCloseDrawer={closeBenchDrawer}
              maxPpTokens={ctxPerSlot > 0 ? ctxPerSlot : ctxTotal > 0 ? ctxTotal : undefined}
              ctxTotal={ctxTotal > 0 ? ctxTotal : undefined}
              unifiedKv={fusion.unified_kv}
              engineParallel={fusion.parallel > 0 ? fusion.parallel : undefined}
              parallelOptions={benchParallelOptions}
              onHeroPatch={handleBenchHeroPatch}
              onBenchSessionChange={setBenchSessionMode}
              onCloseResults={handleCloseBenchResults}
              shareMeta={shareMeta}
            />
          )}
        </div>
      )}
    </div>
  );
}