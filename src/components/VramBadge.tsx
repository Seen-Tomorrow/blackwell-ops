import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { GpuInfo, VramManifest, ModelMetadata } from "../lib/types";
import GpuTopology from "./GpuTopology";
import FusionPane from "./FusionPane";
import FusionDualStage, { type FusionPaneIdentity } from "./FusionDualStage";
import type { AbVramSource } from "../lib/abCompare";
import NvramSnapshotOverlay from "./NvramSnapshotOverlay";
import { formatTensorSplit, type LayerPlan, type TrimStrategy } from "../lib/vramLayerPlan";

/** Same convention as the Rust catalog: MB below a gigabyte, GB above it. */
function sizeBytesLabel(bytes: number | undefined): string {
  if (!bytes || bytes <= 0) return "—";
  const gb = bytes / 1024 ** 3;
  return gb >= 1 ? `${gb.toFixed(1)}GB` : `${Math.max(1, Math.round(bytes / 1024 ** 2))}MB`;
}
import MemorySourcePanel, {
  MemorySourceNeedOverlay,
  MemorySourceReprobe,
  MemorySourceStatusMark,
  getMemorySourceView,
  reprobeButtonClass,
} from "./MemorySourcePanel";
import type { FusionShareLaunchConfig } from "../lib/fusionShareCapture";
import type { FusionDualOrient } from "../lib/storage";
import { deniedKnobRule, useEngineDenials } from "../hooks/useEngineDenials";
import { memoryLabelForKvQuant } from "../lib/multiAgentBooster";
import MemoryCalibrationOverlay from "./MemoryCalibrationOverlay";
import CustomSliderParam from "./CustomSliderParam";

const formatCacheTickLabel = (mib: number): string =>
  mib <= 0 ? "0" : `${(mib / 1024).toFixed(mib % 1024 === 0 ? 0 : 1)}G`;
import { loadForecastTwoPoint, saveForecastTwoPoint } from "../lib/storage";
import { isCurveRunBusy, useForecastCurveRun } from "../lib/forecastCurveRun";
import { isDevBuild } from "../lib/build";
import styles from "./VramBadge.module.css";

interface VramBadgeProps {
  manifest: VramManifest | null;
  gpus: GpuInfo[];
  modelMeta?: ModelMetadata;
  selectedGpuIndices?: number[];
  onDeviceSelect?: (gpuIndex: number) => void;
  excludedAutoSplitGpus?: number[];
  onToggleExcludeAutoSplit?: (gpuIndex: number) => void;
  isValidating?: boolean;
  onValidate?: () => void;
  activeEngineAlias?: string;
  activeEnginePort?: number;
  selectedSlotIdx?: number | null;
  supportsFusion?: boolean;
  engineStatus?: string;
  gpuMask?: string;
  vramTargetMib?: number;
  liveVramMib?: number;
  liveVramSource?: AbVramSource;
  modelLayerTotal?: number;
  gpuLoadTargetsMib?: Record<number, number>;
  offloadMode?: string;
  hideFitProbe?: boolean;
  /** Automatic placement owns this launch: the app writes `-ts` and turns fit off. */
  placementActive?: boolean;
  /** Plain MoE launch spills but the host can hold the experts: steer to OVERDRIVE. */
  expertNudge?: boolean;
  fullAutoMode?: boolean;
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
  /** GPU `--backend-sampling` toggle (default ON for EXP; vanilla OFF for EDGE/STABLE). */
  backendSampling?: boolean;
  onToggleBackendSampling?: () => void;
  binaryProfile?: string;
  /** Bezel control: full-glass NVRAM snapshot log. */
  snapLogOpen?: boolean;
  onCloseSnapLog?: () => void;
  /** The one layer plan: printed here, painted by the bars, written by the launcher. */
  layerPlan?: LayerPlan | null;
  planKvSource?: "measured" | "profile" | "geometry" | "none";
  planSqueezed?: boolean;
  /** Model whose layer table the planner reads; absent hides the PLAN chip. */
  modelPath?: string;
  /** Planned context length and KV quantisation — the plan must follow these knobs. */
  ctxTokens?: number;
  kvQuant?: string;
  /** Split mode of the plan — compute buffers differ ~4x between none and layer. */
  splitMode?: string;
  /** Batch/ubatch of the plan — compute buffers scale with them (~10x 2048 → 8192). */
  batch?: number;
  ubatch?: number;
  /** External draft pack selected — no main forecast / FIT. */
  draftOnly?: boolean;
  /** Interrupted download: finish the set from the Hub pair already on record. */
  onRestage?: () => void;
  /** Result/status of the last restage attempt, shown under the hint. */
  restageStatus?: string | null;
  /** Interrupted download: { missing, declared } shard counts. */
  incomplete?: {
    missing: number;
    declared: number;
    present?: number;
    /** Bytes of the shards already on disk. */
    onDiskBytes?: number;
    /** Average-shard estimate for the missing ones — the Hub is not asked. */
    estimatedMissingBytes?: number;
  } | null;
  /** Attachment role — renders the same fixed face as a draft, tinted per role. */
  attachmentKind?: AttachmentKind | null;
  className?: string;
  modelName?: string;
  modelQuant?: string;
  providerName?: string;
  providerBuildVersion?: string;
  profileLabel?: string;
  cudaVersion?: string;
  launchConfig?: FusionShareLaunchConfig;
  hwTopo?: string;
  gpuIdleBaselineMib?: Record<number, number>;
  gpuPerRow?: 2 | 3;
  dualActive?: boolean;
  dualOrient?: FusionDualOrient;
  secondaryPane?: FusionPaneIdentity | null;
  /** Concurrency chip values from the active engine's provider template `parallel` param. */
  benchParallelOptions?: number[];
  /** False when hidden under keepOpsAlive — keeps FusionOverlay mounted without 40 Hz renders. */
  visible?: boolean;
}

/** Pre-manifest EVALUATING radar — no uiTemplate exists yet. */
const EVALUATING_COPY = {
  title: "NO MEASUREMENT YET",
  sub: "probe this CTX or launch once · 2-PT adds the curve",
  aria: "No VRAM measurement yet for this model",
} as const;

const DRAFT_FACE_COPY = {
  title: "SPECULATIVE DRAFT",
  kicker: "NOT A MAIN MODEL",
  body: "This pack is a draft head for DFlash / MTP / Eagle boost — it cannot launch alone and has no VRAM forecast.",
  hint: "Select a main model, enable Boost, then pair this draft.",
  aria: "Draft model — no VRAM forecast",
} as const;

/** An interrupted download: the set is not launchable, so it gets its own face. */
function incompleteFaceCopy(missing: number, declared: number) {
  const set = declared > 0 ? `${declared - missing} of ${declared}` : "some";
  return {
    title: "INCOMPLETE SET",
    kicker: "MISSING SHARDS",
    body: `${set} shard(s) on disk, ${missing || "the last"} missing — nothing launches until the set is complete.`,
    hint: "",
    readout: "SHARDS",
    aria: "Incomplete download — missing shards, no VRAM forecast",
  };
}
/** Companion files: same fixed face as a draft, different role words and tint. */
const ATTACHMENT_FACE_COPY = {
  ple: {
    title: "ENGRAM TABLE",
    body: "Per-layer lookup table (Engram) shared by every quant of this family. The engine reads it lazily; it is never a model on its own.",
    hint: "Pair it to a main model in the engine config.",
    readout: "LOOKUP",
    aria: "Engram lookup table — no VRAM forecast",
  },
  mmproj: {
    title: "VISION PROJECTOR",
    body: "mmproj vision encoder — attached to a main model, never loaded on its own.",
    hint: "Set VISION auto/on on a main model to use it.",
    readout: "MMPROJ",
    aria: "Vision projector — no VRAM forecast",
  },
  adapter: {
    title: "LORA ADAPTER",
    body: "Adapter weights — applied over a main model at launch.",
    hint: "Choose a main model and attach the adapter.",
    readout: "LORA",
    aria: "LoRA adapter — no VRAM forecast",
  },
} as const;

