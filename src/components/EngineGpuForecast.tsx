import { useCallback, useLayoutEffect, useMemo, useRef, useState, type RefObject } from "react";
import type {
  GpuInfo,
  ModelEntry,
  ModelMetadata,
  StackEntry,
  VramManifest,
} from "../lib/types";
import type { LaunchChromePolicy } from "../lib/launchChromePolicy";
import type { LayerPlan, TrimStrategy } from "../lib/vramLayerPlan";
import type { FusionShareLaunchConfig } from "../lib/fusionShareCapture";
import { isCurveRunBusy, useForecastCurveRun } from "../lib/forecastCurveRun";
import type { DisplayCardsPerRow, FusionDualOrient } from "../lib/storage";
import {
  loadDisplayGpuPerRow,
  loadEnginesPanelVisible,
  loadRunningEnginesPerRow,
  saveDisplayGpuPerRow,
  saveEnginesPanelVisible,
  saveRunningEnginesPerRow,
} from "../lib/storage";
import {
  computeDualStackPhosphorHeightForTray,
  computeFusionPhosphorHeightForTray,
} from "../lib/benchPanelLayout";
import { invoke } from "@tauri-apps/api/core";
import { useTauriListen } from "../hooks/useTauriListen";
import { computeForecastPhosphorHeightPx } from "../lib/onboardingDisplay";
import styles from "./EngineGpuForecast.module.css";

/** Extra glass height while the NVRAM log is open (no fusion tray to borrow). */
const SNAP_LOG_GLASS_EXTRA_PX = 300;
import { useFusionBenchTray } from "../hooks/useFusionBenchTray";
import { stopAllEngines } from "../lib/engineStack";
import GpuAssignPanel from "./GpuAssignPanel";
import { useGpuFitTelemetry } from "../context/TelemetryContext";
import DisplayBezelGridControls from "./DisplayBezelGridControls";
import EngineVitalsSection from "./EngineVitalsSection";
import VramBadge from "./VramBadge";
import FitLaunchToggle from "./FitLaunchToggle";
import RunningEnginesPanel from "./RunningEnginesPanel";


import { ENV_META, type Env } from "../lib/foundry_constants";
import { resolveEngineLiveVramMib } from "../lib/abCompare";
import type { FusionPaneIdentity } from "./FusionDualStage";

function runtimeProfileLabel(binaryProfile?: string): string | undefined {
  if (!binaryProfile) return undefined;
  const key = binaryProfile.trim().toLowerCase() as Env;
  return ENV_META[key]?.label ?? (key ? key.toUpperCase() : undefined);
}

/** GPU assignment / forecast data derived from the orchestrator's booter props. */
interface EngineGpuBooterProps {
  gpuMask: string;
  vramTargetMib: number;
  modelLayerTotal: number;
  gpuLoadTargetsMib: Record<number, number>;
}

/** Provider + profile meta shown on the VRAM badge. */
interface EngineGpuShareMeta {
  providerName?: string;
  providerBuildVersion?: string;
  profileLabel?: string;
  cudaVersion?: string;
}

/**
 * GPU assign + VRAM forecast display (the "phosphor" bezel) and the running
 * engines panel docked below it. Pure presentational structure — the
 * orchestrator owns all config/scenario state and passes slices + handlers down.
 *
 * Keeps the industrial display frame (glass / bezel) and the fusion switcher
 * in one place; `VramBadge` stays a dumb manifest renderer.
 */
