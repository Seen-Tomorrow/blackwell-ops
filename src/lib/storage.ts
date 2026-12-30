import { isDisplayTexture, type DisplayTexture } from "./displayTexture";
import { isIndustrialBezelTexture, type IndustrialBezelTexture } from "./industrialBezelTexture";
import { APP_DEFAULTS } from "./appDefaults";
import type { LaunchDockPosition } from "./launchDockLayout";
import {
  clampLaunchDockRailWidth,
  LAUNCH_DOCK_POSITION_DEFAULT,
  LAUNCH_DOCK_RAIL_WIDTH_DEFAULT,
} from "./launchDockLayout";
import type {
  ConfigViewMode,
  GpuControlOcMode,
  GpuControlPreset,
  GpuControlSavedState,
  GpuControlSharedPreset,
  ScreenRecordEncoder,
  ScreenRecordFps,
  ScreenRecordQuality,
  ScreenRecordTarget,
} from "./types";

/**
 * Centralized localStorage registry — every `BlackOps-*` key lives in `KEYS` below.
 * Static keys are `BlackOps-{kebab-case}`; dynamic ones append `:{id}`.
 */

export const STORAGE_PREFIX = "BlackOps-" as const;

// ── Power user ─────────────────────────────────────────────────────────────

export type PowerUserState = "locked" | "unlocked" | "permanently";

function isPowerUserState(value: string | null): value is PowerUserState {
  return value === "locked" || value === "unlocked" || value === "permanently";
}

export function loadPowerUserState(): PowerUserState {
  const current = readStorage(KEYS.powerUser);
  return isPowerUserState(current) ? current : "locked";
}

export function savePowerUserState(state: PowerUserState): void {
  writeStorage(KEYS.powerUser, state);
}

export function isPowerUserActive(state: PowerUserState): boolean {
  return state !== "locked";
}

/** CONFIG / catalog editor unlocked — any user can toggle; not admin. */
export function isEditorUnlocked(state: PowerUserState): boolean {
  return isPowerUserActive(state);
}

/** DEV preview: show CONFIG as user (restricted) instead of unrestricted DEV. */
export function loadConfigDevPreviewAsUser(): boolean {
  return readStorage(KEYS.configDevPreviewAsUser) === "1";
}

export function saveConfigDevPreviewAsUser(previewAsUser: boolean): void {
  writeStorage(KEYS.configDevPreviewAsUser, previewAsUser ? "1" : "0");
}

export function cyclePowerUserState(current: PowerUserState): PowerUserState {
  if (current === "locked") return "unlocked";
  if (current === "unlocked") return "permanently";
  return "locked";
}

// ── Static keys (BlackOps-* kebab-case) ─────────────────────────────────────

