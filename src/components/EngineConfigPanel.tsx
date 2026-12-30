// Model-specific parameter configuration and launch control.

import { useState, useCallback, useEffect, useLayoutEffect, useMemo, useRef } from "react";
import {
  eligibleAutoSplitIndices,
  formatDeviceSelection,
  parseDeviceSelection,
  reconcileDeviceOnSplitChange,
  toggleDeviceSelection,
} from "../lib/gpuSelection";
import { createPortal } from "react-dom";
import { deniedKnobRule, useEngineDenials } from "../hooks/useEngineDenials";
import type { ConfigViewMode, ModelEntry, EngineConfig, GpuInfo, UserEditedTemplateParam, ProviderConfig, ProviderTemplate, StackEntry, SystemInfo } from "../lib/types";
import { DEFAULT_PROVIDER_ID, isProfileBuilt, profileEnvLookup } from "../lib/types";
import {
  KEYS,
  binaryProfileKey,
  engineAliasKey,
  normalizeModelPathKey,
  loadExcludedAutoSplitGpus,
  saveExcludedAutoSplitGpus,
  loadFullAutoGoal,
  loadFullAutoSpecOverride,
  loadUiDensity,
  normalizeUiGroup,
  saveFullAutoGoal,
  saveFullAutoSpecOverride,
  saveLaunchDockCollapsed,
  paramUiGroup,
  readJsonStorage,
  readStorage,
  removeStorage,
  resolveGroupOrder,
  loadForecastTwoPoint,
  loadCatalogEndpointsAbCompare,
  loadCatalogEndpointsAutoHarness,
  writeJsonStorage,
  writeStorage,
} from "../lib/storage";
import {
  filterParamValuesForConfigView,
  isEssentialParam,
} from "../lib/launchProfile";
import ConfigViewToggle from "./ConfigViewToggle";
import type { WorkspaceLayoutState } from "../hooks/useWorkspaceLayout";
import EngineBoostSection from "./EngineBoostSection";
import IncompleteEngramAttach from "./IncompleteEngramAttach";
import EngineProviderProfileBar from "./EngineProviderProfileBar";
import CockpitCtxStrip from "./CockpitCtxStrip";
import {
  FULL_AUTO_COLLAPSE_GROUPS,
} from "../lib/multiAgentBooster";
import {
  CATALOG_BLOCKED_PARAM_KEYS,
  ENGINE_ONLY_PARAM_KEYS,
  SPEC_PROFILE_GROUP_SET,
  USER_ADDED_UI_GROUP,
  isCockpitOwnedParam,
  isDedicatedSurfaceParam,
  isPanelChromeParam,
} from "../lib/paramSurface";
import {
  isCustomTemplateType,
  providerHasParamKey,
  shouldSoftLaunchOnForecast,
} from "../lib/customProvider";
import { useLaunchMode } from "../hooks/useLaunchMode";
import { useCockpit } from "../hooks/useCockpit";
import { useSpecDraft } from "../hooks/useSpecDraft";
import {
  type LaunchSeat,
  boostMethodFromSeat,
  captureSeatFromPanel,
  isCapturableParamKey,
  normalizeModelPath,
  orderSeatsForLaunch,
  resolveLaunchPlan,
  resolveSeatLaunchPort,
} from "../lib/launchPlan";
import { getLaunchPolicy, resolveLaunchPolicyId } from "../lib/launchPolicy";
import { fullAutoSingleDeviceLabel } from "../lib/fullAutoGpuPick";
import { computeGpuAvailableList } from "../services/vram/shared";
import {
  FULL_AUTO_GOALS,
  FULL_AUTO_WORKLOADS,
  canFitSingleGpuForFastest,
  detectSamplerTask,
  modelSamplerFrom,
  modelSamplerFromShape,
  pickAgentsModeForVram,
  pickSafeAutopilotCtx,
  type FullAutoGoal,
  type FullAutoWorkload,
} from "../lib/fullAutoGoals";
import { resolveFullAutoDecision } from "../lib/fullAutoContract";
import { applySpecBoostProfiles } from "../lib/applySpecBoost";
import type { SpeedBoostId } from "../lib/multiAgentBooster";
import ParamCatalogSearch from "./ParamCatalogSearch";
import {
  catalogEntryToParam,
  isCatalogEntryAlreadyActive,
  type RawCatalogEntry,
} from "../lib/catalog";
import PreflightStrip from "./PreflightStrip";
import { CockpitInstruments } from "./CockpitInstruments";
import { resolveExpertUsedOverride } from "../lib/moeActiveExperts";
import {
  inspectReapSupport,
  resolveReapState,
  type ReapProfileSummary,
} from "../lib/reapProfile";
import type { ReapSwapBundle } from "./ReapSwapControls";
import {
  inspectAblateSupport,
  resolveAblateState,
  type AblateProfileSummary,
} from "../lib/ablateProfile";
import type { AblateSwapBundle } from "./AblateSwapControls";
import { startForecastCurveRun } from "../lib/forecastCurveRun";
import BatchRangeSlider from "./BatchRangeSlider";
import serviceBayStyles from "./ServiceBay.module.css";
import {
  COMPAT_KEYS,
  SAMPLER_KEYS,
  countTuned,
  isParamTuned,
  templateParallelOptionsForProvider,
  throughputPair,
  visibleParamValuesOf,
} from "../lib/engineSurfaces";
import { useLaunchDockRailResize } from "../hooks/useCatalogSplitResize";
import { useFusionDisplayMode } from "../hooks/useFusionDisplayMode";
import HwMonitor, { hwMonitorStyles } from "./hw/HwMonitor";
import {
  dispatchAppEvent,
  EVENTS,
  type CatalogEndpointEditDetail,
  type CatalogLaunchEndpointsDetail,
} from "../lib/events";
import { loadCatalogSets } from "../lib/catalogQuickAccess";
import {
  loadEndpointBag,
  saveEndpointBag,
  type EndpointBag,
} from "../lib/endpointBags";

import { errorMessage } from "../lib/blackwellError";
import {
  type DraftRole,
  type ScoredDraft,
  type SpecCapability,
  defaultSpecTypeForMain,
  draftRoleForSpecType,
  findScoredDraftCandidates,
  hasBakedMtp,
  isExternalDraftOnly,
  isLaunchableMain,
  isValidGgufDraftPath,
  isSpecTypeValidForMain,
  isAttachmentModel,
  loadModelSpecOverride,
  resolveExternalDraftPath,
  resolveDraftPathLabel,
  isSpecDecodingGroupActive,
} from "../lib/specDraft";
import { modelSizeBytes } from "../lib/modelSize";
import {
  type SpecBoostMethod,
  SPEC_PROFILE_MTP,
  SPEC_PROFILE_DFLASH,
  DFLASH_DRAFT_MODEL,
  MTP_DRAFT_MODEL,
  activeBoostMethodFromParams,
  cliSpecTypeForMethod,
  specShareFields,
} from "../lib/specProfiles";
import { cliTypeForMethod, normalizeDraftPath } from "../lib/spec/adapters";
import { DEFAULT_BINARY_PROFILE, ENV_META, ENV_ORDER, normalizeBinaryProfile, type Env } from "../lib/foundry_constants";
import { invoke } from "@tauri-apps/api/core";
import EngineGpuForecast from "./EngineGpuForecast";
import {
  renderParamRow,
  renderParamGroup,
  deriveParamGroups,
  resolveParallelSlots,
  SPEC_DECODING_GROUP,
  type ParamGroupMeta,
  type ParamGroupsCtx,
} from "./EngineParamGroups";
import WelcomeAnimation from "./onboarding/WelcomeAnimation";
import SetupGuideDisplay from "./onboarding/SetupGuideDisplay";
import LibraryEmptyState from "./LibraryEmptyState";
import RunningEnginesPanel from "./RunningEnginesPanel";
import EngineLaunchDock from "./EngineLaunchDock";
import { formatTokenLabel } from "../lib/sliderParamUtils";
import {
  resolveDraftSizeMib,
  useScenarioEvaluator,
  validDraftForForecast,
} from "../hooks/useScenarioEvaluator";
import type { SetupGuideState } from "../hooks/useSetupGuide";
import { useConfigResolver } from "../hooks/useConfigResolver";
import { useDisplayTexture } from "../context/DisplayTextureContext";
import { useTheme } from "../context/ThemeContext";

import { useFoundry } from "../hooks/useFoundry";
import { isDevBuild } from "../lib/build";
import {
  defaultBackendSamplingForProfile,
  factoryDefaultsFromParams,
} from "../lib/buildLaunchConfig";
import { removeConfigEditorDefault } from "../lib/launchProfiles";
import { buildLaunchFullConfig } from "../lib/buildLaunchFullConfig";
import { resolveLaunchChromePolicy } from "../lib/launchChromePolicy";
import { committedSlotsFromStack } from "../services/vram/shared";
import { useGpuIdleBaseline } from "../hooks/useGpuIdleBaseline";
import { useGpuCalibration } from "../hooks/useGpuCalibration";
import { useLayerPlan } from "../hooks/useLayerPlan";
import { formatTensorSplit } from "../lib/vramLayerPlan";
import { needsAutoLayerSplit } from "../lib/autoVramLaunch";
import { formatShareHwTopo, type FusionShareLaunchConfig } from "../lib/fusionShareCapture";



type EnvProfile = Env;

function onboardingDisplayClasses(setupGuide: SetupGuideState): {
  area: string;
  frame: string;
} {
  const areaBase = "industrial-display-area flex flex-col min-h-0";
  const frameBase = "industrial-display-frame relative";
  if (!setupGuide.active) {
    return {
      area: `${areaBase} flex-shrink-0`,
      frame: `${frameBase} flex-shrink-0`,
    };
  }
  if (setupGuide.showWelcome) {
    return {
      area: `${areaBase} industrial-display-area--welcome`,
      frame: `${frameBase} industrial-display-frame--welcome`,
    };
  }
  return {
    area: `${areaBase} flex-shrink-0`,
    frame: `${frameBase} flex-shrink-0 industrial-display-frame--setup`,
  };
}


function isSplitModeActive(split: unknown): boolean {
  const mode = String(split ?? "none").trim();
  return mode.length > 0 && mode.toUpperCase() !== "NONE";
}

function pickBestBinaryProfile(provider: ProviderConfig | undefined): EnvProfile {
  if (!provider) return DEFAULT_BINARY_PROFILE;
  const available = ENV_ORDER.filter((p) => isProfileBuilt(provider, p));
  if (available.length === 0) return DEFAULT_BINARY_PROFILE;
  if (available.includes(DEFAULT_BINARY_PROFILE)) return DEFAULT_BINARY_PROFILE;
  return available[0];
}

const PROFILE_COLORS: Record<string, string> = {
  cyan:     "#00e5ff",
  amber:    "#FFB800",
  "nv-green": "#76B900",
};

function isSpecDecodingActive(params: UserEditedTemplateParam[]): boolean {
  return isSpecDecodingGroupActive(params);
}




function collectActiveAliases(stack: StackEntry[]): Set<string> {
  const used = new Set<string>();
  for (const s of stack) {
    if (s.status === "RUNNING" || s.status === "LOADING") {
      if (s.alias) used.add(s.alias);
    }
  }
  return used;
}

function nextEngineAlias(stack: StackEntry[]): string {
  const used = collectActiveAliases(stack);
  for (let i = 1; i <= 64; i++) {
    const candidate = `ENGINE_${i}`;
    if (!used.has(candidate)) return candidate;
  }
  return "ENGINE_1";
}

function resolveUniqueAlias(
  requested: string,
  stack: StackEntry[],
  extraUsed?: Iterable<string>,
): string {
  const used = collectActiveAliases(stack);
  if (extraUsed) {
    for (const alias of extraUsed) {
      if (alias) used.add(alias);
    }
  }
  if (!used.has(requested)) return requested;
  let suffix = 2;
  while (used.has(`${requested}_${suffix}`)) suffix++;
  return `${requested}_${suffix}`;
}

function isAutoEngineAlias(name: string): boolean {
  return /^ENGINE_\d+$/i.test(name.trim());
}

/** Commit alias field: empty or auto ENGINE_N → default naming; anything else → user custom. */
function resolveAliasCommit(
  trimmed: string,
  wasUserSet: boolean,
  autoAlias: string,
): { userSet: boolean; committed: string } {
  if (!trimmed) {
    return { userSet: false, committed: "" };
  }
  if (!wasUserSet && (trimmed === autoAlias || isAutoEngineAlias(trimmed))) {
    return { userSet: false, committed: "" };
  }
  return { userSet: true, committed: trimmed };
}

interface EngineConfigPanelProps {
  model: ModelEntry | null;
  gpus: GpuInfo[];
  providers?: ProviderConfig[];
  committedVramMib: number;
  systemInfo?: SystemInfo | null;
  stack: StackEntry[];
  onLaunch: (config: EngineConfig) => Promise<StackEntry>;
  isModelRunning?: boolean;
  activeEngineAlias?: string;
  activeEnginePort?: number;
  selectedSlotIdx?: number | null; // Slot index for Fusion overlay
  supportsFusion?: boolean;
  models?: ModelEntry[]; // Full model list for running engines panel
  onSelectEngine?: (slotIdx: number) => void; // Callback to select a running engine
  setupGuide: SetupGuideState;
  workspaceLayout: WorkspaceLayoutState;
  visible?: boolean;
}