type AttachmentKind = keyof typeof ATTACHMENT_FACE_COPY;

/**
 * One forecast glass: ASSISTED measure cluster (SOURCE + bars + NEED + GPU bank).
 * Fusion overlay replaces the glass while an engine is LOADING/RUNNING.
 * Glass height is owned by EngineGpuForecast — do not write ancestor styles here.
 */
export default function VramBadge({
  manifest, gpus, modelMeta, selectedGpuIndices, onDeviceSelect, excludedAutoSplitGpus, onToggleExcludeAutoSplit, isValidating, onValidate,
  activeEngineAlias, activeEnginePort, selectedSlotIdx, supportsFusion = true, engineStatus,
  gpuMask = "", vramTargetMib, liveVramMib, liveVramSource, modelLayerTotal, gpuLoadTargetsMib,
  hideFitProbe = false, draftOnly = false, attachmentKind = null, incomplete = null, onRestage, restageStatus = null, className,
  placementActive = false,
  snapLogOpen = false,
  onCloseSnapLog,
  layerPlan = null,
  planKvSource = "none",
  planSqueezed = false,
  modelPath,
  ctxTokens,
  kvQuant,
  splitMode,
  batch,
  ubatch,

  modelName, modelQuant, providerName, providerBuildVersion, profileLabel, cudaVersion, launchConfig, hwTopo,
  gpuIdleBaselineMib,
  gpuPerRow = 2,
  dualActive = false,
  dualOrient = "side",
  secondaryPane = null,
  benchParallelOptions,
  visible = true,
  expertNudge = false,
  fullAutoMode = false,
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
  backendSampling = false,
  onToggleBackendSampling,
  binaryProfile,
}: VramBadgeProps) {

  // The plan arrives from EngineConfigPanel: the same object feeds the manifest's per-card
  // split, so what the bars paint and what this glass prints cannot disagree.

  const [twoPoint, setTwoPoint] = useState(loadForecastTwoPoint);
  const curveRun = useForecastCurveRun();
  const curveBusy = isCurveRunBusy(curveRun.phase);

  const lastUiStateRef = useRef<string | null>(null);
  // Publish what this glass shows, so an agent can read it instead of asking for a
  // screenshot. DEV builds write config/automation/ui/vram-badge.json; skip identical
  // snapshots so idle telemetry jitter does not rewrite the file continuously.
  useEffect(() => {
    if (!isDevBuild()) return;
    const state = {
      modelPath: modelPath ?? null,
      modelName: modelName ?? null,
      ctx: ctxTokens ?? null,
      kvQuant: kvQuant ?? null,
      splitMode: splitMode ?? null,
      batch: batch ?? null,
      ubatch: ubatch ?? null,
      backendSampling: onToggleBackendSampling ? backendSampling : null,
      placementActive: placementActive === true,
      sourceKind: manifest?.memorySource?.kind ?? null,
      sourceExact: manifest?.memorySource?.exact ?? null,
      sourceDetail: manifest?.memorySource?.detail ?? null,
      vramNeedGb: manifest ? Math.max(0, manifest.vramTotalGb) : null,
      ramNeedGb: manifest?.ramTotalGb ?? null,
      fits: manifest?.fits ?? null,
      needTone: manifest?.style?.vramNeedTone ?? null,
      launchPaint: manifest?.style?.launchPaint ?? null,
      gpuLoadsGb: manifest?.gpuAllocations?.map((alloc) => alloc.projectedLoadGb) ?? null,
      plan: layerPlan
        ? {
            totalMib: layerPlan.sumMib,
            budgetSumMib: layerPlan.budgetSumMib,
            gpuMib: layerPlan.totalMib,
            boundaries: layerPlan.boundaries,
            deviceLayers: layerPlan.deviceLayers,
            layers: layerPlan.layerCount,
            ts: layerPlan.ts,
            applyTs: layerPlan.applyTs,
            optimalBoundary: layerPlan.optimalBoundary,
            kvSource: planKvSource,
            squeezed: planSqueezed,
          }
        : null,
    };
    const serialized = JSON.stringify(state);
    if (serialized === lastUiStateRef.current) return;
    const timer = setTimeout(() => {
      lastUiStateRef.current = serialized;
      void invoke("record_ui_state", {
        name: "vram-badge",
        state,
      }).catch(() => {
        // Diagnostics only.
      });
    }, 400);
    return () => clearTimeout(timer);
  }, [
    modelPath, modelName, ctxTokens, kvQuant, splitMode, batch, ubatch, backendSampling, placementActive,
    manifest, layerPlan, planKvSource, planSqueezed,
  ]);

  const [placementBusy, setPlacementBusy] = useState(false);
  // Same denial table the engine config and the launch guard obey; the glass only reports it.
  const denials = useEngineDenials();
  // A mode change must be visible even when the numbers land in the same place: the topo runs
  // a short re-scan and the bars ease to their new widths.
  const [placementFlash, setPlacementFlash] = useState(false);
  const prevPlacementActive = useRef(placementActive);
  useEffect(() => {
    if (prevPlacementActive.current === placementActive) return;
    prevPlacementActive.current = placementActive;
    setPlacementFlash(true);
    const timer = setTimeout(() => setPlacementFlash(false), 700);
    return () => clearTimeout(timer);
  }, [placementActive]);
  if (curveBusy) {
    return (
      <MemoryCalibrationOverlay
        run={curveRun}
        gpus={gpus}
        vramTargetMib={vramTargetMib}
        modelLayerTotal={modelLayerTotal}
        gpuLoadTargetsMib={gpuLoadTargetsMib}
        className={className}
      />
    );
  }

  const fusionOverlayActive =
    selectedSlotIdx !== null &&
    selectedSlotIdx !== undefined &&
    activeEnginePort != null &&
    (engineStatus === "LOADING" || engineStatus === "RUNNING");

  if (fusionOverlayActive) {
    const primaryPaneProps = {
      slotIdx: selectedSlotIdx,
      alias: activeEngineAlias,
      enginePort: activeEnginePort,
      supportsFusion,
      engineStatus,
      gpus,
      gpuMask,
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
      benchParallelOptions,
    };
    const primaryPane: FusionPaneIdentity = {
      ...primaryPaneProps,
      liveVramMib,
      liveVramSource,
    };
    return (
      <div
        className={`vram-badge-forecast ${styles.root} ${className || ""}`}
        data-fusion-only="1"
        data-fusion-dual={dualActive ? dualOrient : undefined}
      >
        {dualActive && secondaryPane ? (
          <FusionDualStage
            orient={dualOrient}
            primary={primaryPane}
            secondary={secondaryPane}
            live={visible}
          />
        ) : (
          <FusionPane {...primaryPaneProps} active live={visible} />
        )}
        {/* The fusion screen is its own tree (engine LOADING/RUNNING): the log has to be mounted
            here too, or the bezel button does nothing exactly when the metrics are on screen. */}
        <NvramSnapshotOverlay open={snapLogOpen} onClose={() => onCloseSnapLog?.()} />
      </div>
    );
  }

  const attachmentCopy = attachmentKind ? ATTACHMENT_FACE_COPY[attachmentKind] : null;
  const fixedFace = incomplete
    ? incompleteFaceCopy(incomplete.missing, incomplete.declared)
    : draftOnly
      ? DRAFT_FACE_COPY
      : attachmentCopy
        ? { ...attachmentCopy, kicker: "NOT A MAIN MODEL" }
        : null;

  if (fixedFace) {
    return (
      <div
        className={`vram-badge-forecast ${styles.root} ${styles.draft}${incomplete ? ` ${styles.incomplete}` : draftOnly ? "" : ` ${styles.attachment}`} ${styles.fc} ${className || ""}`}
        data-forecast-draft={draftOnly ? "1" : undefined}
        data-attachment-role={attachmentKind ?? undefined}
        aria-label={fixedFace.aria}
      >
        <div className={styles.draftFace}>
          <div className={styles.draftHatch} aria-hidden="true" />

          <div className={`${styles.draftFlank} ${styles.draftFlankLeft}`} aria-hidden>
            <span className={styles.draftFlankLabel}>ROLE</span>
            <span className={styles.draftLadder}>
              <i /><i /><i /><i /><i /><i />
            </span>
            <span className={styles.draftFlankReadout}>
              {incomplete ? "SHARDS" : draftOnly ? "DRAFT" : attachmentCopy?.readout}
            </span>
          </div>

          <div className={styles.draftCenter}>
            {/* The interrupted set carries numbers now, so the seal is the one thing that
                does not fit the fixed glass — the figures are the identity here. */}
            {!incomplete ? (
              <div className={styles.draftSeal} aria-hidden>
                <span className={styles.draftSealRing} />
                <span className={`${styles.draftSealRing} ${styles.draftSealRingOuter}`} />
                <span className={styles.draftSealCore}>{draftOnly ? "SPEC" : "FILE"}</span>
              </div>
            ) : null}
            <div className={styles.draftCopy}>
              <span className={styles.draftKicker}>{fixedFace.kicker}</span>
              <span className={styles.draftTitle}>{fixedFace.title}</span>
              <span className={styles.draftBody}>{fixedFace.body}</span>
              {fixedFace.hint ? (
                <span className={styles.draftHint}>{fixedFace.hint}</span>
              ) : null}
            </div>
            {incomplete ? (
              <div className={styles.draftStats}>
                <span className={styles.draftStat}>
                  <span className={styles.draftStatLabel}>ON DISK</span>
                  <span className={styles.draftStatValue}>
                    {sizeBytesLabel(incomplete.onDiskBytes)}
                  </span>
                  <span className={styles.draftStatSub}>
                    {incomplete.present ?? incomplete.declared - incomplete.missing} /{" "}
                    {incomplete.declared} shards
                  </span>
                </span>
                <span className={styles.draftStat}>
                  <span className={styles.draftStatLabel}>MISSING</span>
                  <span className={styles.draftStatValue}>
                    ≈{sizeBytesLabel(incomplete.estimatedMissingBytes)}
                  </span>
                  <span className={styles.draftStatSub}>
                    {incomplete.missing} shard{incomplete.missing === 1 ? "" : "s"}
                  </span>
                </span>
                <span className={styles.draftStat}>
                  <span className={styles.draftStatLabel}>SET TOTAL</span>
                  <span className={styles.draftStatValue}>
                    ≈
                    {sizeBytesLabel(
                      (incomplete.onDiskBytes ?? 0) +
                        (incomplete.estimatedMissingBytes ?? 0),
                    )}
                  </span>
                  <span className={styles.draftStatSub}>
                    {incomplete.declared} shards
                  </span>
                </span>
              </div>
            ) : null}
            {incomplete && onRestage ? (
              <button
                type="button"
                className={styles.draftAction}
                onClick={onRestage}
              >
                RE-DOWNLOAD MISSING SHARDS
              </button>
            ) : null}
            {incomplete && restageStatus ? (
              <span className={styles.draftStatus}>{restageStatus}</span>
            ) : null}
            {(modelName || modelQuant) && (
              <div className={styles.draftMeta} title={modelName}>
                <span className={styles.draftMetaName}>{modelName || "draft pack"}</span>
                {modelQuant ? (
                  <span className={styles.draftMetaQuant}>{modelQuant}</span>
                ) : null}
              </div>
            )}
          </div>

          <div className={`${styles.draftFlank} ${styles.draftFlankRight}`} aria-hidden>
            <span className={styles.draftFlankLabel}>FIT</span>
            <span className={styles.draftLadder}>
              <i /><i /><i /><i /><i /><i />
            </span>
            <span className={styles.draftFlankReadout}>SKIP</span>
          </div>
        </div>
      </div>
    );
  }

  // A denied knob value never reaches the engine, so there is nothing to measure: the
  // radar would spin on a launch the guard already refuses, and any learned manifest for
  // this model describes a different configuration. Say it here, where the operator is
  // looking — a toast is gone before they switch model.
  const deniedKnob = deniedKnobRule(
    denials,
    "kv_quant",
    kvQuant ?? "",
    modelMeta?.architecture ?? "",
  );
  if (deniedKnob) {
    const isKv = deniedKnob.knob === "kv_quant";
    const what = isKv ? memoryLabelForKvQuant(kvQuant) || "this MEMORY value" : `this ${deniedKnob.knob.replace(/_/g, " ")} setting`;
    const core = isKv ? "KV" : "CFG";
    return (
      <div
        className={`vram-badge-forecast ${styles.root} ${styles.denial} ${className || ""}`}
        role="alert"
        data-forecast-denied={deniedKnob.id}
      >
        <div className={styles.denialScope} aria-hidden>
          <span className={styles.measuringRing} />
          <span className={`${styles.measuringRing} ${styles.measuringRingDelay}`} />
          <span className={styles.measuringBeam} />
          <span className={styles.measuringCore}>{core}</span>
        </div>
        <span className={styles.denialTitle}>CANNOT USE {what}</span>
        <span className={styles.denialSub}>
          {isKv
            ? "This engine build does not support it — move the MEMORY slider to a different value."
            : "This engine build does not support this combination — pick a different value."}
        </span>
      </div>
    );
  }

  if (!manifest) {
    return (
      <div
        className={`vram-badge-forecast ${styles.root} ${styles.skeleton} ${styles.fc} ${className || ""}`}
        data-forecast-skeleton="1"
        aria-busy="true"
        aria-label={EVALUATING_COPY.aria}
      >
        <div className={styles.measuring}>
          <div className={`${styles.measuringFlank} ${styles.measuringFlankLeft}`} aria-hidden>
            <span className={styles.measuringFlankLabel}>GPU</span>
            <span className={styles.measuringLadder}>
              <i /><i /><i /><i /><i /><i /><i /><i />
            </span>
            <span className={styles.measuringFlankReadout}>SCAN</span>
            <span className={styles.measuringFlankMeter}>
              <span className={styles.measuringFlankMeterFill} />
            </span>
          </div>

          <div className={styles.measuringCenter}>
            <div className={styles.measuringScope} aria-hidden>
              <span className={styles.measuringRing} />
              <span className={`${styles.measuringRing} ${styles.measuringRingDelay}`} />
              <span className={styles.measuringBeam} />
              <span className={styles.measuringCore}>VRAM</span>
            </div>
            <div className={styles.measuringCopy}>
              <span className={styles.measuringTitle}>
                {isValidating ? "MEASURING VRAM…" : EVALUATING_COPY.title}
              </span>
              <span className={styles.measuringSub}>
                {isValidating ? "probing this ctx" : EVALUATING_COPY.sub}
              </span>
            </div>
            <div className={styles.measuringBar} aria-hidden>
              <span className={styles.measuringBarFill} />
            </div>
            {onValidate ? (
              <button
                type="button"
                className={`${reprobeButtonClass} ${styles.skeletonProbe}`}
                onClick={() => onValidate()}
                disabled={isValidating}
                aria-hidden={isValidating || undefined}
                tabIndex={isValidating ? -1 : 0}
                style={isValidating ? { visibility: "hidden", pointerEvents: "none" } : undefined}
                title="Run the normal full-need FIT probe at this CTX"
              >
                PROBE THIS CTX
              </button>
            ) : null}
          </div>

          <div className={`${styles.measuringFlank} ${styles.measuringFlankRight}`} aria-hidden>
            <span className={styles.measuringFlankLabel}>CTX</span>
            <span className={styles.measuringLadder}>
              <i /><i /><i /><i /><i /><i /><i /><i />
            </span>
            <span className={styles.measuringFlankReadout}>MAP</span>
            <span className={styles.measuringFlankMeter}>
              <span className={`${styles.measuringFlankMeterFill} ${styles.measuringFlankMeterFillRev}`} />
            </span>
          </div>
        </div>
      {/* Same surface in the fusion branch: during LOADING/RUNNING this is the only tree mounted. */}
      <NvramSnapshotOverlay open={snapLogOpen} onClose={() => onCloseSnapLog?.()} />
      </div>
    );
  }

  const s = manifest.style;
  const t = s.uiTemplate;
  const memorySource = manifest.memorySource;
  const sourceKind = memorySource?.kind;
  const isFitProbe = sourceKind === "fit_probe";
  const launchSummary = t.launchSummary || t.heroText || s.label;

  const sourceView = memorySource
    ? getMemorySourceView(memorySource, {
        onValidate: hideFitProbe ? undefined : onValidate,
        hideValidate: hideFitProbe || !onValidate,
      })
    : null;

  // The adapter owns the whole number now: engine buffers plus the measured per-card
  // runtime (CUDA context, graph pools, allocator slack). The glass prints exactly what the
  // gate uses — there is no second accounting here.
  const displayVramNeedGb = Math.max(0, manifest.vramTotalGb);
  const displayRamNeedGb = Math.max(0, manifest.ramTotalGb);
  const showRamBar = t.showRamBar !== false || !!isValidating;

  const totalVramMib = gpus.reduce((sum, g) => {
    return sum + (g.memory_total_manufactured || g.memory_total);
  }, 0);
  const totalVramGb = totalVramMib / 1024;

  const vramUsagePct = totalVramMib > 0
    ? Math.max(0, Math.min((displayVramNeedGb * 1024 / totalVramMib) * 100, 100))
    : 0;

  const ramManufacturedGb = manifest.ramManufacturedGb;
  const ramUsagePct = ramManufacturedGb > 0
    ? Math.max(0, Math.min((displayRamNeedGb / ramManufacturedGb) * 100, 100))
    : 0;

  // NEED tone from adapter (hard gate + soft high free-util); bar uses same visual paint.
  const vramNeedTone = s.vramNeedTone ?? "ok";
  const ramNeedTone = s.ramNeedTone ?? "ok";
  const vramBarInset = t.kvSpillRiskText?.trim() || null;
  const ramBarInset = t.offloadWarningText?.trim() || null;
  // History, not a projection: what the last recorded launch actually put in system RAM.
  // Shown only when the current projection is not already saying OFFLOADING — the measured
  // figure is the news exactly when the forecast has stopped spilling.
  const ramHistoryGb = manifest.lastLaunchSpillGb ?? 0;
  const ramHistoryAt = (() => {
    if (!manifest.lastLaunchSpillAt) return null;
    const d = new Date(manifest.lastLaunchSpillAt);
    if (!Number.isFinite(d.getTime())) return null;
    return d.toLocaleString(undefined, {
      month: "short",
      day: "numeric",
      hour: "2-digit",
      minute: "2-digit",
    });
  })();
  const showRamHistory = ramHistoryGb > 0.05 && !ramBarInset;

  // Placement is a state, not a mode: the app owns every multi-card layer split, so the glass
  // only has to say which side is placing. "AUTO" means the launch carries these exact `-ts`
  // boundaries; "ENGINE" means there is no split to place (one card, or no layer table yet).
  const placementTitle = layerPlan
    ? `${placementActive ? "Automatic" : "Proposed"}: -ts ${formatTensorSplit(layerPlan.applyTs)}` +
      ` · ${layerPlan.deviceLayers.join("/")} layers`
    : "No layer table for this model yet - the engine's own fit chooses placement";

  const vramBarToneClass =
    vramNeedTone === "hot"
      ? styles.barFillNeedHot
      : vramNeedTone === "warn"
        ? styles.barFillNeedWarn
        : vramNeedTone === "caution"
          ? styles.barFillNeedCaution
          : styles.barFillNeedOk;
  const ramBarToneClass =
    ramNeedTone === "hot"
      ? styles.barFillRamHot
      : ramNeedTone === "warn" || ramNeedTone === "caution"
        ? styles.barFillRamWarn
        : styles.barFillRamOk;
  const needToneClass = (tone: string) =>
    tone === "hot"
      ? ` ${styles.needValueHot}`
      : tone === "warn"
        ? ` ${styles.needValueWarn}`
        : tone === "caution"
          ? ` ${styles.needValueCaution}`
          : "";
  const insetToneClass = (tone: string) =>
    tone === "hot"
      ? ` ${styles.barInsetHot}`
      : tone === "warn"
        ? ` ${styles.barInsetWarn}`
        : tone === "caution"
          ? ` ${styles.barInsetCaution}`
          : "";

  return (
    <div
      className={`vram-badge-forecast ${styles.root} ${styles.fc} ${className || ""}`}
      data-forecast-mode="assisted"
      data-fits={manifest.fits ? "1" : "0"}
      data-source-kind={sourceKind || undefined}
    >
      <div className={`vram-forecast-header ${styles.header}`}>
        <p
          className={`${styles.launchSummary} ${manifest.fits ? styles.launchSummaryOk : styles.launchSummaryFail}`}
          title={launchSummary}
        >
          {launchSummary}
        </p>
        {/* Normal full-need probe stays (fresh model / lock this CTX). The free-aware
            RE-PROBE LOW VRAM variant is parked: the low_vram flags are deliberately not passed. */}
        {memorySource && !hideFitProbe ? (
          <MemorySourceReprobe
            memorySource={memorySource}
            isValidating={isValidating}
            onValidate={onValidate}
          />
        ) : null}
        {onToggleBackendSampling && (() => {
          const isTensor = String(splitMode ?? "").trim().toLowerCase() === "tensor";
          const isBlackwell = String(binaryProfile ?? "").trim().toLowerCase() === "blackwell";
          const tip = backendSampling
            ? isTensor
              ? "GPU Sampling ON (--backend-sampling): runs top-k/top-p/min-p/temp on GPU, slashing PCIe logit traffic and boosting high-concurrency, SPEC, and WDDM/eGPU speed. Tradeoff under tensor split: mirrors output.weight (~0.5–1.5 GiB/GPU extra VRAM) — toggle OFF on tight multi-GPU fits. Grammars & reasoning-budget auto-fallback to CPU."
              : "GPU Sampling ON (--backend-sampling): runs top-k/top-p/min-p/temp on GPU (default ON for BLACKWELL), eliminating GPU→CPU logit transfers and boosting high-concurrency, SPEC, and WDDM/eGPU throughput (~0 extra VRAM on single-GPU or layer split). Grammars & reasoning-budget auto-fallback to CPU."
            : isBlackwell
              ? "GPU Sampling OFF (CPU sampling). Enable --backend-sampling to run sampling on GPU — cuts PCIe logit traffic and speeds up high concurrency, SPEC, and WDDM/eGPU. Tradeoff: mirrors output.weight (~0.5–1.5 GiB/GPU) under tensor split; negligible VRAM on single-GPU or layer split."
              : "GPU Sampling OFF (CPU sampling — vanilla VANILLA/EXP default for A/B testing). Click to enable --backend-sampling on GPU (BLACKWELL adds batched 2D GPU sampling + packed readback; under tensor split adds ~0.5–1.5 GiB/GPU mirrored output.weight).";
          return (
            <button
              type="button"
              className={styles.twoPoint}
              data-on={backendSampling ? "1" : undefined}
              data-gpu-sampling={backendSampling ? "on" : "off"}
              onClick={onToggleBackendSampling}
              title={tip}
            >
              GPU SMPL
            </button>
          );
        })()}
        {!fullAutoMode && (
          <button
            type="button"
            className={styles.twoPoint}
            data-on={twoPoint ? "1" : undefined}
            data-busy={curveBusy ? "1" : undefined}
            onClick={() => {
              const next = !twoPoint;
              setTwoPoint(next);
              saveForecastTwoPoint(next);
            }}
            title={
              curveBusy
                ? (curveRun.message ?? "calibration running")
                : twoPoint
                  ? "AUTO-CAL on: cold launch runs 2-load calibration (low CTX → target CTX)"
                  : "AUTO-CAL off: enable automatic 2-load calibration on cold launches"
            }
          >
            {curveBusy ? "CAL…" : "AUTO-CAL"}
          </button>
        )}
      </div>

      <div className={styles.body}>
        <div className={styles.measure}>
          <div className={styles.measureMain}>
            {memorySource || (modelIsMoe && (!fullAutoMode || manifest.moeOverdrive?.active)) ? (
              <div className={styles.measureSource}>
                {modelIsMoe && fullAutoMode && manifest.moeOverdrive?.active ? (
                  <span className={styles.odPill}>TRIM ALL · AUTO</span>
                ) : null}
                {modelIsMoe && !fullAutoMode && onSetNCpuMoe && maxNCpuMoe > 0 && (() => {
                  const trimAll = manifest.moeOverdrive?.active === true;
                  const hostGb = trimAll
                    ? manifest.moeOverdrive?.hostExpertsGb
                    : manifest.ncmoeTrim?.offloadedGb;
                  return (
                    <>
                      <span
                        className={styles.odStepper}
                        title={
                          trimAll
                            ? "All routed experts in host RAM (-cmoe) with multi-GPU VRAM hot-expert cache"
                            : ncmoeStrategy === "smart"
                              ? `SMART entropy-guided trim via -ot (${ncmoeTrimIndices.length ? `blk.${ncmoeTrimIndices.join(",")}` : "GPU-0"} — keeps heavy & high-entropy layers natively in VRAM)`
                              : ncmoeStrategy === "light"
                                ? "Trim the N smallest-expert layers on GPU-0 via -ot (keeps heavy early MXFP4 layers natively in VRAM)"
                                : "Offload first N layers' routed experts to host RAM (-ncmoe N), keeping remaining layers natively in VRAM"
                        }
                      >
                        <span className={styles.odStepperVal}>
                          {trimAll
                            ? `TRIM ALL${hostGb && hostGb > 0 ? ` · ${hostGb.toFixed(1)}G` : ""}`
                            : nCpuMoe > 0
                              ? `TRIM ${nCpuMoe}${hostGb && hostGb > 0 ? ` · ${hostGb.toFixed(1)}G` : ""}`
                              : "TRIM 0"}
                        </span>
                        <button
                          type="button"
                          className={styles.odStepperBtn}
                          disabled={!trimAll && nCpuMoe <= 0}
                          onClick={() => onSetNCpuMoe(trimAll ? maxNCpuMoe : Math.max(0, nCpuMoe - 1))}
                          title="Keep 1 more layer's experts in VRAM (−1)"
                          aria-label="Decrease CPU-offloaded MoE layers by 1"
                        >
                          ‹
                        </button>
                        <button
                          type="button"
                          className={styles.odStepperBtn}
                          disabled={trimAll}
                          onClick={() => {
                            if (nCpuMoe >= maxNCpuMoe && onSetTrimAll) onSetTrimAll(true);
                            else onSetNCpuMoe(nCpuMoe + 1);
                          }}
                          title={nCpuMoe >= maxNCpuMoe ? "Trim all routed experts to RAM (-cmoe)" : "Offload 1 more layer's routed experts to host RAM (+1)"}
                          aria-label="Increase CPU-offloaded MoE layers by 1"
                        >
                          ›
                        </button>
                      </span>
                      {onSetTrimAll && (
                        <div className={styles.odSwitch} role="group" aria-label="Trim all experts">
                          <button
                            type="button"
                            className={styles.odSwitchBtn}
                            data-trim-all="1"
                            data-active={trimAll ? "1" : undefined}
                            data-nudge={!trimAll && expertNudge ? "1" : undefined}
                            onClick={() => onSetTrimAll(!trimAll)}
                            title={
                              trimAll
                                ? "Return all experts to GPU VRAM (TRIM 0)"
                                : "Trim all routed experts to host RAM (-cmoe) and fill VRAM with hot-expert cache"
                            }
                          >
                            ALL
                          </button>
                        </div>
                      )}
                      {!trimAll && nCpuMoe > 0 && onSetNcmoeStrategy && (hasVariableExpertLayers || hasSmartProfile) && (
                        <div className={styles.odSwitch} role="group" aria-label="Trim layer selection">
                          <button
                            type="button"
                            className={styles.odSwitchBtn}
                            data-active={ncmoeStrategy === "first" ? "1" : undefined}
                            onClick={() => onSetNcmoeStrategy("first")}
                            title="Trim first N layers in order (-ncmoe N)"
                          >
                            FIRST
                          </button>
                          {hasVariableExpertLayers && (
                            <button
                              type="button"
                              className={styles.odSwitchBtn}
                              data-active={ncmoeStrategy === "light" ? "1" : undefined}
                              onClick={() => onSetNcmoeStrategy("light")}
                              title="Trim N lightest expert layers on GPU-0 via -ot (keeps heavy MXFP4 early layers in VRAM — faster TG & PP on dynamic quants)"
                            >
                              LIGHT
                            </button>
                          )}
                          <button
                            type="button"
                            className={styles.odSwitchBtn}
                            data-active={ncmoeStrategy === "smart" ? "1" : undefined}
                            disabled={!hasSmartProfile}
                            onClick={() => onSetNcmoeStrategy("smart")}
                            title={
                              hasSmartProfile
                                ? `SMART — trim N lowest size×entropy layers learned from ${moeProfileTokens.toLocaleString()} tokens (${ncmoeTrimIndices.length ? `blk.${ncmoeTrimIndices.join(",")}` : "GPU-0"})`
                                : "SMART — run one cached session to build a per-layer routing entropy profile"
                            }
                          >
                            SMART
                          </button>
                        </div>
                      )}
                      {(reapCollectArmed || reapPrunePct > 0) && (
                        <span
                          className={styles.odSwitch}
                          title={
                            reapCollectArmed
                              ? `Virtual REAP recording armed -> profile "${reapProfileName}" (associative re-feed on launch)`
                              : `Virtual REAP -${reapPrunePct}% active (profile "${reapProfileName}", ${reapProfileTokens.toLocaleString()} cal tokens · ~${reapSavedGb.toFixed(1)}G VRAM reclaimed on load)`
                          }
                        >
                          <span className={styles.odSwitchBtn} data-active="1">
                            {reapCollectArmed
                              ? `REAP REC · ${reapProfileName.toUpperCase()}`
                              : `REAP -${reapPrunePct}%${reapSavedGb > 0.05 ? ` · -${reapSavedGb.toFixed(1)}G` : ""}`}
                          </span>
                        </span>
                      )}
                    </>
                  );
                })()}
                {memorySource ? (
                  <div className={styles.sourceRow}>
                    <div className={styles.sourceWrap}>
                      <MemorySourcePanel
                        memorySource={memorySource}
                        launchSummary={launchSummary}
                      />
                    </div>
                    {!fullAutoMode &&
                      (manifest.learnedCurveCtxs?.length ?? 0) < 2 &&
                      (memorySource.kind === "fit_probe" || memorySource.exact === false) && (
                        <button
                          type="button"
                          className={styles.autocalNudge}
                          data-on={twoPoint ? "1" : undefined}
                          onClick={() => {
                            const next = !twoPoint;
                            setTwoPoint(next);
                            saveForecastTwoPoint(next);
                          }}
                          title={
                            twoPoint
                              ? "Auto-Cal armed: next launch runs 2 loads to lock your exact curve"
                              : "Arm Auto-Cal to lock an exact measured curve on next launch"
                          }
                        >
                          {twoPoint ? "Auto-Calibration armed · 2 loads" : "Measured · Lock curve"}
                        </button>
                      )}
                  </div>
                ) : null}
              </div>
            ) : (
              <div className={`${styles.measureSource} ${styles.measureSourceEmpty}`} aria-hidden />
            )}

            <div className={styles.measureRails}>
              <div className={`${styles.barRow} ${styles.barRowVram}`}>
                <div
                  className={styles.bar}
                  aria-label={`VRAM ${displayVramNeedGb.toFixed(1)} of ${totalVramGb.toFixed(1)} GB`}
                >
                  <span className={styles.barNameChip}>
                    <span className={styles.barNameLab}>VRAM</span>
                    <span className={styles.barNameTotal}>total</span>
                  </span>
                  <span className={styles.barCapChip} title="Free pool capacity">
                    <span className={styles.barCapVal}>{totalVramGb.toFixed(1)}</span>
                    <span className={styles.barCapUnit}>GB</span>
                  </span>
                  <div className={styles.barTrack}>
                    {(() => {
                      const od = manifest.moeOverdrive?.active ? manifest.moeOverdrive : null;
                      const trim = !od && (manifest.ncmoeTrim?.layers ?? 0) > 0 ? manifest.ncmoeTrim! : null;
                      const cacheCtrl = od
                        ? {
                            baseGb: od.baseVramGb,
                            cacheMib: od.cacheMib,
                            borrowedMib: od.borrowedCacheMib ?? 0,
                            autoCache: od.autoCache,
                            maxCacheMib: Math.max(
                              4096,
                              Math.ceil(
                                (Math.min(Math.max(od.hostExpertsGb, 1), Math.max(totalVramGb, 4)) * 1024) / 256,
                              ) * 256,
                            ),
                          }
                        : trim
                          ? {
                              baseGb: Math.max(0, displayVramNeedGb - trim.cacheGb),
                              cacheMib: Math.round(trim.cacheGb * 1024),
                              borrowedMib: 0,
                              autoCache: trim.autoCache,
                              maxCacheMib: Math.max(
                                2048,
                                Math.ceil(
                                  (Math.min(Math.max(trim.offloadedGb, 1), Math.max(totalVramGb, 4)) * 1024) / 256,
                                ) * 256,
                              ),
                            }
                          : null;

                      const cacheOverlayOpen = Boolean(
                        cacheCtrl && !fullAutoMode && onSetMoeCacheAuto && onSetMoeCacheMib && !cacheCtrl.autoCache,
                      );
                      const cachePillActive = Boolean(
                        cacheCtrl && !fullAutoMode && onSetMoeCacheAuto && onSetMoeCacheMib && cacheCtrl.autoCache,
                      );

                      return (
                        <>
                          {cacheCtrl && totalVramGb > 0 ? (
                            <>
                              <div
                                className={`${styles.barFill} ${styles.barFillBevel} ${vramBarToneClass}`}
                                style={{
                                  width: `${Math.max(0, Math.min((cacheCtrl.baseGb / totalVramGb) * 100, 100))}%`,
                                }}
                              />
                              {cacheCtrl.cacheMib > 0 && (() => {
                                const basePct = Math.min((cacheCtrl.baseGb / totalVramGb) * 100, 100);
                                const cachePct = Math.max(
                                  0,
                                  Math.min(((cacheCtrl.cacheMib / 1024) / totalVramGb) * 100, 100 - basePct),
                                );
                                return (
                                  <div
                                    className={`${styles.barFill} ${styles.barFillCache}`}
                                    style={{ left: `${basePct}%`, width: `${cachePct}%` }}
                                    title={
                                      cacheCtrl.borrowedMib
                                        ? `Hot expert cache: ${(cacheCtrl.cacheMib / 1024).toFixed(1)} GB (+${(cacheCtrl.borrowedMib / 1024).toFixed(1)} GB borrowed compute during TG)`
                                        : `Hot expert cache: ${(cacheCtrl.cacheMib / 1024).toFixed(1)} GB`
                                    }
                                  >
                                    {cachePct >= 10 && cacheCtrl.autoCache && !cachePillActive && (
                                      <span className={styles.barCacheTag}>
                                        +{(cacheCtrl.cacheMib / 1024).toFixed(1)} GB HOT
                                      </span>
                                    )}
                                  </div>
                                );
                              })()}
                            </>
                          ) : (
                            <div
                              className={`${styles.barFill} ${styles.barFillBevel} ${vramBarToneClass}`}
                              style={{ width: `${vramUsagePct}%` }}
                            />
                          )}
                          {cachePillActive && cacheCtrl && onSetMoeCacheAuto && (
                            <div
                              className={styles.vramCacheCtrl}
                              onClick={(e) => e.stopPropagation()}
                            >
                              <span className={styles.odStepperVal}>
                                CACHE AUTO · {(cacheCtrl.cacheMib / 1024).toFixed(1)} GB
                              </span>
                              <button
                                type="button"
                                className={`${styles.vramCacheBtn} ${styles.vramCacheBtnAuto}`}
                                onClick={() => onSetMoeCacheAuto(false)}
                                title="Switch to manual hot expert VRAM cache slider"
                              >
                                MANUAL
                              </button>
                            </div>
                          )}
                          {cacheOverlayOpen && cacheCtrl && onSetMoeCacheAuto && onSetMoeCacheMib && (() => {
                            const stopsBase = cacheCtrl.maxCacheMib <= 16384
                              ? [0, 1024, 2048, 4096, 6144, 8192, 12288, 16384]
                              : [0, 2048, 4096, 8192, 12288, 16384, 24576, 32768, 49152, 65536, 98304, 131072];
                            const cacheStops = [
                              ...stopsBase.filter((v) => v < cacheCtrl.maxCacheMib),
                              cacheCtrl.maxCacheMib,
                            ];
                            return (
                              <div
                                className={styles.vramCacheBar}
                                onClick={(e) => e.stopPropagation()}
                              >
                                <CustomSliderParam
                                  paramKey="moe_cache_mib"
                                  currentValue={cacheCtrl.cacheMib}
                                  defaultValue={0}
                                  onChange={(val) => onSetMoeCacheMib(Number(val))}
                                  step={256}
                                  values={cacheStops}
                                  formatLabel={formatCacheTickLabel}
                                />
                                <span className={styles.odStepperVal}>
                                  {(cacheCtrl.cacheMib / 1024).toFixed(1)}G
                                </span>
                                <button
                                  type="button"
                                  className={`${styles.vramCacheBtn} ${styles.vramCacheBtnAuto}`}
                                  onClick={() => onSetMoeCacheAuto(true)}
                                  title="Return to automatic hot expert VRAM cache sizing"
                                >
                                  AUTO
                                </button>
                              </div>
                            );
                          })()}
                          {vramBarInset && !(cacheOverlayOpen || cachePillActive) ? (
                            <span
                              className={`${styles.barInsetLabel}${insetToneClass(vramNeedTone)}`}
                              title={vramBarInset}
                            >
                              {vramBarInset}
                            </span>
                          ) : null}
                        </>
                      );
                    })()}
                  </div>
                </div>
              </div>

              {showRamBar && (
                <div className={`${styles.barRow} ${styles.barRowRam}`}>
                  <div
                    className={styles.bar}
                    aria-label={`RAM ${displayRamNeedGb.toFixed(1)} of ${ramManufacturedGb.toFixed(1)} GB`}
                  >
                    <span className={`${styles.barNameChip} ${styles.barNameChipRam}`}>
                      <span className={styles.barNameLab}>RAM</span>
                      <span className={styles.barNameTotal}>total</span>
                    </span>
                    <span className={`${styles.barCapChip} ${styles.barCapChipRam}`} title="Installed RAM">
                      <span className={styles.barCapVal}>{ramManufacturedGb.toFixed(1)}</span>
                      <span className={styles.barCapUnit}>GB</span>
                    </span>
                    <div className={styles.barTrack}>
                      <div
                        className={`${styles.barFill} ${styles.barFillBevel} ${ramBarToneClass}`}
                        style={{ width: `${ramUsagePct}%` }}
                      />
                      {expertNudge && onSetTrimAll ? (
                        <div className={styles.ramNudge}>
                          <span className={styles.ramNudgeText}>EXPERTS FIT IN RAM</span>
                          <button
                            type="button"
                            className={styles.ramNudgeBtn}
                            onClick={() => onSetTrimAll(true)}
                            title="Move all routed experts to host RAM (-cmoe) and cache hot experts in VRAM"
                          >
                            TRIM ALL
                          </button>
                        </div>
                      ) : manifest.moeOverdrive?.active && !ramBarInset ? (
                        <span
                          className={`${styles.ramOdInfo}${
                            manifest.moeOverdrive.ssdPaged ? ` ${styles.ramOdInfoPaged}` : ""
                          }`}
                          title={
                            manifest.moeOverdrive.ssdPaged
                              ? "Host experts exceed WDDM pinned RAM budget: launching with --no-host --no-repack (OS-paged NVMe mmap, keeping all layers cacheable)"
                              : [
                                  manifest.moeOverdrive.recommendedLoadMode
                                    ? `In-graph CUDA lookup via --load-mode ${manifest.moeOverdrive.recommendedLoadMode} (pinned host experts)`
                                    : null,
                                  manifest.moeOverdrive.borrowedCacheMib
                                    ? `+${(manifest.moeOverdrive.borrowedCacheMib / 1024).toFixed(1)} GB compute buffer borrowed during generation`
                                    : null,
                                ]
                                  .filter(Boolean)
                                  .join(" · ") || undefined
                          }
                        >
                          {manifest.moeOverdrive.ssdPaged ? "SSD-PAGED (--no-host -nr) · " : ""}
                          {manifest.moeOverdrive.hostExpertsGb.toFixed(1)} GB EXPERTS ·{" "}
                          {manifest.moeOverdrive.coveragePct}% CACHED
                        </span>
                      ) : manifest.ncmoeTrim && !ramBarInset ? (
                        <span
                          className={`${styles.ramOdInfo}${
                            manifest.ncmoeTrim.ssdPaged ? ` ${styles.ramOdInfoPaged}` : ""
                          }`}
                          title={
                            manifest.ncmoeTrim.ssdPaged
                              ? "Trimmed host experts exceed WDDM pinned RAM budget: launching with --no-host --no-repack"
                              : `First ${manifest.ncmoeTrim.layers} layer${manifest.ncmoeTrim.layers === 1 ? "" : "s"}' routed experts in pinned host RAM (-ncmoe ${manifest.ncmoeTrim.layers}); remaining layers run natively in VRAM`
                          }
                        >
                          {manifest.ncmoeTrim.ssdPaged ? "SSD-PAGED (--no-host -nr) · " : ""}
                          {ncmoeStrategy === "smart"
                            ? `SMART -OT ${manifest.ncmoeTrim.layers}`
                            : ncmoeStrategy === "light"
                              ? `LIGHT -OT ${manifest.ncmoeTrim.layers}`
                              : `-NCMOE ${manifest.ncmoeTrim.layers}`} ·{" "}
                          {manifest.ncmoeTrim.offloadedGb.toFixed(1)} GB EXPERTS IN RAM
                          {manifest.ncmoeTrim.cacheGb > 0
                            ? ` · ${manifest.ncmoeTrim.cacheGb.toFixed(1)}G CACHED (${manifest.ncmoeTrim.coveragePct}%)`
                            : ""}
                        </span>
                      ) : ramBarInset ? (
                        <span
                          className={`${styles.barInsetLabel} ${styles.barInsetRam}${insetToneClass(ramNeedTone)}`}
                          title={ramBarInset}
                        >
                          {ramBarInset}
                        </span>
                      ) : null}
                      {showRamHistory && !expertNudge && !manifest.moeOverdrive?.active ? (
                        <span
                          className={styles.barHistory}
                          title={`Last recorded launch put ${ramHistoryGb.toFixed(1)} GB of weights in system RAM${
                            ramHistoryAt ? ` · ${ramHistoryAt}` : ""
                          }`}
                        >
                          {`last launch +${ramHistoryGb.toFixed(1)}G → RAM`}
                        </span>
                      ) : null}
                    </div>
                  </div>
                </div>
              )}
            </div>

            <div
              className={styles.needFrame}
              data-source-kind={sourceKind ?? undefined}
              data-exact={sourceView?.isExact ? "1" : sourceView ? "0" : undefined}
              data-has-status={sourceView?.showStatus ? "1" : "0"}
              data-has-ram={showRamBar ? "1" : "0"}
              data-has-probe={
                memorySource && sourceView?.canProbe && !hideFitProbe ? "1" : "0"
              }
            >
              {memorySource && sourceView?.showStatus ? (
                <MemorySourceStatusMark memorySource={memorySource} />
              ) : (
                <div className={styles.statusRowEmpty} aria-hidden />
              )}

              <span
                className={`${styles.needChip} ${styles.needVram}`}
                data-need-tone={vramNeedTone}
                title={`Projected VRAM: ${displayVramNeedGb.toFixed(1)} GB — engine buffers plus the measured per-card runtime (CUDA context, graph pools)`}
              >
                <span className={styles.needPrefix}>need</span>
                <span className={`${styles.needValue}${needToneClass(vramNeedTone)}`}>
                  {displayVramNeedGb.toFixed(1)}
                </span>
                <span className={styles.needUnit}>GB</span>
                {/* The plan is a placement decision, not a second forecast: its total lives on
                    the placement switch and the bars, never next to NEED. */}
              </span>

              {showRamBar ? (
                <span
                  className={`${styles.needChip} ${styles.needChipRam} ${styles.needRam}`}
                  data-need-tone={ramNeedTone}
                  data-ram-split={
                    (manifest.ramWeightGb ?? 0) > 0.05 || (manifest.ramEngramGb ?? 0) > 0.05
                      ? "1"
                      : "buffer"
                  }
                  title={
                    (manifest.ramWeightGb ?? 0) > 0.05 || (manifest.ramEngramGb ?? 0) > 0.05
                      ? `Committed RAM ${displayRamNeedGb.toFixed(1)} GB (${(manifest.ramBufferGb ?? 0).toFixed(1)} buffer${
                          (manifest.ramWeightGb ?? 0) > 0.05
                            ? ` + ${(manifest.ramWeightGb ?? 0).toFixed(1)} weight`
                            : ""
                        })${
                          (manifest.ramEngramGb ?? 0) > 0.05
                            ? ` · ${(manifest.ramEngramGb ?? 0).toFixed(1)} GB ENGRAM (SSD lazy-mapped, not committed upfront)`
                            : ""
                        }`
                      : `Host ${displayRamNeedGb.toFixed(1)} GB buffer (not layer offload)`
                  }
                >
                  <span className={styles.needPrefix}>need</span>
                  <span className={`${styles.needValue}${needToneClass(ramNeedTone)}`}>
                    {displayRamNeedGb.toFixed(1)}
                  </span>
                  <span className={styles.needUnit}>GB</span>
                  {((manifest.ramEngramGb ?? 0) > 0.05 ||
                    (manifest.moeOverdrive?.active && manifest.moeOverdrive.hostExpertsGb > 0.05) ||
                    (!manifest.moeOverdrive?.active && (manifest.ramWeightGb ?? 0) >= 1.0)) && (
                    <span className={styles.needSplit} aria-label="RAM need breakdown">
                      {(manifest.ramEngramGb ?? 0) > 0.05 ? (
                        <span
                          className={`${styles.needSplitLine} ${styles.needSplitLineEngram}${needToneClass(ramNeedTone)}`}
                        >
                          <span className={styles.needSplitVal}>
                            {(manifest.ramEngramGb ?? 0).toFixed(1)}GB
                          </span>
                          <span className={styles.needSplitLab}>ENGRAM (SSD)</span>
                        </span>
                      ) : null}
                      {manifest.moeOverdrive?.active && manifest.moeOverdrive.hostExpertsGb > 0.05 ? (
                        <span className={styles.needSplitLine}>
                          <span className={styles.needSplitVal}>
                            {manifest.moeOverdrive.hostExpertsGb.toFixed(1)}GB
                          </span>
                          <span className={styles.needSplitLab}>experts</span>
                        </span>
                      ) : !manifest.moeOverdrive?.active && (manifest.ramWeightGb ?? 0) >= 1.0 ? (
                        <span className={styles.needSplitLine}>
                          <span className={styles.needSplitVal}>
                            {(manifest.ramWeightGb ?? 0).toFixed(1)}GB
                          </span>
                          <span className={styles.needSplitLab}>weights</span>
                        </span>
                      ) : null}
                    </span>
                  )}
                </span>
              ) : null}

              {memorySource ? (
                <MemorySourceNeedOverlay
                  memorySource={memorySource}
                  isValidating={isValidating}
                  onValidate={hideFitProbe ? undefined : onValidate}
                  hideValidate={hideFitProbe || !onValidate}
                />
              ) : null}
            </div>
          </div>
          {manifest.gpuAllocations.length > 1 && (
            <span className={styles.topoHint} aria-hidden>
              {(selectedGpuIndices?.length ?? 0) > 1 ||
              (splitMode != null && splitMode.trim().toLowerCase() !== "none" && splitMode.trim() !== "")
                ? "Split active — auto-placing across selected GPUs"
                : "Click a GPU card to place model"}
            </span>
          )}
          {Boolean(splitMode && splitMode.trim().toLowerCase() !== "none") && (
            <div
              className={styles.placement}
              data-placement={placementActive ? "auto" : "engine"}
              title={placementTitle}
            >
              <span className={styles.placementLabel}>WEIGHTS SPLIT</span>
              <span className={styles.placementMode}>
                {placementActive && layerPlan
                  ? `${layerPlan.deviceLayers.join("/")} // ${layerPlan.ts
                      .map((f) => `${Math.round(f * 100)}%`)
                      .join(", ")}`
                  : placementActive
                    ? "AUTO"
                    : "ENGINE"}
              </span>
            </div>
          )}
        </div>

        {manifest.gpuAllocations.length > 0 && (
          <div
            className={styles.topo}
            data-placement-flash={placementFlash ? "1" : undefined}
          >
            <GpuTopology
              gpuAllocations={manifest.gpuAllocations}
              needTone={vramNeedTone}
              gpuIdleBaselineMib={gpuIdleBaselineMib}
              selectedGpuIndices={selectedGpuIndices}
              onDeviceSelect={onDeviceSelect}
              excludedAutoSplitGpus={excludedAutoSplitGpus}
              onToggleExcludeAutoSplit={onToggleExcludeAutoSplit}
              perRow={gpuPerRow}
              fill
            />
          </div>
        )}
      </div>
      <NvramSnapshotOverlay open={snapLogOpen} onClose={() => onCloseSnapLog?.()} />
    </div>
  );
}