export const KEYS = {
  powerUser: `${STORAGE_PREFIX}power-user`,
  /** DEV only — when "user", CONFIG applies user restrictions for preview. */
  configDevPreviewAsUser: `${STORAGE_PREFIX}config-dev-preview-as-user`,
  lastProvider: `${STORAGE_PREFIX}last-provider`,
  foundryMode: `${STORAGE_PREFIX}foundry-mode`,
  testFlags: `${STORAGE_PREFIX}test-flags`,
  testFlagsOn: `${STORAGE_PREFIX}test-flags-on`,
  testFlagsMode: `${STORAGE_PREFIX}test-flags-mode`,
  /** sessionStorage — user acknowledged REPLACE launch confirm this session */
  customFlagsReplaceAck: `${STORAGE_PREFIX}custom-flags-replace-ack`,
  collapsedGroups: `${STORAGE_PREFIX}collapsed-groups`,
  lastModel: `${STORAGE_PREFIX}last-model`,
  sortField: `${STORAGE_PREFIX}sort-field`,
  sortDir: `${STORAGE_PREFIX}sort-dir`,
  uiZoom: `${STORAGE_PREFIX}ui-zoom`,
  uiTextScale: `${STORAGE_PREFIX}ui-text-scale`,
  uiDensity: `${STORAGE_PREFIX}ui-density`,
  fullAutoGoal: `${STORAGE_PREFIX}full-auto-goal`,
  fullAutoSpecOverride: `${STORAGE_PREFIX}full-auto-spec-override`,
  catalogDraftFilter: `${STORAGE_PREFIX}catalog-draft-filter`,
  paramCreatorMode: `${STORAGE_PREFIX}param-creator-mode`,
  selectedSlotIdx: `${STORAGE_PREFIX}selected-slot-idx`,
  /** Forecast: after a fresh launch, add a second CTX point automatically (2 extra loads). */
  forecastTwoPoint: `${STORAGE_PREFIX}forecast-two-point`,
  /** Embedded harness: last selected workspace directory. */
  harnessLastWorkspace: `${STORAGE_PREFIX}harness-last-workspace`,
  /** BW Native harness (DEV): last selected workspace directory. */
  nativeHarnessLastWorkspace: `${STORAGE_PREFIX}native-harness-last-workspace`,
  /** Embedded harness: collapsible fusion telemetry strip state ("1" = collapsed). */
  harnessFusionCollapsed: `${STORAGE_PREFIX}harness-fusion-collapsed`,
  /** Embedded harness: fusion telemetry layout ("side" | "stack" | "single"). */
  harnessFusionLayout: `${STORAGE_PREFIX}harness-fusion-layout`,
  /** Embedded harness: saved workspace project paths. */
  harnessProjects: `${STORAGE_PREFIX}harness-projects`,
  /** Embedded harness: pinned thread IDs. */
  harnessPinnedThreads: `${STORAGE_PREFIX}harness-pinned-threads`,
  /** Embedded harness: show thinking/reasoning accordions ("0" = hidden). */
  harnessShowThinking: `${STORAGE_PREFIX}harness-show-thinking`,
  /** Embedded harness: built-in Filesystem MCP toggle ("0" = off, default on). */
  harnessMcpFs: `${STORAGE_PREFIX}harness-mcp-fs`,
  /** Embedded harness: built-in Windows Servicing MCP toggle ("0" = off, default on). */
  harnessMcpWin: `${STORAGE_PREFIX}harness-mcp-win`,
  /** Embedded harness: built-in Network Servicing MCP toggle ("0" = off, default on). */
  harnessMcpNet: `${STORAGE_PREFIX}harness-mcp-net`,
  /** Embedded harness: built-in Web MCP toggle ("0" = off, default on). */
  harnessMcpWeb: `${STORAGE_PREFIX}harness-mcp-web`,
  /** Embedded harness: left sidebar width in pixels. */
  harnessSidebarWidth: `${STORAGE_PREFIX}harness-sidebar-width`,
  /** Embedded harness: main chat pane font size in px (11-20, default 14). */
  harnessChatFontSize: `${STORAGE_PREFIX}harness-chat-font-size`,
  /** Embedded harness: MITM Delete Guard mode ("ask" | "block" | "allow", default "ask"). */
  harnessDeleteGuard: `${STORAGE_PREFIX}harness-delete-guard`,
  /** Embedded harness: multi-agent swarm routing mode ("worker_pool" | "tiered" | "brain_first"). */
  harnessSwarmMode: `${STORAGE_PREFIX}harness-swarm-mode`,


  appTheme: `${STORAGE_PREFIX}app-theme`,
  logSearchBySlot: `${STORAGE_PREFIX}log-search-by-slot`,
  logsAnsiEnabled: `${STORAGE_PREFIX}logs-ansi-enabled`,
  /** Legacy session-log pref (UI removed — capture is on unless BLACKWELL_SESSION_LOG=0). */
  sessionLogEnabled: `${STORAGE_PREFIX}session-log-enabled`,
  /** Dev: fake installed version for in-app updater testing (e.g. "1.0.9"). */
  devUpdateVersionFake: `${STORAGE_PREFIX}dev-update-version-fake`,
  fusionHeroTpsMode: `${STORAGE_PREFIX}fusion-hero-tps`,
  /** Fusion slot bank visualizer template ("die" | "spec" | "bank"). */
  fusionSlotTemplate: `${STORAGE_PREFIX}fusion-slot-template`,
  /** Fusion display: single pane vs dual BRAIN+WORKER panes. */
  fusionDisplayMode: `${STORAGE_PREFIX}fusion-display-mode`,
  /** Dual fusion pane orientation: side | stack. */
  fusionDualOrient: `${STORAGE_PREFIX}fusion-dual-orient`,
  /** Pinned secondary fusion slot (-1 / missing = auto). */
  fusionSecondarySlotIdx: `${STORAGE_PREFIX}fusion-secondary-slot-idx`,
  /** Monitor focus — hide chrome, keep fusion + HW. */
  /** MONITOR window memory — last outer size/pos while in monitor (physical px). */
  monitorWindow: `${STORAGE_PREFIX}monitor-window`,
  monitorFocusMode: `${STORAGE_PREFIX}monitor-focus-mode`,
  /** Running engines panel under VRAM display — show/hide. */
  enginesPanelVisible: `${STORAGE_PREFIX}engines-panel-visible`,
  /** Built-in screen recorder preferences (FPS, encoder, target, auto-record bench). */
  screenRecorderPrefs: `${STORAGE_PREFIX}screen-recorder-prefs`,


  configParamLegend: `${STORAGE_PREFIX}config-param-legend`,
  displayTexture: `${STORAGE_PREFIX}display-texture`,
  industrialBezelTexture: `${STORAGE_PREFIX}industrial-bezel-texture`,
  sidePanelTexture: `${STORAGE_PREFIX}side-panel-texture`,
  sidePanelRecess: `${STORAGE_PREFIX}side-panel-recess`,
  /** Engine config launch dock — bottom bar or right rail (`bottom` | `right`). */
  launchDockPosition: `${STORAGE_PREFIX}launch-dock-position`,
  /** Set when user picks dock position manually — disables viewport auto-suggest. */
  launchDockPositionExplicit: `${STORAGE_PREFIX}launch-dock-position-explicit`,
  rightRailCollapsed: `${STORAGE_PREFIX}right-rail-collapsed`,
  launchDockCollapsed: `${STORAGE_PREFIX}launch-dock-collapsed`,
  launchDockRailWidth: `${STORAGE_PREFIX}launch-dock-rail-width`,
  /** Config panel — live HW monitor column (any dock layout). */
  hwMonitorOpen: `${STORAGE_PREFIX}hw-monitor-open`,
  /** HW monitor placement: right rail vs under fusion display. */
  hwMonitorDock: `${STORAGE_PREFIX}hw-monitor-dock`,
  /** HW monitor widget density: full readings vs compact (short) widgets. */
  hwMonitorDensity: `${STORAGE_PREFIX}hw-monitor-density`,

  /** HW monitor — per-core CPU grid expanded under CPU header. */
  hwMonitorCpuCoresOpen: `${STORAGE_PREFIX}hw-monitor-cpu-cores-open`,
  /** HW monitor — per-NVMe drive list expanded under NVMe header. */
  hwMonitorNvmeOpen: `${STORAGE_PREFIX}hw-monitor-nvme-open`,
  /** HW monitor — individual widget visibility toggles (totals / cpu / drive / gpus). */
  hwMonitorWidgets: `${STORAGE_PREFIX}hw-monitor-widgets`,
  /** HW monitor widget dim (0.2–1); expanded OC full; launch block excluded. */
  hwMonitorDim: `${STORAGE_PREFIX}hw-monitor-dim`,
  /** Telemetry polling intervals (ms) — CONFIG → RUNTIME sliders. */
  telemetryPollGpu: `${STORAGE_PREFIX}telemetry-poll-gpu`,
  telemetryPollCpu: `${STORAGE_PREFIX}telemetry-poll-cpu`,
  telemetryPollRam: `${STORAGE_PREFIX}telemetry-poll-ram`,
  /** App-wide runtime ticks — pushed to Rust, live. */
  telemetryTickMs: `${STORAGE_PREFIX}telemetry-tick-ms`,
  telemetryDiskIoMs: `${STORAGE_PREFIX}telemetry-disk-io-ms`,
  /** GPU tile PCIe link counters — expensive NVML reads (~32 ms per card). */
  telemetryPcieThroughput: `${STORAGE_PREFIX}telemetry-pcie-throughput`,
  /** Engine `/events/sse?gen_ms=` decode-progress cadence (`0` = MIN / end-of-run only). */
  telemetrySseGenMs: `${STORAGE_PREFIX}telemetry-sse-gen-ms`,
  /** Running engine / fusion switcher in launch rail instead of below VRAM display. */
  enginesInRail: `${STORAGE_PREFIX}engines-in-rail`,
  /** CTX strip: docked inside cockpit vs standalone above cockpit. */
  ctxCockpitDock: `${STORAGE_PREFIX}ctx-cockpit-dock`,
  /** CTX learned ticks: all | regular | off. */
  ctxLearnedMarks: `${STORAGE_PREFIX}ctx-learned-marks`,
  /** VRAM forecast GPU bars — cards per row (2 | 3). */
  displayGpuPerRow: `${STORAGE_PREFIX}display-gpu-per-row`,
  /** Running engines under display — cards per row (2 | 3). */
  runningEnginesPerRow: `${STORAGE_PREFIX}running-engines-per-row`,
  catalogSplitWidth: `${STORAGE_PREFIX}catalog-split-width`,
  /** DISTRIBUTION: control/log split width (px). */
  distributionSplitWidth: `${STORAGE_PREFIX}distribution-split-width`,
  catalogListCollapsed: `${STORAGE_PREFIX}catalog-list-collapsed`,
  /** ENDPOINTS block in the catalog quick strip — "1" = expanded. Absent = closed. */
  catalogEndpointsOpen: `${STORAGE_PREFIX}catalog-endpoints-open`,
  /** ENDPOINTS launch → auto-open Harness tab once all launched seats are READY ("1" = on). */
  catalogEndpointsAutoHarness: `${STORAGE_PREFIX}catalog-endpoints-auto-harness`,
  /** ENDPOINTS A/B compare overlay on dual Fusion stack ("1" = on). */
  catalogEndpointsAbCompare: `${STORAGE_PREFIX}catalog-endpoints-ab-compare`,
  /** OPERATIONS catalog pins / recents / endpoint sets (path-only). */
  catalogQuickAccess: `${STORAGE_PREFIX}catalog-quick-access`,
  /** Per-endpoint cockpit bag keyed by endpoint id — the EDIT → SAVE target. */
  endpointBags: `${STORAGE_PREFIX}endpoint-bags`,
  /** OPERATIONS model list: auto | open | closed */
  catalogPresentation: `${STORAGE_PREFIX}catalog-presentation`,
  modelHubSplitWidth: `${STORAGE_PREFIX}model-hub-split-width`,
  setupGuideDismissed: `${STORAGE_PREFIX}setup-guide-dismissed`,
  setupWelcomeSeen: `${STORAGE_PREFIX}setup-welcome-seen`,
  setupGuidePreview: `${STORAGE_PREFIX}setup-guide-preview`,
  /** Background library backfill — fingerprint of the library the metadata pass last covered. */
  libraryBackfill: `${STORAGE_PREFIX}library-backfill`,
  /** Onboarding: user chose to download models later (skip library link + metadata scan). */
  setupModelsDeferred: `${STORAGE_PREFIX}setup-models-deferred`,
  /** GPU indices manually excluded from automatic multi-GPU splits. */
  excludedAutoSplitGpus: `${STORAGE_PREFIX}excluded-auto-split-gpus`,
  benchControls: `${STORAGE_PREFIX}bench-controls`,
  /** Auto-reset Engine Vitals delta counters when a new benchmark starts. */
  vitalsAutoReset: `${STORAGE_PREFIX}vitals-auto-reset`,
  /** Daily fusion share PNG sequence (1–999), keyed by YYYY-MM-DD. */
  fusionShareSeq: `${STORAGE_PREFIX}fusion-share-seq`,
  /** GPU overclock presets + re-apply on launch (Telemetry). */
  gpuControlState: `${STORAGE_PREFIX}gpu-control-state`,
} as const;

// ── GPU control ─────────────────────────────────────────────────────────────

export type { GpuControlSavedState };

const GPU_CONTROL_SHARED_DEFAULT: GpuControlSharedPreset = {
  powerLimitW: 0,
  coreOffsetMhz: 0,
  memOffsetMhz: 0,
};

const GPU_CONTROL_DEFAULT: GpuControlSavedState = {
  reapplyOnLaunch: false,
  ocMode: "sync",
  selectedGpuIndex: 0,
  sharedPreset: { ...GPU_CONTROL_SHARED_DEFAULT },
  presets: [],
};