export default function EngineGpuForecast(props: EngineGpuForecastProps) {
  const {
    displayMeasureRef,
    onboardingArea,
    onboardingFrame,
    displayTexture,
    fitLaunchSupported,
    fullAutoMode,
    onFitLaunchChange,
    showFitOrDeviceChrome,
    showGpuAssign,
    gpus,
    deviceValue,
    splitValue,
    splitValues,
    launchChrome,
    hideTensorSplit,
    onDeviceChange,
    onDeviceToggle,
    onSplitChange,
    onDeviceSelect,
    manifest,
    selectedGpuIndices,
    excludedAutoSplitGpus,
    onToggleExcludeAutoSplit,
    isValidating,
    onValidate,
    placementActive = false,
    layerPlan = null,
    planKvSource = "none",
    planSqueezed = false,
    modelPath,
    ctxTokens,
    kvQuant,
    splitMode,
    batch,
    ubatch,
    isModelRunning,
    activeEngineAlias,
    activeEnginePort,
    selectedSlotIdx,
    supportsFusion,
    engineStatus,
    booterProps,
    draftOnly = false,
    incomplete = null,
    onRestage,
    restageStatus = null,
    attachmentKind = null,
    modelMeta,
    modelName,
    modelQuant,
    shareProfileMeta,
    shareLaunchConfig,
    shareHwTopo,
    gpuIdleBaselineMib,
    showEjectBelowVram,
    stack,
    models,
    onSelectEngine,
    isHotSwapStale,
    onHotSwap,
    onRelaunchSeat: onRelaunchSeatProp,
    benchParallelOptions,
    secondaryBenchParallelOptions,

    dualActive = false,
    dualArmed = false,
    canDual = false,
    dualOrient = "side",
    onToggleDual,
    onToggleOrient,
    secondarySlotIdx = null,
    onPinSecondary,
    monitorFocus = false,
    onToggleMonitor,
    hwMonitorOpen = false,
    onToggleHwMonitor,
    showHarnessOpen = false,
    onOpenHarness,
    expertNudge = false,
    onSetTrimAll,
    modelIsMoe = false,
    onSetMoeCacheAuto,
    onSetMoeCacheMib,
    nCpuMoe = 0,
    maxNCpuMoe = 0,
    onSetNCpuMoe,
    ncmoeStrategy = "first",
    hasVariableExpertLayers = false,
    hasSmartProfile = false,
    moeProfileTokens = 0,
    ncmoeTrimIndices = [],
    onSetNcmoeStrategy,
    reapPrunePct = 0,
    reapSavedGb = 0,
    reapCollectArmed = false,
    reapProfileName = "coder",
    reapProfileTokens = 0,
    backendSampling,
    onToggleBackendSampling,
    binaryProfile,
    visible = true,
  } = props;
  const { rescanGpus } = useGpuFitTelemetry();
  const [rescanningGpus, setRescanningGpus] = useState(false);
  const handleRescanGpus = useCallback(() => {
    setRescanningGpus(true);
    void rescanGpus().finally(() => setRescanningGpus(false));
  }, [rescanGpus]);

  const [gpuPerRow, setGpuPerRow] = useState<DisplayCardsPerRow>(loadDisplayGpuPerRow);
  const [enginesPerRow, setEnginesPerRow] = useState<DisplayCardsPerRow>(
    loadRunningEnginesPerRow,
  );
  const [enginesPanelVisible, setEnginesPanelVisible] = useState(loadEnginesPanelVisible);

  const onToggleEnginesPanel = useCallback(() => {
    setEnginesPanelVisible((prev) => {
      const next = !prev;
      saveEnginesPanelVisible(next);
      return next;
    });
  }, []);
  const onRelaunchSeat = useCallback(
    async (opts: {
      slotIdx: number;
      port: number;
      alias: string;
      parallel: number;
    }) => {
      if (onRelaunchSeatProp) {
        await onRelaunchSeatProp(opts);
        return;
      }
      if (!onHotSwap) return;
      const entry = stack.find((s) => s.idx === opts.slotIdx);
      if (entry) onHotSwap({ ...entry, parallel: opts.parallel });
    },
    [onRelaunchSeatProp, onHotSwap, stack],
  );

  /** Live (RUNNING/LOADING) seats — monitor-mode model switcher (eject + bezel CYCLE). */
  const liveEngineSlots = useMemo(
    () => stack.filter((s) => s.status === "RUNNING" || s.status === "LOADING"),
    [stack],
  );

  const onCycleLiveEngine = useCallback(() => {
    if (liveEngineSlots.length < 2) return;
    const pos = liveEngineSlots.findIndex((s) => s.idx === selectedSlotIdx);
    const next = liveEngineSlots[(pos + 1) % liveEngineSlots.length];
    onSelectEngine?.(next.idx);
  }, [liveEngineSlots, selectedSlotIdx, onSelectEngine]);

  const onStopAllEngines = useCallback(async () => {
    try {
      await stopAllEngines();
    } catch (err) {
      console.error("Stop all failed:", err);
    }
  }, []);

  const showStopAll = liveEngineSlots.length > 1;
  const [snapLogOpen, setSnapLogOpen] = useState(false);
  const [vitalsOpen, setVitalsOpen] = useState(false);
  const showMemoryLog = !fullAutoMode || snapLogOpen || __BUILD_MODE__ === "dev";
  const showTopChrome = showFitOrDeviceChrome || showStopAll || showMemoryLog;

  const onGpuPerRow = useCallback((n: DisplayCardsPerRow) => {
    setGpuPerRow(n);
    saveDisplayGpuPerRow(n);
  }, []);

  const onEnginesPerRow = useCallback((n: DisplayCardsPerRow) => {
    setEnginesPerRow(n);
    saveRunningEnginesPerRow(n);
  }, []);

  const primaryProfileLabel = useMemo(() => {
    const entry = selectedSlotIdx != null ? stack.find((s) => s.idx === selectedSlotIdx) : undefined;
    return runtimeProfileLabel(entry?.binaryProfile) ?? shareProfileMeta.profileLabel;
  }, [selectedSlotIdx, stack, shareProfileMeta.profileLabel]);

  const primaryLiveVram = useMemo(
    () =>
      resolveEngineLiveVramMib(
        selectedSlotIdx,
        booterProps.gpuMask,
        booterProps.vramTargetMib,
        gpus,
        stack,
      ),
    [selectedSlotIdx, booterProps.gpuMask, booterProps.vramTargetMib, gpus, stack],
  );

  const secondaryPane = useMemo((): FusionPaneIdentity | null => {
    if (!dualActive || secondarySlotIdx == null) return null;
    const entry = stack.find((s) => s.idx === secondarySlotIdx);
    if (!entry) return null;
    const model = models?.find((m) => m.path === entry.model_path);
    const liveVram = resolveEngineLiveVramMib(entry.idx, entry.gpu, entry.vram_mib, gpus, stack);
    return {
      slotIdx: entry.idx,
      alias: entry.alias,
      enginePort: entry.port,
      supportsFusion: entry.supportsFusion !== false,
      engineStatus: entry.status,
      gpus,
      gpuMask: entry.gpu || "",
      vramTargetMib: entry.vram_mib,
      liveVramMib: liveVram?.mib,
      liveVramSource: liveVram?.source,
      modelLayerTotal: model?.metadata?.n_layer ?? 0,
      gpuLoadTargetsMib: {},
      modelName: model?.name || entry.model_name,
      modelQuant: model?.quant,
      providerName: entry.provider_name || shareProfileMeta.providerName,
      providerBuildVersion: shareProfileMeta.providerBuildVersion,
      profileLabel: runtimeProfileLabel(entry.binaryProfile) ?? shareProfileMeta.profileLabel,
      cudaVersion: shareProfileMeta.cudaVersion,
      hwTopo: shareHwTopo,
      benchParallelOptions: secondaryBenchParallelOptions,
    };
  }, [
    dualActive,
    secondarySlotIdx,
    stack,
    models,
    gpus,
    shareProfileMeta,
    shareHwTopo,
    secondaryBenchParallelOptions,
  ]);

  const displayRef = useRef<HTMLDivElement>(null);
  const { setTray: setBenchTrayOpen } = useFusionBenchTray();

  // Agent harness controls: memory log + bench tray are renderer state, so the automation job
  // emits and this component acts. Anything the owner can click, the harness must reach.
  useTauriListen<{ command?: string; open?: boolean }>("automation-ui", (payload) => {
    switch (payload?.command) {
      case "memory-log":
        setSnapLogOpen(typeof payload.open === "boolean" ? payload.open : true);
        break;
      case "memory-log-toggle":
        setSnapLogOpen((open) => !open);
        break;
      case "bench-tray":
        setBenchTrayOpen(payload.open === false ? "stowed" : "open");
        break;
      case "vitals":
        setVitalsOpen(typeof payload.open === "boolean" ? payload.open : true);
        break;
      case "vitals-toggle":
        setVitalsOpen((open) => !open);
        break;
      default:
        break;
    }
  });
  const forecastHeightPx = computeForecastPhosphorHeightPx(gpus.length, gpuPerRow);
  const curveRun = useForecastCurveRun();
  const curveBusy = isCurveRunBusy(curveRun.phase);
  const fusionOverlayActive =
    !curveBusy &&
    selectedSlotIdx != null &&
    activeEnginePort != null &&
    (engineStatus === "LOADING" || engineStatus === "RUNNING");

  useLayoutEffect(() => {
    const display = displayRef.current;
    if (!display) return;

    const pin = (heightPx: number) => {
      display.dataset.fusionHeightManaged = "";
      display.style.height = `${heightPx}px`;
      display.style.minHeight = `${heightPx}px`;
      display.style.maxHeight = `${heightPx}px`;
    };

    if (!fusionOverlayActive) {
      display.removeAttribute("data-fusion-boot");
      display.removeAttribute("data-fusion-dual");
      // Same idea without fusion: the log needs more rows than the stowed glass shows.
      pin(snapLogOpen ? forecastHeightPx + SNAP_LOG_GLASS_EXTRA_PX : forecastHeightPx);
      return;
    }

    const anyBootLoading =
      engineStatus === "LOADING" || (dualActive && secondaryPane?.engineStatus === "LOADING");

    if (anyBootLoading) {
      display.setAttribute("data-fusion-boot", "");
      if (dualActive) display.setAttribute("data-fusion-dual", dualOrient);
      else display.removeAttribute("data-fusion-dual");
      // Dual-stack boot uses the final stacked height so neither boot screen is squashed
      // and boot transitions to live STACK A/B with zero layout jump.
      const bootHeightPx =
        dualActive && dualOrient === "stack"
          ? computeDualStackPhosphorHeightForTray(snapLogOpen)
          : snapLogOpen
            ? forecastHeightPx + SNAP_LOG_GLASS_EXTRA_PX
            : forecastHeightPx;
      pin(bootHeightPx);
      return;
    }

    display.removeAttribute("data-fusion-boot");
    // Live Fusion height is constant across bench config/running/results (zero layout shifts).
    // Only the NVRAM Memory Log extends the glass when toggled open.
    const heightPx =
      dualActive && dualOrient === "stack"
        ? computeDualStackPhosphorHeightForTray(snapLogOpen)
        : computeFusionPhosphorHeightForTray(snapLogOpen);

    if (dualActive) display.setAttribute("data-fusion-dual", dualOrient);
    else display.removeAttribute("data-fusion-dual");
    pin(heightPx);
  }, [
    fusionOverlayActive,
    engineStatus,
    secondaryPane?.engineStatus,
    snapLogOpen,
    dualActive,
    dualOrient,
    forecastHeightPx,
  ]);

  return (
    <div
      ref={displayMeasureRef}
      className="config-display-stack flex flex-col flex-shrink-0 min-w-0"
    >
      <div
        className={onboardingArea}
        /* face is published on <html> by DisplayFaceSync */
      >
        <div
          className={`${onboardingFrame}${
            showTopChrome ? " industrial-display-frame--top-chrome" : ""
          } industrial-display-frame--bottom-chrome`}
          data-fusion-share-frame
        >
          {/*
            Top bezel chrome: ASSISTED/FULL AUTO + Device/Split (Assisted only)
            + STOP ALL (top-right) when 2+ live engines.
          */}
          {(fitLaunchSupported || showGpuAssign || showStopAll) && (
            <div className="industrial-display-frame__top-chrome" data-frame-top-chrome>
              {fitLaunchSupported && (
                <div className="vram-badge-fit-launch-dock" data-fit-launch-dock>
                  <FitLaunchToggle
                    available={fitLaunchSupported}
                    fullAuto={fullAutoMode}
                    onChange={onFitLaunchChange}
                  />
                </div>
              )}
              {showGpuAssign && (
                <GpuAssignPanel
                  bezel
                  gpus={gpus}
                  deviceValue={deviceValue}
                  splitValue={splitValue}
                  splitValues={splitValues}
                  chromeDisabled={launchChrome.chromeDisabled}
                  deviceLocked={launchChrome.deviceLocked}
                  splitLocked={launchChrome.splitLocked}
                  hideSplitNone={false}
                  hideTensorSplit={hideTensorSplit}
                  selectedGpuIndices={selectedGpuIndices}
                  onDeviceChange={onDeviceChange}
                  onDeviceToggle={onDeviceToggle}
                  onSplitChange={onSplitChange}
                  manifest={manifest}
                />
              )}
              {showMemoryLog ? (
                <button
                  type="button"
                  onClick={() => setSnapLogOpen((open) => !open)}
                  title={
                    snapLogOpen
                      ? "Close the memory log (Esc)"
                      : "Memory log - one launch as IDLE -> RUNNING -> STOPPED"
                  }
                  className="display-bezel-nvram-log uppercase tracking-wider shrink-0 ml-auto"
                  data-snap-log={snapLogOpen ? "open" : "closed"}
                >
                  MEMORY LOG
                </button>
              ) : null}
              {snapLogOpen ? (
                <button
                  type="button"
                  onClick={() => {
                    void invoke("capture_nvram_snapshot", { path: null, phase: "manual" });
                  }}
                  title="Capture a snapshot of what the app can see right now"
                  className="display-bezel-nvram-log uppercase tracking-wider shrink-0"
                  data-snap-capture="1"
                >
                  CAPTURE
                </button>
              ) : null}
              {showStopAll ? (
                <button
                  type="button"
                  onClick={() => void onStopAllEngines()}
                  title="Stop all running engines"
                  className="display-bezel-stop-all uppercase tracking-wider shrink-0"
                >
                  STOP ALL
                </button>
              ) : null}
            </div>
          )}
          <div
            ref={displayRef}
            key="forecast-phosphor"
            className="phosphor-screen-inner phosphor-display-surface vram-forecast-display"
          >
            <VramBadge
              manifest={manifest}
              gpus={gpus}
              selectedGpuIndices={
                selectedGpuIndices.length > 0 ? selectedGpuIndices : undefined
              }
              onDeviceSelect={onDeviceSelect}
              excludedAutoSplitGpus={excludedAutoSplitGpus}
              onToggleExcludeAutoSplit={onToggleExcludeAutoSplit}
              isValidating={isValidating}
              onValidate={onValidate}
              placementActive={placementActive}
              layerPlan={layerPlan}
              snapLogOpen={snapLogOpen}
              onCloseSnapLog={() => setSnapLogOpen(false)}
              planKvSource={planKvSource}
              planSqueezed={planSqueezed}
              modelPath={modelPath}
              ctxTokens={ctxTokens}
              kvQuant={kvQuant}
              splitMode={splitMode}
              batch={batch}
              ubatch={ubatch}
              activeEngineAlias={activeEngineAlias}
              activeEnginePort={activeEnginePort}
              selectedSlotIdx={selectedSlotIdx}
              supportsFusion={supportsFusion}
              engineStatus={engineStatus}
              gpuMask={booterProps.gpuMask}
              vramTargetMib={booterProps.vramTargetMib}
              liveVramMib={primaryLiveVram?.mib}
              liveVramSource={primaryLiveVram?.source}
              modelLayerTotal={booterProps.modelLayerTotal}
              gpuLoadTargetsMib={booterProps.gpuLoadTargetsMib}
              draftOnly={draftOnly}
              incomplete={incomplete}
              onRestage={onRestage}
              restageStatus={restageStatus}
              attachmentKind={attachmentKind}
              modelMeta={modelMeta}
              modelName={modelName}
              modelQuant={modelQuant}
              providerName={shareProfileMeta.providerName}
              providerBuildVersion={shareProfileMeta.providerBuildVersion}
              profileLabel={primaryProfileLabel}
              cudaVersion={shareProfileMeta.cudaVersion}
              launchConfig={shareLaunchConfig}
              hwTopo={shareHwTopo}
              gpuIdleBaselineMib={gpuIdleBaselineMib}
              gpuPerRow={gpuPerRow}
              dualActive={dualActive}
              dualOrient={dualOrient}
              secondaryPane={secondaryPane}
              benchParallelOptions={benchParallelOptions}
              visible={visible}
              expertNudge={expertNudge}
              fullAutoMode={fullAutoMode}
              onSetTrimAll={onSetTrimAll}
              modelIsMoe={modelIsMoe}
              onSetMoeCacheAuto={onSetMoeCacheAuto}
              onSetMoeCacheMib={onSetMoeCacheMib}
              nCpuMoe={nCpuMoe}
              maxNCpuMoe={maxNCpuMoe}
              onSetNCpuMoe={onSetNCpuMoe}
              ncmoeStrategy={ncmoeStrategy}
              hasVariableExpertLayers={hasVariableExpertLayers}
              hasSmartProfile={hasSmartProfile}
              moeProfileTokens={moeProfileTokens}
              ncmoeTrimIndices={ncmoeTrimIndices}
              onSetNcmoeStrategy={onSetNcmoeStrategy}
              reapPrunePct={reapPrunePct}
              reapSavedGb={reapSavedGb}
              reapCollectArmed={reapCollectArmed}
              reapProfileName={reapProfileName}
              reapProfileTokens={reapProfileTokens}
              backendSampling={backendSampling}
              onToggleBackendSampling={onToggleBackendSampling}
              binaryProfile={binaryProfile}
            />
          </div>

          <DisplayBezelGridControls
            gpuPerRow={gpuPerRow}
            enginesPerRow={enginesPerRow}
            onGpuPerRow={onGpuPerRow}
            onEnginesPerRow={onEnginesPerRow}
            onRescanGpus={handleRescanGpus}
            rescanningGpus={rescanningGpus}
            showGpuDensity={
              !(
                selectedSlotIdx != null &&
                activeEnginePort != null &&
                (engineStatus === "LOADING" || engineStatus === "RUNNING")
              )
            }
            showEnginesControl={showEjectBelowVram}
            enginesPanelVisible={enginesPanelVisible}
            onToggleEnginesPanel={onToggleEnginesPanel}
            dualArmed={dualArmed}
            dualActive={dualActive}
            canDual={canDual}
            onToggleDual={onToggleDual}
            dualOrient={dualOrient}
            onToggleOrient={onToggleOrient}
            monitorFocus={monitorFocus}
            onToggleMonitor={onToggleMonitor}
            hwMonitorOpen={hwMonitorOpen}
            onToggleHwMonitor={onToggleHwMonitor}
            showHarnessOpen={showHarnessOpen}
            onOpenHarness={onOpenHarness}
            liveEngineCount={liveEngineSlots.length}
            onCycleEngine={onCycleLiveEngine}
            vitalsOpen={vitalsOpen}
            onToggleVitals={() => setVitalsOpen((open) => !open)}
          />

        </div>
      </div>

      {/* Running Engines + contextual Engine Vitals — shared brushed eject tray below VRAM bezel */}
      {((showEjectBelowVram && enginesPanelVisible) ||
        (vitalsOpen && liveEngineSlots.length > 0)) && (
        <div className={styles.ejectPanel}>
          {showEjectBelowVram && enginesPanelVisible && (
            <RunningEnginesPanel
              stack={stack}
              models={models}
              selectedSlotIdx={selectedSlotIdx ?? null}
              onSelectEngine={onSelectEngine!}
              secondarySlotIdx={dualArmed || dualActive ? secondarySlotIdx : null}
              onPinSecondary={onPinSecondary}
              isHotSwapStale={isHotSwapStale}
              onHotSwap={onHotSwap}
              perRow={enginesPerRow}
            />
          )}
          <EngineVitalsSection
            open={vitalsOpen && liveEngineSlots.length > 0}
            onClose={() => setVitalsOpen(false)}
            liveEngineCount={liveEngineSlots.length}
            selectedSlotIdx={selectedSlotIdx ?? null}
            dualActive={dualActive}
            secondarySlotIdx={dualActive ? secondarySlotIdx : null}
            stack={stack}
          />
        </div>
      )}

    </div>
  );
}

