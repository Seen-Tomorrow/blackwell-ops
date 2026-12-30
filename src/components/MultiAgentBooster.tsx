import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { dispatchAppEvent, EVENTS } from "../lib/events";
import { dflashVariantBadge, type DraftPickListItem, type SpecCapability } from "../lib/specDraft";
import type { DflashVariant } from "../lib/spec/adapters";
import type { CompanionCandidate, CompanionReport, CompanionRole, RepoCompanion } from "../lib/types";
import { ConfigChipSegment } from "./EngineParamGroups";
import {
  BRAINS_OPTIONS,
  THINK_OPTIONS,
  buildAgentOptions,
  buildMemoryOptions,
  collectBoostSpecTypes,
  compareBoostRank,
  parallelForCodingMode,
  parseSpecTypeBoostMark,
  resolveFullAutoPlan,
  shouldOmitSpecTypeFromBoost,
  type BoostMarkParts,
  type BrainsId,
  type CodingModeId,
  type SpeedBoostId,
  type ThinkId,
  type ThinkOption,
} from "../lib/multiAgentBooster";
import CockpitCtxStrip from "./CockpitCtxStrip";
import LoadoutRail, { companionSlots, type LoadoutFileSlot } from "./LoadoutRail";
import LoadoutPicker from "./LoadoutPicker";
import {
  pickAndImportReapProfile,
  ReapExtraStrip,
  ReapPickerPanel,
  type ReapSwapBundle,
} from "./ReapSwapControls";
import {
  AblateExtraStrip,
  AblatePickerPanel,
  pickAndImportAblateProfile,
  type AblateSwapBundle,
} from "./AblateSwapControls";
import { useTauriListen } from "../hooks/useTauriListen";
import type {
  AblateCalProgress,
  AblateCalibrateResult,
} from "../lib/ablateProfile";
import { formatAblateStrength } from "../lib/ablateProfile";
import type { DeadExpertScanReport } from "../lib/reapProfile";
import CockpitSlider from "./CockpitSlider";
import CockpitFlagToolbar, { type CockpitFlagToggle } from "./CockpitFlagToolbar";
import FullAutoGoalRail from "./FullAutoGoalRail";
import {
  fullAutoGoalBatchLabel,
  fullAutoWorkloadLabel,
  type FullAutoFitState,
  type FullAutoGoal,
  type FullAutoWorkload,
} from "../lib/fullAutoGoals";
import { formatCtxChipLabel } from "../lib/sliderParamUtils";

/** Contextual SPECULATIVE-DECODING knobs under Boost (n_max, n_min, …). */
export interface CockpitSpecDetailParam {
  key: string;
  label: string;
  values: (string | number)[];
  current: string | number | undefined;
  userAdded?: boolean;
  onChange: (v: string | number) => void;
}

export interface MultiAgentBoosterProps {
  codingMode: CodingModeId;
  speedBoost: SpeedBoostId;
  brains: BrainsId;
  think: ThinkId;
  /** Marks the template actually maps (defaults to every product budget). */
  thinkOptions?: ThinkOption[];
  onCodingMode: (mode: CodingModeId) => void;
  onSpeedBoost: (speed: SpeedBoostId) => void;
  /** Planner normalization — never a user edit, so it must not hand off to ASSISTED. */
  onAutoSpeedBoost?: (speed: SpeedBoostId) => void;
  onBrains: (brains: BrainsId) => void;
  onThink: (think: ThinkId) => void;
  capabilities: SpecCapability[];
  dflashLibraryReady: boolean;
  /** Family likely has HF DFlash packs — offer Get draft when library empty. */
  dflashGettable?: boolean;
  /** Short name of paired draft when library ready. */
  dflashDraftLabel?: string | null;
  /** Detected variant of the picked DFlash draft (dflash | dflash2 | dspark | lilicorr). */
  activeDflashVariant?: DflashVariant;
  /** Short name of the selected MTP head. Absent ⇒ no head chosen. */
  mtpDraftLabel?: string | null;
  /** Target carries baked-in nextn — MTP runs without any head file. */
  mtpBakedIn?: boolean;
  /** Open local-library MTP head picker. */
  /** Local draft heads for the active SPEC lane (built without opening the legacy modal). */
  specFileRows?: DraftPickListItem[];
  /** Applies a picked draft head path. */
  onPickSpecFile?: (path: string) => void;
  /** The model's own Hub repo id — the DRAFT lane lists it like the Hub screen. */
  modelHubId?: string;
  /** A draft head listed from a repo: download and pin it. */
  onPickRepoDraft?: (item: RepoCompanion) => void;
  /** Absolute draft head paths, so the picker can mark the landed one. */
  dflashDraftPath?: string | null;
  mtpDraftPath?: string | null;
  kvQuantValues: (string | number)[];
  /** Factory + user-added parallel values for Agents marks. */
  parallelValues?: (string | number)[];
  /**
   * hero = Full Auto (+ optional CTX)
   * normal = Assisted Essentials command surface
   * compact = Assisted Full denser command (no Smart)
   */
  layout?: "hero" | "normal" | "compact";
  /**
   * Power path: no Smart product mode / batch push in plan.
   * Boost marks: Off + MTP + DFlash (+ raw factory types when provided).
   */
  powerMode?: boolean;
  /**
   * All factory + user-added spec_type values (Boost builds 2-word marks from these).
   * Eagle omitted by collector; MTP/DFlash get product accents.
   */
  rawSpecTypes?: string[];
  /** Selecting a non-MTP/DFlash/off/smart type. */
  onRawSpecType?: (specType: string | null) => void;
  /** Active non-MTP/DFlash spec_type (drives Boost thumb). */
  activeRawSpecType?: string | null;
  /**
   * SPEC-EXTRA knobs (Assisted Full) — n_max/n_min etc. Simple ngram needs no strip.
   */
  specDetailParams?: CockpitSpecDetailParam[];
  className?: string;
  /** When false, CTX is rendered outside (standalone strip). Default true when props present. */
  embedCtx?: boolean;
  ctxValue?: number | string;
  ctxDefault?: number | string;
  ctxValues?: (string | number)[];
  ctxStep?: number;
  onCtxChange?: (v: number) => void;
  ctxPerSlot?: number;
  ctxSlotCount?: number;
  learnedMarks?: number[];
  forecastCurve?: Array<{ ctx: number; gb: number }>;
  forecastFreeGb?: number;
  /** Model's trained context window — printed on the CTX scale, not a mark. */
  trainedCtx?: number | null;
  onPruneCustom?: (ctxs: number[]) => void | Promise<number | void>;
  onPruneConfig?: () => void | Promise<number | void>;
  /**
   * Which product sliders to show. Default all on (Master).
   * Custom providers pass false for missing template keys (no Solo–Max / Think / Boost fill).
   */
  /**
   * Header mini-toolbar flags (VISION / FLASH-ATT / LOAD-mode).
   * Direct catalog writes — not Full Auto plan (consent-friendly).
   */
  flagToggles?: CockpitFlagToggle[];
  showAgents?: boolean;
  showMemory?: boolean;
  showThink?: boolean;
  showBoost?: boolean;
  /** Batch/uBatch slider rendered in the grid cell BOOST used to occupy. */
  batchSlot?: React.ReactNode;
  /** Active main model path — LOADOUT resolves its companions. */
  modelPath?: string | null;
  /** When true, Agents marks come only from parallelValues (no hardcoded 1–32 presets). */
  agentsFromTemplateOnly?: boolean;
  /** SAMPLE / THROUGHPUT rails rendered inside the cockpit footer. */
  instrumentSlot?: ReactNode;
  /** ESSENTIALS / FULL config view switch on the left side of the Assisted cockpit header. */
  configViewSlot?: ReactNode;
  /** Unified KV chip in the CTX strip footer. */
  kvUnified?: boolean;
  onToggleKvUnified?: () => void;
  /** FULL AUTO goal rail (hero layout only). */
  autoGoal?: FullAutoGoal | null;
  onAutoGoal?: (goal: FullAutoGoal) => void;
  /** FULL AUTO SPEC lane override — no ASSISTED handoff. */
  onAutoSpec?: (speed: SpeedBoostId) => void;
  autoWorkload?: FullAutoWorkload | null;
  onAutoWorkload?: (workload: FullAutoWorkload) => void;
  modelDefaultsAvailable?: boolean;
  modelDefaultsActive?: boolean;
  onModelDefaults?: () => void;
  autoFitState?: FullAutoFitState;
  autoFixing?: boolean;
  onAutoFix?: () => void;
  onTakeControl?: () => void;
  /** On-the-fly Virtual REAP swap slot + bottom extra strip (MoE models only). */
  reap?: ReapSwapBundle;
  /** On-the-fly Virtual Ablation swap slot + live strip (all models, sibling to REAP). */
  ablate?: AblateSwapBundle;

}