function parseSharedPreset(raw: unknown): GpuControlSharedPreset {
  if (!raw || typeof raw !== "object") return { ...GPU_CONTROL_SHARED_DEFAULT };
  const p = raw as Partial<GpuControlSharedPreset>;
  return {
    powerLimitW: typeof p.powerLimitW === "number" ? p.powerLimitW : 0,
    coreOffsetMhz: typeof p.coreOffsetMhz === "number" ? p.coreOffsetMhz : 0,
    memOffsetMhz: typeof p.memOffsetMhz === "number" ? p.memOffsetMhz : 0,
  };
}

function parseOcMode(raw: unknown): GpuControlOcMode {
  return raw === "individual" ? "individual" : "sync";
}

export function loadGpuControlState(): GpuControlSavedState {
  const raw = readStorage(KEYS.gpuControlState);
  if (!raw) return { ...GPU_CONTROL_DEFAULT, presets: [] };
  try {
    const parsed = JSON.parse(raw) as Partial<GpuControlSavedState>;
    if (!parsed || typeof parsed !== "object") return { ...GPU_CONTROL_DEFAULT, presets: [] };
    return {
      reapplyOnLaunch: false,
      ocMode: parseOcMode(parsed.ocMode),
      selectedGpuIndex:
        typeof parsed.selectedGpuIndex === "number" ? parsed.selectedGpuIndex : 0,
      sharedPreset: parseSharedPreset(parsed.sharedPreset),
      presets: Array.isArray(parsed.presets)
        ? parsed.presets.filter(
            (p): p is GpuControlPreset =>
              p != null &&
              typeof p.gpuIndex === "number" &&
              typeof p.powerLimitW === "number" &&
              typeof p.coreOffsetMhz === "number" &&
              typeof p.memOffsetMhz === "number",
          )
        : [],
    };
  } catch {
    return { ...GPU_CONTROL_DEFAULT, presets: [] };
  }
}

export function saveGpuControlState(state: GpuControlSavedState): void {
  writeStorage(KEYS.gpuControlState, JSON.stringify(state));
}

export function isSetupGuideDismissed(): boolean {
  return readStorage(KEYS.setupGuideDismissed) === "1";
}

export function saveSetupGuideDismissed(): void {
  writeStorage(KEYS.setupGuideDismissed, "1");
}

export function isSetupModelsDeferred(): boolean {
  return readStorage(KEYS.setupModelsDeferred) === "1";
}

export function saveSetupModelsDeferred(): void {
  writeStorage(KEYS.setupModelsDeferred, "1");
}

export function clearSetupModelsDeferred(): void {
  removeStorage(KEYS.setupModelsDeferred);
}

/** The only maintenance preference that survives a restart. */
export interface LibraryBackfillPersisted {
  /** Epoch ms before which the VRAM fit pass must not auto-start (“NOT NOW”). */
}

export function loadLibraryBackfill(): LibraryBackfillPersisted {
  const raw = readStorage(KEYS.libraryBackfill);
  if (!raw) return {};
  try {
    const parsed = JSON.parse(raw) as LibraryBackfillPersisted;
    if (!parsed || typeof parsed !== "object") return {};
    return {
    };
  } catch {
    return {};
  }
}

export function saveLibraryBackfill(next: LibraryBackfillPersisted): void {
  writeStorage(KEYS.libraryBackfill, JSON.stringify(next));
}

export function isSetupWelcomeSeen(): boolean {
  return readStorage(KEYS.setupWelcomeSeen) === "1";
}

export function saveSetupWelcomeSeen(): void {
  writeStorage(KEYS.setupWelcomeSeen, "1");
}

/** True when dev preview flag is set — forces setup UI even if catalog is ready. */
export function isSetupGuidePreview(): boolean {
  return readStorage(KEYS.setupGuidePreview) === "1";
}

export function enableSetupGuidePreview(): void {
  writeStorage(KEYS.setupGuidePreview, "1");
}

export function loadDevUpdateVersionFake(): string | null {
  const raw = readStorage(KEYS.devUpdateVersionFake);
  return raw?.trim() || null;
}

export function saveDevUpdateVersionFake(version: string | null): void {
  if (!version?.trim()) {
    removeStorage(KEYS.devUpdateVersionFake);
    return;
  }
  writeStorage(KEYS.devUpdateVersionFake, version.trim());
}

export function disableSetupGuidePreview(): void {
  removeStorage(KEYS.setupGuidePreview);
}

/** Clear setup onboarding persistence (safe when keys were never written). */
export function resetSetupGuideState(): void {
  removeStorage(KEYS.setupGuideDismissed);
  removeStorage(KEYS.setupWelcomeSeen);
  removeStorage(KEYS.setupGuidePreview);
  // A setup replay wipes config/cache — the “library covered” fingerprints go
  // with it, or the first-run scans would be suppressed against an empty cache.
  removeStorage(KEYS.libraryBackfill);
  removeStorage(KEYS.setupModelsDeferred);
}

export const CATALOG_SPLIT_WIDTH_DEFAULT = 320;
export const CATALOG_SPLIT_WIDTH_MIN = 280;
export const CATALOG_SPLIT_WIDTH_MAX = 880;

/** Left panel share of Model Hub split (results list). Default 60% results / 40% quants. */
export const MODEL_HUB_SPLIT_RATIO_DEFAULT = 0.6;
export const MODEL_HUB_SPLIT_RATIO_MIN = 0.5;
export const MODEL_HUB_SPLIT_RATIO_MAX = 0.78;

export type UiDensity = "comfortable" | "compact";

export function loadUiDensity(): UiDensity {
  return readStorage(KEYS.uiDensity) === "compact" ? "compact" : "comfortable";
}

export function saveUiDensity(density: UiDensity): void {
  writeStorage(KEYS.uiDensity, density);
}

/** Last autopilot goal; missing = no goal selected. */
export function loadFullAutoGoal(): string | null {
  return readStorage(KEYS.fullAutoGoal);
}

export function saveFullAutoGoal(goal: string | null): void {
  if (!goal) {
    removeStorage(KEYS.fullAutoGoal);
    return;
  }
  writeStorage(KEYS.fullAutoGoal, goal);
}

/** Last explicit Autopilot SPEC override; missing = follow the goal plan. */
export function loadFullAutoSpecOverride(): string | null {
  return readStorage(KEYS.fullAutoSpecOverride);
}

export function saveFullAutoSpecOverride(speed: string | null): void {
  if (!speed) {
    removeStorage(KEYS.fullAutoSpecOverride);
    return;
  }
  writeStorage(KEYS.fullAutoSpecOverride, speed);
}

// ── Engine config launch dock layout ───────────────────────────────────────

export type { LaunchDockPosition };

export function loadLaunchDockPositionExplicit(): boolean {
  return readStorage(KEYS.launchDockPositionExplicit) === "1";
}

export function loadLaunchDockPosition(): LaunchDockPosition {
  const raw = readStorage(KEYS.launchDockPosition);
  if (raw === "bottom" || raw === "right") return raw;
  return APP_DEFAULTS.launchDockPosition;
}

export function saveLaunchDockPosition(position: LaunchDockPosition, explicit: boolean): void {
  writeStorage(KEYS.launchDockPosition, position);
  writeStorage(KEYS.launchDockPositionExplicit, explicit ? "1" : "0");
}

export function loadRightRailCollapsed(): boolean {
  const raw = readStorage(KEYS.rightRailCollapsed);
  if (raw === "1") return true;
  if (raw === "0") return false;
  return APP_DEFAULTS.rightRailCollapsed;
}

export function saveRightRailCollapsed(collapsed: boolean): void {
  writeStorage(KEYS.rightRailCollapsed, collapsed ? "1" : "0");
}

function loadLaunchDockCollapsed(): boolean {
  return readStorage(KEYS.launchDockCollapsed) === "1";
}

export function saveLaunchDockCollapsed(collapsed: boolean): void {
  writeStorage(KEYS.launchDockCollapsed, collapsed ? "1" : "0");
}