export interface EngineGpuForecastProps {
  /** Ref measured by the orchestrator to align the launch rail display height. */
  displayMeasureRef?: RefObject<HTMLDivElement | null>;
  /** Onboarding classes (area / frame) from `onboardingDisplayClasses`. */
  onboardingArea: string;
  onboardingFrame: string;
  displayTexture: string;
  fitLaunchSupported: boolean;
  fullAutoMode: boolean;
  onFitLaunchChange: (next: boolean) => void;
  /** `fitLaunchSupported || (model && gpus.length > 0)` — add top-chrome pad. */
  showFitOrDeviceChrome: boolean;
  /** `model && gpus.length > 0 && !fullAutoMode` — render GpuAssignPanel. */
  showGpuAssign: boolean;
  gpus: GpuInfo[];
  deviceValue?: unknown;
  splitValue?: unknown;
  splitValues: (string | number)[];
  launchChrome: LaunchChromePolicy;
  /** `!tensorSplitSupported && !isCustomProvider` — hide tensor split option. */
  hideTensorSplit: boolean;
  onDeviceChange: (v: string) => void;
  onDeviceToggle?: (gpuIndex: number) => void;
  onSplitChange: (v: string | number) => void;
  onDeviceSelect: (gpuIndex: number) => void;
  manifest: VramManifest | null;
  /** Highlighted GPU indices from the forecast — pass empty to hide. */
  selectedGpuIndices: number[];
  excludedAutoSplitGpus?: number[];
  onToggleExcludeAutoSplit?: (gpuIndex: number) => void;
  isValidating: boolean;
  /** Normal full-need FIT probe (the low-VRAM free-aware variant is parked). */
  onValidate?: () => void;
  /** Automatic placement owns this launch: the app writes `-ts` and turns fit off. */
  placementActive?: boolean;
  /** The single layer plan the glass prints and the bars paint. */
  layerPlan?: LayerPlan | null;
  planKvSource?: "measured" | "profile" | "geometry" | "none";
  planSqueezed?: boolean;
  /** Selected model path - the PLAN chip reads its block table. */
  modelPath?: string;
  /** Planned ctx / KV quant, so the plan follows the knobs instead of a fixed context. */
  ctxTokens?: number;
  kvQuant?: string;
  splitMode?: string;
  batch?: number;
  ubatch?: number;
  isModelRunning?: boolean;
  activeEngineAlias?: string;
  activeEnginePort?: number;
  selectedSlotIdx?: number | null;
  supportsFusion: boolean;
  engineStatus?: string;
  booterProps: EngineGpuBooterProps;
  /** External draft pack — full-face draft explanation, no FIT. */
  draftOnly?: boolean;
  /** Finish an interrupted set from its Hub pairing. */
  onRestage?: () => void;
  restageStatus?: string | null;
  /** Set when the selected model is an interrupted download (missing shards). */
  incomplete?: { missing: number; declared: number } | null;
  /** Companion file (Engram table / projector / adapter) — same fixed face, role tint. */
  attachmentKind?: "ple" | "mmproj" | "adapter" | null;
  modelMeta?: ModelMetadata;
  modelName?: string;
  modelQuant?: string;
  shareProfileMeta: EngineGpuShareMeta;
  shareLaunchConfig: FusionShareLaunchConfig;
  shareHwTopo: string;
  gpuIdleBaselineMib: Record<number, number>;
  /** Below-VRAM running engines panel. */
  showEjectBelowVram: boolean;
  stack: StackEntry[];
  models?: ModelEntry[];
  onSelectEngine?: (slotIdx: number) => void;
  isHotSwapStale?: (entry: StackEntry) => boolean;
  onHotSwap?: (entry: StackEntry) => void;
  /** Parallel-aware seat relaunch for harness agents mismatch. */
  onRelaunchSeat?: (opts: {
    slotIdx: number;
    port: number;
    alias: string;
    parallel: number;
  }) => Promise<void>;
  /** Concurrency chip values from the primary engine's provider template `parallel` param. */
  benchParallelOptions?: number[];
  /** Concurrency chip values from the secondary dual-pane engine's provider template. */
  secondaryBenchParallelOptions?: number[];