export default function EngineConfigPanel(props: EngineConfigPanelProps) {
  const {
    model,
    gpus,
    providers: externalProviders,
    committedVramMib,
    systemInfo,
    stack,
    onLaunch,
    isModelRunning,
    activeEngineAlias,
    activeEnginePort,
    selectedSlotIdx,
    supportsFusion = true,
    models,
    onSelectEngine,
    setupGuide,
    workspaceLayout,
    visible = true,
  } = props;
  const { buildProgress } = useFoundry();
  // Catalog keeps a copy of providers from App — refresh directly so profile chips match Config after Foundry builds.
  const [resolvedProviders, setResolvedProviders] = useState<ProviderConfig[]>(externalProviders ?? []);

  useEffect(() => {
    if (externalProviders && externalProviders.length > 0) {
      setResolvedProviders(externalProviders);
    }
  }, [externalProviders]);

  useEffect(() => {
    const refreshProviders = () => {
      invoke<ProviderConfig[]>("list_providers")
        .then((data) => { if (data.length > 0) setResolvedProviders(data); })
        .catch(() => {});
    };
    refreshProviders();
    window.addEventListener(EVENTS.reloadProviders, refreshProviders);
    return () => {
      window.removeEventListener(EVENTS.reloadProviders, refreshProviders);
    };
  }, []);

  // ── State ───────────────────────────────────────────────────────────────

  const [userEditedParams, setUserEditedParams] = useState<UserEditedTemplateParam[]>(() => {
    if (!model || !externalProviders?.length) return [];
    const backendType =
      readStorage(KEYS.lastProvider) || model.backend_type || DEFAULT_PROVIDER_ID;
    const prov = externalProviders.find((p) => p.id === backendType);
    return prov?.userEditedTemplateParams ?? [];
  });
  const [selectedProvider, setSelectedProvider] = useState<string | null>(() => {
    return readStorage(KEYS.lastProvider);
  });
  const [testFlags, setTestFlags] = useState(() => {
    return readStorage(KEYS.testFlags) || "";
  });
  const [testFlagsEnabled, setTestFlagsEnabled] = useState(() => {
    return readStorage(KEYS.testFlagsOn) === "1";
  });

  // Test flags mode: "add" (append to config) or "replace" (bypass all params)
  const [testFlagsMode, setTestFlagsMode] = useState<"add" | "replace">(() => {
    return readStorage(KEYS.testFlagsMode) === "replace" ? "replace" : "add";
  });
  const [customFlagsEditorOpen, setCustomFlagsEditorOpen] = useState(false);
  const [customFlagsDraft, setCustomFlagsDraft] = useState("");
  const [customFlagsPopoverPos, setCustomFlagsPopoverPos] = useState({
    top: 0,
    left: 0,
    right: 0,
    width: 0,
    placement: "above" as "above" | "below" | "rail-left",
    maxHeight: 140,
  });
  const customFlagsAnchorRef = useRef<HTMLDivElement>(null);
  const customFlagsPopoverRef = useRef<HTMLDivElement>(null);
  const [replaceLaunchConfirmOpen, setReplaceLaunchConfirmOpen] = useState(false);

  const [aliasInput, setAliasInput] = useState<string>("");
  const [aliasIsUserSet, setAliasIsUserSet] = useState(false);
  const [aliasFocused, setAliasFocused] = useState(false);
  const aliasInitializedRef = useRef<{ modelPath: string; done: boolean }>({ modelPath: "", done: false });
  const lastLaunchAtRef = useRef(0);
  const [launchAck, setLaunchAck] = useState(false);
  const [nsysProfileArmed, setNsysProfileArmed] = useState(false);
  const launchAckTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const [selectedBinaryProfile, setSelectedBinaryProfile] = useState<EnvProfile>(() => {
    const provId = readStorage(KEYS.lastProvider) || DEFAULT_PROVIDER_ID;
    return normalizeBinaryProfile(readStorage(binaryProfileKey(provId)));
  });

  // NVIDIA driver version for profile compatibility indicators (fetched once)
  const [driverVersion, setDriverVersion] = useState<string | null>(null);

  useEffect(() => {
    let mounted = true;
    (async () => {
      try {
        const v = await invoke<string | null>("get_nvidia_driver_version");
        if (mounted) setDriverVersion(v ?? null);
      } catch {
        if (mounted) setDriverVersion(null);
      }
    })();
    return () => { mounted = false; };
  }, []);

  useEffect(() => {
    if (!isDevBuild()) return;
    void invoke<{ armed?: boolean }>("nsys_profile_status")
      .then((s) => setNsysProfileArmed(Boolean(s.armed)))
      .catch(() => {});
  }, []);

  const [showEngineCatalogSearch, setShowEngineCatalogSearch] = useState(false);
  /** Catalog endpoint being tuned: the panel holds its knobs until SAVE/CANCEL. */
  const [endpointEdit, setEndpointEdit] = useState<{
    endpointId: string;
    role: "brain" | "worker";
    setIndex: number;
    modelPath: string;
    applied: boolean;
  } | null>(null);
  /** Blocks config reload / Boost re-snap while an endpoint bag is hydrating. */
  const endpointHydrateLockRef = useRef(false);
  const [uiDensityCompact, setUiDensityCompact] = useState(
    () => loadUiDensity() === "compact",
  );
  const {
    ctxCockpitDock,
    effectiveLaunchDockPosition: launchDockPosition,
    hwMonitorOpen,
    hwMonitorDock,
    applyHwPlacement,
    enginesInRail,
    showLaunchRail,
    hwInRail,
    hwBelowDisplay,
    showRightColumn,
    showEnginesBelowVram,
  } = workspaceLayout;
  // Collapse removed from chrome (lost custom flags for little height). Always expanded.
  const [launchDockCollapsed, setLaunchDockCollapsed] = useState(false);
  const fusionDisplay = useFusionDisplayMode(selectedSlotIdx, stack);

  const toggleHwMonitor = useCallback(() => {
    applyHwPlacement(!hwMonitorOpen, hwMonitorDock);
  }, [applyHwPlacement, hwMonitorOpen, hwMonitorDock]);

  // Focus HUD: right rail is hidden, so keep HW monitor docked below when open.
  useEffect(() => {
    if (!fusionDisplay.monitorFocus) return;
    if (hwMonitorOpen && hwMonitorDock !== "below") {
      applyHwPlacement(true, "below");
    }
  }, [fusionDisplay.monitorFocus, hwMonitorOpen, hwMonitorDock, applyHwPlacement]);
  const hasRunningEnginesForEject = useMemo(
    () => stack.some((s) => s.status === "RUNNING" || s.status === "LOADING"),
    [stack],
  );
  const hasLoadingEngine = useMemo(
    () => stack.some((s) => s.status === "LOADING"),
    [stack],
  );
  const showEjectBelowVram =
    showEnginesBelowVram && hasRunningEnginesForEject && onSelectEngine != null && models != null;
  const {
    containerRef: launchDockMainRef,
    railWidth: launchRailWidth,
    isDragging: launchRailDragging,
    startDrag: startLaunchRailDrag,
    resetWidth: resetLaunchRailWidth,
  } = useLaunchDockRailResize(showRightColumn);
  const launchRailTopChromeMeasureRef = useRef<HTMLDivElement>(null);
  const launchRailDisplayMeasureRef = useRef<HTMLDivElement>(null);
  const [launchRailUpperPadHeight, setLaunchRailUpperPadHeight] = useState(0);
  const [launchRailDisplayHeight, setLaunchRailDisplayHeight] = useState(0);


  const { texture: displayTexture } = useDisplayTexture();
  const { theme } = useTheme();

  const [collapsedGroups, setCollapsedGroups] = useState<Set<string>>(() => {
    try {
      const saved = readStorage(KEYS.collapsedGroups);
      if (saved) return new Set(JSON.parse(saved));
    } catch {}
    // Fresh install: tuck Performance / Feature-flags / Advanced (Power Full default).
    return new Set([...FULL_AUTO_COLLAPSE_GROUPS]);
  });

  /** USER'S EXTRA — closed by default; the pre-flight strip owns the opener. */
  const [serviceOpen, setServiceOpen] = useState(false);

  const toggleService = useCallback(() => {
    setServiceOpen((prev) => !prev);
  }, []);

  const toggleGroup = useCallback((groupId: string) => {
    setCollapsedGroups(prev => {
      const next = new Set(prev);
      if (next.has(groupId)) next.delete(groupId); else next.add(groupId);
      writeJsonStorage(KEYS.collapsedGroups, [...next]);
      return next;
    });
  }, []);

  // Persist test flags
  useEffect(() => {
    writeStorage(KEYS.testFlags, testFlags);
  }, [testFlags]);
  useEffect(() => {
    writeStorage(KEYS.testFlagsOn, testFlagsEnabled ? "1" : "0");
  }, [testFlagsEnabled]);

  // Persist test flags mode
  useEffect(() => {
    writeStorage(KEYS.testFlagsMode, testFlagsMode);
  }, [testFlagsMode]);

  useEffect(() => {
    const shell = document.querySelector(".app-shell");
    if (!shell) return;
    const sync = () => setUiDensityCompact(shell.getAttribute("data-ui-density") === "compact");
    sync();
    const observer = new MutationObserver(sync);
    observer.observe(shell, { attributes: true, attributeFilter: ["data-ui-density"] });
    return () => observer.disconnect();
  }, []);

  // Auto-populate alias when model changes — per-model persistence
  useEffect(() => {
    if (!model) return;
    const key = engineAliasKey(model.path);
    const initKey = aliasInitializedRef.current.modelPath;

    // Only initialize once per model path to avoid overwriting user input on HMR
    if (initKey !== model.path) {
      try {
        const saved = readStorage(key);
        if (saved) {
          setAliasInput(saved);
          setAliasIsUserSet(true);
        } else {
          setAliasIsUserSet(false);
        }
      } catch {
        setAliasIsUserSet(false);
      }
      aliasInitializedRef.current = { modelPath: model.path, done: true };
    }
  }, [model?.path]);

  const autoAlias = useMemo(() => nextEngineAlias(stack), [stack]);

  const aliasDisplayValue = aliasFocused
    ? aliasInput
    : aliasIsUserSet
      ? aliasInput
      : autoAlias;

  const aliasShowClr = useMemo(() => {
    if (aliasIsUserSet) return true;
    if (!aliasFocused) return false;
    return resolveAliasCommit(aliasInput.trim(), false, autoAlias).userSet;
  }, [aliasIsUserSet, aliasFocused, aliasInput, autoAlias]);

  const clearPersistedAlias = useCallback((modelPath: string) => {
    try {
      removeStorage(engineAliasKey(modelPath));
    } catch {}
  }, []);

  const persistAliasForModel = useCallback((modelPath: string, aliasValue: string) => {
    try {
      const trimmed = aliasValue.trim();
      if (trimmed) {
        writeStorage(engineAliasKey(modelPath), trimmed);
      } else {
        removeStorage(engineAliasKey(modelPath));
      }
    } catch {}
  }, []);

  const commitAliasField = useCallback(() => {
    const { userSet, committed } = resolveAliasCommit(aliasInput.trim(), aliasIsUserSet, autoAlias);
    if (!userSet) {
      setAliasIsUserSet(false);
      if (model) clearPersistedAlias(model.path);
    } else {
      setAliasIsUserSet(true);
      setAliasInput(committed);
    }
    return { userSet, committed };
  }, [aliasInput, aliasIsUserSet, autoAlias, model, clearPersistedAlias]);

  const handleAliasFocus = useCallback((e: React.FocusEvent<HTMLInputElement>) => {
    setAliasFocused(true);
    if (!aliasIsUserSet) {
      setAliasInput(autoAlias);
    }
    requestAnimationFrame(() => e.currentTarget.select());
  }, [aliasIsUserSet, autoAlias]);

  const handleAliasBlur = useCallback(() => {
    setAliasFocused(false);
    commitAliasField();
  }, [commitAliasField]);

  const handleAliasClear = useCallback(() => {
    setAliasIsUserSet(false);
    setAliasFocused(false);
    setAliasInput("");
    if (model) clearPersistedAlias(model.path);
  }, [model, clearPersistedAlias]);

  // Auto-select default provider when providers load (runs once on mount)
  const providerInitDone = useRef(false);
  useEffect(() => {
    if (providerInitDone.current || !resolvedProviders?.length) return;
    providerInitDone.current = true;

    const enabled = resolvedProviders.filter(p => p.enabled);
    if (enabled.length === 0) return;

    // Prefer saved localStorage choice, validate it exists, else default to ggml-master or first available
    let target: string | null = null;
    target = readStorage(KEYS.lastProvider);

    if (!target || !enabled.some(p => p.id === target)) {
      const def = enabled.find(p => p.id === DEFAULT_PROVIDER_ID);
      target = def?.id || enabled[0].id;
    }

    setSelectedProvider(target);
  }, [resolvedProviders]);

  // ── Derived state ───────────────────────────────────────────────────────────
  const effectiveBackendType = useMemo(() => {
    if (!model) return selectedProvider || DEFAULT_PROVIDER_ID;
    return selectedProvider || (model.backend_type || DEFAULT_PROVIDER_ID);
  }, [model, selectedProvider]);

  const currentProvider = useMemo(
    () => resolvedProviders?.find((p) => p.id === effectiveBackendType),
    [resolvedProviders, effectiveBackendType],
  );
  const isCustomProvider = isCustomTemplateType(currentProvider?.template_type);
  const spawnProfile = currentProvider?.spawnProfile;
  const {
    fitLaunchSupported,
    fullAutoMode,
    fullAutoFixed,
    powerCockpitMode,
    configView,
    setConfigViewMode,
    setFullAuto,
    essentialFactoryKeys,
    specSimpleMode,
  } = useLaunchMode({
    providerId: effectiveBackendType,
    spawnProfile,
  });
  // Custom / empty profile: always allow tensor/row if present in template values.
  const denials = useEngineDenials();
  const modelArch = (model?.metadata?.architecture ?? "").trim().toLowerCase();
  const modelHasHadamard = Boolean(model?.ggufShape?.hasHadamard);
  const tensorSplitSupported =
    (isCustomProvider || spawnProfile?.tensor_split !== false)
    && !deniedKnobRule(denials, "split", "tensor", modelArch, modelHasHadamard);

  const isProfileBuilding = useCallback((profile: EnvProfile): boolean => {
    if (!buildProgress) return false;
    const step = buildProgress.step;
    if (step === "complete" || step === "error") return false;
    return buildProgress.providerId === effectiveBackendType
      && buildProgress.environment.toLowerCase() === profile;
  }, [buildProgress, effectiveBackendType]);

  const selectedProfileIsBuilding = isProfileBuilding(selectedBinaryProfile);

  // Per-provider binary profile — resolve from storage without ever clobbering it on mount
  // or while provider inventory is still loading.
  // Switching binary profiles clears any persisted backend_sampling override so BLACKWELL starts ON
  // and VANILLA / EXP stay pure vanilla OFF until explicitly toggled.
  const handleSelectBinaryProfile = useCallback((profile: EnvProfile) => {
    if (effectiveBackendType) {
      if (profile !== selectedBinaryProfile) {
        removeConfigEditorDefault(effectiveBackendType, "backend_sampling");
        dispatchAppEvent(EVENTS.paramConfigChanged);
      }
      writeStorage(binaryProfileKey(effectiveBackendType), profile);
    }
    setSelectedBinaryProfile(profile);
  }, [effectiveBackendType, selectedBinaryProfile]);

  const lastProfileProviderRef = useRef<string | null>(null);
  useEffect(() => {
    if (!effectiveBackendType) return;
    const provider = resolvedProviders?.find((p) => p.id === effectiveBackendType);
    const built: EnvProfile[] = ENV_ORDER.filter((env) => isProfileBuilt(provider, env));
    const providerChanged = lastProfileProviderRef.current !== effectiveBackendType;
    lastProfileProviderRef.current = effectiveBackendType;
    setSelectedBinaryProfile((prev) => {
      const candidate = providerChanged
        ? normalizeBinaryProfile(readStorage(binaryProfileKey(effectiveBackendType)))
        : prev;
      if (!provider || built.length === 0 || built.includes(candidate)) {
        return candidate;
      }
      return pickBestBinaryProfile(provider);
    });
  }, [effectiveBackendType, resolvedProviders]);

  // Dynamic Device param — generated from GPU topology, docked to runtime block
  const deviceParam: UserEditedTemplateParam | null = useMemo(() => {
    if (gpus.length === 0) return null;
    const alreadyExists = userEditedParams.some(d => d.key === "device");
    if (alreadyExists) return null;
    return {
      key: "device",
      label: "DEVICE",
      flag: null as string | null,
      ptype: "arg_select" as const,
      values: gpus.map((g) => `GPU-${g.index}`),
      order: -1,
      hidden: false,
      defaultValue: "GPU-0",
      ui_group: "MULTI-GPU",
      note: "Select which GPU to use for inference.",
    };
  }, [gpus.length, userEditedParams]);

  const allParamsResolved = useMemo(() => {
    const filtered = userEditedParams.filter((p) => !ENGINE_ONLY_PARAM_KEYS.has(p.key));
    const defs = deviceParam ? [deviceParam, ...filtered] : [...filtered];
    const gpuValues = gpus.map((g) => `GPU-${g.index}`);
    const bsDefault = defaultBackendSamplingForProfile(selectedBinaryProfile);
    return defs
      .map((d) => {
        if (d.key === "backend_sampling") {
          return { ...d, defaultValue: bsDefault };
        }
        if (d.key !== "device" || gpus.length === 0) return d;
        const defaultStr = String(d.defaultValue);
        return {
          ...d,
          values: gpuValues,
          defaultValue: gpuValues.includes(defaultStr) ? d.defaultValue : "GPU-0",
        };
      })
      .sort((a, b) => a.order - b.order);
  }, [userEditedParams, deviceParam, gpus, selectedBinaryProfile]);

  const specDecodingGroupVisible = useMemo(
    () => isSpecDecodingActive(allParamsResolved),
    [allParamsResolved],
  );

  const allParamsForDisplay = useMemo(() => {
    if (fullAutoFixed) return [];
    if (configView === "full") return allParamsResolved;
    return allParamsResolved.filter((d) => isEssentialParam(d, essentialFactoryKeys));
  }, [allParamsResolved, configView, essentialFactoryKeys, fullAutoFixed]);

  const splitParamDef = useMemo(
    () => allParamsResolved.find((d) => d.key === "split"),
    [allParamsResolved],
  );

  const basePortParamDef = useMemo(
    () => allParamsResolved.find((d) => d.key === "base_port"),
    [allParamsResolved],
  );

  // ── Hooks ────────────────────────────────────────────────────────────────
  // Per-mode profiles: Full Auto / Assisted Essentials / Assisted Full never share one bag.
  const { config, updateParam, updateParams, copyActiveProfileTo, clearSpecConfig } = useConfigResolver({
    model,
    userEditedParams: allParamsResolved,
    backendType: effectiveBackendType,
    fullAutoMode,
    configView,
    hydrateLockRef: endpointHydrateLockRef,
  });

  const handleSelectEngine = useCallback(
    (slotIdx: number) => {
      if (fusionDisplay.dualActive) {
        if (slotIdx === selectedSlotIdx) return;
        if (slotIdx === fusionDisplay.secondarySlotIdx) return;
        fusionDisplay.pinSecondaryOrCycle(slotIdx);
        return;
      }
      onSelectEngine?.(slotIdx);
    },
    [
      fusionDisplay.dualActive,
      fusionDisplay.secondarySlotIdx,
      fusionDisplay.pinSecondaryOrCycle,
      selectedSlotIdx,
      onSelectEngine,
    ],
  );

  const runningSlotsForPlan = useMemo(
    () => committedSlotsFromStack(stack),
    [stack],
  );

  const gpuIdleBaselineMib = useGpuIdleBaseline(gpus, stack);

  // Display value — manufactured capacity, no deductions (what users see)
  const displayVramMib = gpus.reduce((sum, g) => sum + (g.memory_total_manufactured || g.memory_total), 0);

  const splitModeActive = isSplitModeActive(config.split);

  const hasSplitParam = providerHasParamKey(allParamsResolved, "split");
  const hasBackendSamplingParam = providerHasParamKey(allParamsResolved, "backend_sampling");
  const backendSamplingOn =
    hasBackendSamplingParam &&
    String(
      config.backend_sampling ?? defaultBackendSamplingForProfile(selectedBinaryProfile),
    )
      .trim()
      .toLowerCase() === "on";
  const handleToggleBackendSampling = useCallback(() => {
    if (!hasBackendSamplingParam) return;
    updateParam("backend_sampling", backendSamplingOn ? "off" : "on");
  }, [hasBackendSamplingParam, backendSamplingOn, updateParam]);
  const softLaunchForecast = shouldSoftLaunchOnForecast(currentProvider);

  // Custom: on provider switch, reset topology to solo (starter pack defaults often leave split=layer → ALL GPUs).
  // User can change split/device after; we only reset when the provider id changes.
  const customTopoInitForRef = useRef<string | null>(null);
  useEffect(() => {
    if (!isCustomProvider) {
      customTopoInitForRef.current = null;
      return;
    }
    if (customTopoInitForRef.current === effectiveBackendType) return;
    customTopoInitForRef.current = effectiveBackendType;
    updateParam("device", "GPU-0");
    updateParam("split", "none");
  }, [isCustomProvider, effectiveBackendType, updateParam]);

  useEffect(() => {
    if (gpus.length === 0) return;
    const parsed = parseDeviceSelection(config.device, gpus);
    const normalized = formatDeviceSelection(parsed);
    if (String(config.device ?? "").trim() !== normalized) {
      updateParam("device", normalized);
    }
    if (gpus.length === 1 && isSplitModeActive(config.split)) {
      updateParam("split", "none");
    }
  }, [gpus, config.device, config.split, updateParam]);

  const cockpit = useCockpit({
    model,
    models,
    allParamsResolved,
    config,
    updateParam,
    clearSpecConfig,
    effectiveBackendType,
    fullAutoMode,
    powerCockpitMode,
    configView,
    isCustomProvider,
    specDecodingGroupVisible,
    setResolvedProviders,
    hydrateLockRef: endpointHydrateLockRef,
  });
  const {
    codingMode,
    speedBoost,
    setSpeedBoost,
    brains,
    think,
    cockpitThinkOptions,
    setSpeedForMode,
    applyFullAutoCockpit,
    cockpitOpts,
    specCapabilities,
    specBoostMethod,
    activeDflashVariant,
    cockpitValueView,
    cockpitKvValuesBound,
    cockpitParallelValues,
    showCockpitSurface,
    cockpitShowAgents,
    cockpitShowMemory,
    cockpitShowThink,
    cockpitShowBoost,
    cockpitFlagToggles,
    cockpitSpecDetailParams,
    factoryRawSpecTypes,
    activeRawSpecType,
    dflashLibraryReady,
    dflashGettable,
    dflashDraftLabel,
  } = cockpit;

  const dflash = useSpecDraft({
    model,
    models,
    config,
    updateParam,
    dflashLibraryReady,
    speedBoost,
    codingMode,
    brains,
    think,
    powerCockpitMode,
    applyFullAutoCockpit,
  });
  const {
    specLocalFileRows,
    handlePickRepoDraft,
    handleConfirmLibraryDraft,
  } = dflash;

  /** FULL AUTO owns the cockpit until the user takes control back. */
  const [autoGoal, setAutoGoal] = useState<FullAutoGoal | null>(() => {
    const stored = loadFullAutoGoal();
    return stored && FULL_AUTO_GOALS.some((goal) => goal.id === stored)
      ? (stored as FullAutoGoal)
      : "balanced";
  });
  const [autoWorkload, setAutoWorkload] = useState<FullAutoWorkload>("chat");
  const [autoSpecOverride, setAutoSpecOverride] = useState<SpeedBoostId | null>(() => {
    const stored = loadFullAutoSpecOverride();
    if (
      stored === "off"
      || stored === "smart"
      || stored === "ngram"
      || stored === "mtp"
      || stored === "dflash"
    ) {
      return stored;
    }
    return null;
  });

  // Keep the AUTOPILOT task row aligned with the sampler bag edited in ASSISTED.
  // A custom bag keeps the last named task; clicking a task re-applies it.
  useEffect(() => {
    const detected = detectSamplerTask(config);
    if (detected === "custom") return;
    setAutoWorkload((prev) => (prev === detected ? prev : detected));
  }, [config]);

  /** Pure contract decision — never reads manual cockpit state. */
  const autoDecision = useMemo(() => {
    if (!fullAutoFixed) return null;
    return resolveFullAutoDecision({
      goal: autoGoal ?? "balanced",
      workload: autoWorkload,
      capabilities: specCapabilities,
      dflashLibraryReady,
      dflashGettable,
      kvQuantValues: cockpitKvValuesBound,
      hasBakedMtp: model ? hasBakedMtp(model) : false,
      mtpDraftPath: String(config.mtp_draft_model ?? ""),
      speedOverride: autoSpecOverride,
    });
  }, [
    autoGoal,
    autoSpecOverride,
    autoWorkload,
    config.mtp_draft_model,
    cockpitKvValuesBound,
    dflashGettable,
    dflashLibraryReady,
    fullAutoFixed,
    model,
    specCapabilities,
  ]);



  const modelIsMoe = Number(model?.metadata?.n_expert ?? 0) > 1;
  const autoTrimAllActive = useMemo(() => {
    if (!fullAutoMode || !modelIsMoe || !model) return false;
    const rawWeightsGb = (model.metadata?.file_size_bytes ?? 0) / 1024 ** 3;
    if (!(rawWeightsGb > 0)) return false;
    // Lazy Engram / PLE tables (> 4 GiB) stay on disk on demand and are not resident RAM weights.
    const lookupGb = (model.ggufShape?.lookupTableBytes ?? 0) / 1024 ** 3;
    const residentWeightsGb = lookupGb > 4.0 ? Math.max(0, rawWeightsGb - lookupGb) : rawWeightsGb;
    const totalGpuFreeGb = gpus.reduce((sum, g) => sum + Math.max(0, g.memory_free) / 1024, 0);
    const hostFreeGb = Math.max(0, (systemInfo?.available_memory_mib ?? 0) / 1024);
    // Leave ~1.5 GB headroom for KV/compute + ~1 GB OS margin when deciding if weights spill GPU into host.
    return residentWeightsGb > Math.max(0, totalGpuFreeGb - 1.5) && residentWeightsGb <= Math.max(0, hostFreeGb - 1);
  }, [fullAutoMode, modelIsMoe, model, gpus, systemInfo?.available_memory_mib]);

  // VRAM forecast must see Boost method as CLI spec_type (template row is only set at launch).
  const scenarioConfig = useMemo(() => {
    const autoSpec = fullAutoFixed ? (autoDecision?.plan.specType ?? "none") : null;
    const boostSpec =
      autoSpec ?? (cliTypeForMethod(specBoostMethod, activeDflashVariant) ?? "");
    return {
      ...config,
      backend_type: effectiveBackendType,
      ...(autoSpec != null
        ? { spec_type: autoSpec, __boost_spec_type: autoSpec }
        : boostSpec
          ? { spec_type: boostSpec, __boost_spec_type: boostSpec }
          : {}),
      ...(!modelIsMoe
        ? {
            cpu_moe: "off",
            moe_cache_auto: "off",
            moe_cache_mib: 0,
            moe_cache_cpu_share: 0,
          }
        : autoTrimAllActive
          ? {
              cpu_moe: "on",
              moe_cache_auto: "on",
              split: gpus.length > 1 ? "layer" : "none",
            }
          : fullAutoMode
            ? { cpu_moe: "off" }
            : {}),
    };
  }, [activeDflashVariant, autoDecision?.plan.specType, autoTrimAllActive, config, effectiveBackendType, fullAutoFixed, fullAutoMode, gpus.length, modelIsMoe, specBoostMethod]);

  // One plan for the glass, the bars and the launch: computing it here (instead of inside
  // VramBadge) lets the manifest take its per-card split from the same numbers the plan
  // prints. `-ts` names a fraction of LAYERS, and layer bytes are not that fraction.
  const { calibration: gpuCalibration } = useGpuCalibration();
  // The vision projector is loaded by mtmd after the main model; the engine's buffer inventory
  // never reports it. Its file size is the measured GPU0 cost (+888 MiB on the 27B).
  const visionOn =
    String(config.vision ?? "auto").trim().toLowerCase() !== "off"
    && (model?.mmproj_size_mib ?? 0) > 0;
  const visionMib = visionOn ? (model?.mmproj_size_mib ?? 0) : 0;
  const activeNCpuMoe =
    modelIsMoe
    && !fullAutoMode
    && String(config.cpu_moe ?? "off").trim().toLowerCase() !== "on"
      ? Math.max(0, Math.round(Number(config.n_cpu_moe ?? 0) || 0))
      : 0;
  const activeNcmoeStrategy: "first" | "light" | "smart" =
    activeNCpuMoe > 0
      ? (() => {
          const raw = String(config.ncmoe_strategy ?? "first").trim().toLowerCase();
          return raw === "smart" ? "smart" : raw === "light" ? "light" : "first";
        })()
      : "first";
  const activeDirectCacheAuto =
    activeNCpuMoe > 0
    && String(config.moe_cache_auto ?? "off").trim().toLowerCase() === "on";
  const activeDirectCacheMib =
    activeNCpuMoe > 0 && !activeDirectCacheAuto
      ? Math.max(0, Number(config.moe_cache_mib ?? 0) || 0)
      : 0;

  const reapSpec = useMemo(() => inspectReapSupport(model?.metadata), [model?.metadata]);
  const [reapProfiles, setReapProfiles] = useState<ReapProfileSummary[]>([]);
  const [reapRefreshTick, setReapRefreshTick] = useState(0);
  const refreshReapProfiles = useCallback(() => {
    setReapRefreshTick((n) => n + 1);
  }, []);
  const stackIdleSig = stack.map((e) => `${e.idx}:${e.status}`).join("|");
  useEffect(() => {
    const mp = model?.path;
    if (!mp || !reapSpec.supported) {
      setReapProfiles([]);
      return;
    }
    let cancelled = false;
    void invoke<ReapProfileSummary[]>("list_reap_profiles", {
      modelPath: mp,
      nLayer: reapSpec.layerCount > 0 ? reapSpec.layerCount : null,
      nExpert: reapSpec.totalExperts > 0 ? reapSpec.totalExperts : null,
    })
      .then((list) => {
        if (!cancelled) setReapProfiles(Array.isArray(list) ? list : []);
      })
      .catch(() => {
        if (!cancelled) setReapProfiles([]);
      });
    return () => {
      cancelled = true;
    };
  }, [model?.path, reapSpec.supported, reapSpec.layerCount, reapSpec.totalExperts, reapRefreshTick, stackIdleSig]);

  const reapState = useMemo(
    () => resolveReapState(config, reapProfiles, model?.metadata),
    [config, reapProfiles, model?.metadata],
  );

  const ablateSpec = useMemo(
    () => inspectAblateSupport(model?.metadata, model?.ggufShape),
    [model?.metadata, model?.ggufShape],
  );
  const [ablateProfiles, setAblateProfiles] = useState<AblateProfileSummary[]>([]);
  const [ablateRefreshTick, setAblateRefreshTick] = useState(0);
  const refreshAblateProfiles = useCallback(() => {
    setAblateRefreshTick((n) => n + 1);
  }, []);
  useEffect(() => {
    const mp = model?.path;
    if (!mp || !ablateSpec.supported) {
      setAblateProfiles([]);
      return;
    }
    let cancelled = false;
    void invoke<AblateProfileSummary[]>("list_ablate_profiles", {
      modelPath: mp,
      nLayer: ablateSpec.layerCount > 0 ? ablateSpec.layerCount : null,
      nEmbd: ablateSpec.embeddingLength > 0 ? ablateSpec.embeddingLength : null,
      nStream: ablateSpec.streamCount > 0 ? ablateSpec.streamCount : null,
    })
      .then((list) => {
        if (!cancelled) setAblateProfiles(Array.isArray(list) ? list : []);
      })
      .catch(() => {
        if (!cancelled) setAblateProfiles([]);
      });
    return () => {
      cancelled = true;
    };
  }, [
    model?.path,
    ablateSpec.supported,
    ablateSpec.layerCount,
    ablateSpec.embeddingLength,
    ablateSpec.streamCount,
    ablateRefreshTick,
    stackIdleSig,
  ]);

  const ablateState = useMemo(
    () => resolveAblateState(config, ablateProfiles, model?.metadata, model?.ggufShape),
    [config, ablateProfiles, model?.metadata, model?.ggufShape],
  );

  const ablateLivePort = useMemo(() => {
    const mp = model?.path?.replace(/\\/g, "/").toLowerCase();
    if (!mp) return null;
    const hit = stack.find(
      (e) =>
        e.status === "RUNNING" &&
        e.port > 0 &&
        (e.model_path ?? "").replace(/\\/g, "/").toLowerCase() === mp,
    );
    return hit ? hit.port : null;
  }, [stack, model?.path]);
  const activePlanDraft = useMemo(() => {
    const specRaw = String(scenarioConfig.spec_type ?? "none").trim().toLowerCase();
    const isDflash =
      specRaw.includes("dflash") || specRaw.includes("dspark") || specRaw.includes("lilicorr");
    const draftPath = validDraftForForecast(scenarioConfig, model, models);
    const rawMib = resolveDraftSizeMib(scenarioConfig, models, draftPath) ?? 0;
    // Draft context + SWA KV + layer_inp buffer (~512 MiB with --spec-draft-n-ubatch 128).
    const draftMib = rawMib > 0 ? rawMib + 512 : 0;
    const isLayer = String(config.split ?? "none").trim().toLowerCase() === "layer";
    return { draftMib, draftOnLastGpu: isDflash && isLayer };
  }, [scenarioConfig, config.split, model, models]);
  const planKnobs = useMemo(
    () => ({
      ctxTokens:
        typeof config.ctx === "number"
          ? config.ctx
          : parseInt(String(config.ctx ?? ""), 10) || undefined,
      kvQuant: String(config.kv_quant ?? "f16"),
      splitMode: String(config.split ?? "none"),
      batch: Number(config.batch ?? 0) || undefined,
      ubatch: Number(config.ubatch ?? 0) || undefined,
      parallel: Number(config.parallel ?? 0) || 1,
      visionMib,
      nCpuMoe: activeNCpuMoe,
      ncmoeStrategy: activeNcmoeStrategy,
      gpu0MoeCacheMib: activeDirectCacheMib,
      gpu0MoeCacheAuto: activeDirectCacheAuto,
      draftMib: activePlanDraft.draftMib,
      draftOnLastGpu: activePlanDraft.draftOnLastGpu,
      reapPrunePct: reapState.effectivePrunePct,
      modelMeta: model?.metadata,
    }),
    [
      config.ctx,
      config.kv_quant,
      config.split,
      config.batch,
      config.ubatch,
      config.parallel,
      visionMib,
      activeNCpuMoe,
      activeNcmoeStrategy,
      activeDirectCacheMib,
      activeDirectCacheAuto,
      activePlanDraft.draftMib,
      activePlanDraft.draftOnLastGpu,
      reapState.effectivePrunePct,
      model?.metadata,
    ],
  );
  const [excludedAutoSplitGpus, setExcludedAutoSplitGpus] = useState<number[]>(
    loadExcludedAutoSplitGpus,
  );
  const toggleExcludeAutoSplit = useCallback(
    (gpuIndex: number) => {
      const isExcluded = excludedAutoSplitGpus.includes(gpuIndex);
      const next = isExcluded
        ? excludedAutoSplitGpus.filter((i) => i !== gpuIndex)
        : [...excludedAutoSplitGpus, gpuIndex].sort((a, b) => a - b);
      setExcludedAutoSplitGpus(next);
      saveExcludedAutoSplitGpus(next);

      if (!fullAutoMode && isSplitModeActive(config.split)) {
        const current = parseDeviceSelection(config.device, gpus);
        if (!isExcluded) {
          const remaining = current.filter((i) => i !== gpuIndex);
          if (remaining.length >= 2) {
            updateParam("device", formatDeviceSelection(remaining));
          } else if (remaining.length === 1) {
            updateParam("device", formatDeviceSelection(remaining));
            updateParam("split", "none");
          }
        } else if (!current.includes(gpuIndex)) {
          updateParam("device", formatDeviceSelection([...current, gpuIndex]));
        }
      }
    },
    [excludedAutoSplitGpus, fullAutoMode, config.split, config.device, gpus, updateParam],
  );

  const planModelPath = model && !isExternalDraftOnly(model) && !isAttachmentModel(model) ? model.path : null;
  const planGpus = useMemo(() => {
    if (gpus.length <= 1) return gpus;
    if (fullAutoMode) {
      const eligible = new Set(eligibleAutoSplitIndices(gpus, excludedAutoSplitGpus));
      const sub = gpus.filter((g) => eligible.has(g.index));
      return sub.length >= 2 ? sub : gpus;
    }
    const picked = parseDeviceSelection(config.device, gpus);
    if (picked.length >= 2) {
      const pickedSet = new Set(picked);
      const sub = gpus.filter((g) => pickedSet.has(g.index));
      if (sub.length >= 2) return sub;
    }
    return gpus;
  }, [gpus, fullAutoMode, excludedAutoSplitGpus, config.device]);
  const {
    plan: layerPlan,
    kvSource: planKvSource,
    squeezed: planSqueezed,
    ncmoeOffloadedMib,
    reapSavedMib,
    ncmoeTrimIndices,
    ncmoeOtPattern,
    hasVariableExpertLayers,
    hasSmartProfile,
    moeProfileTokens,
    blockCount: planBlockCount,
  } = useLayerPlan(
    planModelPath,
    planGpus,
    gpuCalibration,
    planKnobs,
    runningSlotsForPlan,
  );
  // Layer geometry is what the layer split really gets. Without it the forecast falls back
  // to a proportional split, which is the drift the plan exists to remove.
  const assistedLayerSplit =
    String(config.split ?? "none").trim().toLowerCase() === "layer";
  const layerSplitMib = useMemo(() => {
    if (!layerPlan || !assistedLayerSplit || !tensorSplitSupported || planGpus.length < 2) {
      return undefined;
    }
    const byGpuIdx = new Map<number, number>();
    planGpus.forEach((g, i) => {
      byGpuIdx.set(g.index, layerPlan.totalMib[i] ?? 0);
    });
    return gpus.map((g) => byGpuIdx.get(g.index) ?? 0);
  }, [layerPlan, assistedLayerSplit, tensorSplitSupported, planGpus, gpus]);

  const evalScenarioConfig = useMemo(
    () => ({
      ...scenarioConfig,
      binary_profile: selectedBinaryProfile,
      ...(hasBackendSamplingParam
        ? { backend_sampling: backendSamplingOn ? "on" : "off" }
        : {}),
      ...(reapState.profileRef ? { reap_profile: reapState.profileRef } : {}),
    }),
    [scenarioConfig, selectedBinaryProfile, hasBackendSamplingParam, backendSamplingOn, reapState.profileRef],
  );

  const vramCalc = useScenarioEvaluator({
    model,
    config: evalScenarioConfig,
    gpus,
    stack,
    systemInfo,
    autoVramLaunch: fitLaunchSupported,
    fullAutoMode,
    gpuCalibration,
    catalogModels: models,
    layerSplitMib,
    ncmoeOffloadedMib,
    reapSavedMib,
    excludedAutoSplitGpus,
  });

  // Placement ownership: the app places every multi-card layer split. Full Auto only
  // promotes a split when the forecast needs more than the best single card, so it counts
  // only when that decision is true. There is no operator switch: a single card has no
  // split to place, so the engine keeps its own fit there.
  const eligibleAvailForAutoSplit = useMemo(() => {
    const allAvail = computeGpuAvailableList(gpus, committedSlotsFromStack(stack));
    const eligible = new Set(eligibleAutoSplitIndices(gpus, excludedAutoSplitGpus));
    return allAvail.filter((_, i) => eligible.has(gpus[i]?.index ?? -1));
  }, [gpus, stack, excludedAutoSplitGpus]);
  const fullAutoWillSplit =
    fullAutoMode &&
    eligibleAvailForAutoSplit.length >= 2 &&
    needsAutoLayerSplit(
      vramCalc.manifest?.vramTotalGb ?? 0,
      eligibleAvailForAutoSplit,
    );
  const placementOwned = Boolean(
    layerPlan &&
      tensorSplitSupported &&
      gpus.length > 1 &&
      (assistedLayerSplit || fullAutoWillSplit),
  );

  // The plan resolves after the first paint (layer table + cold forecast are IPC). Repaint
  // the bars once its split is known, and whenever the boundaries move.
  const planSplitKey = [
    layerSplitMib ? layerSplitMib.map((mib) => Math.round(mib)).join("|") : "",
    Math.round(ncmoeOffloadedMib),
    Math.round(reapSavedMib),
  ].join("#");
  const reevaluateVram = vramCalc.reevaluate;
  useEffect(() => {
    if (!planSplitKey) return;
    reevaluateVram();
  }, [planSplitKey, reevaluateVram]);

  /** Author sampler: in-process header read first, catalog `rawKvs` as fallback. */
  const modelSampler = useMemo(
    () =>
      modelSamplerFromShape(model?.ggufShape) ??
      modelSamplerFrom(model?.metadata?.rawKvs),
    [model],
  );

  const [autoModelDefaultsActive, setAutoModelDefaultsActive] = useState(false);

  /** M DEFAULTS: apply only what the model declares, leaving the rest of the profile. */
  const applyModelDefaults = useCallback(() => {
    if (!modelSampler) return;
    setAutoModelDefaultsActive(true);
    for (const [key, value] of Object.entries(modelSampler)) {
      if (!allParamsResolved.some((param) => param.key === key)) continue;
      updateParam(key, value);
    }
  }, [modelSampler, allParamsResolved, updateParam]);

  /** Apply a task's explicit sampler + compat values. Shared by AUTOPILOT and ASSISTED. */
  const applyWorkloadPreset = useCallback(
    (workload: FullAutoWorkload) => {
      setAutoModelDefaultsActive(false);
      setAutoWorkload(workload);
      const option = FULL_AUTO_WORKLOADS.find((item) => item.id === workload);
      if (!option) return;
      for (const [key, value] of Object.entries(option.sampler)) {
        const def = allParamsResolved.find((param) => param.key === key);
        if (!def) continue;
        updateParam(key, value);
      }
      for (const [key, preferred] of Object.entries(option.tweaks)) {
        const def = allParamsResolved.find((param) => param.key === key);
        if (!def) continue;
        const values = visibleParamValuesOf(def);
        const match = values.find((value) => String(value) === String(preferred));
        if (match !== undefined) updateParam(key, match);
      }
    },
    [allParamsResolved, updateParam],
  );

  const applyAutoWorkload = applyWorkloadPreset;
  const applyAutoPlan = useCallback(
    (goal: FullAutoGoal) => {
      const decision = resolveFullAutoDecision({
        goal,
        workload: autoWorkload,
        capabilities: specCapabilities,
        dflashLibraryReady,
        dflashGettable,
        kvQuantValues: cockpitKvValuesBound,
        hasBakedMtp: model ? hasBakedMtp(model) : false,
        mtpDraftPath: String(config.mtp_draft_model ?? ""),
      });
      const plan = decision.plan;
      setAutoGoal(goal);
      setAutoSpecOverride(null);
      saveFullAutoGoal(goal);
      saveFullAutoSpecOverride(null);
      if (allParamsResolved.some((param) => param.key === "flash_attn")) {
        // FULL AUTO always runs flash attention; the hero no longer offers the toggle.
        updateParam("flash_attn", "on");
      }
      if (goal === "fastest" && gpus.length > 0) {
        // Only pin a single GPU when that GPU can actually hold the model + headroom.
        const available = computeGpuAvailableList(gpus, runningSlotsForPlan);
        const bestFreeMib = Math.max(0, ...available);
        if (canFitSingleGpuForFastest(bestFreeMib, model?.metadata?.file_size_bytes)) {
          updateParam("device", fullAutoSingleDeviceLabel(gpus, available));
          updateParam("split", "none");
        }
      }
      const effectiveCodingMode =
        goal === "agents"
          ? pickAgentsModeForVram(vramCalc.manifest?.forecastFreeGb)
          : plan.codingMode;
      void applyFullAutoCockpit(effectiveCodingMode, plan.speed, plan.brains, plan.think, cockpitOpts);
      if (autoModelDefaultsActive && modelSampler) {
        applyModelDefaults();
      } else {
        applyAutoWorkload(autoWorkload);
      }
      const effectiveThroughput =
        decision.throughput === "speed" && vramCalc.manifest && !vramCalc.manifest.fits
          ? "balance"
          : decision.throughput;
      const pair = throughputPair(allParamsResolved, effectiveThroughput);
      if (pair) {
        updateParam("batch", pair.batch);
        updateParam("ubatch", pair.ubatch);
      }
      const ctxDef = allParamsResolved.find((param) => param.key === "ctx");
      if (!ctxDef) return;
      const ctxValues = visibleParamValuesOf(ctxDef)
        .map((value) => Number(value))
        .filter((value) => Number.isFinite(value) && value > 0);
      const safeCtx = pickSafeAutopilotCtx({
        goal,
        ctxOptions: ctxValues,
        trainedCtx: model?.metadata?.n_ctx_train ?? null,
        forecastCurve: vramCalc.manifest?.forecastCurve,
        forecastFreeGb: vramCalc.manifest?.forecastFreeGb,
        defaultCtx: Number(ctxDef.defaultValue),
      });
      if (safeCtx != null) {
        updateParam("ctx", safeCtx);
      }
    },
    [
      applyFullAutoCockpit,
      cockpitOpts,
      allParamsResolved,
      updateParam,
      applyAutoWorkload,
      applyModelDefaults,
      autoModelDefaultsActive,
      modelSampler,
      autoWorkload,
      gpus,
      runningSlotsForPlan,
      specCapabilities,
      dflashLibraryReady,
      dflashGettable,
      cockpitKvValuesBound,
      model,
      config,
      vramCalc.manifest,
    ],
  );

  // Auto-fit CTX once per (model, goal) in AUTOPILOT as soon as the VRAM forecast
  // lands, so switching models always lands on a green, safe CTX without overwriting
  // manual user drags.
  const lastAutoFitKeyRef = useRef<string | null>(null);
  useEffect(() => {
    if (!fullAutoFixed || !model?.path) return;
    const goal = autoGoal ?? "balanced";
    const curve = vramCalc.manifest?.forecastCurve;
    const freeGb = vramCalc.manifest?.forecastFreeGb;
    if (!curve || curve.length === 0 || freeGb == null || freeGb <= 0) return;
    const key = `${model.path}::${goal}`;
    if (lastAutoFitKeyRef.current === key) return;
    const ctxDef = allParamsResolved.find((param) => param.key === "ctx");
    if (!ctxDef) return;
    const ctxValues = visibleParamValuesOf(ctxDef)
      .map((value) => Number(value))
      .filter((value) => Number.isFinite(value) && value > 0);
    const safeCtx = pickSafeAutopilotCtx({
      goal,
      ctxOptions: ctxValues,
      trainedCtx: model.metadata?.n_ctx_train ?? null,
      forecastCurve: curve,
      forecastFreeGb: freeGb,
      defaultCtx: Number(ctxDef.defaultValue),
    });
    lastAutoFitKeyRef.current = key;
    if (safeCtx != null && Number(config.ctx) !== safeCtx) {
      updateParam("ctx", safeCtx);
    }
  }, [
    fullAutoFixed,
    model?.path,
    model?.metadata?.n_ctx_train,
    autoGoal,
    vramCalc.manifest?.forecastCurve,
    vramCalc.manifest?.forecastFreeGb,
    allParamsResolved,
    config.ctx,
    updateParam,
  ]);
  const handleAutoGoal = applyAutoPlan;
  const handleAutoSpec = useCallback((speed: SpeedBoostId) => {
    setAutoSpecOverride(speed);
    saveFullAutoSpecOverride(speed);
    void applyFullAutoCockpit(codingMode, speed, brains, think, cockpitOpts);
  }, [applyFullAutoCockpit, brains, codingMode, cockpitOpts, think]);
  const handleAutoWorkload = applyAutoWorkload;
  const handleTakeControl = useCallback(() => {
    // TAKE CONTROL is the explicit handoff: start Assisted from the exact
    // Autopilot plan the user is looking at, then let them tweak it.
    copyActiveProfileTo("assisted_full");
    setSpeedForMode("assisted_full", speedBoost);
    setAutoGoal(null);
    setAutoSpecOverride(null);
    saveFullAutoGoal(null);
    saveFullAutoSpecOverride(null);
    setFullAuto(false);
  }, [copyActiveProfileTo, setFullAuto, setSpeedForMode, speedBoost]);

  const autoFitState: "ready" | "tight" | "estimating" = vramCalc.manifest
    ? vramCalc.manifest.fits
      ? "ready"
      : "tight"
    : "estimating";

  const launchChrome = useMemo(() => {
    // Custom: never multi-GPU lock / device ALL / hide split none — user owns chrome.
    if (isCustomProvider && !fullAutoMode) {
      const forecastNo =
        vramCalc.manifest != null && !vramCalc.manifest.fits;
      return {
        mode: "assisted" as const,
        chromeDisabled: false,
        deviceLocked: false,
        splitLocked: !hasSplitParam,
        hideSplitNone: false,
        reason: forecastNo
          ? "Forecast incomplete or tight — launch still allowed for custom providers"
          : undefined,
      };
    }
    return resolveLaunchChromePolicy({
      fullAutoMode,
      gpus,
      config,
      manifest: vramCalc.manifest,
      runningSlots: runningSlotsForPlan,
    });
  }, [
    isCustomProvider,
    hasSplitParam,
    fullAutoMode,
    gpus,
    config,
    vramCalc.manifest,
    runningSlotsForPlan,
  ]);



  const hasSpecCapability = specCapabilities.length > 0;
  const specActive = useMemo(
    () => hasSpecCapability && specDecodingGroupVisible,
    [hasSpecCapability, specDecodingGroupVisible],
  );

  const handleEngineCatalogAdd = useCallback(
    async (entry: RawCatalogEntry) => {
      if (!currentProvider) return;
      const currentUserParams = currentProvider.userEditedTemplateParams || [];
      const identity = allParamsResolved.map((d) => ({ key: d.key, flag: d.flag, ui_group: d.ui_group }));
      if (
        isCatalogEntryAlreadyActive(entry, identity)
        || CATALOG_BLOCKED_PARAM_KEYS.has(entry.key)
      ) {
        setShowEngineCatalogSearch(false);
        return;
      }
      const maxOrder = Math.max(...currentUserParams.map((d) => d.order), ...allParamsResolved.map((d) => d.order), -1);
      const newParam = catalogEntryToParam(entry, currentUserParams, maxOrder);
      const newUserParam: UserEditedTemplateParam = {
        ...newParam,
        order: maxOrder + 1,
        essential: configView === "essentials" ? true : undefined,
      };
      let groupOrder = currentProvider.groupOrder ? [...currentProvider.groupOrder] : undefined;
      if (groupOrder && !groupOrder.some((g) => normalizeUiGroup(g) === USER_ADDED_UI_GROUP)) {
        groupOrder = [...groupOrder, USER_ADDED_UI_GROUP];
      }
      const updatedProvider: ProviderConfig = {
        ...currentProvider,
        userEditedTemplateParams: [...currentUserParams, newUserParam],
        ...(groupOrder ? { groupOrder } : {}),
      };
      try {
        await invoke("save_provider", { provider: updatedProvider });
        setResolvedProviders((prev) =>
          prev ? prev.map((p) => (p.id === effectiveBackendType ? updatedProvider : p)) : prev,
        );
        setUserEditedParams(updatedProvider.userEditedTemplateParams || []);
        dispatchAppEvent(EVENTS.reloadProviders);
        dispatchAppEvent(EVENTS.paramConfigChanged);
        setShowEngineCatalogSearch(false);
      } catch (err) {
        console.error("[engine catalog] save_provider failed:", err);
      }
    },
    [currentProvider, allParamsResolved, configView, effectiveBackendType],
  );
  const modelIsDraftOnly = model ? isExternalDraftOnly(model) : false;
  // Companion files (Engram table, projector, adapter) get the draft's fixed face —
  // they have no launch and no forecast of their own.
  const modelAttachmentKind = model && isAttachmentModel(model)
    ? (model.fileRole as "ple" | "mmproj" | "adapter")
    : null;
  const modelIsAttachment = modelAttachmentKind != null;
  // An interrupted download: the set cannot launch, and that is worth its own face
  // instead of a VRAM forecast for a model that will never start.
  const modelIncomplete = useMemo(() => {
    if (!model || model.completeness !== "incomplete") return null;
    const missing = model.missingShards?.length ?? 0;
    const declared = model.declaredShards ?? 0;
    const present = Math.max(declared - missing, 0);
    // `size_str` / `file_size_bytes` are the bytes actually on disk (present shards
    // summed at scan time), so the per-shard average is the cheapest honest estimate
    // for the missing part — no Hub request on selecting a model.
    const onDiskBytes = modelSizeBytes(model) ?? 0;
    const perShard = present > 0 ? onDiskBytes / present : 0;
    return {
      missing,
      declared,
      present,
      onDiskBytes,
      estimatedMissingBytes: Math.round(perShard * missing),
    };
  }, [model]);
  /**
   * Finish an interrupted set from the pair already on record: the file's Hub pairing
   * names the repo, and only the missing shards are enqueued.
   */
  const [restageStatus, setRestageStatus] = useState<string | null>(null);
  const handleRestageIncomplete = useCallback(async () => {
    if (!model?.path) return;
    setRestageStatus("Queuing missing shards…");
    try {
      const report = await invoke<{
        repoId: string;
        queued: number;
        skipped: number;
        alreadyComplete: boolean;
      }>("restage_incomplete", { modelPath: model.path });
      const kept = report.skipped > 0 ? ` · ${report.skipped} already on disk` : "";
      setRestageStatus(
        report.alreadyComplete
          ? "Everything is already on disk — rescan to reclassify."
          : `Queued ${report.queued} shard(s) from ${report.repoId}${kept}`,
      );
    } catch (e) {
      setRestageStatus(typeof e === "string" ? e : "Could not queue the missing shards");
    }
  }, [model?.path]);
  /** Drafts, attachments and interrupted sets cannot launch: no cockpit for them at all. */
  const modelIsNonLaunchable =
    modelIsDraftOnly || modelIsAttachment || modelIncomplete != null;

  const activeSpecType = cliSpecTypeForMethod(specBoostMethod, activeDflashVariant) ?? undefined;
  const specNeedsExternalDraft = specBoostMethod === "dflash";
  const currentDraftPath =
    config[DFLASH_DRAFT_MODEL] != null ? String(config[DFLASH_DRAFT_MODEL]) : "";

  /**
   * MTP lane. A head is whatever `mtp_draft_model` holds; baked-in nextn is a
   * property of the target and needs no file. Head wins when both exist so an
   * external head stays testable on a baked-in model.
   */
  const mtpDraftPath =
    config[MTP_DRAFT_MODEL] != null ? String(config[MTP_DRAFT_MODEL]).trim() : "";
  const mtpDraftLabel = isValidGgufDraftPath(mtpDraftPath)
    ? resolveDraftPathLabel(mtpDraftPath)
    : null;
  const mtpBakedIn = model ? hasBakedMtp(model) : false;

  const draftPathValid = !specNeedsExternalDraft || isValidGgufDraftPath(currentDraftPath);
  const specLaunchActive = specBoostMethod !== "off" && hasSpecCapability;

  const activeDraftRole: DraftRole | null = useMemo(() => {
    if (!activeSpecType) return null;
    return draftRoleForSpecType(activeSpecType);
  }, [activeSpecType]);

  const scoredDraftCandidates = useMemo((): ScoredDraft[] => {
    if (!model || !models?.length || !activeDraftRole) return [];
    return findScoredDraftCandidates(model, models, activeDraftRole);
  }, [model, models, activeDraftRole]);

  const [showAllDrafts, setShowAllDrafts] = useState(false);

  useEffect(() => {
    setShowAllDrafts(false);
  }, [model?.path, activeDraftRole]);

  useEffect(() => {
    // Refresh catalog overrides on provider switch
  }, [effectiveBackendType]);

  // Draft heads (MTP and DFlash/DFlash2/DSpark/LiliCorr) are picked explicitly
  // by the user from the geometry-filtered picker — never auto-paired silently.

  const customFlagsReplaceActive = testFlagsEnabled && testFlagsMode === "replace";
  const customFlagsLaunchActive = testFlagsEnabled;
  // REPLACE mode only — panel params are bypassed, so they dim to say so.
  const paramsBypassedClass = customFlagsReplaceActive
    ? " config-panel-params--bypassed"
    : "";

  useEffect(() => {
    if (!customFlagsReplaceActive) {
      setReplaceLaunchConfirmOpen(false);
    }
  }, [customFlagsReplaceActive]);

  const closeCustomFlagsEditor = useCallback((save: boolean) => {
    if (save) {
      setTestFlags(customFlagsDraft);
    }
    setCustomFlagsEditorOpen(false);
  }, [customFlagsDraft]);

  const openCustomFlagsEditor = useCallback(() => {
    if (customFlagsEditorOpen) return;
    setCustomFlagsDraft(testFlags);
    setCustomFlagsEditorOpen(true);
  }, [testFlags, customFlagsEditorOpen]);

  const updateCustomFlagsPopoverPos = useCallback(() => {
    const anchor = customFlagsAnchorRef.current;
    if (!anchor) return;
    const rect = anchor.getBoundingClientRect();
    const inRailFlags = anchor.closest(".config-launch-dock__rail-flags") != null;
    const dockRight =
      anchor.closest("[data-config-panel]")?.getAttribute("data-launch-dock-position") === "right";

    if (inRailFlags || dockRight) {
      const panel = anchor.closest("[data-config-panel]");
      const workspace = panel?.querySelector(".config-rail-workspace");
      const leftCol = workspace?.querySelector(".config-rail-left");
      const rail = anchor.closest(".config-launch-rail");
      const leftRect = leftCol?.getBoundingClientRect();
      const railRect = rail?.getBoundingClientRect();
      const inset = 10;
      const spanLeft = (leftRect?.left ?? rect.left) + inset;
      const spanRight = (railRect?.left ?? rect.left) - inset;

      const nextPos = {
        top: rect.top,
        left: spanLeft,
        right: Math.max(inset, window.innerWidth - spanRight),
        width: Math.max(280, spanRight - spanLeft),
        placement: "rail-left" as const,
        maxHeight: 88,
      };
      setCustomFlagsPopoverPos((prev) =>
        prev
        && prev.top === nextPos.top
        && prev.left === nextPos.left
        && prev.right === nextPos.right
        && prev.width === nextPos.width
        && prev.placement === nextPos.placement
        && prev.maxHeight === nextPos.maxHeight
          ? prev
          : nextPos,
      );
      return;
    }

    const nextPos = {
      top: rect.top,
      left: rect.left,
      right: 0,
      width: rect.width,
      placement: "above" as const,
      maxHeight: 140,
    };
    setCustomFlagsPopoverPos((prev) =>
      prev
      && prev.top === nextPos.top
      && prev.left === nextPos.left
      && prev.right === nextPos.right
      && prev.width === nextPos.width
      && prev.placement === nextPos.placement
      && prev.maxHeight === nextPos.maxHeight
        ? prev
        : nextPos,
    );
  }, []);

  useLayoutEffect(() => {
    if (!customFlagsEditorOpen) return;
    updateCustomFlagsPopoverPos();
    const raf = requestAnimationFrame(updateCustomFlagsPopoverPos);
    return () => cancelAnimationFrame(raf);
  }, [customFlagsEditorOpen, updateCustomFlagsPopoverPos, launchDockPosition]);

  useEffect(() => {
    if (!customFlagsEditorOpen) return;
    let rafId = 0;
    const onResize = () => {
      if (rafId) return;
      rafId = requestAnimationFrame(() => {
        rafId = 0;
        updateCustomFlagsPopoverPos();
      });
    };
    window.addEventListener("resize", onResize);
    window.addEventListener("scroll", onResize, true);
    return () => {
      if (rafId) cancelAnimationFrame(rafId);
      window.removeEventListener("resize", onResize);
      window.removeEventListener("scroll", onResize, true);
    };
  }, [customFlagsEditorOpen, updateCustomFlagsPopoverPos]);

  useEffect(() => {
    if (!customFlagsEditorOpen) return;
    const onPointerDown = (e: MouseEvent) => {
      const target = e.target as Node;
      if (customFlagsAnchorRef.current?.contains(target)) return;
      if (customFlagsPopoverRef.current?.contains(target)) return;
      closeCustomFlagsEditor(true);
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") closeCustomFlagsEditor(true);
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [customFlagsEditorOpen, closeCustomFlagsEditor]);

  const renderCustomFlagsBlock = useCallback(() => {
    if (configView !== "full") return null;
    const blockClass = customFlagsReplaceActive
      ? "custom-flags-replace"
      : testFlagsEnabled
        ? "custom-flags-active"
        : "";
    const popoverPlacementBelow = customFlagsPopoverPos.placement === "below";
    const popoverRailLeft = customFlagsPopoverPos.placement === "rail-left";
    const popover = customFlagsEditorOpen
      ? createPortal(
          <div
            ref={customFlagsPopoverRef}
            className={`custom-flags-popover border rounded-sm${
              popoverPlacementBelow ? " custom-flags-popover--below" : ""
            }${popoverRailLeft ? " custom-flags-popover--rail-left" : ""}${
              customFlagsReplaceActive
                ? " custom-flags-popover--replace"
                : " custom-flags-popover--append"
            }`}
            style={
              popoverRailLeft
                ? {
                    top: customFlagsPopoverPos.top,
                    left: customFlagsPopoverPos.left,
                    right: customFlagsPopoverPos.right,
                    width: "auto",
                  }
                : {
                    top: customFlagsPopoverPos.top,
                    left: customFlagsPopoverPos.left,
                    width: customFlagsPopoverPos.width,
                  }
            }
            role="dialog"
            aria-label="Edit custom flags"
          >
            <textarea
              rows={popoverPlacementBelow ? 10 : 3}
              value={customFlagsDraft}
              onChange={(e) => setCustomFlagsDraft(e.target.value)}
              autoFocus
              placeholder="-m model.gguf --split-mode layer -c 32768 ..."
              className="custom-flags-popover__input w-full border font-mono px-2 py-1.5 leading-snug focus:outline-none rounded-sm"
              style={{ maxHeight: customFlagsPopoverPos.maxHeight }}
            />
            <p className="custom-flags-popover__hint font-mono uppercase tracking-wide mt-1 opacity-70">
              Click outside to save
            </p>
          </div>,
          document.body,
        )
      : null;

    return (
      <>
        <div ref={customFlagsAnchorRef} className="custom-flags-anchor relative">
          <div className={`custom-flags-block border rounded-sm overflow-hidden ${blockClass}`}>
            <div className="custom-flags-body px-2 py-1 flex items-center gap-1.5 min-h-0">
              <span className="type-tiny font-mono uppercase tracking-wider shrink-0 custom-flags-label">
                CUSTOM FLAGS
              </span>
              {testFlagsEnabled && (
                <input
                  type="text"
                  readOnly
                  value={testFlags}
                  onClick={openCustomFlagsEditor}
                  onFocus={openCustomFlagsEditor}
                  placeholder="-sm layer -smf32 1 ..."
                  title="Click to open editor"
                  className="custom-flags-input flex-1 min-w-0 border type-tiny font-mono px-2 py-0 leading-none focus:outline-none rounded-sm eng-flags-input cursor-text"
                />
              )}
              <div className="flex items-center gap-1 shrink-0 ml-auto">
                {testFlagsEnabled && (
                  <button
                    type="button"
                    onClick={() => setTestFlagsMode((m) => (m === "add" ? "replace" : "add"))}
                    className={`px-1.5 py-0 type-micro font-mono border rounded-sm transition-colors duration-150 cursor-pointer ${
                      testFlagsMode === "add" ? "mode-btn-add" : "mode-btn-replace"
                    }`}
                  >
                    {testFlagsMode === "add" ? "+ APPEND to config" : "= REPLACE config"}
                  </button>
                )}
                <button
                  type="button"
                  onClick={() => {
                    setCustomFlagsEditorOpen(false);
                    setTestFlagsEnabled((v) => !v);
                  }}
                  className={`px-1.5 py-0 type-micro font-mono border rounded-sm transition-colors duration-150 cursor-pointer ${
                    testFlagsEnabled ? "mode-btn-add" : "mode-btn-off"
                  }`}
                >
                  {testFlagsEnabled ? "ON" : "OFF"}
                </button>
              </div>
            </div>
          </div>
        </div>
        {popover}
      </>
    );
  }, [
    configView,
    testFlags,
    testFlagsEnabled,
    testFlagsMode,
    customFlagsReplaceActive,
    customFlagsEditorOpen,
    customFlagsDraft,
    customFlagsPopoverPos,
    openCustomFlagsEditor,
    launchDockPosition,
  ]);

  // Boost is cockpit state + mtp_*/dflash_* knobs; CLI keys (spec_type,
  // spec_draft_n_max/min) only exist after launch flattening. Derive the share row
  // from the live profile — the legacy bag keys are stripped on load.
  const shareSpecFields = useMemo(
    () => specShareFields(specBoostMethod, config, allParamsResolved, activeDflashVariant),
    [specBoostMethod, config, allParamsResolved, activeDflashVariant],
  );

  const shareLaunchConfig = useMemo((): FusionShareLaunchConfig => ({
    ctx: config.ctx,
    batch: config.batch,
    ubatch: config.ubatch,
    flashAttn: config.flash_attn != null ? String(config.flash_attn) : undefined,
    splitMode: config.split != null ? String(config.split) : undefined,
    kvQuant: config.kv_quant != null ? String(config.kv_quant) : undefined,
    reasoning: config.reasoning ?? null,
    specType: shareSpecFields.specType,
    specDraftNMax: shareSpecFields.nMax,
    specDraftNMin: shareSpecFields.nMin,
  }), [
    config.ctx,
    config.batch,
    config.ubatch,
    config.flash_attn,
    config.split,
    config.kv_quant,
    config.reasoning,
    shareSpecFields,
  ]);

  const benchParallelOptions = useMemo(() => {
    const runningEntry =
      selectedSlotIdx != null && selectedSlotIdx >= 0
        ? stack.find((s) => s.idx === selectedSlotIdx)
        : undefined;
    return templateParallelOptionsForProvider(
      resolvedProviders,
      runningEntry?.provider_type,
      allParamsResolved,
    );
  }, [resolvedProviders, selectedSlotIdx, stack, allParamsResolved]);

  const secondaryBenchParallelOptions = useMemo(() => {
    const secondaryEntry =
      fusionDisplay.secondarySlotIdx != null && fusionDisplay.secondarySlotIdx >= 0
        ? stack.find((s) => s.idx === fusionDisplay.secondarySlotIdx)
        : undefined;
    return templateParallelOptionsForProvider(
      resolvedProviders,
      secondaryEntry?.provider_type,
      allParamsResolved,
    );
  }, [resolvedProviders, fusionDisplay.secondarySlotIdx, stack, allParamsResolved]);

  const shareProfileMeta = useMemo(() => {
    const meta = ENV_META[selectedBinaryProfile];
    const provider = resolvedProviders?.find((p) => p.id === effectiveBackendType);
    const runningEntry =
      selectedSlotIdx != null && selectedSlotIdx >= 0
        ? stack.find((s) => s.idx === selectedSlotIdx)
        : undefined;
    const buildInfo =
      runningEntry?.build_info ??
      (provider ? profileEnvLookup(provider.buildInfoPerEnv, selectedBinaryProfile) : undefined);
    return {
      providerName: provider?.display_name || provider?.id,
      providerBuildVersion: buildInfo?.version ? `v${buildInfo.version}` : undefined,
      profileLabel: meta.label,
      cudaVersion: meta.cuda,
    };
  }, [selectedBinaryProfile, resolvedProviders, effectiveBackendType, selectedSlotIdx, stack]);

  const selectedGpuIndices = useMemo(() => {
    if (fullAutoMode) {
      if (!vramCalc.manifest) return [];
      return vramCalc.manifest.gpuAllocations
        .filter((a) => a.projectedLoadGb > 0.1)
        .map((a) => a.gpuIndex);
    }
    return parseDeviceSelection(config.device, gpus);
  }, [fullAutoMode, vramCalc.manifest, config.device, gpus]);

  const booterProps = useMemo(() => {
    const gpuLoadTargetsMib: Record<number, number> = {};
    for (const alloc of vramCalc.manifest?.gpuAllocations ?? []) {
      if (alloc.projectedLoadGb > 0.05) {
        gpuLoadTargetsMib[alloc.gpuIndex] = alloc.projectedLoadGb * 1024;
      }
    }
    if (selectedSlotIdx == null || selectedSlotIdx < 0) {
      return {
        gpuMask: "",
        vramTargetMib: committedVramMib,
        modelLayerTotal: model?.metadata?.n_layer ?? 0,
        gpuLoadTargetsMib,
      };
    }
    const entry = stack.find((s) => s.idx === selectedSlotIdx);
    const maskFromConfig = parseDeviceSelection(config.device, gpus).join(",");
    return {
      gpuMask: entry?.gpu || maskFromConfig || "",
      vramTargetMib: entry?.vram_mib ?? committedVramMib,
      modelLayerTotal: model?.metadata?.n_layer ?? 0,
      gpuLoadTargetsMib,
    };
  }, [
    selectedSlotIdx,
    stack,
    committedVramMib,
    model,
    config.device,
    vramCalc.manifest?.gpuAllocations,
  ]);


  /**
   * The plain MoE launch spills but the host can hold the experts: that is exactly the OVERDRIVE
   * case, so the glass says it and the right launch half becomes the obvious control. Never in
   * AUTOPILOT (OVERDRIVE is not offered there).
   */
  const expertNudge = useMemo(() => {
    if (!model || fullAutoMode) return false;
    if (Number(model.metadata?.n_expert ?? 0) <= 1) return false;
    if (String(config.cpu_moe ?? "off").trim().toLowerCase() === "on") return false;
    const m = vramCalc.manifest;
    if (!m) return false;
    const spills =
      !m.fits || m.style.launchPaint === "offload" || m.style.launchPaint === "nofit";
    if (!spills) return false;
    const rawWeightsGb = (model.metadata?.file_size_bytes ?? 0) / 1024 ** 3;
    const lookupGb = (model.ggufShape?.lookupTableBytes ?? 0) / 1024 ** 3;
    const residentWeightsGb = lookupGb > 4.0 ? Math.max(0, rawWeightsGb - lookupGb) : rawWeightsGb;
    const hostFreeGb = Math.max(0, m.ramAvailableGb || 0);
    return residentWeightsGb > 0 && residentWeightsGb <= Math.max(0, hostFreeGb - 1);
  }, [model, fullAutoMode, config.cpu_moe, vramCalc.manifest]);

  const shareHwTopo = useMemo(
    () => formatShareHwTopo(gpus, booterProps.gpuMask),
    [gpus, booterProps.gpuMask],
  );

  // ── Provider default param keys (for yellow accent on user-added params) ──
  const [providerDefaultKeys, setProviderDefaultKeys] = useState<Set<string>>(new Set());
  useEffect(() => {
    if (!effectiveBackendType) return;
    invoke<ProviderTemplate>("get_template", { providerId: effectiveBackendType })
      .then(template => setProviderDefaultKeys(new Set((template.params || []).map(p => p.key))))
      .catch(() => setProviderDefaultKeys(new Set()));
  }, [effectiveBackendType]);


  // Grouped free-chip params — everything owned by a dedicated cockpit/surface instrument is excluded.
  const groupedParams = useMemo(() => {
    const groups: Record<string, UserEditedTemplateParam[]> = {};
    for (const def of allParamsForDisplay) {
      if (def.hidden || isDedicatedSurfaceParam(def)) continue;
      const groupId = paramUiGroup(def.ui_group);
      if (groupId === SPEC_DECODING_GROUP) continue;
      if (!groups[groupId]) groups[groupId] = [];
      groups[groupId].push(def);
    }
    return groups;
  }, [allParamsForDisplay]);

  /** Unified KV is the template default; only an explicit `off` disables it. */
  const kvUnified = String(config.unified_kv ?? "on").trim().toLowerCase() !== "off";
  const hasUnifiedKvParam = providerHasParamKey(allParamsResolved, "unified_kv");

  const ctxStripProps = useMemo(() => {
    const slots = resolveParallelSlots(config, allParamsResolved);
    const n = typeof config.ctx === "number" ? config.ctx : parseInt(String(config.ctx), 10);
    const perSlot =
      slots > 1 && Number.isFinite(n) && n > 0 ? Math.floor(n / slots) : undefined;
    const ctxDef = allParamsResolved.find((p) => p.key === "ctx");
    const rawCtxValues = (() => {
      if (!ctxDef) return undefined;
      const seen = new Set((ctxDef.values || []).map(String));
      return [
        ...(ctxDef.values || []),
        ...(ctxDef.userAddedValues || []).filter((v) => !seen.has(String(v))),
      ];
    })();
    const ctxValues = ctxDef && rawCtxValues
      ? filterParamValuesForConfigView(ctxDef, rawCtxValues, cockpitValueView)
      : rawCtxValues;
    return {
      ctxValue: config.ctx as number | string | undefined,
      ctxDefault: ctxDef?.defaultValue,
      ctxValues,
      ctxStep: ctxDef?.step ?? 1024,
      onCtxChange: (v: number) => updateParam("ctx", v),
      ctxSlotCount: slots,
      ctxPerSlot: perSlot,
      learnedMarks: vramCalc.learnedCurveCtxs,
      forecastCurve: vramCalc.manifest?.forecastCurve,
      forecastFreeGb: vramCalc.manifest?.forecastFreeGb,
      trainedCtx: model?.metadata?.n_ctx_train ?? null,
      onPruneCustom: vramCalc.pruneLearnedCtxs,
      onPruneConfig: () => vramCalc.pruneLearnedCtxs(vramCalc.learnedCurveCtxs ?? []),
      kvUnified,
      onToggleKvUnified: hasUnifiedKvParam
        ? () => updateParam("unified_kv", kvUnified ? "off" : "on")
        : undefined,
    };
  }, [
    config,
    allParamsResolved,
    updateParam,
    cockpitValueView,
    vramCalc.learnedCurveCtxs,
    vramCalc.manifest?.forecastCurve,
    vramCalc.manifest?.forecastFreeGb,
    model?.metadata?.n_ctx_train,
    vramCalc.pruneLearnedCtxs,
    kvUnified,
    hasUnifiedKvParam,
  ]);

  const ctxDockedInCockpit = ctxCockpitDock === "cockpit";
  const showCtxAboveConfig =
    model
    && !modelIsDraftOnly
    && !modelIsAttachment
    && providerHasParamKey(allParamsResolved, "ctx")
    && (ctxStripProps.ctxValues?.length ?? 0) > 0
    && !ctxDockedInCockpit;

  const belowGroupKeys = useMemo(() => {
    const order = resolveGroupOrder(
      allParamsResolved,
      currentProvider?.groupOrder?.length ? currentProvider.groupOrder.map(normalizeUiGroup) : null,
    );
    return order.filter((groupId) => (groupedParams[groupId]?.length ?? 0) > 0);
  }, [allParamsResolved, currentProvider?.groupOrder, groupedParams]);

  useLayoutEffect(() => {
    if (!showRightColumn) return;
    const applyTop = () => {
      setLaunchRailUpperPadHeight(launchRailTopChromeMeasureRef.current?.offsetHeight ?? 0);
    };
    applyTop();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(applyTop);
    const topEl = launchRailTopChromeMeasureRef.current;
    if (topEl) observer.observe(topEl);
    return () => observer.disconnect();
  }, [showRightColumn, resolvedProviders, showCtxAboveConfig]);

  useLayoutEffect(() => {
    if (!showLaunchRail || hwMonitorOpen) return;
    const apply = () => {
      setLaunchRailDisplayHeight(launchRailDisplayMeasureRef.current?.offsetHeight ?? 0);
    };
    apply();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(apply);
    const displayEl = launchRailDisplayMeasureRef.current;
    if (displayEl) observer.observe(displayEl);
    return () => observer.disconnect();
  }, [showLaunchRail, hwMonitorOpen, model, gpus.length]);

  const builtProfiles = useMemo(() => {
    const currentProvider = resolvedProviders?.find((p) => p.id === effectiveBackendType);
    return ENV_ORDER.filter((env) => isProfileBuilt(currentProvider, env));
  }, [resolvedProviders, effectiveBackendType]);

  const belowGroupMetaById = useMemo(() => {
    const map = new Map<string, ParamGroupMeta>();
    for (const g of deriveParamGroups(belowGroupKeys)) map.set(g.id, g);
    return map;
  }, [belowGroupKeys]);

  const serviceCount = useMemo(
    () => belowGroupKeys.reduce((n, groupId) => n + (groupedParams[groupId]?.length ?? 0), 0),
    [belowGroupKeys, groupedParams],
  );

  const preflightParams = useMemo(
    () =>
      allParamsResolved.filter((def) => {
        const groupId = paramUiGroup(def.ui_group);
        return (
          !def.hidden
          && !isPanelChromeParam(def)
          && !isCockpitOwnedParam(def.key)
          && groupId !== SPEC_DECODING_GROUP
          && !SPEC_PROFILE_GROUP_SET.has(groupId)
        );
      }),
    [allParamsResolved],
  );

  const tunedCount = useMemo(() => {
    // Surface families count as one deviation each; compat has its own token.
    let free = 0;
    let sample = false;
    let throughput = false;
    for (const def of preflightParams) {
      if (!isParamTuned(def, config)) continue;
      if ((COMPAT_KEYS as readonly string[]).includes(def.key)) continue;
      if ((SAMPLER_KEYS as readonly string[]).includes(def.key)) {
        sample = true;
        continue;
      }
      if (def.key === "batch" || def.key === "ubatch") {
        throughput = true;
        continue;
      }
      free += 1;
    }
    return free + (sample ? 1 : 0) + (throughput ? 1 : 0);
  }, [preflightParams, config]);

  const tweaksCount = useMemo(
    () =>
      countTuned(
        allParamsResolved.filter((def) => (COMPAT_KEYS as readonly string[]).includes(def.key)),
        config,
      ),
    [allParamsResolved, config],
  );

  const ctxNumericForStrip = useMemo(() => {
    const raw = config.ctx;
    const n = typeof raw === "number" ? raw : parseInt(String(raw ?? ""), 10);
    if (Number.isFinite(n)) return n;
    return Number(allParamsResolved.find((p) => p.key === "ctx")?.defaultValue ?? 0);
  }, [config.ctx, allParamsResolved]);

  const slotsForStrip = useMemo(
    () => resolveParallelSlots(config, allParamsResolved),
    [config, allParamsResolved],
  );



  const handleSetTrimAll = useCallback(
    (all: boolean) => {
      if (all) {
        updateParams({
          cpu_moe: "on",
          n_cpu_moe: 0,
          moe_cache_auto: "on",
        });
      } else {
        updateParams({
          cpu_moe: "off",
          n_cpu_moe: 0,
          moe_cache_auto: "off",
          moe_cache_mib: 0,
          moe_cache_cpu_share: 0,
          ncmoe_strategy: "first",
        });
      }
    },
    [updateParams],
  );

  const handleSetMoeCacheAuto = useCallback(
    (auto: boolean) => {
      if (auto) {
        updateParams({ moe_cache_auto: "on" });
      } else {
        const seed =
          vramCalc.manifest?.moeOverdrive?.cacheMib
          ?? Math.round((vramCalc.manifest?.ncmoeTrim?.cacheGb ?? 0) * 1024);
        updateParams(
          seed > 0
            ? { moe_cache_auto: "off", moe_cache_mib: seed }
            : { moe_cache_auto: "off" },
        );
      }
    },
    [updateParams, vramCalc.manifest?.moeOverdrive?.cacheMib, vramCalc.manifest?.ncmoeTrim?.cacheGb],
  );

  const handleSetMoeCacheMib = useCallback(
    (mib: number) => {
      updateParams({
        moe_cache_auto: "off",
        moe_cache_mib: Math.max(0, Math.round(mib)),
      });
    },
    [updateParams],
  );

  const handleSetNCpuMoe = useCallback(
    (layers: number) => {
      const maxPartial = Math.max(0, planBlockCount > 1 ? planBlockCount - 1 : 64);
      const rounded = Math.max(0, Math.round(layers));
      if (planBlockCount > 1 && rounded >= planBlockCount) {
        handleSetTrimAll(true);
        return;
      }
      const clamped = Math.min(maxPartial, rounded);
      const wasAll = String(config.cpu_moe ?? "off").trim().toLowerCase() === "on";
      const prev = wasAll ? planBlockCount : Math.max(0, Math.round(Number(config.n_cpu_moe ?? 0) || 0));
      if (clamped === 0) {
        handleSetTrimAll(false);
      } else if ((prev === 0 && (Number(config.moe_cache_mib ?? 0) || 0) === 0) || wasAll) {
        updateParams({
          cpu_moe: "off",
          n_cpu_moe: clamped,
          moe_cache_auto: "on",
        });
      } else {
        updateParams({
          cpu_moe: "off",
          n_cpu_moe: clamped,
        });
      }
    },
    [planBlockCount, updateParams, handleSetTrimAll, config.cpu_moe, config.n_cpu_moe, config.moe_cache_mib],
  );

  const handleSetNcmoeStrategy = useCallback(
    (strategy: "first" | "light" | "smart") => {
      updateParams({ ncmoe_strategy: strategy });
    },
    [updateParams],
  );

  const paramGroupsCtx = useMemo<ParamGroupsCtx>(() => ({
    config,
    fullAutoFixed,
    configView,
    specCapabilities,
    specSimpleMode,
    providerDefaultKeys,
    updateParam,
    allParamsResolved,
    groupedParams,
    collapsedGroups,
    toggleGroup,
  }), [
    config,
    fullAutoFixed,
    configView,
    specCapabilities,
    specSimpleMode,
    providerDefaultKeys,
    updateParam,
    allParamsResolved,
    groupedParams,
    collapsedGroups,
    toggleGroup,
  ]);

  // ── Load param definitions when model/provider changes ───────────────────
  useEffect(() => {
    if (!model) {
      setUserEditedParams([]);
      return;
    }

    const backendType = effectiveBackendType;

    const prov = resolvedProviders?.find(p => p.id === backendType);
    if (prov && prov.userEditedTemplateParams) {
      setUserEditedParams(prov.userEditedTemplateParams || []);
    } else {
      invoke<ProviderTemplate>("get_template", { providerId: backendType })
        .then((template: ProviderTemplate) => {
          const tDefs: UserEditedTemplateParam[] = (template.params || []).map((p, i) => ({
            key: p.key,
            label: p.label,
            values: p.values as (string | number)[],
            order: i,
            hidden: p.hidden_default ?? false,
            defaultValue: p.default,
            flag: p.flag ?? undefined,
            ptype: p.ptype,
            step: p.step,
            ui_group: p.ui_group,
            note: p.note,
            pattern: p.pattern,
            sub_params: p.sub_params,
            dock: p.dock || undefined,
          }));
           setUserEditedParams(tDefs);
         })
         .catch(() => {});
    }

  }, [model, effectiveBackendType, resolvedProviders]);

  // ── Launch handler ───────────────────────────────────────────────────────
  const pulseLaunchAck = useCallback(() => {
    setLaunchAck(true);
    if (launchAckTimerRef.current) clearTimeout(launchAckTimerRef.current);
    launchAckTimerRef.current = setTimeout(() => {
      setLaunchAck(false);
      launchAckTimerRef.current = null;
    }, 140);
  }, []);

  useEffect(() => () => {
    if (launchAckTimerRef.current) clearTimeout(launchAckTimerRef.current);
  }, []);

  const buildCurrentLaunchConfig = useCallback((): EngineConfig | null => {
    if (!model) return null;

    const launchDraft = aliasFocused ? aliasInput : (aliasIsUserSet ? aliasInput : autoAlias);
    const { userSet: launchUserSet, committed: launchAlias } = resolveAliasCommit(
      launchDraft.trim(),
      aliasIsUserSet,
      autoAlias,
    );
    const finalAlias = resolveUniqueAlias(
      launchUserSet ? launchAlias : nextEngineAlias(stack),
      stack,
    );

    // The plan is passed into the payload, not saved to the provider: the CLI sees the
    // exact boundaries on the same click, with no async save to race the launch.
    const placement =
      placementOwned && layerPlan
        ? { tensorSplit: formatTensorSplit(layerPlan.applyTs) }
        : undefined;

    const built = buildLaunchFullConfig({
      model,
      finalAlias,
      config,
      effectiveBackendType,
      selectedBinaryProfile,
      fitLaunchSupported,
      fullAutoMode,
      configView,
      essentialFactoryKeys,
      specMethod: specBoostMethod,
      dflashVariant: activeDflashVariant,
      allParamsResolved,
      gpus,
      runningSlotsForPlan,
      vramManifest: vramCalc.manifest,
      testFlagsEnabled,
      testFlags,
      testFlagsMode,
      placement,
      smartBatchPush: false,
    });
    if (built) {
      const effectiveCpuMoe =
        modelIsMoe &&
        (autoTrimAllActive || String(config.cpu_moe ?? "off").trim().toLowerCase() === "on");
      const params = (built.extra_params ??= {});
      if (effectiveCpuMoe) {
        params.cpu_moe = "on";
        delete params.n_cpu_moe;
        params.moe_cache_mib =
          vramCalc.manifest?.moeOverdrive?.cacheMib ?? (Number(config.moe_cache_mib ?? 0) || 0);
        if (vramCalc.manifest?.moeOverdrive?.ssdPaged) {
          params.__no_host = true;
        } else {
          delete params.__no_host;
          // Unlock CUDA in-graph MoE cache lookup (`-lm none` / `-lm dio`) only when the user
          // left load_mode at default `auto` — an explicit `mmap` / `mlock` / etc. always wins.
          const recLoadMode = vramCalc.manifest?.moeOverdrive?.recommendedLoadMode;
          const curLoadMode = String(params.load_mode ?? "auto").trim().toLowerCase();
          if (recLoadMode && (curLoadMode === "" || curLoadMode === "auto")) {
            params.load_mode = recLoadMode;
          }
        }
        if (autoTrimAllActive && gpus.length > 1) {
          params.split = "layer";
        }
      } else if (!modelIsMoe) {
        delete params.cpu_moe;
        delete params.n_cpu_moe;
        delete params.moe_cache_mib;
        delete params.moe_cache_cpu_share;
        delete params.__no_host;
      } else {
        const trim = vramCalc.manifest?.ncmoeTrim;
        if (trim && trim.layers > 0) {
          params.n_cpu_moe = trim.layers;
          params.moe_cache_mib =
            trim.cacheGb > 0 ? Math.round(trim.cacheGb * 1024) : 0;
          if (activeNcmoeStrategy !== "first" && ncmoeOtPattern) {
            params.ncmoe_strategy = activeNcmoeStrategy;
            params.__ncmoe_ot = ncmoeOtPattern;
          } else {
            delete params.ncmoe_strategy;
            delete params.__ncmoe_ot;
          }
          if (trim.ssdPaged) {
            params.__no_host = true;
          } else {
            delete params.__no_host;
            const curLoadMode = String(params.load_mode ?? "auto").trim().toLowerCase();
            if (trim.recommendedLoadMode && (curLoadMode === "" || curLoadMode === "auto")) {
              params.load_mode = trim.recommendedLoadMode;
            }
          }
        } else {
          delete params.__no_host;
          delete params.__ncmoe_ot;
          delete params.ncmoe_strategy;
        }
      }
      const expertKv = resolveExpertUsedOverride(model?.metadata, config.expert_used_override).overrideKv;
      if (expertKv) {
        params.__override_kv_expert_used = expertKv;
      } else {
        delete params.__override_kv_expert_used;
      }
      if (modelIsMoe && (reapState.collectArmed || reapState.effectivePrunePct > 0)) {
        params.reap_profile = reapState.profileRef;
        params.reap_collect = reapState.collectArmed ? "on" : "off";
        params.reap_prune_pct = reapState.collectArmed ? 0 : reapState.effectivePrunePct;
      } else {
        delete params.reap_profile;
        delete params.reap_collect;
        delete params.reap_prune_pct;
      }
      if (ablateSpec.supported && ablateState.effectiveStrength > 0.01) {
        params.ablate_profile = ablateState.profileRef;
        params.ablate_strength = ablateState.effectiveStrength;
        params.ablate_gated = ablateState.gated ? "on" : "off";
        params.ablate_mid_layer = ablateState.midLayer ? "on" : "off";
        params.ablate_no_disclaimer = ablateState.noDisclaimer ? "on" : "off";
      } else {
        delete params.ablate_profile;
        delete params.ablate_strength;
        delete params.ablate_gated;
        delete params.ablate_mid_layer;
        delete params.ablate_no_disclaimer;
      }
    }
    return built;
  }, [
    model,
    aliasFocused,
    aliasInput,
    aliasIsUserSet,
    autoAlias,
    stack,
    config,
    effectiveBackendType,
    selectedBinaryProfile,
    fitLaunchSupported,
    fullAutoMode,
    configView,
    essentialFactoryKeys,
    specBoostMethod,
    allParamsResolved,
    gpus,
    runningSlotsForPlan,
    vramCalc.manifest,
    testFlagsEnabled,
    testFlags,
    testFlagsMode,
    placementOwned,
    layerPlan,
    autoTrimAllActive,
    modelIsMoe,
    activeNcmoeStrategy,
    ncmoeOtPattern,
    reapState,
    ablateSpec.supported,
    ablateState,
  ]);

  /** HS button hint: panel model / CTX / parallel differ from the live engine. */
  const isHotSwapStale = useCallback(
    (entry: StackEntry) => {
      if (entry.status !== "RUNNING") return false;
      const norm = (p: string) => p.replace(/\\/g, "/").toLowerCase();
      if (model?.path && entry.model_path) {
        if (norm(model.path) !== norm(entry.model_path)) return true;
      }
      const panelParallel = Math.max(1, Number(config.parallel) || 1);
      const liveParallel = Math.max(1, Number(entry.parallel) || 1);
      if (panelParallel !== liveParallel) return true;
      const panelCtx = Number(config.ctx);
      if (Number.isFinite(panelCtx) && panelCtx > 0 && entry.n_ctx > 0) {
        if (panelCtx !== entry.n_ctx) return true;
      }
      return false;
    },
    [model?.path, config.parallel, config.ctx],
  );

  /** Same-port relaunch: panel model + current chip config + parallel override. */
  const hotSwapEngineSeat = useCallback(
    async (opts: { slotIdx: number; port: number; alias: string; parallel?: number }) => {
      const parallel =
        opts.parallel != null
          ? Math.max(1, opts.parallel)
          : Math.max(1, Number(config.parallel) || 1);
      // Build from current live cockpit/panel knobs before stopping the running seat so
      // a missing model never stops a live engine.
      const base = buildCurrentLaunchConfig();
      if (!base) throw new Error("No model selected in panel — pick a model first.");
      await invoke("stop_engine_slot", { slotIdx: opts.slotIdx });
      await new Promise((r) => setTimeout(r, 450));
      updateParam("parallel", parallel);
      const extra: Record<string, unknown> = { ...(base.extra_params || {}), parallel };
      const launched = await invoke<{ idx: number; port: number; alias: string }>("launch_engine", {
        config: {
          ...base,
          alias: opts.alias,
          port: opts.port,
          extra_params: extra,
        },
      });
      // Re-focus the replaced engine (slot index may change after stop+launch)
      const focusIdx =
        typeof launched?.idx === "number"
          ? launched.idx
          : opts.slotIdx;
      handleSelectEngine(focusIdx);
      if (launched?.port) {
        dispatchAppEvent(EVENTS.launchSuccess, {
          alias: launched.alias ?? opts.alias,
          port: launched.port,
        });
      }
    },
    [config.parallel, buildCurrentLaunchConfig, updateParam, handleSelectEngine],
  );

  const performLaunch = useCallback(() => {
    if (!model) return;
    pulseLaunchAck();

    const launchDraft = aliasFocused ? aliasInput : (aliasIsUserSet ? aliasInput : autoAlias);
    const { userSet: launchUserSet, committed: launchAlias } = resolveAliasCommit(
      launchDraft.trim(),
      aliasIsUserSet,
      autoAlias,
    );
    const persistAliasAtLaunch = launchUserSet;
    const aliasToPersist = launchAlias;

    const fullConfig = buildCurrentLaunchConfig();
    if (!fullConfig) return;

    // 2-PT: when enabled and fewer than 2 points will exist after this launch, run calibration first
    // (safe low CTX -> target CTX) so it's 2 loads total instead of 3.
    const ctxValues = (() => {
      const ctxDef = allParamsResolved.find((param) => param.key === "ctx");
      return ctxDef
        ? visibleParamValuesOf(ctxDef)
            .map((value) => Number(value))
            .filter((value) => Number.isFinite(value) && value > 0)
        : [];
    })();
    const originalCtx = Number(config.ctx) || 32768;
    const existingCtxs = vramCalc.learnedCurveCtxs ?? [];
    const projectedCount = existingCtxs.includes(originalCtx)
      ? existingCtxs.length
      : existingCtxs.length + 1;
    const autoCalEnabled = fullAutoMode || loadForecastTwoPoint();
    const shouldTwoPoint =
      autoCalEnabled &&
      projectedCount < 2 &&
      ctxValues.length >= 2;
    if (shouldTwoPoint) {
      void startForecastCurveRun({
        modelPath: model.path,
        originalCtx,
        ctxOptions: ctxValues,
        buildConfig: (ctx) => {
          const next = buildCurrentLaunchConfig();
          if (!next) return null;
          const params = (next.extra_params ??= {});
          params.ctx = ctx;
          if (ctx !== originalCtx && params.cpu_moe === "on") {
            params.moe_cache_mib = 0;
          }
          return next;
        },
        applyCtx: (ctx) => updateParam("ctx", ctx),
        onTargetLaunched: () => {
          if (persistAliasAtLaunch) {
            persistAliasForModel(model.path, aliasToPersist);
            setAliasIsUserSet(true);
            setAliasInput(aliasToPersist);
          }
        },
      });
      return;
    }

    void onLaunch(fullConfig)
      .then((result) => {
        const resolvedAlias = result?.alias ?? fullConfig.alias;
        if (result?.port) {
          dispatchAppEvent(EVENTS.launchSuccess, { alias: resolvedAlias, port: result.port });
        }
        if (persistAliasAtLaunch) {
          persistAliasForModel(model.path, aliasToPersist);
          setAliasIsUserSet(true);
          setAliasInput(aliasToPersist);
        }
      })
      .catch((err: unknown) => {
        // `launch_engine` rejects with the serialized `BlackwellError`, not an `Error`.
        const msg = errorMessage(err);
        dispatchAppEvent(EVENTS.launchError, { message: msg });
      });
  }, [
    model,
    pulseLaunchAck,
    aliasInput,
    aliasIsUserSet,
    aliasFocused,
    autoAlias,
    buildCurrentLaunchConfig,
    onLaunch,
    specBoostMethod,
    config,
    allParamsResolved,
    vramCalc.learnedCurveCtxs,
    updateParam,
    fullAutoMode,
  ]);

  const handleOpenNobsproofCmd = useCallback(() => {
    const fullConfig = buildCurrentLaunchConfig();
    if (!fullConfig) return;
    void invoke<string>("open_nobsproof_cmd", {
      config: fullConfig,
      providerId: effectiveBackendType,
    }).catch((err: unknown) => {
      const msg = err instanceof Error ? err.message : String(err);
      dispatchAppEvent(EVENTS.launchError, { message: `NoBSproof CMD: ${msg}` });
    });
  }, [buildCurrentLaunchConfig, effectiveBackendType]);

  const handleOpenLlamaBenchCmd = useCallback(() => {
    const fullConfig = buildCurrentLaunchConfig();
    if (!fullConfig) return;
    void invoke<string>("open_llama_bench_cmd", {
      config: fullConfig,
      providerId: effectiveBackendType,
    }).catch((err: unknown) => {
      const msg = err instanceof Error ? err.message : String(err);
      dispatchAppEvent(EVENTS.launchError, { message: `llama-bench CMD: ${msg}` });
    });
  }, [buildCurrentLaunchConfig, effectiveBackendType]);

  const handleToggleNsysProfile = useCallback(() => {
    const next = !nsysProfileArmed;
    void invoke<boolean>("set_nsys_profile_armed", { armed: next })
      .then((armed) => setNsysProfileArmed(armed))
      .catch((err: unknown) => {
        const msg = err instanceof Error ? err.message : String(err);
        dispatchAppEvent(EVENTS.launchError, { message: `Nsight profile: ${msg}` });
      });
  }, [nsysProfileArmed]);
  const findModelForSeat = useCallback(
    (seat: LaunchSeat): ModelEntry | null => {
      const want = normalizeModelPath(seat.modelPath);
      const list = models ?? [];
      return list.find((m) => normalizeModelPath(m.path) === want) ?? null;
    },
    [models],
  );

  /**
   * Provisional VRAM reservation so the next endpoint's Full Auto topology
   * sees this engine before NVML/stack catch up (esp. multi-endpoint launches).
   */
  const syntheticSlotForLaunch = useCallback(
    (
      alias: string,
      m: ModelEntry,
      extra: Record<string, unknown> | undefined,
    ): import("../services/vram/shared").RunningSlotInfo => {
      const weightMib =
        m.metadata?.file_size_bytes != null
          ? m.metadata.file_size_bytes / (1024 * 1024)
          : 8192;
      // Weights + modest activation headroom — placement only, not a real FIT total.
      const est = Math.max(weightMib * 1.12, weightMib + 2048);
      const split = String(extra?.split ?? "none").trim().toLowerCase();
      const multi = split.length > 0 && split !== "none";
      if (multi && gpus.length > 1) {
        const picked = parseDeviceSelection(extra?.device, gpus);
        const activeIndices = picked.length >= 2 ? picked : gpus.map((g) => g.index);
        const activeSet = new Set(activeIndices);
        const n = activeIndices.length;
        return {
          alias,
          modelShort: (m.name || alias).slice(0, 30),
          vramMib: est,
          // computeGpuAvailableList matches numeric CUDA indices in the mask
          gpuMask: activeIndices.join(","),
          gpuBreakdownMib: gpus.map((g) => (activeSet.has(g.index) ? est / n : 0)),
        };
      }
      const deviceStr = String(extra?.device ?? "GPU-0");
      const nvIdx = parseInt(deviceStr.replace(/^GPU-/i, "").split("/")[0] || "0", 10) || 0;
      return {
        alias,
        modelShort: (m.name || alias).slice(0, 30),
        vramMib: est,
        gpuMask: String(nvIdx),
        gpuBreakdownMib: gpus.map((g) => (g.index === nvIdx ? est : 0)),
      };
    },
    [gpus],
  );

  const launchSeat = useCallback(
    async (
      seat: LaunchSeat,
      runningSlots: import("../services/vram/shared").RunningSlotInfo[],
    ): Promise<{
      port: number;
      alias: string;
      idx: number;
      slotInfo: import("../services/vram/shared").RunningSlotInfo;
    } | null> => {
      const m = findModelForSeat(seat);
      if (!m) {
        dispatchAppEvent(EVENTS.launchError, {
          message: `Endpoint: model not in library — ${seat.modelName || seat.modelPath}`,
        });
        return null;
      }
      const policy = getLaunchPolicy(seat.policyId);
      const aliasBase =
        seat.role === "brain"
          ? "BRAIN"
          : seat.role === "worker"
            ? "WORKER"
            : (seat.label || m.name || "ENGINE").slice(0, 24);
      const finalAlias = resolveUniqueAlias(
        aliasBase,
        stack,
        runningSlots.map((s) => s.alias),
      );
      const port = resolveSeatLaunchPort(seat);

      // Per-seat topology: never reuse the panel's FIT manifest (wrong model).
      // Null manifest → weight-based auto-split + freest-GPU pick vs runningSlots.
      const fullConfig = buildLaunchFullConfig({
        model: m,
        finalAlias,
        config: { ...seat.paramOverrides },
        effectiveBackendType: seat.providerId,
        selectedBinaryProfile:
          (seat.binaryProfile as typeof selectedBinaryProfile) || selectedBinaryProfile,
        fitLaunchSupported: policy.fitImplied || fitLaunchSupported,
        fullAutoMode: seat.policyId === "full_auto",
        configView: seat.policyId === "assisted_full" ? "full" : "essentials",
        essentialFactoryKeys,
        specMethod: boostMethodFromSeat(seat),
        allParamsResolved,
        gpus,
        runningSlotsForPlan: runningSlots,
        vramManifest: null,
        testFlagsEnabled: false,
        testFlags: "",
        testFlagsMode: "add",
        // An endpoint's model is not this panel's model: its layer table is not in the plan,
        // so the engine owns placement for that launch.
        smartBatchPush: false,
      });
      fullConfig.port = port;

      // Same path as App.handleLaunchEngine — returns StackEntry (idx, model_path, …)
      const launched = await invoke<{
        idx: number;
        port: number;
        alias: string;
        model_path?: string;
      }>("launch_engine", {
        config: fullConfig,
      });
      const alias = launched?.alias ?? finalAlias;
      const idx = typeof launched?.idx === "number" ? launched.idx : -1;
      // Catalog selection listens on engineLaunched (not launchSuccess).
      if (idx >= 0) {
        dispatchAppEvent(EVENTS.engineLaunched, {
          slotIdx: idx,
          modelPath: launched?.model_path || m.path,
        });
      }
      const slotInfo = syntheticSlotForLaunch(alias, m, fullConfig.extra_params);
      return {
        port: launched?.port ?? port,
        alias,
        idx,
        slotInfo,
      };
    },
    [
      findModelForSeat,
      stack,
      selectedBinaryProfile,
      fitLaunchSupported,
      essentialFactoryKeys,
      allParamsResolved,
      gpus,
      syntheticSlotForLaunch,
    ],
  );

  /**
   * Launch one endpoint set: every filled endpoint becomes a seat captured from
   * the cockpit. BRAIN goes first so the placement plan can see it, and models
   * that are already running are bound instead of launched twice.
   */
  const launchEndpointSet = useCallback(
    async (setIndex: number, endpointIds: string[]) => {
      const wanted = new Set(endpointIds);
      const sets = loadCatalogSets();
      const all = sets[setIndex] ?? [];
      const filled = all.filter((e) => wanted.has(e.id));
      if (filled.length === 0) {
        dispatchAppEvent(EVENTS.launchError, { message: "Endpoints: the set is empty" });
        return;
      }

      const panelPath = model?.path ? normalizeModelPath(model.path) : null;
      const policyId = resolveLaunchPolicyId({ fullAutoMode, configView });
      const providerId = effectiveBackendType || DEFAULT_PROVIDER_ID;
      const seats: LaunchSeat[] = [];
      for (const ep of filled) {
        const entry = (models ?? []).find(
          (m) => normalizeModelPath(m.path) === normalizeModelPath(ep.path),
        );
        if (!entry) {
          dispatchAppEvent(EVENTS.launchError, {
            message: `Endpoints: ${ep.role} model is not in the library`,
          });
          continue;
        }
        // A saved bag belongs to this endpoint's model and wins. Without one,
        // only the cockpit's own model can inherit its knobs; any other
        // endpoint launches on factory defaults instead of borrowing a draft
        // path that was picked for a different file.
        const bag = loadEndpointBag(ep.id);
        const sameAsPanel = panelPath != null && panelPath === normalizeModelPath(entry.path);
        seats.push(
          captureSeatFromPanel({
            model: entry,
            providerId: bag?.providerId ?? providerId,
            binaryProfile: bag?.binaryProfile ?? selectedBinaryProfile,
            policyId: bag?.policyId ?? policyId,
            config: bag ? bag.paramOverrides : sameAsPanel ? { ...config } : {},
            role: ep.role,
            label: ep.role === "brain" ? "BRAIN" : "WORKER",
            boostMethod: bag ? bag.boostMethod ?? "off" : sameAsPanel ? specBoostMethod : "off",
            modelSpecOverrides: bag?.modelSpecOverrides,
            portPolicy: bag?.portPolicy,
            seatId: ep.id,
          }),
        );
      }
      if (seats.length === 0) return;
      if (!seats.some((s) => s.role === "brain")) {
        dispatchAppEvent(EVENTS.launchError, {
          message: "Endpoints: fill BRAIN before launching a set",
        });
        return;
      }

      const plan = resolveLaunchPlan({
        seats,
        stack,
        availableModelPaths: (models ?? []).map((m) => m.path),
      });
      if (plan.errors.length) {
        dispatchAppEvent(EVENTS.launchError, {
          message: `Endpoints: ${plan.errors.join("; ")}`,
        });
        if (plan.launch.length === 0 && plan.bind.length === 0) return;
      }

      fusionDisplay.setMode(seats.length > 1 ? "dual" : "single");
      if (seats.length > 1 && loadCatalogEndpointsAbCompare()) {
        fusionDisplay.setOrient("stack");
      }

      // Sequential by design: Full Auto topology must see each prior seat's
      // provisional VRAM, or both seats pick the same freest GPU.
      let runningAcc = [...runningSlotsForPlan];
      for (const b of plan.bind) {
        if (runningAcc.some((s) => s.alias === b.alias)) continue;
        const entry = stack.find((s) => s.idx === b.slotIdx);
        if (entry) {
          runningAcc.push({
            alias: entry.alias,
            modelShort: (entry.model_name || "").slice(0, 30),
            vramMib: entry.vram_mib || 0,
            gpuMask: entry.gpu || "0",
            gpuBreakdownMib: entry.gpu_breakdown_mib,
          });
        }
      }

      const ordered = orderSeatsForLaunch(plan.launch);
      const batchSlots: number[] = plan.bind.map((b) => b.slotIdx).filter((idx) => idx >= 0);
      let selectedFirst = false;
      for (let i = 0; i < ordered.length; i++) {
        const seat = ordered[i]!;
        try {
          const r = await launchSeat(seat, runningAcc);
          if (r && r.port > 0) {
            runningAcc = [...runningAcc, r.slotInfo];
            if (r.idx >= 0) batchSlots.push(r.idx);
            if (!selectedFirst && r.idx >= 0) {
              handleSelectEngine(r.idx);
              selectedFirst = true;
            }
            dispatchAppEvent(EVENTS.launchSuccess, {
              alias: r.alias,
              port: r.port,
            });
            if (i < ordered.length - 1) {
              await new Promise((res) => setTimeout(res, 400));
            }
          }
        } catch (err) {
          // `launch_engine` rejects with the serialized `BlackwellError`, not an `Error`.
          dispatchAppEvent(EVENTS.launchError, {
            message: `Endpoint ${seat.role}: ${errorMessage(err)}`,
          });
        }
      }
      const uniqueBatch = [...new Set(batchSlots)];
      if (autoOpenTimerRef.current !== null) {
        window.clearTimeout(autoOpenTimerRef.current);
        autoOpenTimerRef.current = null;
      }
      endpointBatchRef.current =
        uniqueBatch.length > 0
          ? { slotIndices: uniqueBatch, autoOpened: false, startedAt: Date.now() }
          : null;
      setEndpointBatchTick((t) => t + 1);
    },
    [
      models,
      stack,
      config,
      model?.path,
      effectiveBackendType,
      selectedBinaryProfile,
      fullAutoMode,
      configView,
      specBoostMethod,
      launchSeat,
      runningSlotsForPlan,
      fusionDisplay,
      handleSelectEngine,
    ],
  );

  const endpointBatchRef = useRef<{
    slotIndices: number[];
    autoOpened: boolean;
    startedAt: number;
  } | null>(null);
  const [endpointBatchTick, setEndpointBatchTick] = useState(0);
  const autoOpenTimerRef = useRef<number | null>(null);
  const monitorFocusLatestRef = useRef(fusionDisplay.monitorFocus);
  monitorFocusLatestRef.current = fusionDisplay.monitorFocus;
  const setMonitorFocusRef = useRef(fusionDisplay.setMonitorFocus);
  setMonitorFocusRef.current = fusionDisplay.setMonitorFocus;

  useEffect(() => {
    return () => {
      if (autoOpenTimerRef.current !== null) {
        window.clearTimeout(autoOpenTimerRef.current);
        autoOpenTimerRef.current = null;
      }
    };
  }, []);

  useEffect(() => {
    const onLaunchEndpoints = (e: Event) => {
      const detail = (e as CustomEvent<CatalogLaunchEndpointsDetail>).detail;
      if (!detail?.endpointIds?.length) return;
      void launchEndpointSet(detail.setIndex, detail.endpointIds);
    };
    window.addEventListener(EVENTS.catalogLaunchEndpoints, onLaunchEndpoints);
    return () => {
      window.removeEventListener(EVENTS.catalogLaunchEndpoints, onLaunchEndpoints);
    };
  }, [launchEndpointSet]);

  // Auto-open Harness tab once every seat launched from ENDPOINTS finishes booting.
  useEffect(() => {
    const batch = endpointBatchRef.current;
    if (!batch || batch.autoOpened) return;
    const tracked = batch.slotIndices.map((idx) => stack.find((s) => s.idx === idx));
    const anyLive = tracked.some((s) => s && (s.status === "LOADING" || s.status === "RUNNING"));
    if (!anyLive) {
      if (Date.now() - batch.startedAt > 5000) {
        endpointBatchRef.current = null;
      }
      return;
    }
    const allReady = tracked.every((s) => s?.status === "RUNNING");
    if (!allReady) return;
    batch.autoOpened = true;
    if (!loadCatalogEndpointsAutoHarness()) return;
    if (autoOpenTimerRef.current !== null) {
      window.clearTimeout(autoOpenTimerRef.current);
    }
    autoOpenTimerRef.current = window.setTimeout(() => {
      autoOpenTimerRef.current = null;
      if (monitorFocusLatestRef.current) setMonitorFocusRef.current(false);
      dispatchAppEvent(EVENTS.navigateHarness);
    }, 550);
  }, [stack, endpointBatchTick]);


  const endEndpointEdit = useCallback(
    (saved: boolean) => {
      const prev = endpointEdit;
      setEndpointEdit(null);
      endpointHydrateLockRef.current = false;
      if (prev) {
        dispatchAppEvent(EVENTS.catalogEndpointEditEnded, {
          saved,
          endpointId: prev.endpointId,
          role: prev.role,
          setIndex: prev.setIndex,
        });
      }
    },
    [endpointEdit],
  );

  /** Put a saved endpoint bag back into the cockpit (policy, Boost, params). */
  const applyEndpointBagToPanel = useCallback(
    async (bag: EndpointBag) => {
      if (bag.policyId === "full_auto") {
        setFullAuto(true);
      } else {
        setFullAuto(false);
        setConfigViewMode(bag.policyId === "assisted_full" ? "full" : "essentials");
      }
      if (bag.providerId) setSelectedProvider(bag.providerId);
      if (bag.binaryProfile) {
        setSelectedBinaryProfile(bag.binaryProfile as typeof selectedBinaryProfile);
      }

      const method = bag.boostMethod ?? "off";
      // Soft-set the Boost chip only; do not run applyFullAutoCockpit, which would
      // replan parallel/kv/draft against the bag we are restoring.
      setSpeedBoost(method);
      try {
        await applySpecBoostProfiles({
          providerId: bag.providerId || effectiveBackendType || DEFAULT_PROVIDER_ID,
          method,
          setProviders: setResolvedProviders,
        });
      } catch (err) {
        console.error("[endpoint-edit] applySpecBoostProfiles failed:", err);
      }

      const factory = factoryDefaultsFromParams(allParamsResolved);
      const clearStale: Record<string, unknown> = {};
      for (const k of Object.keys(config)) {
        if (
          k.startsWith("mtp_")
          || k.startsWith("dflash_")
          || k === "dflash_draft_model"
          || k === "spec_draft_model"
        ) {
          if (!(k in bag.paramOverrides)) clearStale[k] = "";
          continue;
        }
        if (isCapturableParamKey(k) && !(k in bag.paramOverrides) && factory[k] !== undefined) {
          clearStale[k] = factory[k];
        }
      }
      updateParams({ ...clearStale, ...bag.paramOverrides });
    },
    [
      config,
      allParamsResolved,
      effectiveBackendType,
      setFullAuto,
      setConfigViewMode,
      setSelectedProvider,
      setSelectedBinaryProfile,
      setSpeedBoost,
      setResolvedProviders,
      updateParams,
    ],
  );

  // Hydrate the bag once the endpoint's model and its param defs have landed.
  useEffect(() => {
    if (!endpointEdit || endpointEdit.applied) return;
    if (!model?.path) return;
    if (normalizeModelPath(model.path) !== normalizeModelPath(endpointEdit.modelPath)) return;
    if (!allParamsResolved.length) return;

    const bag = loadEndpointBag(endpointEdit.endpointId);
    setEndpointEdit((prev) => (prev ? { ...prev, applied: true } : prev));
    if (!bag) return;
    endpointHydrateLockRef.current = true;
    void applyEndpointBagToPanel(bag).catch((err) => {
      console.error("[endpoint-edit] hydrate failed:", err);
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps -- apply once per endpoint/path
  }, [
    endpointEdit?.endpointId,
    endpointEdit?.applied,
    endpointEdit?.modelPath,
    model?.path,
    allParamsResolved.length,
    applyEndpointBagToPanel,
  ]);

  const saveEndpointEdit = useCallback(() => {
    if (!endpointEdit) return;
    if (!model?.path) {
      dispatchAppEvent(EVENTS.launchError, { message: "Endpoint edit: no model loaded" });
      return;
    }
    if (normalizeModelPath(model.path) !== normalizeModelPath(endpointEdit.modelPath)) {
      dispatchAppEvent(EVENTS.launchError, {
        message: "Endpoint edit: select this endpoint's model in the catalog first",
      });
      return;
    }
    const seat = captureSeatFromPanel({
      model,
      providerId: effectiveBackendType || DEFAULT_PROVIDER_ID,
      binaryProfile: selectedBinaryProfile,
      policyId: resolveLaunchPolicyId({ fullAutoMode, configView }),
      config,
      role: endpointEdit.role,
      label: endpointEdit.role === "brain" ? "BRAIN" : "WORKER",
      boostMethod: specBoostMethod,
      seatId: endpointEdit.endpointId,
    });
    saveEndpointBag(endpointEdit.endpointId, seat);
    dispatchAppEvent(EVENTS.catalogEndpointsChanged);
    dispatchAppEvent(EVENTS.launchSuccess, {
      alias: `${endpointEdit.role.toUpperCase()} config saved`,
      port: 0,
    });
    endEndpointEdit(true);
  }, [
    endpointEdit,
    model,
    effectiveBackendType,
    selectedBinaryProfile,
    fullAutoMode,
    configView,
    config,
    specBoostMethod,
    endEndpointEdit,
  ]);

  // Strip → panel: EDIT / SAVE / CANCEL on one endpoint row.
  useEffect(() => {
    const onEdit = (e: Event) => {
      const detail = (e as CustomEvent<CatalogEndpointEditDetail>).detail;
      if (!detail?.endpointId || !detail.modelPath) return;
      if (detail.role !== "brain" && detail.role !== "worker") return;
      endpointHydrateLockRef.current = false;
      setEndpointEdit({
        endpointId: detail.endpointId,
        role: detail.role,
        setIndex: detail.setIndex,
        modelPath: detail.modelPath,
        applied: false,
      });
    };
    const onSave = () => saveEndpointEdit();
    const onCancel = () => endEndpointEdit(false);

    window.addEventListener(EVENTS.catalogEndpointEdit, onEdit);
    window.addEventListener(EVENTS.catalogEndpointSave, onSave);
    window.addEventListener(EVENTS.catalogEndpointCancel, onCancel);
    return () => {
      window.removeEventListener(EVENTS.catalogEndpointEdit, onEdit);
      window.removeEventListener(EVENTS.catalogEndpointSave, onSave);
      window.removeEventListener(EVENTS.catalogEndpointCancel, onCancel);
    };
  }, [saveEndpointEdit, endEndpointEdit]);

  const acknowledgeReplaceLaunch = useCallback(() => {
    try {
      sessionStorage.setItem(KEYS.customFlagsReplaceAck, "1");
    } catch { /* ignore quota / private mode */ }
    setReplaceLaunchConfirmOpen(false);
    performLaunch();
  }, [performLaunch]);

  const handleAddToStack = useCallback(() => {
    if (!model) return;
    if (selectedProfileIsBuilding) return;
    if (!isLaunchableMain(model)) {
      dispatchAppEvent(EVENTS.launchError, {
        message: isAttachmentModel(model)
          ? "This file is an attachment (Engram table, projector or adapter) — it cannot be launched as a main model."
          : "Draft models cannot be launched as mains — select a main model and assign this file as the draft.",
      });
      return;
    }
    if (specNeedsExternalDraft && !draftPathValid) {
      dispatchAppEvent(EVENTS.launchError, {
        message: "Select a draft model (.gguf) for speculative decoding before launch.",
      });
      return;
    }
    const now = Date.now();
    if (now - lastLaunchAtRef.current < 60) return;
    lastLaunchAtRef.current = now;

    if (customFlagsReplaceActive) {
      let acked = false;
      try {
        acked = sessionStorage.getItem(KEYS.customFlagsReplaceAck) === "1";
      } catch { /* ignore */ }
      if (!acked) {
        setReplaceLaunchConfirmOpen(true);
        return;
      }
    }

    performLaunch();
  }, [
    model,
    selectedProfileIsBuilding,
    effectiveBackendType,
    customFlagsReplaceActive,
    specNeedsExternalDraft,
    draftPathValid,
    performLaunch,
  ]);

  // Custom providers: never hard-block on VRAM forecast / HW_LOCKED (soft warn only).
  // Soft message can show while fits=false; button must stay clickable.
  const launchDisabled =
    !model
    || modelIsDraftOnly
    || modelIsAttachment
    || (specNeedsExternalDraft && !draftPathValid)
    || selectedProfileIsBuilding
    || (
      !isCustomProvider
      && !softLaunchForecast
      && (
        vramCalc.manifest?.scenario === "HW_LOCKED"
        || (vramCalc.manifest != null && !vramCalc.manifest.fits)
      )
    );

  // Keyboard launch — Ctrl+Enter triggers ignite ONLY while the OPS config panel is visible
  useEffect(() => {
    const handler = (e: KeyboardEvent) => {
      if (!e.ctrlKey || (e.key !== "Enter" && e.code !== "NumpadEnter")) return;
      if (launchDisabled) return;
      const panel = document.querySelector("[data-config-panel]") as HTMLElement | null;
      if (!panel || panel.offsetParent === null || panel.getBoundingClientRect().width === 0) return;
      e.preventDefault();
      e.stopPropagation();
      handleAddToStack();
    };
    window.addEventListener("keydown", handler, true);
    return () => window.removeEventListener("keydown", handler, true);
  }, [launchDisabled, handleAddToStack]);

  // Legacy path when MODELS_KEYBOARD_NAV_ENABLED is turned back on
  useEffect(() => {
    const handler = () => {
      handleAddToStack();
    };
    window.addEventListener(EVENTS.launchEngine, handler);
    return () => window.removeEventListener(EVENTS.launchEngine, handler);
  }, [handleAddToStack]);

  const onboardingDisplay = onboardingDisplayClasses(setupGuide);

  // Onboarding owns the phosphor panel — hide provider/profile/config chrome until dismiss.
  if (setupGuide.active) {
    return (
      <div
        className="flex flex-col h-full min-h-0 overflow-hidden"
        data-config-panel
        data-onboarding-active
      >
        <div
          className={onboardingDisplay.area}
          /* face is published on <html> by DisplayFaceSync */
        >
          <div className={onboardingDisplay.frame}>
            <div className="phosphor-screen-inner phosphor-display-surface">
              {setupGuide.showWelcome ? (
                <WelcomeAnimation onComplete={setupGuide.completeWelcome} />
              ) : (
                <SetupGuideDisplay
                  phase={setupGuide.phase}
                  pathsDone={setupGuide.pathsDone}
                  runtimeReady={setupGuide.runtimeReady}
                  runtimeChecked={setupGuide.runtimeChecked}
                  modelsDeferred={setupGuide.modelsDeferred}
                  modelsCount={setupGuide.modelsCount}
                  catalogLoaded={setupGuide.catalogLoaded}
                  libraryLinked={setupGuide.libraryLinked}
                  finishError={setupGuide.dismissError}
                  onDeferModels={setupGuide.deferModels}
                  onDismiss={setupGuide.dismiss}
                />
              )}
            </div>
          </div>
        </div>
      </div>
    );
  }

  if (!model) {
    // "Nothing selected" and "nothing to select" are different states. The
    // second one used to render the first one's dead-end hint — after finishing
    // setup with an empty library the whole OPERATIONS pane was a cul-de-sac.
    // Wait for the first catalog fetch: the actions would be a lie while
    // `list_models` is still in flight.
    if ((models?.length ?? 0) === 0 && setupGuide.catalogLoaded) {
      return (
        <LibraryEmptyState
          libraryLinked={setupGuide.libraryLinked}
          gpus={gpus}
          systemInfo={systemInfo}
        />
      );
    }
    return (
      <div className="flex flex-col items-center justify-center h-full eng-empty font-mono">
        <div className="text-center config-empty-enter">
          <div className="text-3xl mb-3 eng-empty__glyph">⬡</div>
          <p className="text-xs tracking-widest uppercase">SELECT A MODEL</p>
          <p className="type-label mt-1 opacity-50">Choose from the catalog to configure</p>
        </div>
      </div>
    );
  }

  return (
    <div
      className="flex flex-col h-full min-h-0 overflow-hidden"
      data-config-panel
      data-launch-dock-position={launchDockPosition}
      data-launch-dock-collapsed={launchDockCollapsed && launchDockPosition === "bottom" ? "true" : "false"}
      data-hw-monitor-open={hwMonitorOpen ? "true" : "false"}
      data-hw-monitor-dock={hwMonitorDock}
      data-engines-in-rail={enginesInRail ? "true" : "false"}
    >
      <div
        ref={launchDockMainRef}
        className={`config-panel-body flex flex-1 min-h-0 min-w-0${
          showRightColumn ? " config-panel-body--split" : " config-panel-body--stacked"
        }`}
        data-monitor-focus={fusionDisplay.monitorFocus ? "1" : undefined}
      >
        <div className="config-panel-center-stack flex flex-col flex-1 min-h-0 min-w-0">
          <div ref={launchRailTopChromeMeasureRef} className="config-panel-top-chrome flex-shrink-0">
        <EngineProviderProfileBar
          providers={resolvedProviders}
          selectedProvider={selectedProvider}
          onSelectProvider={(id) => {
            setSelectedProvider(id);
            writeStorage(KEYS.lastProvider, id);
          }}
          builtProfiles={builtProfiles}
          selectedBinaryProfile={selectedBinaryProfile}
          onSelectProfile={handleSelectBinaryProfile}
          isProfileBuilding={isProfileBuilding}
        />

      {/*
        Above-config zone (near VRAM): CTX strip only. Group pinning is retired —
        every param has a cockpit, dock, or maintenance-bay home.
      */}
      {showCtxAboveConfig && (
        <div
          className={`config-params-above-shell config-params-above-shell--with-ctx relative${paramsBypassedClass}`}
        >
          <div className="config-params-above-ctx px-3 pb-1.5 min-w-0">
            <CockpitCtxStrip {...ctxStripProps} className="w-full" />
          </div>
        </div>
      )}
          </div>

      <div className="config-rail-workspace flex-1 min-h-0">
      <div
        className={
          showRightColumn || launchDockPosition === "bottom"
            ? "config-rail-left flex flex-col flex-1 min-h-0 min-w-0"
            : "contents"
        }
      >
      <EngineGpuForecast
        visible={visible}
        displayMeasureRef={hwMonitorOpen || showLaunchRail ? launchRailDisplayMeasureRef : undefined}
        onboardingArea={onboardingDisplay.area}
        onboardingFrame={onboardingDisplay.frame}
        displayTexture={displayTexture}
        fitLaunchSupported={fitLaunchSupported}
        fullAutoMode={fullAutoMode}
        onFitLaunchChange={(nextFullAuto) => {
          if (nextFullAuto) {
            // Mode switch only. Do not auto-apply a goal plan: the user may be
            // entering Autopilot just to inspect it, and a write here can race
            // the profile switch.
            setFullAuto(true);
          } else {
            setFullAuto(false);
            setAutoGoal(null);
            setAutoSpecOverride(null);
            saveFullAutoGoal(null);
            saveFullAutoSpecOverride(null);
          }
        }}
        showFitOrDeviceChrome={!modelIsDraftOnly && !modelIsAttachment && (fitLaunchSupported || Boolean(model && gpus.length > 0))}
        showGpuAssign={Boolean(model && !modelIsDraftOnly && !modelIsAttachment && gpus.length > 0 && !fullAutoMode)}
        expertNudge={expertNudge}
        onSetTrimAll={handleSetTrimAll}
        gpus={gpus}
        deviceValue={config.device}
        splitValue={config.split}
        splitValues={splitParamDef?.values?.length ? splitParamDef.values : ["none", "layer", "row", "tensor"]}
        launchChrome={launchChrome}
        hideTensorSplit={!tensorSplitSupported}
        onDeviceChange={(v) => {
          if (launchChrome.chromeDisabled || launchChrome.deviceLocked) return;
          updateParam("device", v);
          if (isSplitModeActive(config.split)) updateParam("split", "none");
        }}
        onDeviceToggle={(gpuIndex) => {
          if (launchChrome.chromeDisabled || launchChrome.deviceLocked) return;
          const next = toggleDeviceSelection(
            parseDeviceSelection(config.device, gpus),
            gpuIndex,
            config.split,
            gpus.map((g) => g.index),
          );
          updateParam("device", next.device);
          updateParam("split", next.split);
        }}
        onSplitChange={(v) => {
          if (launchChrome.chromeDisabled || launchChrome.splitLocked) return;
          const next = reconcileDeviceOnSplitChange(
            String(v),
            parseDeviceSelection(config.device, gpus),
            gpus,
            excludedAutoSplitGpus,
          );
          updateParam("split", next.split);
          updateParam("device", next.device);
        }}
        onDeviceSelect={(gpuIndex) => {
          if (launchChrome.chromeDisabled || launchChrome.deviceLocked) return;
          updateParam("device", `GPU-${gpuIndex}`);
          if (isSplitModeActive(config.split)) {
            updateParam("split", "none");
          }
        }}
        manifest={vramCalc.manifest}
        selectedGpuIndices={selectedGpuIndices}
        excludedAutoSplitGpus={excludedAutoSplitGpus}
        onToggleExcludeAutoSplit={toggleExcludeAutoSplit}
        isValidating={vramCalc.isValidating || vramCalc.isEvaluating}
        onValidate={vramCalc.validate}
        placementActive={placementOwned}
        layerPlan={layerPlan}
        planKvSource={planKvSource}
        planSqueezed={planSqueezed}
        modelPath={model?.path}
        ctxTokens={
          typeof config.ctx === "number" ? config.ctx : parseInt(String(config.ctx ?? ""), 10) || undefined
        }
        kvQuant={String(config.kv_quant ?? "f16")}
        splitMode={String(config.split ?? "none")}
        batch={Number(config.batch ?? 0) || undefined}
        ubatch={Number(config.ubatch ?? 0) || undefined}
        backendSampling={hasBackendSamplingParam ? backendSamplingOn : undefined}
        onToggleBackendSampling={hasBackendSamplingParam ? handleToggleBackendSampling : undefined}
        binaryProfile={selectedBinaryProfile}
        isModelRunning={isModelRunning}
        activeEngineAlias={activeEngineAlias}
        activeEnginePort={activeEnginePort}
        selectedSlotIdx={selectedSlotIdx}
        supportsFusion={supportsFusion}
        engineStatus={selectedSlotIdx != null && selectedSlotIdx >= 0 ? stack.find((s) => s.idx === selectedSlotIdx)?.status : undefined}
        booterProps={booterProps}
        draftOnly={modelIsDraftOnly}
        attachmentKind={modelAttachmentKind}
        incomplete={modelIncomplete}
        onRestage={modelIncomplete ? handleRestageIncomplete : undefined}
        restageStatus={modelIncomplete ? restageStatus : null}
        modelMeta={model?.metadata}
        modelName={model?.name}
        modelQuant={model?.quant}
        shareProfileMeta={shareProfileMeta}
        shareLaunchConfig={shareLaunchConfig}
        shareHwTopo={shareHwTopo}
        gpuIdleBaselineMib={gpuIdleBaselineMib}
        modelIsMoe={modelIsMoe}
        onSetMoeCacheAuto={handleSetMoeCacheAuto}
        onSetMoeCacheMib={handleSetMoeCacheMib}
        nCpuMoe={activeNCpuMoe}
        maxNCpuMoe={Math.max(0, planBlockCount > 1 ? planBlockCount - 1 : 0)}
        onSetNCpuMoe={handleSetNCpuMoe}
        ncmoeStrategy={activeNcmoeStrategy}
        hasVariableExpertLayers={hasVariableExpertLayers}
        hasSmartProfile={hasSmartProfile}
        moeProfileTokens={moeProfileTokens}
        ncmoeTrimIndices={ncmoeTrimIndices}
        onSetNcmoeStrategy={handleSetNcmoeStrategy}
        reapPrunePct={reapState.effectivePrunePct}
        reapSavedGb={reapSavedMib / 1024}
        reapCollectArmed={reapState.collectArmed}
        reapProfileName={reapState.profileName}
        reapProfileTokens={reapState.activeProfile?.total_tokens ?? 0}
        showEjectBelowVram={showEjectBelowVram}
        stack={stack}
        models={models}
        onSelectEngine={handleSelectEngine}
        isHotSwapStale={isHotSwapStale}
        onHotSwap={(entry) => {
          void hotSwapEngineSeat({
            slotIdx: entry.idx,
            port: entry.port,
            alias: entry.alias,
          }).catch((e) => {
            dispatchAppEvent(EVENTS.launchError, {
              message: `Hot-swap failed: ${String(e)}`,
            });
          });
        }}
        onRelaunchSeat={async ({ slotIdx, port, alias, parallel }) => {
          await hotSwapEngineSeat({ slotIdx, port, alias, parallel });
        }}
        benchParallelOptions={benchParallelOptions}
        secondaryBenchParallelOptions={secondaryBenchParallelOptions}
        dualActive={fusionDisplay.dualActive}
        dualArmed={fusionDisplay.dualArmed}
        canDual={fusionDisplay.canDual}
        dualOrient={fusionDisplay.orient}
        onToggleDual={fusionDisplay.toggleDual}
        onToggleOrient={fusionDisplay.toggleOrient}
        secondarySlotIdx={fusionDisplay.secondarySlotIdx}
        onPinSecondary={fusionDisplay.pinSecondaryOrCycle}
        monitorFocus={fusionDisplay.monitorFocus}
        onToggleMonitor={() => {
          const next = !fusionDisplay.monitorFocus;
          fusionDisplay.setMonitorFocus(next);
        }}
        hwMonitorOpen={hwMonitorOpen}
        onToggleHwMonitor={toggleHwMonitor}
        showHarnessOpen={
          stack.some((s) => s.status === "RUNNING") && !stack.some((s) => s.status === "LOADING")
        }
        onOpenHarness={() => {
          if (fusionDisplay.monitorFocus) fusionDisplay.setMonitorFocus(false);
          dispatchAppEvent(EVENTS.navigateHarness);
        }}
      />

      {hwBelowDisplay && (
        <div className={`config-hw-below-display ${hwMonitorStyles.belowDisplay}`}>
          <HwMonitor placement="below" modelLoading={hasLoadingEngine} />
        </div>
      )}

      <div
        className={
          launchDockPosition === "right"
            ? "config-rail-main-column flex flex-col flex-1 min-h-0 min-w-0"
            : `config-panel-center flex flex-col min-h-0 ${launchDockPosition === "bottom" ? "flex-1" : ""}`
        }
      >

      {/*
        Unified scroll column: cockpit + (Assisted) chip groups + open harness.
        Full Auto = hero cockpit only. Assisted Essentials = command cockpit + essentials.
        Assisted Full = compact power cockpit (no Smart) + full chips.
      */}
      <div
        className={`config-params-scroll px-4 py-3 relative flex-1 overflow-y-auto eink-scrollbar eink-panel min-h-0${
          fullAutoFixed ? " config-params-scroll--full-auto" : ""
        }`}
      >
        {endpointEdit ? (
          <div
            className={`catalog-endpoint-edit-banner catalog-endpoint-edit-banner--${endpointEdit.role}`}
            role="status"
          >
            <span className="catalog-endpoint-edit-banner__label">
              EDITING {endpointEdit.role.toUpperCase()} · SET {endpointEdit.setIndex + 1}
            </span>
            <span className="catalog-endpoint-edit-banner__hint">
              Tune the cockpit, then SAVE to store these knobs on the endpoint.
            </span>
            <span className="catalog-endpoint-edit-banner__actions">
              <button
                type="button"
                className="catalog-endpoint-edit-banner__btn catalog-endpoint-edit-banner__btn--save"
                onClick={saveEndpointEdit}
              >
                SAVE
              </button>
              <button
                type="button"
                className="catalog-endpoint-edit-banner__btn"
                onClick={() => endEndpointEdit(false)}
              >
                CANCEL
              </button>
            </span>
          </div>
        ) : null}
        {model && !modelIsDraftOnly && !modelIsAttachment && !modelIncomplete && !showCockpitSurface && isCustomProvider && (
          <div className="mb-3 pb-3 border-b section-divider px-1">
            <p className="type-label font-mono config-muted leading-relaxed">
              Cockpit controls bind to Master param keys (ctx, parallel, kv_quant, reasoning…).
              Add them via CONFIG catalog or <span className="eng-note-emph">Starter pack</span>.
            </p>
          </div>
        )}
        <EngineBoostSection
          show={Boolean(model && !modelIsDraftOnly && !modelIsAttachment && !modelIncomplete && showCockpitSurface)}
          wrapperClass={
            fullAutoFixed
              ? "mb-3"
              : "mb-3 pb-3 border-b section-divider"
          }
          codingMode={codingMode}
          speedBoost={speedBoost}
          brains={brains}
          think={think}
          thinkOptions={cockpitThinkOptions}
          applyCockpit={applyFullAutoCockpit}
          cockpitOpts={cockpitOpts}
          capabilities={specCapabilities}
          dflashLibraryReady={dflashLibraryReady}
          dflashGettable={dflashGettable}
          dflashDraftLabel={dflashDraftLabel}
          activeDflashVariant={activeDflashVariant}
          dflashDraftPath={currentDraftPath}
          mtpDraftLabel={mtpDraftLabel}
          mtpDraftPath={mtpDraftPath}
          mtpBakedIn={mtpBakedIn}
          specFileRows={specLocalFileRows}
          onPickSpecFile={handleConfirmLibraryDraft}
          modelHubId={
            model?.hfModelId
              ? model.hfModelId.split("/").filter(Boolean).slice(0, 2).join("/")
              : undefined
          }
          onPickRepoDraft={handlePickRepoDraft}
          kvQuantValues={cockpitKvValuesBound}
          parallelValues={cockpitParallelValues}
          showAgents={cockpitShowAgents}
          showMemory={cockpitShowMemory}
          showThink={cockpitShowThink}
          showBoost={cockpitShowBoost}
          modelPath={model?.path ?? null}
          batchSlot={<BatchRangeSlider variant="grid" defs={allParamsResolved} config={config} onChange={updateParam} />}
          configViewSlot={
            !fullAutoFixed ? (
              <ConfigViewToggle
                view={configView}
                onChange={(view) => {
                  setConfigViewMode(view);
                  if (view === "essentials") {
                    setTestFlagsEnabled(false);
                    setCustomFlagsEditorOpen(false);
                  }
                }}
              />
            ) : undefined
          }
          flagToggles={cockpitFlagToggles}
          agentsFromTemplateOnly={isCustomProvider}
          layout={fullAutoFixed ? "hero" : "normal"}
          powerMode={powerCockpitMode}
          rawSpecTypes={factoryRawSpecTypes}
          activeRawSpecType={activeRawSpecType}
          onRawSpecType={(raw) => {
            // Raw factory types only — product Off/MTP/DFlash use onSpeedBoost alone.
            if (raw == null) return;
            void applyFullAutoCockpit(codingMode, "off", brains, think, {
              powerUser: true,
              rawSpecType: raw,
            });
          }}
          specDetailParams={cockpitSpecDetailParams}
          embedCtx={ctxDockedInCockpit}
          ctxStripProps={ctxStripProps}
          instrumentSlot={
            <CockpitInstruments
              defs={allParamsResolved}
              config={config}
              onChange={updateParam}
              onTask={applyWorkloadPreset}
              modelSampler={modelSampler}
              onModelDefaults={applyModelDefaults}
              showBatch={false}
              modelPath={model?.path ?? null}
              modelIsMoe={Number(model?.metadata?.n_expert ?? 0) > 1}
              modelMeta={model?.metadata ?? null}
              providerId={currentProvider?.id ?? "ggml-master"}
            />
          }
          reap={
            reapSpec.supported
              ? ({
                  supported: true,
                  nLayer: reapSpec.layerCount,
                  nExpert: reapSpec.totalExperts,
                  profiles: reapProfiles,
                  state: reapState,
                  savedGb: reapSavedMib / 1024,
                  onPatch: updateParams,
                  onRefresh: refreshReapProfiles,
                } satisfies ReapSwapBundle)
              : undefined
          }
          ablate={
            ablateSpec.supported
              ? ({
                  supported: true,
                  nLayer: ablateSpec.layerCount,
                  nEmbd: ablateSpec.embeddingLength,
                  nStream: ablateSpec.streamCount,
                  profiles: ablateProfiles,
                  state: ablateState,
                  livePort: ablateLivePort,
                  onPatch: updateParams,
                  onRefresh: refreshAblateProfiles,
                } satisfies AblateSwapBundle)
              : undefined
          }
          autoGoal={fullAutoFixed ? autoGoal : null}
          onAutoGoal={fullAutoFixed ? handleAutoGoal : undefined}
          onAutoSpec={fullAutoFixed ? handleAutoSpec : undefined}
          autoWorkload={fullAutoFixed ? autoWorkload : null}
          onAutoWorkload={fullAutoFixed ? handleAutoWorkload : undefined}
          modelDefaultsAvailable={fullAutoFixed ? Boolean(modelSampler) : false}
          modelDefaultsActive={fullAutoFixed ? autoModelDefaultsActive : false}
          onModelDefaults={fullAutoFixed ? applyModelDefaults : undefined}
          autoFitState={fullAutoFixed ? autoFitState : undefined}
          autoFixing={fullAutoFixed ? vramCalc.isValidating : false}
          onTakeControl={fullAutoFixed ? handleTakeControl : undefined}
        />
        {model && modelIncomplete?.missing === 1 && (
          <IncompleteEngramAttach modelPath={model.path} />
        )}
        {!modelIsNonLaunchable && !(model && !modelIsDraftOnly && !modelIsAttachment && !modelIncomplete && showCockpitSurface) && (
          <CockpitInstruments
            defs={allParamsResolved}
            config={config}
            onChange={updateParam}
            onTask={applyWorkloadPreset}
            modelSampler={modelSampler}
            onModelDefaults={applyModelDefaults}
            standalone
            modelPath={model?.path ?? null}
            modelIsMoe={Number(model?.metadata?.n_expert ?? 0) > 1}
            modelMeta={model?.metadata ?? null}
            providerId={currentProvider?.id ?? "ggml-master"}
          />
        )}


        {/* PRE-FLIGHT — resolved machine state, not a form. */}
        {!fullAutoFixed && !modelIsNonLaunchable && (
          <PreflightStrip
            templateVersion={currentProvider?.templateVersion}
            ctxLabel={ctxNumericForStrip > 0 ? formatTokenLabel(ctxNumericForStrip) : "—"}
            slots={slotsForStrip}
            kvQuant={
              config.kv_quant != null && String(config.kv_quant) !== ""
                ? String(config.kv_quant)
                : undefined
            }
            unifiedKv={kvUnified}
            flashOn={String(config.flash_attn ?? "on").toLowerCase() !== "off"}
            gpuCount={gpus.length}
            splitLabel={config.split != null ? String(config.split) : undefined}
            batch={config.batch as string | number | undefined}
            ubatch={config.ubatch as string | number | undefined}
            tunedCount={tunedCount}
            tweaksCount={tweaksCount}
            serviceCount={serviceCount}
            serviceOpen={serviceOpen}
            onToggleService={toggleService}
            onAddParam={() => setShowEngineCatalogSearch(true)}
          />
        )}

        {/* USER'S EXTRA — closed by default; every remaining param + catalog additions. */}
        {!fullAutoFixed && serviceOpen && !modelIsNonLaunchable && (
          <div className={paramsBypassedClass}>
            <div className={serviceBayStyles.bay}>
              <div className={serviceBayStyles.bar}>
                <span className={serviceBayStyles.title}>USER'S EXTRA</span>
                <button
                  type="button"
                  onClick={() => setShowEngineCatalogSearch(true)}
                  className={`config-panel-toolbar-chip ${serviceBayStyles.catalog} px-1.5 py-0.5 type-tiny font-mono rounded-sm flex-shrink-0`}
                  title="Add any parameter from the live engine catalog — the list is read from the running engine"
                >
                  + PARAM CATALOG
                </button>
              </div>
              <div className={serviceBayStyles.body}>
                {serviceCount === 0 ? (
                  <div className={serviceBayStyles.empty}>
                    {allParamsForDisplay.length === 0
                      ? "No parameters in the live catalog yet."
                      : "You haven't added any custom parameters from the catalog yet — use + PARAM CATALOG above."}
                  </div>
                ) : (
                  <div className="config-params-below config-params-below--1c min-w-0">
                    {belowGroupKeys.map((groupId, groupIdx) => {
                      const group = belowGroupMetaById.get(groupId);
                      if (!group) return null;
                      return (
                        <div key={groupId} data-group-zone="below" data-group-idx={groupIdx} data-group-id={groupId}>
                          {renderParamGroup(paramGroupsCtx, group)}
                        </div>
                      );
                    })}
                  </div>
                )}
              </div>
            </div>
          </div>
        )}

        {!fullAutoFixed
          && uiDensityCompact
          && configView === "full"
          && launchDockPosition === "bottom"
          && !launchDockCollapsed ? (
          <div className="config-launch-dock__flags-scroll">{renderCustomFlagsBlock()}</div>
        ) : null}
      </div>

      {launchDockPosition === "bottom" && !modelIsNonLaunchable && (
        <EngineLaunchDock
          position="bottom"
          showRightColumn={showRightColumn}
          launchDockCollapsed={launchDockCollapsed}
          onExpandCollapsedDock={() => {
            setLaunchDockCollapsed(false);
            saveLaunchDockCollapsed(false);
          }}
          fullAutoFixed={fullAutoFixed}
          modelIsDraftOnly={modelIsDraftOnly}
          renderCustomFlags={renderCustomFlagsBlock}
          uiDensityCompact={uiDensityCompact}
          configView={configView}
          aliasDisplayValue={aliasDisplayValue}
          aliasIsUserSet={aliasIsUserSet}
          aliasShowClr={aliasShowClr}
          autoAlias={autoAlias}
          onAliasChange={(v) => setAliasInput(v)}
          onAliasFocus={handleAliasFocus}
          onAliasBlur={handleAliasBlur}
          onAliasClear={handleAliasClear}
          portRow={basePortParamDef ? renderParamRow(paramGroupsCtx, basePortParamDef, false, 0, { surface: "dock", rail: false }) : null}
          isDev={isDevBuild()}
          onOpenNobsproofCmd={handleOpenNobsproofCmd}
          onOpenLlamaBenchCmd={handleOpenLlamaBenchCmd}
          onToggleNsysProfile={handleToggleNsysProfile}
          nsysProfileArmed={nsysProfileArmed}
          launchDisabled={launchDisabled}
          replaceLaunchConfirmOpen={replaceLaunchConfirmOpen}
          onCancelReplaceLaunch={() => setReplaceLaunchConfirmOpen(false)}
          acknowledgeReplaceLaunch={acknowledgeReplaceLaunch}
          onLaunchClick={handleAddToStack}
          launchHint={
            vramCalc.manifest?.moeOverdrive?.active
              ? vramCalc.manifest.moeOverdrive.ssdPaged
                ? "Ctrl+Enter · Trim ALL (--no-host)"
                : "Ctrl+Enter · Trim ALL"
              : vramCalc.manifest?.ncmoeTrim?.ssdPaged
                ? "Ctrl+Enter · Trim (--no-host)"
                : undefined
          }
          launchAck={launchAck}
          customFlagsReplaceActive={customFlagsReplaceActive}
          customFlagsLaunchActive={customFlagsLaunchActive}
          isCustomProvider={isCustomProvider}
          hasModel={Boolean(model)}
          selectedProfileIsBuilding={selectedProfileIsBuilding}
          specNeedsExternalDraft={specNeedsExternalDraft}
          draftPathValid={draftPathValid}
          enginesInRail={enginesInRail}
          stack={stack}
          models={models}
          selectedSlotIdx={selectedSlotIdx ?? null}
          onSelectEngine={handleSelectEngine}
          secondarySlotIdx={fusionDisplay.secondarySlotIdx}
          onPinSecondary={fusionDisplay.pinSecondaryOrCycle}
          isHotSwapStale={isHotSwapStale}
          onHotSwap={(entry) => {
            void hotSwapEngineSeat({
              slotIdx: entry.idx,
              port: entry.port,
              alias: entry.alias,
            }).catch((e) => {
              dispatchAppEvent(EVENTS.launchError, {
                message: `Hot-swap failed: ${String(e)}`,
              });
            });
          }}
        />
      )}
      </div>
      </div>
      </div>
        </div>

      {showRightColumn && (
        <>
          <div
            role="separator"
            aria-orientation="vertical"
            aria-valuenow={launchRailWidth}
            aria-label="Resize side column"
            className={`launch-rail-split-handle catalog-split-handle${launchRailDragging ? " is-dragging" : ""}`}
            onMouseDown={(e) => {
              e.preventDefault();
              startLaunchRailDrag();
            }}
            onDoubleClick={resetLaunchRailWidth}
            title="Drag to resize side column · double-click to reset"
          />
          <div
            className={`config-launch-rail flex flex-col flex-shrink-0 min-h-0 min-w-0 self-stretch${
              hwMonitorOpen && !showLaunchRail ? " config-launch-rail--hw-only" : ""
            }`}
            style={{ width: launchRailWidth }}
          >
            {launchRailUpperPadHeight > 0 && !hwMonitorOpen ? (
              <div
                className="launch-rail-upper-pad flex-shrink-0"
                style={{ height: launchRailUpperPadHeight }}
                aria-hidden
              />
            ) : null}
            <div className="launch-rail-body flex flex-col flex-1 min-h-0 min-w-0">
            {hwInRail && (
              <div className={hwMonitorStyles.slot}>
                <HwMonitor placement="rail" modelLoading={hasLoadingEngine} />
              </div>
            )}
            {showLaunchRail && !hwMonitorOpen && launchRailDisplayHeight > 0 ? (
              <div
                className="launch-rail-align-pad flex-shrink-0"
                style={{ height: launchRailDisplayHeight }}
                aria-hidden
              />
            ) : null}
            {showLaunchRail && !modelIsNonLaunchable && (
              <EngineLaunchDock
                position="right"
                fullAutoFixed={fullAutoFixed}
                modelIsDraftOnly={modelIsDraftOnly}
                renderCustomFlags={renderCustomFlagsBlock}
                uiDensityCompact={uiDensityCompact}
                configView={configView}
                aliasDisplayValue={aliasDisplayValue}
                aliasIsUserSet={aliasIsUserSet}
                aliasShowClr={aliasShowClr}
                autoAlias={autoAlias}
                onAliasChange={(v) => setAliasInput(v)}
                onAliasFocus={handleAliasFocus}
                onAliasBlur={handleAliasBlur}
                onAliasClear={handleAliasClear}
                portRow={basePortParamDef ? renderParamRow(paramGroupsCtx, basePortParamDef, false, 0, { surface: "dock", rail: true }) : null}
                isDev={isDevBuild()}
                onOpenNobsproofCmd={handleOpenNobsproofCmd}
                onOpenLlamaBenchCmd={handleOpenLlamaBenchCmd}
                onToggleNsysProfile={handleToggleNsysProfile}
                nsysProfileArmed={nsysProfileArmed}
                launchDisabled={launchDisabled}
                replaceLaunchConfirmOpen={replaceLaunchConfirmOpen}
                onCancelReplaceLaunch={() => setReplaceLaunchConfirmOpen(false)}
                acknowledgeReplaceLaunch={acknowledgeReplaceLaunch}
                onLaunchClick={handleAddToStack}
                launchHint={
            vramCalc.manifest?.moeOverdrive?.active
              ? vramCalc.manifest.moeOverdrive.ssdPaged
                ? "Ctrl+Enter · Trim ALL (--no-host)"
                : "Ctrl+Enter · Trim ALL"
              : vramCalc.manifest?.ncmoeTrim?.ssdPaged
                ? "Ctrl+Enter · Trim (--no-host)"
                : undefined
          }
                launchAck={launchAck}
                customFlagsReplaceActive={customFlagsReplaceActive}
                customFlagsLaunchActive={customFlagsLaunchActive}
                isCustomProvider={isCustomProvider}
                hasModel={Boolean(model)}
                selectedProfileIsBuilding={selectedProfileIsBuilding}
                specNeedsExternalDraft={specNeedsExternalDraft}
                draftPathValid={draftPathValid}
                enginesInRail={enginesInRail}
                stack={stack}
                models={models}
                selectedSlotIdx={selectedSlotIdx ?? null}
                onSelectEngine={handleSelectEngine}
                secondarySlotIdx={fusionDisplay.secondarySlotIdx}
                onPinSecondary={fusionDisplay.pinSecondaryOrCycle}
                isHotSwapStale={isHotSwapStale}
                onHotSwap={(entry) => {
                  void hotSwapEngineSeat({
                    slotIdx: entry.idx,
                    port: entry.port,
                    alias: entry.alias,
                  }).catch((e) => {
                    dispatchAppEvent(EVENTS.launchError, {
                      message: `Hot-swap failed: ${String(e)}`,
                    });
                  });
                }}
              />
            )}
            </div>
          </div>
        </>
      )}
      </div>

      {showEngineCatalogSearch && (
        <ParamCatalogSearch
          providerId={effectiveBackendType}
          existingKeys={allParamsResolved.map((d) => d.key)}
          existingParams={allParamsResolved.map((d) => ({
            key: d.key,
            flag: d.flag,
            ui_group: d.ui_group,
          }))}
          onAdd={(entry) => { void handleEngineCatalogAdd(entry); }}
          onClose={() => setShowEngineCatalogSearch(false)}
        />
      )}
    </div>
  );
}