export function loadLaunchDockRailWidth(): number {
  const raw = readStorage(KEYS.launchDockRailWidth);
  if (!raw) return LAUNCH_DOCK_RAIL_WIDTH_DEFAULT;
  const n = Number.parseInt(raw, 10);
  if (!Number.isFinite(n)) return LAUNCH_DOCK_RAIL_WIDTH_DEFAULT;
  return clampLaunchDockRailWidth(n);
}

export function saveLaunchDockRailWidth(width: number): void {
  writeStorage(KEYS.launchDockRailWidth, String(clampLaunchDockRailWidth(width)));
}

export function loadHwMonitorOpen(): boolean {
  const raw = readStorage(KEYS.hwMonitorOpen);
  if (raw === "1") return true;
  if (raw === "0") return false;
  return APP_DEFAULTS.hwMonitorOpen;
}

export function saveHwMonitorOpen(open: boolean): void {
  writeStorage(KEYS.hwMonitorOpen, open ? "1" : "0");
}

export type HwMonitorDock = "rail" | "below";

export function loadHwMonitorDock(): HwMonitorDock {
  const raw = readStorage(KEYS.hwMonitorDock);
  if (raw === "rail" || raw === "below") return raw;
  return APP_DEFAULTS.hwMonitorDock;
}

export function saveHwMonitorDock(dock: HwMonitorDock): void {
  writeStorage(KEYS.hwMonitorDock, dock);
}

/** Widget density — `full` shows every reading, `compact` drops the tall rows. */
export type HwMonitorDensity = "full" | "compact";

export function loadHwMonitorDensity(): HwMonitorDensity {
  const raw = readStorage(KEYS.hwMonitorDensity);
  if (raw === "full" || raw === "compact") return raw;
  return APP_DEFAULTS.hwMonitorDensity;
}

export function saveHwMonitorDensity(density: HwMonitorDensity): void {
  writeStorage(KEYS.hwMonitorDensity, density);
}


export function loadHwMonitorCpuCoresOpen(): boolean {
  return readStorage(KEYS.hwMonitorCpuCoresOpen) === "1";
}

export function saveHwMonitorCpuCoresOpen(open: boolean): void {
  writeStorage(KEYS.hwMonitorCpuCoresOpen, open ? "1" : "0");
}

export function loadHwMonitorNvmeOpen(): boolean {
  return readStorage(KEYS.hwMonitorNvmeOpen) === "1";
}

export function saveHwMonitorNvmeOpen(open: boolean): void {
  writeStorage(KEYS.hwMonitorNvmeOpen, open ? "1" : "0");
}

export interface HwMonitorWidgets {
  totals: boolean;
  cpu: boolean;
  drive: boolean;
  gpus: boolean;
}

const HW_MONITOR_WIDGETS_DEFAULT: HwMonitorWidgets = {
  totals: true,
  cpu: true,
  drive: true,
  gpus: true,
};

export function loadHwMonitorWidgets(): HwMonitorWidgets {
  const raw = readStorage(KEYS.hwMonitorWidgets);
  if (!raw) return { ...HW_MONITOR_WIDGETS_DEFAULT };
  try {
    const parsed = JSON.parse(raw) as Partial<HwMonitorWidgets>;
    return {
      totals: parsed.totals !== false,
      cpu: parsed.cpu !== false,
      drive: parsed.drive !== false,
      gpus: parsed.gpus !== false,
    };
  } catch {
    return { ...HW_MONITOR_WIDGETS_DEFAULT };
  }
}

export function saveHwMonitorWidgets(widgets: HwMonitorWidgets): void {
  writeStorage(KEYS.hwMonitorWidgets, JSON.stringify(widgets));
}

/** HW monitor body opacity (telemetry + OC). Range 0.2–1, default 1. */
export function loadHwMonitorDim(): number {
  const raw = readStorage(KEYS.hwMonitorDim);
  const n = raw ? Number(raw) : 1;
  if (!Number.isFinite(n)) return 1;
  return Math.min(1, Math.max(0.2, n));
}

export function saveHwMonitorDim(dim: number): void {
  const n = Math.min(1, Math.max(0.2, dim));
  writeStorage(KEYS.hwMonitorDim, String(Math.round(n * 100) / 100));
}

/* ── Telemetry polling ─────────────────────────────────────────────── */

export type TelemetryPollSource = "gpu" | "cpu" | "ram" | "fusion" | "disk";

/**
 * One range per source, tuned so the monitor never goes below a cadence the render
 * path cannot pay for, and never so slow that a reading looks stuck. GPU drives the
 * HW monitor's fast tier; the background/idle tiers scale from it in TelemetryContext.
 * `fusion` and `disk` are the app-wide Rust ticks — TelemetryContext pushes them to
 * `set_telemetry_timings`, so they apply live (bounds are mirrored defensively in Rust).
 */
export const TELEMETRY_POLL: Record<
  TelemetryPollSource,
  { key: string; minMs: number; maxMs: number; stepMs: number; defaultMs: number }
> = {
  gpu: { key: KEYS.telemetryPollGpu, minMs: 100, maxMs: 1000, stepMs: 25, defaultMs: 250 },
  cpu: { key: KEYS.telemetryPollCpu, minMs: 100, maxMs: 2000, stepMs: 50, defaultMs: 250 },
  ram: { key: KEYS.telemetryPollRam, minMs: 1000, maxMs: 10000, stepMs: 250, defaultMs: 2000 },
  fusion: { key: KEYS.telemetryTickMs, minMs: 10, maxMs: 250, stepMs: 5, defaultMs: 50 },
  disk: { key: KEYS.telemetryDiskIoMs, minMs: 100, maxMs: 2000, stepMs: 50, defaultMs: 300 },
};

/**
 * Engine `/events/sse?gen_ms=<N>` decode-progress cadence presets.
 * `0` (MIN) suppresses mid-run `gen_progress` completely while keeping `state`,
 * `prompt_progress`, and `request_end` exact with zero decode hot-path overhead.
 */
export const SSE_GEN_CADENCE_OPTIONS = [
  { ms: 0, label: "MIN", note: "End-of-run only (0 mid-decode SSE frames)" },
  { ms: 200, label: "5 Hz", note: "200 ms per slot — lightest live meters" },
  { ms: 100, label: "10 Hz", note: "100 ms per slot — balanced default" },
  { ms: 50, label: "20 Hz", note: "50 ms per slot — fastest live updates" },
] as const;

export const DEFAULT_SSE_GEN_MS = 100;

export function loadSseGenIntervalMs(): number {
  const raw = readStorage(KEYS.telemetrySseGenMs);
  if (raw == null) return DEFAULT_SSE_GEN_MS;
  const n = Number.parseInt(raw, 10);
  if (n === 0) return 0;
  if (!Number.isFinite(n)) return DEFAULT_SSE_GEN_MS;
  return Math.min(1000, Math.max(20, Math.round(n)));
}

export function saveSseGenIntervalMs(ms: number): void {
  const clamped = ms <= 0 ? 0 : Math.min(1000, Math.max(20, Math.round(ms)));
  writeStorage(KEYS.telemetrySseGenMs, String(clamped));
}

export function clampTelemetryPollMs(source: TelemetryPollSource, ms: number): number {
  const spec = TELEMETRY_POLL[source];
  if (!Number.isFinite(ms)) return spec.defaultMs;
  return Math.min(spec.maxMs, Math.max(spec.minMs, Math.round(ms)));
}

export function loadTelemetryPollMs(source: TelemetryPollSource): number {
  const spec = TELEMETRY_POLL[source];
  const raw = readStorage(spec.key);
  const n = raw ? Number.parseInt(raw, 10) : Number.NaN;
  return Number.isFinite(n) ? clampTelemetryPollMs(source, n) : spec.defaultMs;
}

export function saveTelemetryPollMs(source: TelemetryPollSource, ms: number): void {
  writeStorage(TELEMETRY_POLL[source].key, String(clampTelemetryPollMs(source, ms)));
}

export function loadTelemetryPollIntervals(): Record<TelemetryPollSource, number> {
  return {
    gpu: loadTelemetryPollMs("gpu"),
    cpu: loadTelemetryPollMs("cpu"),
    ram: loadTelemetryPollMs("ram"),
    fusion: loadTelemetryPollMs("fusion"),
    disk: loadTelemetryPollMs("disk"),
  };
}

/**
 * PCIe link counters are the one expensive GPU reading (~32 ms per card per refresh), so
 * they get a switch instead of a cadence: off = no counter reads at all, tile shows "—".
 */