  dualActive?: boolean;
  dualArmed?: boolean;
  canDual?: boolean;
  dualOrient?: FusionDualOrient;
  onToggleDual?: () => void;
  onToggleOrient?: () => void;
  secondarySlotIdx?: number | null;
  onPinSecondary?: (slotIdx: number) => void;
  monitorFocus?: boolean;
  onToggleMonitor?: () => void;
  hwMonitorOpen?: boolean;
  onToggleHwMonitor?: () => void;
  showHarnessOpen?: boolean;
  onOpenHarness?: () => void;

  expertNudge?: boolean;
  onSetTrimAll?: (all: boolean) => void;
  modelIsMoe?: boolean;
  onSetMoeCacheAuto?: (auto: boolean) => void;
  onSetMoeCacheMib?: (mib: number) => void;
  nCpuMoe?: number;
  maxNCpuMoe?: number;
  onSetNCpuMoe?: (layers: number) => void;
  ncmoeStrategy?: TrimStrategy;
  hasVariableExpertLayers?: boolean;
  hasSmartProfile?: boolean;
  moeProfileTokens?: number;
  ncmoeTrimIndices?: number[];
  onSetNcmoeStrategy?: (strategy: TrimStrategy) => void;
  reapPrunePct?: number;
  reapSavedGb?: number;
  reapCollectArmed?: boolean;
  reapProfileName?: string;
  reapProfileTokens?: number;
  /** GPU `--backend-sampling` toggle state (BLACKWELL defaults ON; VANILLA/EXP stay vanilla OFF). */
  backendSampling?: boolean;
  onToggleBackendSampling?: () => void;
  /** Active binary profile id (`exp` / `edge` / `stable`) for tooltip context. */
  binaryProfile?: string;
  visible?: boolean;
}
