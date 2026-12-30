import { memo, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { bench_TGBenchResult, bench_PPBurstResult } from "../lib/types";
import { benchFailureLine } from "../lib/benchErrorUtils";
import { dispatchBenchRunStarted } from "../lib/events";
import { mergeBenchLastRun, type BenchLastRunGhost } from "../lib/benchLastRun";
import { isPpChipAllowed, isTgPrefillAllowed } from "../lib/benchBudget";
import {
  BENCH_PP_TOKEN_OPTIONS,
  BENCH_TG_PARALLEL_ENGINE_MAX,
  BENCH_TG_PREDICT_OPTIONS,
  BENCH_TG_PREFILL_OPTIONS,
} from "../lib/storage";
import {
  getBenchPortState,
  notifyBenchPortStore,
  persistBenchControls,
  registerBenchPortRunner,
  resetAllBenchPortStates,
  resetBenchPortState,
  subscribeBenchPortStore,
  tgWarmupWillRun,
  type BenchSessionMode,
} from "../lib/benchPortStore";
import { useTauriListen } from "../hooks/useTauriListen";
import FusionShareMenu from "./FusionShareMenu";
import FusionStopButton from "./FusionStopButton";
import dockStyles from "./BenchDock.module.css";
import type { FusionShareMeta } from "../lib/fusionShareCapture";

export type { BenchSessionMode };

export type BenchHeroPatch = {
  tg?: number | null;
  tgParallel?: number | null;
  pp?: number | null;
};

interface BenchWidgetProps {
  port: number;
  /** Engine slot index — scopes `slot-cleared` cleanup to this pane only. */
  slotIdx?: number;
  /** Sync fusion hero TPS with bench results while the results panel is open. */
  onHeroPatch?: (patch: BenchHeroPatch) => void;
  /** TG / PP / both — fusion overlay shows only the matching hero lane. */
  onBenchSessionChange?: (mode: BenchSessionMode) => void;
  /** Fusion share card metadata for the dock share trigger. */
  shareMeta?: FusionShareMeta & { alias?: string };
  /** Fusion overlay close — overrides default store reset when provided. */
  onCloseResults?: () => void;
  /**
   * Single-slot KV ceiling (n_ctx_slot). Under unified KV this is the shared pool
   * capped by model/per-slot limits; under split KV it is ctx_total / parallel.
   */
  maxPpTokens?: number;
  /** Total unified KV pool across all slots — guards deep multi-slot TG context depth. */
  ctxTotal?: number;
  /** Whether the live engine shares one unified KV pool across parallel slots. */
  unifiedKv?: boolean;
  /** Live engine `--parallel` (slot bank size). Bench ×N above this is capped at run. */
  engineParallel?: number;
  /** Concurrency chip values from the active provider template's `parallel` param. */
  parallelOptions?: number[];
  /** Floating config popover drawer state & handlers. */
  drawerOpen?: boolean;
  onToggleDrawer?: () => void;
  onCloseDrawer?: () => void;
}

function formatBenchK(n: number): string {
  if (n >= 1000) return `${Math.floor(n / 1000)}K`;
  return n.toString();
}

const BENCH_CONCURRENCY_HELP =
  "Each concurrent feed pins to its own engine slot — ×4 needs --parallel ≥ 4 at launch (warmup matches concurrency at 64 tok when ×N > 1). "
  + "Picking more than the engine has caps to the slot count (e.g. ×128 with 16 slots runs ×16). "
  + "MTP / speculative models can use multi-slot decode on current llama builds.";

function benchConcurrencyChipTitle(n: number): string {
  if (n === 1) {
    return "Single /completion feed — no multi-slot stress.";
  }
  return `×${n}: ${n} parallel /completion feeds pinned to slots 0–${n - 1}. Requires --parallel ≥ ${n} at launch; capped to live slot count if lower.`;
}

const BenchWidget = memo(function BenchWidget({
  port,
  slotIdx,
  onHeroPatch,
  onBenchSessionChange,
  shareMeta,
  onCloseResults,
  maxPpTokens,
  ctxTotal,
  unifiedKv,
  engineParallel,
  parallelOptions,
  drawerOpen = false,
  onToggleDrawer,
  onCloseDrawer,
}: BenchWidgetProps) {
  const ps = getBenchPortState(port);
  const isEngineMax = ps.tgParallel === BENCH_TG_PARALLEL_ENGINE_MAX;
  const effectiveTgParallel = isEngineMax ? Math.max(1, engineParallel ?? 1) : ps.tgParallel;
  const cappedTgParallel =
    engineParallel != null && engineParallel > 0
      ? Math.min(effectiveTgParallel, engineParallel)
      : effectiveTgParallel;
  const parallelChipOptions = useMemo(() => parallelOptions ?? [], [parallelOptions]);
  const parallelChipKey = parallelChipOptions.join(",");
  /** Exact-match PP chips are allowed — backend clamps by 2% (256–512 tok) for headroom. */
  const ppChipAllowed = (tok: number) => isPpChipAllowed(tok, maxPpTokens);
  /** TG context depth must fit both single-slot n_ctx and total KV pool across active agents. */
  const tgPrefillAllowed = (tok: number) =>
    isTgPrefillAllowed({
      tok,
      nPredict: ps.nPredict,
      maxSlotCtx: maxPpTokens,
      ctxTotal,
      effectiveParallel: cappedTgParallel,
    });

  const [, setTick] = useState(0);
  // Notifying the port wakes this widget too — it subscribes to `port` below — so
  // there is no separate local bump.
  const bump = () => notifyBenchPortStore(port);
  const bumpControls = () => {
    // Control chips are global: persistBenchControls mirrors them onto every cached
    // port state, so every mounted widget must repaint, not just this port's.
    persistBenchControls(ps);
    notifyBenchPortStore();
  };
  const benchAbortRef = useRef(false);
  const [stopPending, setStopPending] = useState(false);
  const [clearingKv, setClearingKv] = useState(false);

  const isBenchStopped = (error?: string) => error === "Cancelled" || error === "Stopped";

  useEffect(() => subscribeBenchPortStore(port, () => setTick((t) => t + 1)), [port]);

  const [lastRun, setLastRun] = useState<BenchLastRunGhost | null>(null);

  // Keep a ghost of the last successful bench after HIDE clears live results, and across runs
  // that clear their own result at the start (REPS report the median only when they finish).
  useEffect(() => {
    setLastRun((prev) => mergeBenchLastRun(prev, ps.tgResult, ps.ppResult));
  }, [ps.tgResult, ps.ppResult]);


  // If saved Agents pick is no longer in this provider template's parallel values,
  // snap to the largest template value <= saved pick (or ENGINE MAX if template has none).
  useEffect(() => {
    if (parallelOptions === undefined) return;
    if (ps.tgParallel === BENCH_TG_PARALLEL_ENGINE_MAX) return;
    if (parallelChipOptions.includes(ps.tgParallel)) return;
    const below = parallelChipOptions.filter((n) => n <= ps.tgParallel);
    const next =
      below.length > 0
        ? below[below.length - 1]!
        : (parallelChipOptions[0] ?? BENCH_TG_PARALLEL_ENGINE_MAX);
    if (next !== ps.tgParallel) {
      ps.tgParallel = next;
      persistBenchControls(ps);
      bump();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps -- only when template options / port change
  }, [parallelOptions !== undefined, parallelChipKey, port]);

  // If saved PP target exceeds live slot budget, drop to the largest allowed chip.
  useEffect(() => {
    if (maxPpTokens == null || maxPpTokens <= 0) return;
    if (ppChipAllowed(ps.ppTargetTokens)) return;
    const allowed = [...BENCH_PP_TOKEN_OPTIONS].filter((t) => ppChipAllowed(t));
    const next = allowed.length > 0 ? allowed[allowed.length - 1]! : BENCH_PP_TOKEN_OPTIONS[0]!;
    if (next !== ps.ppTargetTokens) {
      ps.ppTargetTokens = next;
      persistBenchControls(ps);
      bump();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps -- only when budget / port changes
  }, [maxPpTokens, port]);

  // Keep TG context depth within available per-slot & total KV budget when concurrency/ctx drops.
  useEffect(() => {
    if (tgPrefillAllowed(ps.tgPrefillTokens)) return;
    const fitting = BENCH_TG_PREFILL_OPTIONS.filter((tok) => tgPrefillAllowed(tok));
    const next = fitting.length > 0 ? fitting[fitting.length - 1]! : BENCH_TG_PREFILL_OPTIONS[0];
    if (next !== ps.tgPrefillTokens) {
      ps.tgPrefillTokens = next;
      persistBenchControls(ps);
      bump();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps -- only when KV budget / concurrency changes
  }, [maxPpTokens, ctxTotal, cappedTgParallel, ps.nPredict, port]);

  /** Sync UI when this instance mounts or port changes (hero restore lives in FusionOverlay). */
  useEffect(() => {
    bump();
    // eslint-disable-next-line react-hooks/exhaustive-deps -- resync store snapshot on port switch
  }, [port]);

  const patchHero = (patch: BenchHeroPatch) => {
    onHeroPatch?.(patch);
  };

  const setSessionMode = (mode: BenchSessionMode) => {
    ps.sessionMode = mode;
    onBenchSessionChange?.(mode);
  };

  const handleBenchStopped = () => {
    ps.showResults = false;
    ps.tgResult = null;
    ps.tgRunMeta = null;
    ps.ppResult = null;
    ps.ppRunMeta = null;
    setSessionMode("idle");
    patchHero({ tg: null, tgParallel: null, pp: null });
    benchAbortRef.current = true;
    setStopPending(false);
    bump();
  };

  const stopBench = async () => {
    if (stopPending) return;
    benchAbortRef.current = true;
    setStopPending(true);
    try {
      await invoke("cmd_cancel_bench", { port: Number(port) });
    } catch (e) {
      console.error("[BENCH] cmd_cancel_bench failed", e);
    }
  };

  const clearBenchOnAllStopped = () => {
    resetAllBenchPortStates();
    onBenchSessionChange?.("idle");
    patchHero({ tg: null, tgParallel: null, pp: null });
    bump();
  };

  useTauriListen<{ slot: number }>(
    "slot-cleared",
    ({ slot }) => {
      if (slotIdx != null && slotIdx >= 0 && slot !== slotIdx) return;
      resetBenchPortState(port);
      onBenchSessionChange?.("idle");
      patchHero({ tg: null, tgParallel: null, pp: null });
      bump();
    },
    [port, slotIdx],
  );
  useTauriListen("engines-all-stopped", clearBenchOnAllStopped);

  useTauriListen<{
    port: number;
    phase: string;
    effectiveLength?: number;
    parallelRequests?: number;
  }>(
    "bench-tg-progress",
    (payload) => {
      if (payload.port !== port) return;
      ps.tgPhase = payload.phase as "warmup" | "prefill" | "measured";
      if (payload.effectiveLength != null) ps.tgEffectiveLength = payload.effectiveLength;
      if (payload.parallelRequests != null) ps.tgEffectiveParallel = payload.parallelRequests;
      bump();
    },
    [port],
  );

  useTauriListen<{ port: number; phase: string; effectiveLength?: number }>(
    "bench-pp-progress",
    (payload) => {
      if (payload.port !== port) return;
      ps.ppPhase = payload.phase as "warmup" | "measured";
      if (payload.effectiveLength != null) ps.ppEffectiveLength = payload.effectiveLength;
      bump();
    },
    [port],
  );

  const executeBenchTg = async (patchHeroOnSuccess = true): Promise<void> => {
    const willWarmup = tgWarmupWillRun(ps.nPredict, ps.tgWarmupEnabled);
    const runPar = effectiveTgParallel;
    const runPrefillTokens = ps.tgPrefillTokens;
    const runPredict = ps.nPredict;
    const runPromptMode = ps.promptMode;
    ps.tgRunning = true;
    ps.tgResult = null;
    ps.tgRunMeta = null;
    ps.tgPhase = willWarmup ? "warmup" : (runPar > 1 ? "prefill" : "measured");
    ps.tgEffectiveParallel = runPar;
    ps.tgEffectiveLength = willWarmup
      ? (runPar > 1 ? 64 : 512)
      : (runPar > 1 ? runPrefillTokens : runPredict);
    if (patchHeroOnSuccess) patchHero({ tg: null, tgParallel: null });
    bump();
    try {
      const res: bench_TGBenchResult = await invoke("cmd_burst_bench", {
        port,
        nPredict: runPredict,
        benchPromptMode: runPromptMode,
        tgWarmupEnabled: ps.tgWarmupEnabled,
        parallelRequests: ps.tgParallel,
        tgPrefillTokens: runPrefillTokens,
      });
      ps.tgResult = res;
      if (!res.success && isBenchStopped(res.error)) {
        handleBenchStopped();
        return;
      }
      if (res.success) {
        ps.tgRunMeta = {
          promptMode: runPromptMode,
          nPredict: runPredict,
          prefillTokens: runPrefillTokens,
          parallel: res.parallel_requests ?? 1,
        };
      }
      if (patchHeroOnSuccess && res.success && res.gen_tps > 0) {
        patchHero({ tg: res.gen_tps, tgParallel: res.parallel_requests ?? 1 });
      }
    } catch (e) {
      const errMsg = typeof e === "string" ? e : String(e);
      ps.tgResult = {
        prompt_tokens: 0, gen_tokens: 0,
        prompt_tps: 0, gen_tps: 0, itl_ms: 0,
        success: false, error: errMsg,
      };
    } finally {
      ps.tgRunning = false;
      ps.tgPhase = null;
      ps.tgEffectiveParallel = null;
      setStopPending(false);
      bump();
    }
  };

  const executeBenchPp = async (patchHeroOnSuccess = true): Promise<void> => {
    const runTargetTokens = ps.ppTargetTokens;
    const runReps = ps.reps;
    const runPromptMode = ps.promptMode;
    ps.ppRunning = true;
    ps.ppResult = null;
    ps.ppRunMeta = null;
    ps.ppPhase = "warmup";
    ps.ppEffectiveLength = 1024;
    if (patchHeroOnSuccess) patchHero({ pp: null });
    bump();
    try {
      const res: bench_PPBurstResult = await invoke("cmd_bench_pp_burst", {
        port,
        targetTokens: runTargetTokens,
        reps: runReps,
        benchPromptMode: runPromptMode,
      });
      ps.ppResult = res;
      if (!res.success && isBenchStopped(res.error)) {
        handleBenchStopped();
        return;
      }
      if (res.success) {
        ps.ppRunMeta = {
          promptMode: runPromptMode,
          targetTokens: runTargetTokens,
          reps: runReps,
        };
      }
      if (patchHeroOnSuccess && res.success && res.bench_prefill_tps > 0) {
        patchHero({ pp: res.bench_prefill_tps });
      }
    } catch (e) {
      const errMsg = typeof e === "string" ? e : String(e);
      ps.ppResult = {
        bench_prefill_tps: 0, bench_prompt_tokens_actual: 0,
        success: false, error: errMsg,
      };
    } finally {
      ps.ppRunning = false;
      ps.ppPhase = null;
      setStopPending(false);
      bump();
    }
  };

  // Agent harness: run and stop the benches the operator can click. The tray must be open for
  // this component to be mounted, so `automation ui --bench-tray` comes first.
  useTauriListen<{ command?: string }>("automation-ui", (payload) => {
    switch (payload?.command) {
      case "bench-run-tg":
        void runBenchTg();
        break;
      case "bench-run-pp":
        void runBenchPp();
        break;
      case "bench-stop":
        void stopBench();
        break;
      default:
        break;
    }
  });

  // Close the floating config drawer on Escape.
  useEffect(() => {
    if (!drawerOpen || !onCloseDrawer) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") onCloseDrawer();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [drawerOpen, onCloseDrawer]);

  const clearBenchKv = async (): Promise<boolean> => {
    if (!port || clearingKv) return false;
    setClearingKv(true);
    try {
      await invoke<number>("cmd_clear_bench_kv", { port: Number(port) });
      return true;
    } catch (e) {
      const errMsg = typeof e === "string" ? e : String(e);
      console.error("[BENCH] cmd_clear_bench_kv failed", e);
      ps.showResults = true;
      setSessionMode("tg");
      ps.tgResult = {
        prompt_tokens: 0,
        gen_tokens: 0,
        prompt_tps: 0,
        gen_tps: 0,
        itl_ms: 0,
        success: false,
        error: errMsg,
      };
      bump();
      return false;
    } finally {
      setClearingKv(false);
    }
  };

  const runBenchTg = async (clearKv = false) => {
    if (ps.tgRunning || ps.ppRunning || clearingKv || !port) return;
    onCloseDrawer?.();
    benchAbortRef.current = false;
    setStopPending(false);
    if (clearKv && !(await clearBenchKv())) return;
    setSessionMode("tg");
    ps.showResults = true;
    ps.ppResult = null;
    patchHero({ tg: null, tgParallel: null, pp: null });
    bump();
    dispatchBenchRunStarted({ port, mode: "tg" });
    await executeBenchTg();
  };

  const runBenchPp = async (clearKv = false) => {
    if (ps.tgRunning || ps.ppRunning || clearingKv || !port) return;
    onCloseDrawer?.();
    benchAbortRef.current = false;
    setStopPending(false);
    if (clearKv && !(await clearBenchKv())) return;
    setSessionMode("pp");
    ps.showResults = true;
    ps.tgResult = null;
    patchHero({ tg: null, tgParallel: null, pp: null });
    bump();
    dispatchBenchRunStarted({ port, mode: "pp" });
    await executeBenchPp();
  };

  const runBenchBoth = async (clearKv = false) => {
    if (ps.tgRunning || ps.ppRunning || clearingKv || !port) return;
    onCloseDrawer?.();
    benchAbortRef.current = false;
    setStopPending(false);
    if (clearKv && !(await clearBenchKv())) return;
    setSessionMode("both");
    ps.showResults = true;
    ps.tgResult = null;
    ps.ppResult = null;
    patchHero({ tg: null, tgParallel: null, pp: null });
    bump();
    dispatchBenchRunStarted({ port, mode: "both" });

    // PP first, then TG — so the display ends in the TG state. The share card's
    // per-slot TG meter (concurrent ÷ slots) is only present while the engine sits in
    // a concurrent TG state; running PP last left it without the per-slot value.
    await executeBenchPp(false);
    if (benchAbortRef.current || isBenchStopped(ps.ppResult?.error)) return;

    // Pin the PP result as soon as it lands so the hero keeps it during the TG run
    // (otherwise the live PP metric resets when the PP bench ends, briefly clearing it).
    if (ps.ppResult?.success && ps.ppResult.bench_prefill_tps > 0) {
      patchHero({ pp: ps.ppResult.bench_prefill_tps });
    }

    if (clearKv && !(await clearBenchKv())) return;

    await executeBenchTg(false);
    if (benchAbortRef.current || isBenchStopped(ps.tgResult?.error)) return;

    const heroPatch: BenchHeroPatch = {};
    if (ps.tgResult?.success && ps.tgResult.gen_tps > 0) {
      heroPatch.tg = ps.tgResult.gen_tps;
      heroPatch.tgParallel = ps.tgResult.parallel_requests ?? 1;
    }
    if (ps.ppResult?.success && ps.ppResult.bench_prefill_tps > 0) {
      heroPatch.pp = ps.ppResult.bench_prefill_tps;
    }
    patchHero(heroPatch);
    bump();
  };

  const runnerRef = useRef({ runBoth: runBenchBoth, stop: stopBench });
  runnerRef.current = { runBoth: runBenchBoth, stop: stopBench };

  useEffect(() => {
    if (!port) return;
    return registerBenchPortRunner(port, {
      runBoth: (clearKv) => runnerRef.current.runBoth(clearKv),
      stop: () => runnerRef.current.stop(),
    });
  }, [port]);

  const toggleTgWarmup = () => {
    ps.tgWarmupEnabled = !ps.tgWarmupEnabled;
    bumpControls();
  };

  /** Repeats are opt-in: x1 stays quick, x3/x5 give a median for publishing. */
  const cycleReps = () => {
    ps.reps = ps.reps === 1 ? 3 : ps.reps === 3 ? 5 : 1;
    bumpControls();
  };

  const tgWarmupTitle = ps.tgWarmupEnabled
    ? effectiveTgParallel > 1
      ? `64-token lockstep warmup at ×${effectiveTgParallel}, then measured run at selected n_predict`
      : "512-token warmup decode, then measured run at selected n_predict"
    : "Warmup off — measured run only";

  const runTgPar = ps.tgEffectiveParallel ?? effectiveTgParallel;
  const tgParSuffix = runTgPar > 1 ? ` · ×${runTgPar}` : "";
  const tgRunningStatus =
    ps.tgPhase === "prefill"
      ? `TG prefill · ${ps.tgEffectiveLength} tok${tgParSuffix}`
      : ps.tgPhase === "warmup"
        ? `TG warmup · ${ps.tgEffectiveLength} tok${tgParSuffix}`
        : `TG measured · ${ps.tgEffectiveLength} tok${tgParSuffix}`;

  const isAnyRunning = ps.tgRunning || ps.ppRunning;
  // BOTH finishes PP first — never paint live result grids until the whole session is idle
  // (avoids PREV-TG ghost + full PP results mixed mid-run).
  const showTgResults =
    !isAnyRunning
    && (ps.sessionMode === "tg" || ps.sessionMode === "both")
    && Boolean(ps.tgResult);
  const showPpResults =
    !isAnyRunning
    && (ps.sessionMode === "pp" || ps.sessionMode === "both")
    && Boolean(ps.ppResult);
  const hasResults = showTgResults || showPpResults;

  const chipBtnClass = (active: boolean, _disabled: boolean) =>
    `value-chip fusion-bench-chip ${active ? "value-chip-active" : ""} whitespace-nowrap focus:outline-none cursor-pointer select-none disabled:opacity-30`;

  const concurrencyChipClass = (active: boolean, _disabled: boolean) =>
    `bench-concurrency-chip value-chip fusion-bench-chip ${active ? "value-chip-active" : ""} whitespace-nowrap focus:outline-none cursor-pointer select-none disabled:opacity-30`;

  const runBtnClass = (_disabled: boolean) =>
    "fusion-bench-run type-tiny font-bold tracking-wider px-1.5 py-0.5 rounded cursor-pointer select-none disabled:opacity-30";

  const runClearBtnClass = (_disabled: boolean) =>
    "fusion-bench-run fusion-bench-run--clear type-tiny font-bold tracking-wider px-1.5 py-0.5 rounded cursor-pointer select-none disabled:opacity-30 whitespace-nowrap";

  const chipPadClass = "px-1.5 py-0.5 type-micro";

  const closeResults = () => {
    ps.showResults = false;
    setSessionMode("idle");
    if (!isAnyRunning) {
      ps.tgResult = null;
      ps.tgRunMeta = null;
      ps.ppResult = null;
      ps.ppRunMeta = null;
      patchHero({ tg: null, tgParallel: null, pp: null });
    }
    bump();
  };

  const benchRowH = 18;
  const tgErrorNotice =
    showTgResults && ps.tgResult && !ps.tgResult.success
      ? benchFailureLine("tg", ps.tgResult.error)
      : null;
  const ppErrorNotice =
    showPpResults && ps.ppResult && !ps.ppResult.success
      ? benchFailureLine("pp", ps.ppResult.error)
      : null;
  const benchErrorNotice = tgErrorNotice ?? ppErrorNotice;
  const dismissResults = onCloseResults ?? closeResults;

  const controlsTableJsx = (
    <div className="fusion-bench-controls__table" role="table" aria-label="Benchmark controls">
      <div className="fusion-bench-table__row" role="row">
        <span className="fusion-bench-row-label" role="rowheader" title="Token generation (decode) length">DECODE</span>
        <div className="fusion-bench-table__chips" role="cell">
          {BENCH_TG_PREDICT_OPTIONS.map((tok) => (
            <button
              key={tok}
              onClick={() => { ps.nPredict = tok; bumpControls(); }}
              disabled={isAnyRunning}
              className={`font-mono rounded-sm ${chipPadClass} ${chipBtnClass(ps.nPredict === tok, isAnyRunning)}`}
            >
              {formatBenchK(tok)}
            </button>
          ))}
        </div>
        <div className="fusion-bench-table__ops" role="cell">
          <button
            type="button"
            onClick={() => { void runBenchTg(false); }}
            disabled={isAnyRunning || clearingKv}
            className={runBtnClass(isAnyRunning || clearingKv)}
            title={`Run decode bench (${formatBenchK(ps.nPredict)} tok · ×${effectiveTgParallel})`}
          >
            RUN
          </button>
          <button
            type="button"
            onClick={() => { void runBenchTg(true); }}
            disabled={isAnyRunning || clearingKv}
            className={runClearBtnClass(isAnyRunning || clearingKv)}
            title="Clear KV across all idle slots, then run decode bench"
          >
            +CLR KV
          </button>
        </div>
      </div>

      <div className="fusion-bench-table__row" role="row">
        <span className="fusion-bench-row-label" role="rowheader" title="Prompt prefill size">PREFILL</span>
        <div className="fusion-bench-table__chips" role="cell">
          {BENCH_PP_TOKEN_OPTIONS.map((tok) => {
            const overCtx = !ppChipAllowed(tok);
            const disabled = isAnyRunning || overCtx;
            return (
              <button
                key={tok}
                onClick={() => {
                  if (overCtx) return;
                  ps.ppTargetTokens = tok;
                  bumpControls();
                }}
                disabled={disabled}
                title={
                  overCtx
                    ? unifiedKv
                      ? `Disabled — exceeds single-slot context (${maxPpTokens?.toLocaleString() ?? "?"} tok max in unified pool).`
                      : `Disabled — exceeds per-slot context (${maxPpTokens?.toLocaleString() ?? "?"} tok).`
                    : maxPpTokens != null && maxPpTokens > 0 && tok === maxPpTokens
                      ? `Full-slot prefill — auto-clamps slightly below ${maxPpTokens.toLocaleString()} tok for headroom.`
                      : undefined
                }
                className={`font-mono rounded-sm ${chipPadClass} ${
                  overCtx
                    ? "opacity-30 cursor-not-allowed line-through"
                    : chipBtnClass(ps.ppTargetTokens === tok, isAnyRunning)
                }`}
              >
                {formatBenchK(tok)}
              </button>
            );
          })}
        </div>
        <div className="fusion-bench-table__ops" role="cell">
          <button
            type="button"
            onClick={() => { void runBenchPp(false); }}
            disabled={isAnyRunning || clearingKv || !ppChipAllowed(ps.ppTargetTokens)}
            className={runBtnClass(isAnyRunning || clearingKv)}
            title={`Run prefill bench (${formatBenchK(ps.ppTargetTokens)} tok · ${ps.promptMode})`}
          >
            RUN
          </button>
          <button
            type="button"
            onClick={() => { void runBenchPp(true); }}
            disabled={isAnyRunning || clearingKv || !ppChipAllowed(ps.ppTargetTokens)}
            className={runClearBtnClass(isAnyRunning || clearingKv)}
            title="Clear KV across all idle slots, then run prefill bench"
          >
            +CLR KV
          </button>
        </div>
      </div>

      <div className="fusion-bench-table__row" role="row">
        <span
          className="fusion-bench-row-label"
          role="rowheader"
          title={BENCH_CONCURRENCY_HELP}
        >
          AGENTS
        </span>
        <div className="fusion-bench-table__chips fusion-bench-table__chips--concur" role="cell">
          {parallelChipOptions.map((n) => {
            const overEngine =
              engineParallel != null && engineParallel > 0 && n > engineParallel;
            const isEngineMatch =
              isEngineMax && engineParallel != null && engineParallel > 0 && n === engineParallel;
            return (
              <button
                key={`par-${n}`}
                onClick={() => { ps.tgParallel = n; bumpControls(); }}
                disabled={isAnyRunning}
                title={
                  overEngine
                    ? `×${n} needs engine --parallel ≥ ${n} (live ×${engineParallel}). Bench will cap to ×${engineParallel}. Hot-swap the engine card (HS) to raise slots.`
                    : isEngineMatch
                      ? `×${n}: active live engine --parallel (followed by ENGINE MAX). Click to pin ×${n} explicitly.`
                      : benchConcurrencyChipTitle(n)
                }
                className={`font-mono rounded-sm ${chipPadClass} ${concurrencyChipClass(ps.tgParallel === n, isAnyRunning)}${
                  overEngine && ps.tgParallel !== n ? " fusion-bench-chip--over-engine" : ""
                }${overEngine && ps.tgParallel === n ? " fusion-bench-chip--over-engine-active" : ""}${
                  isEngineMatch ? " fusion-bench-chip--engine-match" : ""
                }`}
              >
                ×{n}
              </button>
            );
          })}
          <button
            key="par-engine-max"
            onClick={() => { ps.tgParallel = BENCH_TG_PARALLEL_ENGINE_MAX; bumpControls(); }}
            disabled={isAnyRunning}
            title={
              engineParallel != null && engineParallel > 0
                ? `ENGINE MAX: follows the live engine's --parallel slot count (currently ×${engineParallel})`
                : "ENGINE MAX: follows whatever --parallel slot count the live engine started with"
            }
            className={`font-mono rounded-sm whitespace-nowrap ${chipPadClass} ${concurrencyChipClass(isEngineMax, isAnyRunning)}${
              isEngineMax ? " fusion-bench-chip--engine-max-active" : ""
            }`}
          >
            ENGINE MAX
          </button>
          {!isEngineMax && engineParallel != null && engineParallel > 0 && ps.tgParallel > engineParallel ? (
            <span
              className="fusion-bench-par-hint"
              title={`Selected ×${ps.tgParallel} exceeds live engine --parallel ×${engineParallel}. Run caps to ×${engineParallel}. Use HS on the running engine card after raising Agents in the panel.`}
            >
              ENG×{engineParallel}
            </span>
          ) : null}
        </div>
        <div className="fusion-bench-table__ops" role="cell">
          <button
            type="button"
            onClick={() => { void runBenchBoth(false); }}
            disabled={isAnyRunning || clearingKv}
            className={runBtnClass(isAnyRunning || clearingKv)}
            title="Run PREFILL then DECODE with current selections (DECODE last so the share card keeps its per-slot meter)"
          >
            BOTH
          </button>
          <button
            type="button"
            onClick={() => { void runBenchBoth(true); }}
            disabled={isAnyRunning || clearingKv}
            className={runClearBtnClass(isAnyRunning || clearingKv)}
            title="Clear KV across all idle slots before PREFILL and before DECODE, then run BOTH"
          >
            +CLR KV
          </button>
        </div>
      </div>

      <div className="fusion-bench-table__row" role="row">
        <span className="fusion-bench-row-label" role="rowheader" title="Decode warmup + prompt style">SETTINGS</span>
        <div className="fusion-bench-table__chips" role="cell">
          <div className="fusion-bench-field">
            <span className="fusion-bench-field__lab" title="TG warmup pass before measured decode">WARMUP </span>
            <button
              type="button"
              onClick={toggleTgWarmup}
              disabled={isAnyRunning}
              title={tgWarmupTitle}
              className={`bench-muted-btn fusion-bench-toggle font-mono rounded-sm focus:outline-none cursor-pointer select-none disabled:opacity-30 flex-shrink-0 ${chipPadClass} ${
                ps.tgWarmupEnabled ? "fusion-bench-toggle--on" : ""
              }`}
            >
              {ps.tgWarmupEnabled ? "ON" : "OFF"}
            </button>
          </div>
          <div className="fusion-bench-field">
            <span className="fusion-bench-field__lab" title="Prompt & continuation style (Prose · Code · JSON)">CONTENT style</span>
            <span className="inline-flex items-center gap-0.5" role="group" aria-label="Content style">
              {(
                [
                  {
                    id: "prose" as const,
                    label: "PROSE",
                    title: "Prose: natural multi-domain English paragraphs — honest natural-language baseline.",
                  },
                  {
                    id: "code" as const,
                    label: "CODE",
                    title: "Code: distinct idiomatic Rust systems modules — realistic coding-agent workload.",
                  },
                  {
                    id: "json" as const,
                    label: "JSON",
                    title: "JSON: typed structured JSON Lines stream — high-predictability schema workload showcasing peak speculative decoding.",
                  },
                ] as const
              ).map((opt) => (
                <button
                  key={opt.id}
                  type="button"
                  onClick={() => {
                    ps.promptMode = opt.id;
                    bumpControls();
                  }}
                  disabled={isAnyRunning}
                  aria-pressed={ps.promptMode === opt.id}
                  className={`font-mono rounded-sm ${chipPadClass} ${chipBtnClass(ps.promptMode === opt.id, isAnyRunning)}`}
                  title={opt.title}
                >
                  {opt.label}
                </button>
              ))}
            </span>
          </div>
          <div className="fusion-bench-field">
            <span
              className="fusion-bench-field__lab"
              title="TG starting prompt context depth per slot (512 = weight-bound, 4K–32K = attention-bound)"
            >
              TG CTX
            </span>
            <span className="inline-flex items-center gap-0.5" role="group" aria-label="TG context depth">
              {BENCH_TG_PREFILL_OPTIONS.map((tok) => {
                const allowed = tgPrefillAllowed(tok);
                const disabled = isAnyRunning || !allowed;
                return (
                  <button
                    key={tok}
                    type="button"
                    onClick={() => {
                      if (!allowed) return;
                      ps.tgPrefillTokens = tok;
                      bumpControls();
                    }}
                    disabled={disabled}
                    aria-pressed={ps.tgPrefillTokens === tok}
                    title={
                      !allowed
                        ? `Disabled — ${formatBenchK(tok)} + ${formatBenchK(ps.nPredict)} across ×${cappedTgParallel} exceeds available KV context`
                        : `TG prefill depth: ${formatBenchK(tok)} tok/slot before decode`
                    }
                    className={`font-mono rounded-sm ${chipPadClass} ${
                      !allowed
                        ? "opacity-30 cursor-not-allowed line-through"
                        : chipBtnClass(ps.tgPrefillTokens === tok, isAnyRunning)
                    }`}
                  >
                    {formatBenchK(tok)}
                  </button>
                );
              })}
            </span>
          </div>
          <div className="fusion-bench-field">
            <span className="fusion-bench-field__lab" title="PP measured runs; median is reported. x1 = fastest, x3/x5 = publishable spread">
              REPS
            </span>
            <button
              onClick={cycleReps}
              disabled={isAnyRunning || ps.tgRunning}
              className={`bench-muted-btn fusion-bench-toggle font-mono rounded-sm focus:outline-none cursor-pointer select-none disabled:opacity-30 ${chipPadClass}`}
              title={
                ps.reps === 1
                  ? "1 measured PP run — quick iteration"
                  : `${ps.reps} measured PP runs, median reported — slower, but a publishable number`
              }
            >
              {`x${ps.reps}`}
            </button>
          </div>
        </div>
        <div className="fusion-bench-table__ops" role="cell">
          <button
            type="button"
            onClick={() => { void clearBenchKv(); }}
            disabled={isAnyRunning || clearingKv}
            className={`${runClearBtnClass(isAnyRunning || clearingKv)} fusion-bench-run--clear-full`}
            title="Instantly erase KV cache across all idle slots (<1 ms)"
          >
            {clearingKv ? "CLEARING…" : "CLEAR KV"}
          </button>
        </div>
      </div>
    </div>
  );

  // ── Full-height Fusion HUD Command Dock + Slide-Over Config Drawer (0 layout shift) ──
  const showDrawer = drawerOpen && !isAnyRunning;
  const armedRecipe = [
    ps.tgPrefillTokens > 512
      ? `TG ${formatBenchK(ps.nPredict)}@${formatBenchK(ps.tgPrefillTokens)}`
      : `TG ${formatBenchK(ps.nPredict)}`,
    `PP ${formatBenchK(ps.ppTargetTokens)}`,
    isEngineMax
      ? `×${effectiveTgParallel} MAX`
      : ps.tgParallel > 1
        ? `×${ps.tgParallel}`
        : "×1",
    ps.promptMode.toUpperCase(),
    ...(ps.tgWarmupEnabled ? ["W"] : []),
    ...(ps.reps > 1 ? [`${ps.reps}×PP`] : []),
  ].join(" · ");

  const lastRunText =
    lastRun && (lastRun.tgTps != null || lastRun.ppTps != null)
      ? [
          lastRun.tgTps != null
            ? `TG ${lastRun.tgTps.toFixed(1)}${lastRun.tgPar > 1 ? `×${lastRun.tgPar}` : ""}`
            : null,
          lastRun.ppTps != null ? `PP ${Math.round(lastRun.ppTps).toLocaleString()}` : null,
        ]
          .filter(Boolean)
          .join(" · ")
      : null;

  const tgRes = showTgResults && ps.tgResult?.success ? ps.tgResult : null;
  const ppRes = showPpResults && ps.ppResult?.success ? ps.ppResult : null;
  const tgPar = tgRes?.parallel_requests ?? 1;
  const tgMulti = tgPar > 1;
  const tgSysTps = tgRes
    ? tgMulti && tgRes.aggregate_gen_tps && tgRes.aggregate_gen_tps > 0
      ? tgRes.aggregate_gen_tps
      : tgRes.gen_tps
    : 0;
  const tgPerReq = tgRes && tgMulti
    ? tgRes.per_request_gen_tps && tgRes.per_request_gen_tps > 0
      ? tgRes.per_request_gen_tps
      : tgSysTps / tgPar
    : null;
  const tgItl = tgRes
    ? tgMulti && tgPerReq && tgPerReq > 0
      ? 1000 / tgPerReq
      : tgRes.itl_ms
    : 0;
  const ppWallMs =
    ppRes && ppRes.bench_prefill_tps > 0 && ppRes.bench_prompt_tokens_actual > 0
      ? (ppRes.bench_prompt_tokens_actual / ppRes.bench_prefill_tps) * 1000
      : null;

  const dockStateClass = benchErrorNotice
    ? dockStyles.dockError
    : isAnyRunning
      ? dockStyles.dockRunning
      : ps.showResults && hasResults
        ? dockStyles.dockResults
        : showDrawer
          ? dockStyles.dockOpen
          : "";

  return (
    <>
        {showDrawer && (
          <>
            <div
              className={dockStyles.drawerBackdrop}
              onClick={onCloseDrawer}
              aria-hidden
            />
            <div
              className={`bench-widget-panel ${dockStyles.drawer}`}
              role="dialog"
              aria-label="Benchmark configuration"
              style={{ ["--bench-control-row-h" as string]: `${benchRowH}px` }}
            >
              <div className={dockStyles.drawerHead}>
                <span className={dockStyles.drawerTitle}>BENCHMARK CONFIG</span>
                <div className={dockStyles.drawerMeta}>
                  {lastRunText && (
                    <span className={dockStyles.lastRef}>LAST · {lastRunText}</span>
                  )}
                  <button
                    type="button"
                    onClick={onCloseDrawer}
                    className={dockStyles.dismissBtn}
                    title="Close benchmark config (Esc)"
                  >
                    CLOSE · ESC
                  </button>
                </div>
              </div>
              <div className="fusion-bench-controls fusion-bench-controls--solo">
                {controlsTableJsx}
              </div>
            </div>
          </>
        )}

        <div className={`${dockStyles.dock} ${dockStateClass}`}>
          {isAnyRunning ? (
            <>
              <div className={dockStyles.dockLeft}>
                <span className={`${dockStyles.runDot} fusion-bench-running__dot`} aria-hidden />
                <span className={dockStyles.runStatus}>
                  {stopPending
                    ? "Stopping…"
                    : ps.tgRunning
                      ? tgRunningStatus
                      : ps.ppRunning
                        ? ps.ppPhase === "warmup"
                          ? `PP warmup · ${ps.ppEffectiveLength} tok`
                          : `PP measured · ${ps.ppEffectiveLength} tok`
                        : "Running…"}
                </span>
                {lastRunText && (
                  <>
                    <span className={dockStyles.sep} aria-hidden>│</span>
                    <span className={dockStyles.lastRef}>PREV {lastRunText}</span>
                  </>
                )}
              </div>
              <div className={dockStyles.dockActions}>
                <FusionStopButton
                  label={stopPending ? "STOPPING…" : "STOP BENCH"}
                  onClick={() => { void stopBench(); }}
                  disabled={stopPending}
                  title="Abort the in-flight completion and stop the benchmark"
                  className={`fusion-stop-btn--bench ${dockStyles.dockStopBtn}`}
                />
              </div>
            </>
          ) : ps.showResults && (hasResults || benchErrorNotice) ? (
            <>
              <div className={dockStyles.dockLeft}>
                {benchErrorNotice ? (
                  <>
                    <span className={dockStyles.resultErrIcon} aria-hidden>!</span>
                    <span
                      className={`${dockStyles.resultStrip} ${dockStyles.resultError}`}
                      title={benchErrorNotice}
                    >
                      {benchErrorNotice}
                    </span>
                  </>
                ) : (
                  <>
                    <span className={dockStyles.resultCheck} aria-hidden>✓</span>
                    <div className={dockStyles.resultStrip}>
                      {tgRes && (
                        <>
                          <span>
                            TG <span className={dockStyles.resultStrong}>{tgSysTps.toFixed(1)}</span> t/s
                          </span>
                          {tgMulti && tgPerReq != null && (
                            <span>
                              · <span className={dockStyles.resultStrong}>{tgPerReq.toFixed(1)}</span>/req
                            </span>
                          )}
                          <span>· {tgItl.toFixed(2)}ms ITL</span>
                          <span>· {tgRes.gen_tokens.toLocaleString()} tok</span>
                          {(ps.tgRunMeta?.prefillTokens ?? 512) > 512 && (
                            <span>@{formatBenchK(ps.tgRunMeta!.prefillTokens)}</span>
                          )}
                          {tgMulti && (
                            <span className={dockStyles.resultMult}>×{tgPar}</span>
                          )}
                        </>
                      )}
                      {tgRes && ppRes && (
                        <span className={dockStyles.sep} aria-hidden>│</span>
                      )}
                      {ppRes && (
                        <>
                          <span>
                            PP <span className={dockStyles.resultStrong}>{ppRes.bench_prefill_tps.toFixed(1)}</span> t/s
                          </span>
                          <span>· {ppRes.bench_prompt_tokens_actual.toLocaleString()} tok</span>
                          {ppWallMs != null && (
                            <span>
                              · {ppWallMs >= 1000 ? `${(ppWallMs / 1000).toFixed(2)}s` : `${ppWallMs.toFixed(0)}ms`}
                            </span>
                          )}
                        </>
                      )}
                      {(tgRes || ppRes) && (
                        <span>
                          · {ps.tgRunMeta?.promptMode ?? ps.ppRunMeta?.promptMode ?? ps.promptMode}
                        </span>
                      )}
                    </div>
                  </>
                )}
              </div>
              <div className={dockStyles.dockActions}>
                <button
                  type="button"
                  onClick={onToggleDrawer}
                  aria-expanded={showDrawer}
                  className={`${dockStyles.benchTrigger}${showDrawer ? ` ${dockStyles.benchTriggerOpen}` : ""}`}
                  title={showDrawer ? "Close benchmark config" : "Configure & run benchmark"}
                >
                  <span>BENCH</span>
                  <span aria-hidden>{showDrawer ? "▾" : "▴"}</span>
                </button>
                {shareMeta && hasResults && !benchErrorNotice && (
                  <FusionShareMenu {...shareMeta} />
                )}
                <button
                  type="button"
                  onClick={dismissResults}
                  className={dockStyles.dismissBtn}
                  title="Dismiss result bar (keeps hero figure pinned until next run)"
                >
                  HIDE
                </button>
              </div>
            </>
          ) : (
            <>
              <div className={dockStyles.dockLeft}>
                <button
                  type="button"
                  onClick={onToggleDrawer}
                  aria-expanded={showDrawer}
                  className={`${dockStyles.benchTrigger}${showDrawer ? ` ${dockStyles.benchTriggerOpen}` : ""}`}
                  title={showDrawer ? "Close benchmark config (Esc)" : "Configure benchmark parameters"}
                >
                  <span className={dockStyles.pips} aria-hidden>
                    <span className={`${dockStyles.pip} ${dockStyles.pipLit}`} />
                    <span className={`${dockStyles.pip}${showDrawer ? ` ${dockStyles.pipLit}` : ""}`} />
                    <span className={`${dockStyles.pip}${showDrawer ? ` ${dockStyles.pipLit}` : ""}`} />
                  </span>
                  <span>BENCH</span>
                  <span aria-hidden>{showDrawer ? "▾" : "▴"}</span>
                </button>
                <button
                  type="button"
                  onClick={onToggleDrawer}
                  className={dockStyles.recipeBtn}
                  title="Click to configure decode length, prefill size, agents, warmup, and prompt style"
                >
                  {armedRecipe}
                </button>
                {lastRunText && (
                  <>
                    <span className={dockStyles.sep} aria-hidden>│</span>
                    <span className={dockStyles.lastRef} title={`Last bench run: ${lastRunText}`}>
                      LAST {lastRunText}
                    </span>
                  </>
                )}
              </div>
              <div className={dockStyles.dockActions}>
                <button
                  type="button"
                  onClick={() => { void clearBenchKv(); }}
                  disabled={isAnyRunning || clearingKv}
                  className={runClearBtnClass(isAnyRunning || clearingKv)}
                  title="Instantly erase KV cache across all idle slots (<1 ms)"
                >
                  {clearingKv ? "CLR…" : "CLR KV"}
                </button>
                <button
                  type="button"
                  onClick={() => { void runBenchTg(false); }}
                  disabled={isAnyRunning || clearingKv}
                  className={runBtnClass(isAnyRunning || clearingKv)}
                  title={`Run decode bench (${formatBenchK(ps.nPredict)} tok · ×${effectiveTgParallel})`}
                >
                  RUN TG
                </button>
                <button
                  type="button"
                  onClick={() => { void runBenchPp(false); }}
                  disabled={isAnyRunning || clearingKv || !ppChipAllowed(ps.ppTargetTokens)}
                  className={runBtnClass(isAnyRunning || clearingKv)}
                  title={`Run prefill bench (${formatBenchK(ps.ppTargetTokens)} tok · ${ps.promptMode})`}
                >
                  RUN PP
                </button>
                <button
                  type="button"
                  onClick={() => { void runBenchBoth(false); }}
                  disabled={isAnyRunning || clearingKv}
                  className={runBtnClass(isAnyRunning || clearingKv)}
                  title="Run PREFILL then DECODE with current selections"
                >
                  BOTH
                </button>
              </div>
            </>
          )}
        </div>
      </>
    );
});

export default BenchWidget;