export function loadPcieThroughputEnabled(): boolean {
  return readStorage(KEYS.telemetryPcieThroughput) !== "0";
}

export function savePcieThroughputEnabled(enabled: boolean): void {
  writeStorage(KEYS.telemetryPcieThroughput, enabled ? "1" : "0");
}


export function loadEnginesInRail(): boolean {
  const raw = readStorage(KEYS.enginesInRail);
  if (raw === "1") return true;
  if (raw === "0") return false;
  return APP_DEFAULTS.enginesInRail;
}

export function saveEnginesInRail(inRail: boolean): void {
  writeStorage(KEYS.enginesInRail, inRail ? "1" : "0");
}

/** CTX strip placement: inside Launch cockpit or standalone above it. */
export type CtxCockpitDock = "cockpit" | "above";

export function loadCtxCockpitDock(): CtxCockpitDock {
  const raw = readStorage(KEYS.ctxCockpitDock);
  if (raw === "above" || raw === "cockpit") return raw;
  return APP_DEFAULTS.ctxCockpitDock;
}

export function saveCtxCockpitDock(dock: CtxCockpitDock): void {
  writeStorage(KEYS.ctxCockpitDock, dock);
}

/** all = preset+custom learned; regular = only marks on CTX param values; off = hidden. */
export type CtxLearnedMarkMode = "all" | "regular" | "off";

export function loadCtxLearnedMarkMode(): CtxLearnedMarkMode {
  const raw = readStorage(KEYS.ctxLearnedMarks);
  // Legacy "custom" (custom-only) retired — treat as all.
  if (raw === "off") return "off";
  if (raw === "regular") return "regular";
  return "all";
}

export function saveCtxLearnedMarkMode(mode: CtxLearnedMarkMode): void {
  writeStorage(KEYS.ctxLearnedMarks, mode);
}

export function cycleCtxLearnedMarkMode(mode: CtxLearnedMarkMode): CtxLearnedMarkMode {
  if (mode === "all") return "regular";
  if (mode === "regular") return "off";
  return "all";
}

/** Cards per row on VRAM GPU bars / running engines (manual density; no auto). */
export type DisplayCardsPerRow = 2 | 3;

export function loadDisplayGpuPerRow(): DisplayCardsPerRow {
  const raw = readStorage(KEYS.displayGpuPerRow);
  if (raw === "2") return 2;
  if (raw === "3") return 3;
  return APP_DEFAULTS.gpuPerRow;
}

export function saveDisplayGpuPerRow(n: DisplayCardsPerRow): void {
  writeStorage(KEYS.displayGpuPerRow, String(n));
}

export function loadRunningEnginesPerRow(): DisplayCardsPerRow {
  const raw = readStorage(KEYS.runningEnginesPerRow);
  if (raw === "2") return 2;
  if (raw === "3") return 3;
  return APP_DEFAULTS.enginesPerRow;
}

export function saveRunningEnginesPerRow(n: DisplayCardsPerRow): void {
  writeStorage(KEYS.runningEnginesPerRow, String(n));
}

// ── Dynamic key builders (BlackOps-{namespace}:{id}) ─────────────────────────

export function catalogOverrideKey(providerId: string): string {
  return `${STORAGE_PREFIX}catalog-override:${providerId}`;
}

/** Per-model overrides for template profile knobs (mtp_* / dflash_*). */
export type ModelSpecOverride = Record<string, string | number | undefined>;

export function modelSpecOverrideKey(modelPath: string): string {
  return `${STORAGE_PREFIX}model-spec:${normalizeModelPathKey(modelPath)}`;
}

function autoVramKey(providerId: string): string {
  return `${STORAGE_PREFIX}auto-vram:${providerId}`;
}

export function loadAutoVramEnabled(providerId: string, factoryDefault: boolean): boolean {
  const stored = readStorage(autoVramKey(providerId));
  if (stored === "1") return true;
  if (stored === "0") return false;
  return factoryDefault;
}

export function saveAutoVramEnabled(providerId: string, enabled: boolean): void {
  writeStorage(autoVramKey(providerId), enabled ? "1" : "0");
}

function configViewKey(providerId: string): string {
  return `${STORAGE_PREFIX}config-view:${providerId}`;
}

export type FusionSlotTemplate = "die" | "spec" | "bank";
const DEFAULT_FUSION_SLOT_TEMPLATE: FusionSlotTemplate = "die";

export function loadFusionSlotTemplate(): FusionSlotTemplate {
  const raw = readStorage(KEYS.fusionSlotTemplate);
  if (raw === "die" || raw === "spec" || raw === "bank") return raw;
  return DEFAULT_FUSION_SLOT_TEMPLATE;
}

export function saveFusionSlotTemplate(template: FusionSlotTemplate): void {
  writeStorage(KEYS.fusionSlotTemplate, template);
}

export function loadConfigView(
  providerId: string,
  factoryDefault: ConfigViewMode = APP_DEFAULTS.configView,
): ConfigViewMode {
  const stored = readStorage(configViewKey(providerId));
  if (stored === "full" || stored === "essentials") return stored;
  return factoryDefault;
}

export function saveConfigView(providerId: string, mode: ConfigViewMode): void {
  writeStorage(configViewKey(providerId), mode);
}

export function engineAliasKey(modelPath: string): string {
  return `${STORAGE_PREFIX}engine-alias:${modelPath}`;
}

export function binaryProfileKey(providerId: string): string {
  return `${STORAGE_PREFIX}binary-profile:${providerId}`;
}

/** Next fusion share filename index for `dateKey` (local calendar day), 1–999 then wraps. */
export function nextFusionShareDailySeq(dateKey: string): number {
  const prev = readJsonStorage<{ date: string; n: number }>(KEYS.fusionShareSeq);
  const n =
    prev?.date === dateKey && typeof prev.n === "number"
      ? prev.n >= 999
        ? 1
        : prev.n + 1
      : 1;
  writeJsonStorage(KEYS.fusionShareSeq, { date: dateKey, n });
  return n;
}

function foundryLastRefreshKey(providerSignature: string): string {
  return `${STORAGE_PREFIX}foundry-last-refresh:${providerSignature}`;
}

const STALE_STORAGE_KEYS = [
  "blackops-phosphor-theme",
  `${STORAGE_PREFIX}ctx-slider-variant`,
  `${STORAGE_PREFIX}brand-logo`,
  `${STORAGE_PREFIX}fusion-bench-tray`,
] as const;

// ── Low-level IO ───────────────────────────────────────────────────────────