export default function MultiAgentBooster({
  codingMode,
  speedBoost,
  brains,
  think,
  thinkOptions = THINK_OPTIONS,
  onCodingMode,
  onSpeedBoost,
  onAutoSpeedBoost,
  onBrains,
  onThink,
  capabilities,
  dflashLibraryReady,
  dflashGettable = false,
  dflashDraftLabel = null,
  activeDflashVariant,
  mtpDraftLabel = null,
  mtpBakedIn = false,
  specFileRows = [],
  onPickSpecFile,
  modelHubId,
  onPickRepoDraft,
  dflashDraftPath = null,
  mtpDraftPath = null,
  kvQuantValues,
  parallelValues,
  layout = "normal",
  powerMode = false,
  rawSpecTypes = [],
  onRawSpecType,
  activeRawSpecType = null,
  specDetailParams = [],
  className = "",
  embedCtx = true,
  ctxValue,
  ctxDefault,
  ctxValues,
  ctxStep = 1024,
  onCtxChange,
  ctxPerSlot,
  ctxSlotCount = 1,
  learnedMarks,
  forecastCurve,
  forecastFreeGb,
  trainedCtx = null,
  onPruneCustom,
  onPruneConfig,
  flagToggles = [],
  showAgents = true,
  showMemory = true,
  showThink = true,
  showBoost = true,
  modelPath = null,
  batchSlot = null,
  agentsFromTemplateOnly = false,
  instrumentSlot,
  configViewSlot,
  kvUnified,
  onToggleKvUnified,
  autoGoal,
  onAutoGoal,
  onAutoSpec,
  autoWorkload,
  onAutoWorkload,
  modelDefaultsAvailable,
  modelDefaultsActive,
  onModelDefaults,
  autoFitState,
  autoFixing,
  onAutoFix,
  onTakeControl,
  reap,
  ablate,
}: MultiAgentBoosterProps) {
  const hero = layout === "hero";

  // Companion report + picker live here, not in the rail: the picker covers the 2x2
  // grid, which is this component's territory.
  const [companionReport, setCompanionReport] = useState<CompanionReport | null>(null);
  const [companionBusy, setCompanionBusy] = useState(false);
  const [pickSlot, setPickSlot] = useState<{ role: CompanionRole | "reap" | "ablate" | null } | null>(null);
  const [reapScanBusy, setReapScanBusy] = useState(false);
  const [reapScanReport, setReapScanReport] = useState<DeadExpertScanReport | null>(null);
  const [reapScanError, setReapScanError] = useState<string | null>(null);
  const [ablateCalBusy, setAblateCalBusy] = useState(false);
  const [ablateCalProgress, setAblateCalProgress] = useState<AblateCalProgress | null>(null);
  const [ablateCalResult, setAblateCalResult] = useState<AblateCalibrateResult | null>(null);
  const [ablateCalError, setAblateCalError] = useState<string | null>(null);

  useTauriListen<AblateCalProgress>("ablate-cal-progress", (payload) => {
    setAblateCalProgress(payload);
  });

  useEffect(() => {
    setReapScanReport(null);
    setReapScanError(null);
    setReapScanBusy(false);
    setAblateCalResult(null);
    setAblateCalError(null);
    setAblateCalProgress(null);
    setPickSlot(null);
  }, [modelPath]);

  const companionReqSeqRef = useRef(0);
  const reloadCompanions = useCallback(async () => {
    const reqSeq = ++companionReqSeqRef.current;
    if (!modelPath) {
      setCompanionReport(null);
      return;
    }
    try {
      const report = await invoke<CompanionReport>("resolve_companions", { modelPath });
      if (reqSeq === companionReqSeqRef.current) {
        setCompanionReport(report);
      }
    } catch {
      if (reqSeq === companionReqSeqRef.current) {
        setCompanionReport(null);
      }
    }
  }, [modelPath]);

  useEffect(() => {
    void reloadCompanions();
    return () => {
      companionReqSeqRef.current += 1;
    };
  }, [reloadCompanions]);

  const setCompanion = useCallback(
    async (role: CompanionRole, path: string) => {
      if (!modelPath) return;
      setCompanionBusy(true);
      try {
        await invoke("set_companion_pin", { modelPath, role, path });
        await reloadCompanions();
        dispatchAppEvent(EVENTS.companionsChanged, { modelPath });
      } finally {
        setCompanionBusy(false);
      }
    },
    [modelPath, reloadCompanions],
  );

  const clearCompanion = useCallback(
    async (role: CompanionRole) => {
      if (!modelPath) return;
      setCompanionBusy(true);
      try {
        await invoke("clear_companion_pin", { modelPath, role });
        await reloadCompanions();
        dispatchAppEvent(EVENTS.companionsChanged, { modelPath });
      } finally {
        setCompanionBusy(false);
      }
    },
    [modelPath, reloadCompanions],
  );

  const showCtxRail =
    embedCtx && onCtxChange != null && (ctxValues?.length ?? 0) > 0;
  const markCustomValues = !hero;

  const memoryOptions = useMemo(
    () => buildMemoryOptions(kvQuantValues, { markUnknownAsCustom: markCustomValues }),
    [kvQuantValues, markCustomValues],
  );
  const agentOptions = useMemo(
    () =>
      buildAgentOptions(parallelValues, {
        markNonPresetAsCustom: markCustomValues,
        onlyTemplateValues: agentsFromTemplateOnly,
      }),
    [parallelValues, markCustomValues, agentsFromTemplateOnly],
  );

  const plan = useMemo(
    () =>
      resolveFullAutoPlan({
        codingMode,
        speed: speedBoost,
        brains,
        think,
        // A manual MTP pick is not gated by detection (see mtpSelectable below).
        capabilities:
          speedBoost === "mtp" && !capabilities.includes("mtp")
            ? [...capabilities, "mtp" as const]
            : capabilities,
        dflashLibraryReady,
        dflashGettable,
        kvQuantValues,
        powerUser: powerMode,
      }),
    [
      codingMode,
      speedBoost,
      brains,
      think,
      capabilities,
      dflashLibraryReady,
      dflashGettable,
      kvQuantValues,
      powerMode,
    ],
  );

  useEffect(() => {
    if (activeRawSpecType) return;
    // Manual Boost picks stick. Only the soft Off/Smart mode is normalized by
    // the planner; an unready draft must ask for a draft, not revert the pick.
    if (speedBoost !== "off" && speedBoost !== "smart") return;
    const applyPlanSpeed = onAutoSpeedBoost ?? onSpeedBoost;
    if (plan.speed !== speedBoost) {
      applyPlanSpeed(plan.speed);
    }
  }, [plan.speed, speedBoost, onAutoSpeedBoost, onSpeedBoost, activeRawSpecType]);

  const capSet = useMemo(() => new Set(capabilities), [capabilities]);

  const displayBoost = powerMode
    ? speedBoost === "smart"
      ? "off"
      : speedBoost
    : speedBoost === "off"
      ? "smart"
      : speedBoost;

  // Every lane that reads a draft file can be pointed at one: the DRAFT slot on the rail
  // opens the same picker as the companions, so no legacy modal handler is involved.
  const canPickSpecFile =
    displayBoost === "mtp" || displayBoost === "dflash";
  // The DRAFT slot: the file affordance for the current mode. It shows what that mode
  // will load and opens the same picker the companion slots use — the mode itself is
  // only ever changed by the SPEC slider.
  const draftHeadName = displayBoost === "mtp" ? mtpDraftLabel : dflashDraftLabel;
  const draftHeadPath = displayBoost === "mtp" ? mtpDraftPath : dflashDraftPath;
  const activeDflashBadge =
    dflashDraftPath && activeDflashVariant ? dflashVariantBadge(activeDflashVariant) : null;
  const compatibleDraftCount = useMemo(
    () => specFileRows.filter((r) => r.compatible !== false).length,
    [specFileRows],
  );
  const draftFileSlot: LoadoutFileSlot | null = canPickSpecFile
    ? {
        id: "draft",
        role:
          displayBoost === "dflash" && activeDflashBadge
            ? activeDflashBadge
            : "DRAFT",
        // A short token, never the whole file name: the plate is 16px tall.
        value: (() => {
          if (!draftHeadName) return displayBoost === "mtp" && mtpBakedIn ? "built-in" : "—";
          const base = draftHeadName.split(/[\\/]/).pop() ?? draftHeadName;
          const quant = base.match(/(IQ\d[_A-Z0-9]*|Q\d[_A-Z0-9]*|BF16|F16|FP8|F8)/i);
          return quant?.[0].toUpperCase() ?? "FILE";
        })(),
        // The state slot carries the model name, so the stop reads quant + name together.
        state: (() => {
          if (!draftHeadName) {
            return displayBoost === "mtp" && mtpBakedIn ? "BAKED-IN" : "MISSING";
          }
          const base = (draftHeadName.split(/[\\/]/).pop() ?? draftHeadName).replace(
            /\.gguf$/i,
            "",
          );
          const stripped = base
            .replace(/(IQ\d[_A-Z0-9]*|Q\d[_A-Z0-9]*|BF16|F16|FP8|F8)/i, "")
            .replace(/[-_.]+/g, " ")
            .trim();
          return (stripped || base).slice(0, 20);
        })(),
        tone: "draft",
        active: true,
        count: 1,
        onOpen: () => {
          setPickSlot({ role: null });
        },
      }
    : null;

  const externalDraftBoost = displayBoost === "dflash";

  const showSpecExtra = useMemo(() => {
    if (specDetailParams.length === 0) return false;
    if (displayBoost === "ngram" || displayBoost === "mtp" || displayBoost === "dflash") {
      return true;
    }
    if (!activeRawSpecType) return false;
    const s = activeRawSpecType.toLowerCase();
    if (s.startsWith("ngram") || s.includes("simple")) return false;
    return s.startsWith("draft") || s.includes("draft");
  }, [specDetailParams.length, displayBoost, activeRawSpecType]);

  const mtpAvailable = capSet.has("mtp");
  const dflashAvailable = dflashLibraryReady || dflashGettable || capSet.has("dflash");

  const boostMarks = useMemo((): BoostMarkParts[] => {
    const marks: BoostMarkParts[] = [];
    if (powerMode) {
      marks.push({
        id: "off",
        label: "Off",
        blurb: "Speculative decoding off — raw batch/ubatch in chips",
        rank: 0,
      });
    } else {
      marks.push({
        id: "smart",
        label: "Smart",
        blurb: "Push batch sizes for faster prefill when VRAM allows",
        rank: 0,
      });
    }

    const types = collectBoostSpecTypes(rawSpecTypes);
    for (const t of types) {
      const low = t.toLowerCase();
      if (
        low === "ngram-mod"
        || low === "ngram"
        || low === "draft-mtp"
        || low === "mtp"
        || low === "draft-dflash"
        || low === "dflash"
        || low === "draft-dflash2"
        || low === "dflash2"
        || low === "draft-dspark"
        || low === "dspark"
        || low === "draft-lilicorr"
        || low === "lilicorr"
      ) {
        continue;
      }
      if (shouldOmitSpecTypeFromBoost(t)) continue;
      marks.push(parseSpecTypeBoostMark(t));
    }

    {
      const m = parseSpecTypeBoostMark("ngram-mod");
      m.aboveLabel = "no draft";
      marks.push(m);
    }
    {
      const m = parseSpecTypeBoostMark("draft-mtp");
      m.aboveLabel = mtpBakedIn ? "baked" : undefined;
      m.blurb = mtpAvailable
        ? m.blurb
        : "MTP — baked-in target or pick an external mtp-*.gguf head";
      marks.push(m);
    }
    {
      const m = parseSpecTypeBoostMark("draft-dflash");
      if (activeDflashBadge) {
        m.label = activeDflashBadge;
      }
      m.aboveLabel =
        displayBoost === "dflash" && compatibleDraftCount > 0
          ? `${compatibleDraftCount} fit`
          : undefined;
      m.blurb = activeDflashBadge && dflashDraftLabel
        ? `${activeDflashBadge} active: ${dflashDraftLabel}`
        : dflashAvailable
          ? dflashLibraryReady
            ? dflashDraftLabel
              ? `Draft ready: ${dflashDraftLabel}`
              : "Draft ready in library"
            : dflashGettable
              ? "Draft downloadable — Get draft to confirm"
              : m.blurb
          : "DFlash / DFlash2 / DSpark / LiliCorr — pick a local draft GGUF";
      marks.push(m);
    }

    const byId = new Map<string, BoostMarkParts>();
    for (const m of marks) {
      if (!byId.has(m.id)) byId.set(m.id, m);
    }
    return [...byId.values()].sort(compareBoostRank);
  }, [
    powerMode,
    rawSpecTypes,
    mtpAvailable,
    mtpBakedIn,
    dflashAvailable,
    dflashLibraryReady,
    dflashGettable,
    dflashDraftLabel,
    activeDflashBadge,
    displayBoost,
    compatibleDraftCount,
  ]);

  const boostSliderValue = useMemo(() => {
    if (activeRawSpecType) {
      return parseSpecTypeBoostMark(activeRawSpecType).id;
    }
    if (displayBoost === "ngram" || displayBoost === "mtp" || displayBoost === "dflash") {
      return displayBoost;
    }
    if (powerMode) return displayBoost === "smart" ? "off" : displayBoost;
    return displayBoost === "off" ? "smart" : displayBoost;
  }, [powerMode, displayBoost, activeRawSpecType]);

  // SPEC half of LOADOUT: the Boost slider, rendered inside the rail.
  // Availability is computed once and used by both the slider marks and the picker
  // table, so the two can never disagree about what is selectable.
  const boostRows = boostMarks.map((m) => {
    // NGRAM is universal (zero VRAM); MTP is manual; DFlash allows manual draft picking too.
    const needCap = false;
    const available =
      m.id === "smart" ||
      m.id === "off" ||
      m.id === "ngram" ||
      m.id === "mtp" ||
      m.id === "dflash" ||
      m.id.startsWith("raw:");
    return { m, needCap, available };
  });

  const pickSpec = (id: string) => {
    // One parent apply only — do NOT call onRawSpecType(null) before MTP/DFlash/Off.
    // That used to fire apply(off) then apply(mtp) and the off path often won the race
    // (MTP only worked after Off→MTP; raw types blocked Off).
    const applySpeed = (speed: SpeedBoostId) => {
      if (hero && onAutoSpec) onAutoSpec(speed);
      else onSpeedBoost(speed);
    };
    if (id === "off") {
      applySpeed("off");
      return;
    }
    if (id === "smart") {
      applySpeed("smart");
      return;
    }
    if (id === "ngram" || id === "mtp" || id === "dflash") {
      applySpeed(id);
      return;
    }
    if (id.startsWith("raw:")) {
      onRawSpecType?.(id.slice(4));
      return;
    }
    applySpeed(id as SpeedBoostId);
  };

  const boostCell = showBoost ? (
    <div className="loadout-spec-cell">
            <CockpitSlider
              label=""
              value={boostSliderValue}
              onChange={pickSpec}
              // No above-mark family label: the DRAFT slot in the file row says it once.
              cornerLabel
              options={boostRows.map(({ m, needCap, available }) => ({
                  id: m.id,
                  label: m.label,
                  aboveLabel: m.aboveLabel,
                  blurb: m.blurb,
                  disabled: needCap,
                  badgeColor: m.badgeColor,
                  // Color track mark + under-label only (not above family word)
                  emphasize: Boolean(m.badgeColor) && available && !needCap,
                }))}
            />
          </div>
  ) : null;

  const stripTone: "ngram" | "mtp" | "dflash" | "neutral" =
    displayBoost === "ngram"
      ? "ngram"
      : displayBoost === "mtp"
        ? "mtp"
        : externalDraftBoost
          ? "dflash"
          : "neutral";

  // The strip is SPEC-EXTRA only now: the draft-head status and Change draft moved out
  // (the draft lane is being reworked in the LOADOUT picker work), which is what keeps
  // this row to a single line instead of two lines plus a button.
  const showVioletStrip = showSpecExtra && specDetailParams.length > 0;



  const specExtraValueCount = specDetailParams.reduce(
    (count, param) => count + param.values.length,
    0,
  );
  const showSpecExtraTitle = specDetailParams.length <= 2 && specExtraValueCount <= 8;

  const specExtraInline =
    showSpecExtra && specDetailParams.length > 0 ? (
      <div className="full-auto-cockpit__spec-extra font-mono min-w-0 flex-1">
        {showSpecExtraTitle ? (
          <span className="full-auto-cockpit__spec-extra-title shrink-0">SPEC-EXTRA</span>
        ) : null}
        <div className="full-auto-cockpit__spec-extra-row min-w-0" style={{ flexWrap: "nowrap" }}>
          {specDetailParams.map((p, i) => {
            const rendered = p.values;
            const activeIdx = Math.max(
              0,
              rendered.findIndex((v) => String(v) === String(p.current)),
            );
            return (
              <div
                key={p.key}
                className="full-auto-cockpit__spec-extra-param inline-flex items-center gap-1 min-w-0"
                style={{ flex: "0 0 auto" }}
              >
                {i > 0 ? <span className="full-auto-cockpit__spec-extra-sep" aria-hidden>|</span> : null}
                <span
                  className={`full-auto-cockpit__spec-extra-key shrink-0${
                    p.userAdded ? " full-auto-cockpit__spec-extra-key--custom" : ""
                  }`}
                  title={p.key}
                >
                  {p.label}
                </span>
                <ConfigChipSegment activeIndex={activeIdx} ariaLabel={`${p.key} values`}>
                  {rendered.map((val) => {
                    const selected = String(p.current) === String(val);
                    return (
                      <button
                        key={`${p.key}-${String(val)}`}
                        type="button"
                        data-seg-i={rendered.indexOf(val)}
                        data-selected={selected ? "1" : undefined}
                        onClick={() => p.onChange(val)}
                        className={`config-value-segment__opt value-chip font-mono focus:outline-none ${
                          selected ? "value-chip-active" : ""
                        }`}
                      >
                        {String(val)}
                      </button>
                    );
                  })}
                </ConfigChipSegment>
              </div>
            );
          })}
        </div>
      </div>
    ) : null;

  const violetStrip = showVioletStrip ? (
    <div
      className={`full-auto-cockpit__dflash-get full-auto-cockpit__dflash-get--footer full-auto-cockpit__dflash-get--tone-${stripTone} font-mono min-w-0 flex-1 full-auto-cockpit__dflash-get--spec-extra`}
      style={{ maxWidth: "none", width: "100%", flexWrap: "nowrap", overflowX: "auto" }}
    >
      {specExtraInline}
    </div>
  ) : null;

  const densityClass = hero
    ? "full-auto-cockpit--hero"
    : "full-auto-cockpit--normal";

  const ctxStrip =
    showCtxRail && onCtxChange != null ? (
      <CockpitCtxStrip
        ctxValue={ctxValue}
        ctxDefault={ctxDefault}
        ctxValues={ctxValues}
        ctxStep={ctxStep}
        onCtxChange={onCtxChange}
        ctxPerSlot={ctxPerSlot}
        ctxSlotCount={ctxSlotCount}
        learnedMarks={learnedMarks}
        forecastCurve={forecastCurve}
        forecastFreeGb={forecastFreeGb}
        trainedCtx={trainedCtx}
        onPruneCustom={onPruneCustom}
        onPruneConfig={onPruneConfig}
        standalone={false}
        kvUnified={kvUnified}
        onToggleKvUnified={onToggleKvUnified}
        hideKvControls={hero}
      />
    ) : null;

  const ctxNumeric = Number(ctxValue);
  const ctxLabel = Number.isFinite(ctxNumeric) ? formatCtxChipLabel(ctxNumeric) : null;
  const batchLabel = fullAutoGoalBatchLabel(autoGoal ?? null);
  const batchPhrase = batchLabel
    ? batchLabel === "BALANCE"
      ? "Balanced batch"
      : `${batchLabel.charAt(0)}${batchLabel.slice(1).toLowerCase()} batch`
    : null;
  const workloadLabel = fullAutoWorkloadLabel(autoWorkload ?? null);
  const fitLabel =
    autoFitState === "ready"
      ? "READY"
      : autoFitState === "tight"
        ? "TIGHT"
        : autoFitState === "estimating"
          ? "ESTIMATING"
          : null;
  const autoOutcome = [
    plan.outcome,
    workloadLabel,
    batchPhrase,
    ctxLabel ? `CTX ${ctxLabel}` : null,
    fitLabel,
  ]
    .filter(Boolean)
    .join(" · ");

  const handleReapToggleRec = useCallback(() => {
    if (!reap) return;
    const nextCollect = !reap.state.collectArmed;
    reap.onPatch({
      reap_profile: reap.state.profileRef,
      reap_collect: nextCollect ? "on" : "off",
      ...(nextCollect ? { reap_prune_pct: 0 } : {}),
    });
  }, [reap]);

  const handleReapBrowseImport = useCallback(async () => {
    if (!reap || !modelPath) return;
    try {
      const imported = await pickAndImportReapProfile(modelPath, reap.nLayer, reap.nExpert);
      if (!imported) return;
      reap.onRefresh();
      reap.onPatch({
        reap_profile: imported.path,
        reap_collect: "off",
        reap_prune_pct: reap.state.effectivePrunePct > 0 ? reap.state.effectivePrunePct : 10,
      });
      setReapScanError(null);
    } catch (e) {
      setReapScanError(typeof e === "string" ? e : e instanceof Error ? e.message : String(e));
    }
  }, [reap, modelPath]);

  const handleReapScanDead = useCallback(
    async (saveProfile: boolean) => {
      if (!modelPath || reapScanBusy) return;
      setReapScanBusy(true);
      setReapScanError(null);
      try {
        const rep = await invoke<DeadExpertScanReport>("scan_dead_experts", {
          modelPath,
          saveProfile,
        });
        setReapScanReport(rep);
        if (rep.saved_profile_path && reap) {
          reap.onRefresh();
          reap.onPatch({
            reap_profile: rep.saved_profile_path,
            reap_collect: "off",
          });
        }
      } catch (e) {
        setReapScanError(typeof e === "string" ? e : e instanceof Error ? e.message : String(e));
      } finally {
        setReapScanBusy(false);
      }
    },
    [modelPath, reapScanBusy, reap],
  );

  const handleReapDelete = useCallback(
    async (profilePath: string) => {
      if (!reap) return;
      try {
        await invoke<boolean>("delete_reap_profile", { profilePath });
        if (
          reap.state.activeProfile?.path.toLowerCase() === profilePath.toLowerCase()
        ) {
          reap.onPatch({ reap_profile: "", reap_prune_pct: 0, reap_collect: "off" });
        }
        reap.onRefresh();
      } catch (e) {
        setReapScanError(typeof e === "string" ? e : String(e));
      }
    },
    [reap],
  );

  const reapFileSlot: LoadoutFileSlot | null =
    reap && reap.supported
      ? {
          id: "reap",
          role: "REAP",
          value: reap.state.collectArmed
            ? "REC"
            : reap.state.effectivePrunePct > 0
              ? `-${reap.state.effectivePrunePct}%`
              : reap.state.hasProfile
                ? "READY"
                : "—",
          state: reap.state.collectArmed
            ? "RECORDING"
            : reap.state.effectivePrunePct > 0
              ? reap.state.profileName.toUpperCase()
              : reap.state.compatibleProfiles.length > 0
                ? `PICK · ${reap.state.compatibleProfiles.length}`
                : "EMPTY",
          tone: "reap",
          active: reap.state.effectivePrunePct > 0 || reap.state.collectArmed,
          count: reap.state.compatibleProfiles.length,
          onOpen: () =>
            setPickSlot((prev) => (prev?.role === "reap" ? null : { role: "reap" })),
          onCycle:
            reap.state.compatibleProfiles.length > 1
              ? () => {
                  const list = reap.state.compatibleProfiles;
                  const idx = list.findIndex(
                    (p) =>
                      p.path.toLowerCase() ===
                      (reap.state.activeProfile?.path ?? "").toLowerCase(),
                  );
                  const next = list[(idx + 1) % list.length];
                  if (next) {
                    reap.onPatch({
                      reap_profile: next.path,
                      reap_collect: "off",
                      reap_prune_pct:
                        reap.state.effectivePrunePct > 0 ? reap.state.effectivePrunePct : 10,
                    });
                  }
                }
              : undefined,
        }
      : null;

  const applyAblateAndSync = useCallback(
    (patch: {
      profilePath?: string;
      strength?: number;
      gated?: boolean;
      midLayer?: boolean;
      noDisclaimer?: boolean;
    }) => {
      if (!ablate) return;
      const nextProfile = patch.profilePath ?? ablate.state.profileRef;
      const nextStrength = patch.strength ?? ablate.state.effectiveStrength;
      const nextGated = patch.gated ?? ablate.state.gated;
      const nextMid = patch.midLayer ?? ablate.state.midLayer;
      const nextNoDisc = patch.noDisclaimer ?? ablate.state.noDisclaimer;
      ablate.onPatch({
        ablate_profile: nextProfile,
        ablate_strength: nextStrength,
        ablate_gated: nextGated ? "on" : "off",
        ablate_mid_layer: nextMid ? "on" : "off",
        ablate_no_disclaimer: nextNoDisc ? "on" : "off",
      });
      if (ablate.livePort) {
        void invoke<boolean>("apply_ablate_live", {
          port: ablate.livePort,
          profilePath: nextStrength > 0.01 ? nextProfile : null,
          strength: nextStrength,
          gated: nextGated,
          midLayer: nextMid,
          noDisclaimer: nextNoDisc,
        }).catch((e) => {
          setAblateCalError(typeof e === "string" ? e : e instanceof Error ? e.message : String(e));
        });
      }
    },
    [ablate],
  );

  const handleAblateCalibrate = useCallback(async () => {
    if (!ablate || !modelPath || !ablate.livePort || ablateCalBusy) return;
    setAblateCalBusy(true);
    setAblateCalError(null);
    setAblateCalResult(null);
    setAblateCalProgress({
      stage: "init",
      done: 0,
      total: 88,
      pct: 1,
      message: "Starting 3-pass Refusal + Disclaimer + Thinking-Guard calibration…",
    });
    try {
      const res = await invoke<AblateCalibrateResult>("calibrate_ablate_profile", {
        port: ablate.livePort,
        modelPath,
        profileName: "uncensored",
        includeDisclaimerPass: true,
      });
      setAblateCalResult(res);
      ablate.onRefresh();
      ablate.onPatch({
        ablate_profile: res.profile.path,
        ablate_strength: 1.2,
        ablate_gated: "on",
        ablate_mid_layer: "on",
        ablate_no_disclaimer: res.profile.has_disclaimer_killer ? "on" : "off",
      });
    } catch (e) {
      setAblateCalError(typeof e === "string" ? e : e instanceof Error ? e.message : String(e));
    } finally {
      setAblateCalBusy(false);
    }
  }, [ablate, modelPath, ablateCalBusy]);

  const handleAblateBrowseImport = useCallback(async () => {
    if (!ablate || !modelPath) return;
    try {
      const imported = await pickAndImportAblateProfile(
        modelPath,
        ablate.nLayer,
        ablate.nEmbd,
        ablate.nStream,
      );
      if (!imported) return;
      ablate.onRefresh();
      applyAblateAndSync({
        profilePath: imported.path,
        strength: ablate.state.effectiveStrength > 0.01 ? ablate.state.effectiveStrength : 1.2,
        noDisclaimer: imported.has_disclaimer_killer,
      });
      setAblateCalError(null);
    } catch (e) {
      setAblateCalError(typeof e === "string" ? e : e instanceof Error ? e.message : String(e));
    }
  }, [ablate, modelPath, applyAblateAndSync]);

  const handleAblateDelete = useCallback(
    async (profilePath: string) => {
      if (!ablate) return;
      try {
        await invoke<boolean>("delete_ablate_profile", { profilePath });
        if (ablate.state.activeProfile?.path.toLowerCase() === profilePath.toLowerCase()) {
          applyAblateAndSync({ profilePath: "", strength: 0 });
        }
        ablate.onRefresh();
      } catch (e) {
        setAblateCalError(typeof e === "string" ? e : String(e));
      }
    },
    [ablate, applyAblateAndSync],
  );

  const ablateFileSlot: LoadoutFileSlot | null =
    ablate && ablate.supported
      ? {
          id: "ablate",
          role: "ABLATE",
          value: ablateCalBusy
            ? `${ablateCalProgress?.pct ?? 0}%`
            : ablate.state.effectiveStrength > 0.01
              ? formatAblateStrength(ablate.state.effectiveStrength)
              : ablate.state.hasProfile
                ? "READY"
                : "—",
          state: ablateCalBusy
            ? "CALIBRATING"
            : ablate.state.effectiveStrength > 0.01
              ? ablate.livePort
                ? "LIVE"
                : ablate.state.noDisclaimer && ablate.state.activeProfile?.has_disclaimer_killer
                  ? "NO-DISC"
                  : ablate.state.profileName.toUpperCase()
              : ablate.state.compatibleProfiles.length > 0
                ? `PICK · ${ablate.state.compatibleProfiles.length}`
                : ablate.livePort
                  ? "CALIBRATE"
                  : "EMPTY",
          tone: "ablate",
          active: ablate.state.effectiveStrength > 0.01 || ablateCalBusy,
          count: ablate.state.compatibleProfiles.length,
          onOpen: () =>
            setPickSlot((prev) => (prev?.role === "ablate" ? null : { role: "ablate" })),
          onCycle:
            ablate.state.compatibleProfiles.length > 1
              ? () => {
                  const list = ablate.state.compatibleProfiles;
                  const idx = list.findIndex(
                    (p) =>
                      p.path.toLowerCase() ===
                      (ablate.state.activeProfile?.path ?? "").toLowerCase(),
                  );
                  const next = list[(idx + 1) % list.length];
                  if (next) {
                    applyAblateAndSync({
                      profilePath: next.path,
                      strength:
                        ablate.state.effectiveStrength > 0.01
                          ? ablate.state.effectiveStrength
                          : 1.2,
                      noDisclaimer: next.has_disclaimer_killer,
                    });
                  }
                }
              : undefined,
        }
      : null;

  const loadoutRail = (
    <LoadoutRail
      specSlot={boostCell}
      slots={[
        ...(draftFileSlot ? [draftFileSlot] : []),
        ...companionSlots(
          companionReport,
          (role) => setPickSlot({ role }),
          (role, candidate, isDefaultAuto) => {
            if (isDefaultAuto) void clearCompanion(role);
            else void setCompanion(role, candidate.path);
          },
        ),
        ...(reapFileSlot ? [reapFileSlot] : []),
        ...(ablateFileSlot ? [ablateFileSlot] : []),
      ]}
      busy={companionBusy}
    />
  );

  const ablateStrip =
    ablate &&
    ablate.supported &&
    (ablate.state.effectiveStrength > 0.01 ||
      ablateCalBusy ||
      Boolean(ablateCalResult) ||
      (Boolean(ablate.livePort) && ablate.state.hasProfile)) ? (
      <AblateExtraStrip
        ablateState={ablate.state}
        livePort={ablate.livePort}
        calBusy={ablateCalBusy}
        calProgress={ablateCalProgress}
        onSetStrength={(strength) => applyAblateAndSync({ strength })}
        onToggleNoDisclaimer={() =>
          applyAblateAndSync({ noDisclaimer: !ablate.state.noDisclaimer })
        }
        onToggleGated={() => applyAblateAndSync({ gated: !ablate.state.gated })}
        onToggleMidLayer={() => applyAblateAndSync({ midLayer: !ablate.state.midLayer })}
        onCalibrate={() => void handleAblateCalibrate()}
        onBrowseImport={() => void handleAblateBrowseImport()}
        onOpenPicker={() => setPickSlot({ role: "ablate" })}
      />
    ) : null;

  const reapStrip =
    reap &&
    reap.supported &&
    (reap.state.effectivePrunePct > 0 || reap.state.collectArmed || Boolean(reapScanReport)) ? (
      <ReapExtraStrip
        totalExperts={reap.nExpert}
        reapState={reap.state}
        reapSavedGb={reap.savedGb}
        scanBusy={reapScanBusy}
        scanReport={reapScanReport}
        onSetPrunePct={(pct) =>
          reap.onPatch({
            reap_profile: reap.state.profileRef,
            reap_prune_pct: pct,
            reap_collect: "off",
          })
        }
        onToggleRec={handleReapToggleRec}
        onScanDead={(save) => void handleReapScanDead(save)}
        onBrowseImport={() => void handleReapBrowseImport()}
        onOpenPicker={() => setPickSlot({ role: "reap" })}
      />
    ) : null;

  const loadoutPicker =
    pickSlot?.role === "reap" && reap && modelPath ? (
      <ReapPickerPanel
        modelPath={modelPath}
        nLayer={reap.nLayer}
        nExpert={reap.nExpert}
        profiles={reap.profiles}
        reapState={reap.state}
        scanBusy={reapScanBusy}
        scanReport={reapScanReport}
        scanError={reapScanError}
        onSelectProfile={(profilePath) =>
          reap.onPatch({
            reap_profile: profilePath,
            reap_collect: "off",
            reap_prune_pct: reap.state.effectivePrunePct > 0 ? reap.state.effectivePrunePct : 10,
          })
        }
        onClear={() =>
          reap.onPatch({
            reap_prune_pct: 0,
            reap_collect: "off",
          })
        }
        onToggleRec={handleReapToggleRec}
        onBrowseImport={() => void handleReapBrowseImport()}
        onScanDead={(save) => void handleReapScanDead(save)}
        onDeleteProfile={(p) => void handleReapDelete(p)}
        onClose={() => setPickSlot(null)}
      />
    ) : pickSlot?.role === "ablate" && ablate && modelPath ? (
      <AblatePickerPanel
        nLayer={ablate.nLayer}
        nEmbd={ablate.nEmbd}
        nStream={ablate.nStream}
        profiles={ablate.profiles}
        ablateState={ablate.state}
        livePort={ablate.livePort}
        calBusy={ablateCalBusy}
        calProgress={ablateCalProgress}
        calResult={ablateCalResult}
        calError={ablateCalError}
        onSelectProfile={(profilePath) => {
          const picked = ablate.profiles.find(
            (p) => p.path.toLowerCase() === profilePath.toLowerCase(),
          );
          applyAblateAndSync({
            profilePath,
            strength:
              ablate.state.effectiveStrength > 0.01 ? ablate.state.effectiveStrength : 1.2,
            noDisclaimer: picked ? picked.has_disclaimer_killer : ablate.state.noDisclaimer,
          });
        }}
        onClear={() => applyAblateAndSync({ strength: 0 })}
        onCalibrate={() => void handleAblateCalibrate()}
        onBrowseImport={() => void handleAblateBrowseImport()}
        onDeleteProfile={(p) => void handleAblateDelete(p)}
        onClose={() => setPickSlot(null)}
      />
    ) : pickSlot && pickSlot.role !== "reap" && pickSlot.role !== "ablate" && (companionReport || pickSlot.role === null) ? (
      <LoadoutPicker
        key={`${modelPath ?? ""}:${pickSlot.role ?? "draft"}`}
        title={
          pickSlot.role === null
            ? "DRAFT"
            : pickSlot.role === "mmproj"
              ? "MMPROJ"
              : "ENGRAM"
        }
        role={pickSlot.role}
        slot={
          pickSlot.role === null || !companionReport
            ? null
            : pickSlot.role === "mmproj"
              ? companionReport.mmproj
              : companionReport.engram
        }
        localRows={
          pickSlot.role === null
            ? specFileRows.map((row) => {
                // meta is a free-form "author · quant · size" line — pick the parts
                // by shape so a missing author cannot shift the columns.
                const parts = (row.meta ?? "")
                  .split("·")
                  .map((s) => s.trim())
                  .filter(Boolean);
                return {
                  key: row.id,
                  quant:
                    row.quant
                    ?? parts.find((p) => /^(Q\d|IQ\d|BF16|F16|F8|FP8|MXFP|NVFP|Q8)/i.test(p))
                    ?? "—",
                  size: parts.find((p) => /(GB|MB|KB)$/i.test(p)) ?? "—",
                  name: row.title,
                  compatible: row.compatible,
                  // Exact variant badge from catalog/header (DFLASH / DFLASH2 / DSPARK / LILICORR / MTP).
                  tag:
                    row.variantTag
                    ?? parts.find((p) => /^(DFLASH2?|DSPARK|LILICORR|MTP)$/i.test(p))?.toUpperCase()
                    ?? (/dspark/i.test(row.title)
                      ? "DSPARK"
                      : /lilicorr/i.test(row.title)
                        ? "LILICORR"
                        : /dflash[-_.\s]?2/i.test(row.title)
                          ? "DFLASH2"
                          : /dflash/i.test(row.title)
                            ? "DFLASH"
                            : /mtp/i.test(row.title)
                              ? "MTP"
                              : undefined),
                  // The landed head is the one that will launch: mark it.
                  active: Boolean(draftHeadPath) && row.id === draftHeadPath,
                  onPick: () => {
                    onPickSpecFile?.(row.id);
                    setPickSlot(null);
                  },
                };
              })
            : undefined
        }
        modelHubId={modelHubId}
        laneKind={
          displayBoost === "mtp" || displayBoost === "dflash"
            ? displayBoost
            : null
        }
        onPickDraftFile={(item) => {
          onPickRepoDraft?.(item);
          setPickSlot(null);
        }}
        modelPath={modelPath ?? ""}
        onAttach={(role, path) => void setCompanion(role, path)}
        onClear={(role) => void clearCompanion(role)}
        onDownloaded={() => void reloadCompanions()}
        onClose={() => setPickSlot(null)}
      />
    ) : null;

  return (
    <div
      className={`full-auto-cockpit ${densityClass} ${className}`}
      data-ctx-dock={showCtxRail ? "in" : "above"}
    >
      {/* Title left · ESSENTIALS/FULL · soft note · flags */}
      <div className="full-auto-cockpit__header full-auto-cockpit__header--minimal">
        <span className="full-auto-cockpit__title font-mono tracking-[0.16em] uppercase shrink-0">
          {hero ? "Autopilot" : "Assisted cockpit"}
        </span>
        {!hero && configViewSlot ? (
          <span className="shrink-0">{configViewSlot}</span>
        ) : null}
        {hero ? (
          <span className="full-auto-cockpit__status-note font-mono min-w-0 truncate" title={autoOutcome}>
            {autoOutcome}
          </span>
        ) : plan.softNote ? (
          <span className="full-auto-cockpit__status-note font-mono min-w-0 truncate" title={plan.softNote}>
            {plan.softNote}
          </span>
        ) : null}
        <div className="full-auto-cockpit__header-right flex items-center gap-1.5 min-w-0 ml-auto shrink-0">
          <CockpitFlagToolbar
            flags={
              hero
                ? [
                    ...(showThink
                      ? [
                          {
                            key: "think",
                            label: "THINK",
                            title: "Toggle reasoning / thinking budget",
                            values: ["on", "off"],
                            current: think === "off" || think === "0" ? "off" : "on",
                            onChange: (v: string) => onThink(v === "off" ? "off" : "on"),
                          },
                        ]
                      : []),
                    ...flagToggles.filter((f) => f.key !== "flash_attn"),
                  ]
                : flagToggles
            }
          />
        </div>
      </div>

      {hero && onAutoGoal ? (
        <div className="full-auto-cockpit__body space-y-2">
          {ctxStrip}
          <div className="full-auto-cockpit__loadout-block">
            <div className="full-auto-cockpit__grid-stack">
              <FullAutoGoalRail
                goal={autoGoal ?? null}
                workload={autoWorkload ?? null}
                hero
                fitState={autoFitState}
                fixing={autoFixing}
                onGoal={onAutoGoal}
                onWorkload={onAutoWorkload ?? (() => {})}
                modelDefaultsAvailable={modelDefaultsAvailable}
                modelDefaultsActive={modelDefaultsActive}
                onModelDefaults={onModelDefaults}
                onFix={onAutoFix}
                onTakeControl={onTakeControl}
              />
              {loadoutRail}
              {loadoutPicker}
            </div>
            {violetStrip ? (
              <div className="full-auto-cockpit__footer full-auto-cockpit__footer--actions">
                {violetStrip}
              </div>
            ) : null}
            {reapStrip ? (
              <div className="full-auto-cockpit__footer full-auto-cockpit__footer--actions">
                {reapStrip}
              </div>
            ) : null}
            {ablateStrip ? (
              <div className="full-auto-cockpit__footer full-auto-cockpit__footer--actions">
                {ablateStrip}
              </div>
            ) : null}
          </div>
        </div>
      ) : null}

      {!(hero && onAutoGoal) ? (
        <>
          <div className="full-auto-cockpit__body space-y-2">
        {ctxStrip}

        <div className="full-auto-cockpit__loadout-block">
        <div className="full-auto-cockpit__grid-stack">
        <div className="full-auto-cockpit__grid">
          {showMemory && memoryOptions.length > 0 && (
          <div className="full-auto-cockpit__grid-cell">
            <CockpitSlider
              label="Memory"
              cornerLabel
              value={
                memoryOptions.some((o) => o.id === brains)
                  ? brains
                  : memoryOptions[0]?.id ?? brains
              }
              onChange={onBrains}
              options={memoryOptions.map((o) => ({
                id: o.id,
                label: o.label,
                blurb: o.blurb,
                custom: o.custom,
                // The real value lives above the name, tiny and faint: a right-hand badge
                // re-flowed the whole track every time the value changed length.
                aboveLabel: o.kvQuant,
                aboveRaw: true,
              }))}
            />
          </div>
          )}
          {showAgents && agentOptions.length > 0 && (
          <div className="full-auto-cockpit__grid-cell">
            <CockpitSlider
              label="Agents"
              cornerLabel
              value={codingMode}
              onChange={onCodingMode}
              options={agentOptions.map((o) => ({
                id: o.id,
                label: o.label,
                blurb: o.blurb,
                custom: o.custom,
                // Parallel count above the name, same as MEMORY's kv value: a right-hand
                // badge re-flowed the track when the number gained a digit.
                aboveLabel: `x${o.parallel}`,
                aboveRaw: true,
              }))}
            />
          </div>
          )}

          {batchSlot ? (
          <div className="full-auto-cockpit__grid-cell full-auto-cockpit__grid-cell--batch">
            {batchSlot}
          </div>
          ) : null}
          {showThink && (
          <div className="full-auto-cockpit__grid-cell">
            <CockpitSlider
              label="Think budget"
              cornerLabel
              value={think}
              onChange={onThink}
              options={thinkOptions.map((o) => ({
                id: o.id,
                label: o.label,
                blurb: o.blurb,
              }))}
            />
          </div>
          )}
        </div>

        {loadoutRail}
        {loadoutPicker}
        </div>

        {/* SPEC-EXTRA / draft & REAP strips hug the SPEC/SWAPS rail directly (no divider). */}
        {violetStrip ? (
          <div className="full-auto-cockpit__footer full-auto-cockpit__footer--actions">
            {violetStrip}
          </div>
        ) : null}
        {reapStrip ? (
          <div className="full-auto-cockpit__footer full-auto-cockpit__footer--actions">
            {reapStrip}
          </div>
        ) : null}
        {ablateStrip ? (
          <div className="full-auto-cockpit__footer full-auto-cockpit__footer--actions">
            {ablateStrip}
          </div>
        ) : null}
        </div>

        {instrumentSlot ? (
          <div className="full-auto-cockpit__instruments">{instrumentSlot}</div>
        ) : null}



      </div>
        </>
      ) : null}
    </div>
  );
}