export function readStorage(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

const storageListeners = new Map<string, Set<() => void>>();

function notifyStorage(key: string): void {
  const set = storageListeners.get(key);
  if (!set || set.size === 0) return;
  for (const cb of [...set]) cb();
}

/** Same-window subscription after `writeStorage` / `removeStorage` / `writeJsonStorage`. */
export function subscribeStorage(key: string, listener: () => void): () => void {
  let set = storageListeners.get(key);
  if (!set) {
    set = new Set();
    storageListeners.set(key, set);
  }
  set.add(listener);
  return () => {
    set!.delete(listener);
    if (set!.size === 0) storageListeners.delete(key);
  };
}

export function writeStorage(key: string, value: string): void {
  try {
    localStorage.setItem(key, value);
    notifyStorage(key);
  } catch {
    // ignore quota errors
  }
}

export function removeStorage(key: string): void {
  try {
    localStorage.removeItem(key);
  } catch {
    // ignore
  }
  notifyStorage(key);
}

/** All registry keys currently in localStorage (static + dynamic `BlackOps-*` namespaces). */
function listBlackOpsStorageKeys(): string[] {
  try {
    return Object.keys(localStorage).filter((key) => key.startsWith(STORAGE_PREFIX));
  } catch {
    return [];
  }
}

/** Remove every `BlackOps-*` key — UI prefs, overrides, bench chips, per-provider dynamic keys. */
export function clearAllBlackOpsStorage(): number {
  let cleared = 0;
  for (const key of listBlackOpsStorageKeys()) {
    removeStorage(key);
    cleared += 1;
  }
  return cleared;
}

export function readJsonStorage<T>(key: string): T | null {
  const raw = readStorage(key);
  if (!raw) return null;
  try {
    return JSON.parse(raw) as T;
  } catch {
    return null;
  }
}

export function writeJsonStorage(key: string, value: unknown): void {
  try {
    writeStorage(key, JSON.stringify(value));
  } catch {
    // ignore
  }
}

// ── Typed accessors ──────────────────────────────────────────────────────────

/** Case-insensitive path key — mirrors backend `model_path_key` / ConfigPage dedup. */
export function normalizeModelPathKey(path: string): string {
  let p = path.trim();
  if (p.startsWith("\\\\?\\UNC\\")) {
    p = `\\\\${p.slice("\\\\?\\UNC\\".length)}`;
  } else if (p.startsWith("\\\\?\\")) {
    p = p.slice("\\\\?\\".length);
  }
  return p.replace(/[/\\]+$/, "").toLowerCase();
}

export function loadLastModel(): string | null {
  const path = readStorage(KEYS.lastModel);
  return path && path.trim().length > 0 ? path : null;
}

export function saveLastModel(modelPath: string): void {
  const trimmed = modelPath.trim();
  if (!trimmed) return;
  writeStorage(KEYS.lastModel, trimmed);
}

function clearLastModel(): void {
  removeStorage(KEYS.lastModel);
}

export type FusionHeroTpsMode = "live" | "avg";

const FUSION_HERO_TPS_DEFAULT: FusionHeroTpsMode = "avg";

export function loadFusionHeroTpsMode(): FusionHeroTpsMode {
  const v = readStorage(KEYS.fusionHeroTpsMode);
  if (v === "avg" || v === "live") return v;
  return FUSION_HERO_TPS_DEFAULT;
}

export function saveFusionHeroTpsMode(mode: FusionHeroTpsMode): void {
  writeStorage(KEYS.fusionHeroTpsMode, mode);
}

export type FusionDisplayMode = "single" | "dual";
export type FusionDualOrient = "side" | "stack";

/** Dual fusion is session-only — never restored from localStorage. */
export function loadFusionDisplayMode(): FusionDisplayMode {
  removeStorage(KEYS.fusionDisplayMode);
  return "single";
}

/**
 * Dual fusion is session-only — never persists `dual`.
 * On single, clears any stale key so a restart cannot reopen dual.
 */
export function saveFusionDisplayMode(mode: FusionDisplayMode): void {
  if (mode === "dual") return;
  removeStorage(KEYS.fusionDisplayMode);
}

export function loadFusionDualOrient(): FusionDualOrient {
  return readStorage(KEYS.fusionDualOrient) === "stack" ? "stack" : "side";
}

export function saveFusionDualOrient(orient: FusionDualOrient): void {
  writeStorage(KEYS.fusionDualOrient, orient);
}

/** Dual secondary pin is session-only — never restored from localStorage. */
export function loadFusionSecondarySlotIdx(): number | null {
  removeStorage(KEYS.fusionSecondarySlotIdx);
  return null;
}

/** Dual secondary pin is session-only — never persists. */
export function saveFusionSecondarySlotIdx(_slotIdx: number | null): void {
  removeStorage(KEYS.fusionSecondarySlotIdx);
}

/** Monitor focus is session-only — never restored from localStorage. */
function loadMonitorFocusMode(): boolean {
  return false;
}

/**
 * Monitor focus is session-only — never persists `true`.
 * On exit, clears any stale key so a restart can never reopen MONITOR.
 */
export function saveMonitorFocusMode(on: boolean): void {
  if (on) return;
  removeStorage(KEYS.monitorFocusMode);
}
/** Last MONITOR window geometry (physical px) — restored on re-enter. */
export interface MonitorWindowSnap {
  w: number;
  h: number;
  x?: number;
  y?: number;
}

export function loadMonitorWindow(): MonitorWindowSnap | null {
  const raw = readJsonStorage<unknown>(KEYS.monitorWindow);
  if (!raw || typeof raw !== "object") return null;
  const o = raw as Record<string, unknown>;
  if (typeof o.w !== "number" || typeof o.h !== "number" || o.w <= 0 || o.h <= 0) return null;
  const snap: MonitorWindowSnap = { w: o.w, h: o.h };
  if (typeof o.x === "number" && typeof o.y === "number") {
    snap.x = o.x;
    snap.y = o.y;
  }
  return snap;
}

export function saveMonitorWindow(snap: MonitorWindowSnap): void {
  writeJsonStorage(KEYS.monitorWindow, snap);
}


export function loadEnginesPanelVisible(): boolean {
  // Default ON — missing key keeps prior always-visible behavior.
  return readStorage(KEYS.enginesPanelVisible) !== "0";
}

export function saveEnginesPanelVisible(visible: boolean): void {
  writeStorage(KEYS.enginesPanelVisible, visible ? "1" : "0");
}






export type ConfigParamLegendState = "open" | "stowed";

export function loadConfigParamLegend(): ConfigParamLegendState {
  const v = readStorage(KEYS.configParamLegend);
  return v === "open" ? "open" : "stowed";
}

export function saveConfigParamLegend(state: ConfigParamLegendState): void {
  writeStorage(KEYS.configParamLegend, state);
}

export function loadDisplayTexture(): DisplayTexture {
  const v = readStorage(KEYS.displayTexture);
  return isDisplayTexture(v) ? v : APP_DEFAULTS.displayTexture;
}

export function saveDisplayTexture(texture: DisplayTexture): void {
  writeStorage(KEYS.displayTexture, texture);
}

export function loadIndustrialBezelTexture(): IndustrialBezelTexture {
  const v = readStorage(KEYS.industrialBezelTexture);
  return isIndustrialBezelTexture(v) ? v : APP_DEFAULTS.centerSurface;
}

export function saveIndustrialBezelTexture(texture: IndustrialBezelTexture): void {
  writeStorage(KEYS.industrialBezelTexture, texture);
}

export function loadSidePanelTexture(): IndustrialBezelTexture {
  const v = readStorage(KEYS.sidePanelTexture);
  return isIndustrialBezelTexture(v) ? v : APP_DEFAULTS.sideSurface;
}

export function saveSidePanelTexture(texture: IndustrialBezelTexture): void {
  writeStorage(KEYS.sidePanelTexture, texture);
}

export function loadSidePanelRecess(): boolean {
  const raw = readStorage(KEYS.sidePanelRecess);
  if (raw === "1") return true;
  if (raw === "0") return false;
  return APP_DEFAULTS.sideRecess;
}

export function saveSidePanelRecess(enabled: boolean): void {
  writeStorage(KEYS.sidePanelRecess, enabled ? "1" : "0");
}

export function loadCatalogSplitWidth(): number {
  const raw = readStorage(KEYS.catalogSplitWidth);
  if (!raw) return CATALOG_SPLIT_WIDTH_DEFAULT;
  const n = Number.parseInt(raw, 10);
  if (!Number.isFinite(n)) return CATALOG_SPLIT_WIDTH_DEFAULT;
  return Math.min(CATALOG_SPLIT_WIDTH_MAX, Math.max(CATALOG_SPLIT_WIDTH_MIN, n));
}

export function saveCatalogSplitWidth(width: number): void {
  const clamped = Math.min(
    CATALOG_SPLIT_WIDTH_MAX,
    Math.max(CATALOG_SPLIT_WIDTH_MIN, Math.round(width)),
  );
  writeStorage(KEYS.catalogSplitWidth, String(clamped));
}

export const DISTRIBUTION_SPLIT_WIDTH_DEFAULT = 460;
export const DISTRIBUTION_SPLIT_WIDTH_MIN = 360;
export const DISTRIBUTION_SPLIT_WIDTH_MAX = 900;

export function loadDistributionSplitWidth(): number {
  const raw = readStorage(KEYS.distributionSplitWidth);
  if (!raw) return DISTRIBUTION_SPLIT_WIDTH_DEFAULT;
  const n = Number.parseInt(raw, 10);
  if (!Number.isFinite(n)) return DISTRIBUTION_SPLIT_WIDTH_DEFAULT;
  return Math.min(
    DISTRIBUTION_SPLIT_WIDTH_MAX,
    Math.max(DISTRIBUTION_SPLIT_WIDTH_MIN, n),
  );
}

export function saveDistributionSplitWidth(width: number): void {
  const clamped = Math.min(
    DISTRIBUTION_SPLIT_WIDTH_MAX,
    Math.max(DISTRIBUTION_SPLIT_WIDTH_MIN, Math.round(width)),
  );
  writeStorage(KEYS.distributionSplitWidth, String(clamped));
}

function loadCatalogListCollapsed(): boolean {
  return readStorage(KEYS.catalogListCollapsed) === "1";
}

export function saveCatalogListCollapsed(collapsed: boolean): void {
  writeStorage(KEYS.catalogListCollapsed, collapsed ? "1" : "0");
}

/**
 * Endpoints block in the catalog quick strip: permanent open/closed.
 * Absent means CLOSED — favourites are the default surface, endpoints are opened on purpose.
 */
export function loadCatalogEndpointsOpen(): boolean {
  const raw = readStorage(KEYS.catalogEndpointsOpen);
  if (raw === "1") return true;
  if (raw === "0") return false;
  return APP_DEFAULTS.endpointsExpanded;
}

export function saveCatalogEndpointsOpen(open: boolean): void {
  writeStorage(KEYS.catalogEndpointsOpen, open ? "1" : "0");
}

/** Endpoints launch → auto-open Harness tab once all launched seats are READY. */
export function loadCatalogEndpointsAutoHarness(): boolean {
  return readStorage(KEYS.catalogEndpointsAutoHarness) === "1";
}

export function saveCatalogEndpointsAutoHarness(on: boolean): void {
  writeStorage(KEYS.catalogEndpointsAutoHarness, on ? "1" : "0");
}

/** Dual Fusion A/B comparison badges + center delta strip ("1" = on). */
export function loadCatalogEndpointsAbCompare(): boolean {
  return readStorage(KEYS.catalogEndpointsAbCompare) === "1";
}

export function saveCatalogEndpointsAbCompare(on: boolean): void {
  writeStorage(KEYS.catalogEndpointsAbCompare, on ? "1" : "0");
}

/**
 * OPERATIONS model list: permanent open/closed (localStorage).
 * `/` floating search is independent and always available.
 * Legacy `"auto"` migrates to `"open"`.
 */
export type CatalogPresentation = "open" | "closed";

export function loadCatalogPresentation(): CatalogPresentation {
  const v = readStorage(KEYS.catalogPresentation);
  if (v === "closed") return "closed";
  if (v === "open" || v === "auto") return "open"; // auto = legacy
  // No presentation key yet — migrate from older collapsed-only flag
  if (loadCatalogListCollapsed()) return "closed";
  return APP_DEFAULTS.catalogCollapsed ? "closed" : "open";
}

export function saveCatalogPresentation(mode: CatalogPresentation): void {
  writeStorage(KEYS.catalogPresentation, mode);
  saveCatalogListCollapsed(mode === "closed");
}

export function loadModelHubSplitRatio(): number {
  const raw = readStorage(KEYS.modelHubSplitWidth);
  if (!raw) return MODEL_HUB_SPLIT_RATIO_DEFAULT;
  const n = Number.parseFloat(raw);
  if (!Number.isFinite(n) || n > 1) {
    // Legacy pixel values from older builds — reset to ratio default.
    return MODEL_HUB_SPLIT_RATIO_DEFAULT;
  }
  return Math.min(
    MODEL_HUB_SPLIT_RATIO_MAX,
    Math.max(MODEL_HUB_SPLIT_RATIO_MIN, n),
  );
}

export function saveModelHubSplitRatio(ratio: number): void {
  const clamped = Math.min(
    MODEL_HUB_SPLIT_RATIO_MAX,
    Math.max(MODEL_HUB_SPLIT_RATIO_MIN, ratio),
  );
  writeStorage(KEYS.modelHubSplitWidth, String(Number(clamped.toFixed(4))));
}

export function loadFoundryLastRefresh(providerSignature: string): number {
  const raw = readStorage(foundryLastRefreshKey(providerSignature));
  if (!raw) return 0;
  const parsed = parseInt(raw, 10);
  return Number.isNaN(parsed) ? 0 : parsed;
}

export function saveFoundryLastRefresh(providerSignature: string, timestamp: number): void {
  writeStorage(foundryLastRefreshKey(providerSignature), String(timestamp));
}

export type PersistedFoundryMode = "blackwell" | "vanilla" | "exp" | "both";

export function loadFoundryMode(): PersistedFoundryMode {
  const raw = readStorage(KEYS.foundryMode);
  if (raw === "vanilla" || raw === "exp" || raw === "both") return raw;
  return "blackwell";
}

export function saveFoundryMode(mode: string): void {
  if (mode === "blackwell" || mode === "vanilla" || mode === "exp" || mode === "both") {
    writeStorage(KEYS.foundryMode, mode);
  }
}

type ParamCreatorMode = "simple" | "advanced";

function loadParamCreatorMode(): ParamCreatorMode {
  const v = readStorage(KEYS.paramCreatorMode);
  return v === "advanced" ? "advanced" : "simple";
}

function saveParamCreatorMode(mode: ParamCreatorMode): void {
  writeStorage(KEYS.paramCreatorMode, mode);
}

export function loadUiZoom(defaultZoom = APP_DEFAULTS.zoom, min = 0.7, max = 1.5): number {
  const stored = readStorage(KEYS.uiZoom);
  if (!stored) return defaultZoom;
  const val = parseFloat(stored);
  if (Number.isNaN(val) || val < min || val > max) return defaultZoom;
  return val;
}

export function saveUiZoom(zoom: number): void {
  writeStorage(KEYS.uiZoom, String(zoom));
}

export function loadUiTextScale(defaultScale = APP_DEFAULTS.textScale, min = 1.0, max = 1.6): number {
  const stored = readStorage(KEYS.uiTextScale);
  if (!stored) return defaultScale;
  const val = parseFloat(stored);
  if (Number.isNaN(val) || val < min || val > max) return defaultScale;
  return val;
}

export function saveUiTextScale(scale: number): void {
  writeStorage(KEYS.uiTextScale, String(scale));
}

/** Per-slot ENGINE LOGS search queries — survives tab navigation until cleared. */
export function loadLogSearchBySlot(): Record<number, string> {
  const parsed = readJsonStorage<Record<string, string>>(KEYS.logSearchBySlot);
  if (!parsed) return {};
  const out: Record<number, string> = {};
  for (const [k, v] of Object.entries(parsed)) {
    const slot = Number(k);
    if (!Number.isNaN(slot) && v.trim()) out[slot] = v;
  }
  return out;
}

export function saveLogSearchBySlot(map: Record<number, string>): void {
  const serializable: Record<string, string> = {};
  for (const [slot, query] of Object.entries(map)) {
    if (query.trim()) serializable[String(slot)] = query;
  }
  if (Object.keys(serializable).length === 0) {
    removeStorage(KEYS.logSearchBySlot);
  } else {
    writeJsonStorage(KEYS.logSearchBySlot, serializable);
  }
}

function loadSessionLogEnabled(defaultEnabled = true): boolean {
  const value = readStorage(KEYS.sessionLogEnabled);
  if (value === "0") return false;
  if (value === "1") return true;
  return defaultEnabled;
}

function saveSessionLogEnabled(enabled: boolean): void {
  writeStorage(KEYS.sessionLogEnabled, enabled ? "1" : "0");
}

export function loadLogsAnsiEnabled(defaultEnabled = true): boolean {
  const value = readStorage(KEYS.logsAnsiEnabled);
  if (value === "0") return false;
  if (value === "1") return true;
  return defaultEnabled;
}

export function saveLogsAnsiEnabled(enabled: boolean): void {
  writeStorage(KEYS.logsAnsiEnabled, enabled ? "1" : "0");
}

// ── Bench control chips (global — not per-port results/runtime) ─────────────

export const BENCH_TG_PREDICT_OPTIONS = [256, 512, 1024, 2048, 4096, 6144, 8192, 10000] as const;
/** TG prefill context depth per slot before decode starts (512 = weight-bound, 4K–32K = attention-bound). */
export const BENCH_TG_PREFILL_OPTIONS = [512, 2048, 4096, 8192, 16384, 32768] as const;
/** 0 = ENGINE MAX (follows whatever --parallel slot count the live engine started with). */
export const BENCH_TG_PARALLEL_ENGINE_MAX = 0 as const;
export const BENCH_PP_TOKEN_OPTIONS = [256, 512, 2048, 8192, 16384, 32768, 65536, 100000] as const;

type BenchPromptMode = "prose" | "code" | "json";

export interface BenchControlPrefs {
  nPredict: number;
  tgPrefillTokens: number;
  tgParallel: number;
  tgWarmupEnabled: boolean;
  promptMode: BenchPromptMode;
  ppTargetTokens: number;
  reps: number;
}

export const BENCH_CONTROL_DEFAULTS: BenchControlPrefs = {
  nPredict: 1024,
  tgPrefillTokens: 512,
  tgParallel: 1,
  tgWarmupEnabled: false,
  promptMode: "code",
  ppTargetTokens: 16384,
  reps: 1,
};

const BENCH_N_PREDICT_ALLOWED = new Set<number>(BENCH_TG_PREDICT_OPTIONS);
const BENCH_TG_PREFILL_ALLOWED = new Set<number>(BENCH_TG_PREFILL_OPTIONS);
const BENCH_PP_TOKEN_ALLOWED = new Set<number>(BENCH_PP_TOKEN_OPTIONS);
const BENCH_REPS_ALLOWED = new Set<number>([1, 3, 5]);

function isValidBenchTgParallel(n: number): boolean {
  return (
    n === BENCH_TG_PARALLEL_ENGINE_MAX
    || (Number.isInteger(n) && n >= 1 && n <= 1024)
  );
}

function normalizeBenchControlPrefs(raw: unknown): BenchControlPrefs | null {
  if (!raw || typeof raw !== "object") return null;
  const o = raw as Record<string, unknown>;
  const nPredict = typeof o.nPredict === "number" ? o.nPredict : NaN;
  const tgPrefillTokens = typeof o.tgPrefillTokens === "number" ? o.tgPrefillTokens : NaN;
  const tgParallel = typeof o.tgParallel === "number" ? o.tgParallel : NaN;
  const ppTargetTokens = typeof o.ppTargetTokens === "number" ? o.ppTargetTokens : NaN;
  const tgWarmupEnabled = o.tgWarmupEnabled;
  const reps = typeof o.reps === "number" ? o.reps : 1;
  const promptMode = o.promptMode;
  if (
    !BENCH_N_PREDICT_ALLOWED.has(nPredict)
    || !BENCH_TG_PREFILL_ALLOWED.has(tgPrefillTokens)
    || !isValidBenchTgParallel(tgParallel)
    || !BENCH_PP_TOKEN_ALLOWED.has(ppTargetTokens)
    || typeof tgWarmupEnabled !== "boolean"
    || !BENCH_REPS_ALLOWED.has(reps)
    || (promptMode !== "prose" && promptMode !== "code" && promptMode !== "json")
  ) {
    return null;
  }
  return {
    nPredict,
    tgPrefillTokens,
    tgParallel,
    tgWarmupEnabled,
    promptMode,
    ppTargetTokens,
    reps,
  };
}

export function loadBenchControlPrefs(): BenchControlPrefs {
  return normalizeBenchControlPrefs(readJsonStorage(KEYS.benchControls)) ?? BENCH_CONTROL_DEFAULTS;
}

export function saveBenchControlPrefs(prefs: BenchControlPrefs): void {
  const normalized = normalizeBenchControlPrefs(prefs);
  if (!normalized) return;
  writeJsonStorage(KEYS.benchControls, normalized);
}

export function loadVitalsAutoReset(): boolean {
  const raw = readStorage(KEYS.vitalsAutoReset);
  if (raw === "0" || raw === "false") return false;
  return true;
}

export function saveVitalsAutoReset(enabled: boolean): void {
  writeStorage(KEYS.vitalsAutoReset, enabled ? "1" : "0");
}

/** Normalize a UI group name to uppercase-hyphen format (e.g. "Speculative Decoding" → "SPECULATIVE-DECODING") */
export function normalizeUiGroup(raw: string): string {
  return raw.trim().toUpperCase().replace(/[^A-Z0-9\-]/g, "-").replace(/-+/g, "-").replace(/^-|-$/g, "");
}

/** Canonical UI group key for a param row (always normalized). */
export function paramUiGroup(uiGroup?: string): string {
  return normalizeUiGroup(uiGroup || "Feature Flags");
}

/** Treat JSON `null` defaults from disk as unset — avoids rendering a bogus "null" override bubble. */
export function effectiveParamDefault(
  defaultValue: string | number | null | undefined,
): string | number | undefined {
  if (defaultValue === null || defaultValue === undefined) return undefined;
  return defaultValue;
}

/** Merge custom group order (localStorage / provider) with template insertion order. */
export function resolveGroupOrder(
  params: Array<{ ui_group?: string }>,
  customGroupOrder: string[] | null,
): string[] {
  const seen = new Set<string>();
  const derivedOrder: string[] = [];
  for (const def of params) {
    const g = paramUiGroup(def.ui_group);
    if (!seen.has(g)) {
      seen.add(g);
      derivedOrder.push(g);
    }
  }
  if (!customGroupOrder || customGroupOrder.length === 0) return derivedOrder;
  const normalizedCustom = customGroupOrder.map(normalizeUiGroup);
  return [
    ...normalizedCustom.filter((g) => seen.has(g)),
    ...derivedOrder.filter((g) => !normalizedCustom.includes(g)),
  ];
}

/** Forecast two-point calibration: power-user opt-in, off by default. */
export function loadForecastTwoPoint(): boolean {
  return readStorage(KEYS.forecastTwoPoint) === "1";
}

export function saveForecastTwoPoint(on: boolean): void {
  writeStorage(KEYS.forecastTwoPoint, on ? "1" : "0");
}

/** GPU indices manually excluded from automatic multi-GPU splits. */
export function loadExcludedAutoSplitGpus(): number[] {
  const raw = readStorage(KEYS.excludedAutoSplitGpus);
  if (!raw) return [];
  try {
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return Array.from(
      new Set(
        parsed.filter((v): v is number => typeof v === "number" && Number.isInteger(v) && v >= 0),
      ),
    ).sort((a, b) => a - b);
  } catch {
    return [];
  }
}

export function saveExcludedAutoSplitGpus(indices: number[]): void {
  const clean = Array.from(
    new Set(indices.filter((v) => Number.isInteger(v) && v >= 0)),
  ).sort((a, b) => a - b);
  writeStorage(KEYS.excludedAutoSplitGpus, JSON.stringify(clean));
}

export interface ScreenRecorderPrefs {
  fps: ScreenRecordFps;
  encoder: ScreenRecordEncoder;
  target: ScreenRecordTarget;
  quality: ScreenRecordQuality;
  autoRecordBench: boolean;
}

const DEFAULT_SCREEN_RECORDER_PREFS: ScreenRecorderPrefs = {
  fps: 60,
  encoder: "auto",
  target: "fusion",
  quality: "master",
  autoRecordBench: false,
};

const VALID_ENCODERS: ReadonlySet<string> = new Set([
  "auto",
  "nvenc_h264",
  "nvenc_hevc",
  "nvenc_av1",
  "amf_hevc",
]);

const VALID_QUALITIES: ReadonlySet<string> = new Set([
  "master",
  "native",
  "compact",
]);

export function loadScreenRecorderPrefs(): ScreenRecorderPrefs {
  const raw = readStorage(KEYS.screenRecorderPrefs);
  if (!raw) return { ...DEFAULT_SCREEN_RECORDER_PREFS };
  try {
    const p = JSON.parse(raw) as Partial<ScreenRecorderPrefs>;
    return {
      fps: p.fps === 30 ? 30 : 60,
      encoder:
        typeof p.encoder === "string" && VALID_ENCODERS.has(p.encoder)
          ? (p.encoder as ScreenRecordEncoder)
          : "auto",
      target: p.target === "window" ? "window" : "fusion",
      quality:
        typeof p.quality === "string" && VALID_QUALITIES.has(p.quality)
          ? (p.quality as ScreenRecordQuality)
          : "master",
      autoRecordBench: Boolean(p.autoRecordBench),
    };
  } catch {
    return { ...DEFAULT_SCREEN_RECORDER_PREFS };
  }
}

export function saveScreenRecorderPrefs(prefs: ScreenRecorderPrefs): void {
  writeStorage(KEYS.screenRecorderPrefs, JSON.stringify(prefs));
}
