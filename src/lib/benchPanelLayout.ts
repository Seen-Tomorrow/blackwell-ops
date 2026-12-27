import {
  buildBenchGpuTopoEntries,
  buildFusionShareGpuTopoEntries,
  type BenchGpuTopoEntry,
} from "./benchHwTopo";
import type { BenchSessionMode } from "./benchPortStore";
import type { GpuInfo } from "./types";

/** Vertical padding on `.bench-widget-panel` (p-1.5 × 2). */
const BENCH_PANEL_PAD_Y = 12;
/** One TG/PP result grid row at text-xl (label + value + unit). */
export const BENCH_RESULT_ROW_PX = 42;
/** One stacked result band in RUN BOTH (label + 15px value + unit slot + ×N badge overhang). */
export const BENCH_RESULT_ROW_DUAL_PX = 40;
/** Vertical gap between TG and PP rows in RUN BOTH (gap-y-2.5). */
const BENCH_DUAL_ROW_GAP_PX = 10;
/** Share + HIDE footer row. */
const BENCH_SHARE_FOOTER_PX = 28;
/** Margin above GPU topo band (bench-hw-topo mt-2.5). */
const BENCH_GPU_TOPO_GAP_PX = 10;
/** GPU topo band (headline + chip grid + driver line) — single grid row baseline. */
const BENCH_GPU_TOPO_BODY_PX = 50;
/** Per extra GPU topo grid row (2 columns). */
const BENCH_GPU_TOPO_ROW_PX = 14;
/** Full GPU topo block including gap above. */
const BENCH_GPU_TOPO_PX = BENCH_GPU_TOPO_GAP_PX + BENCH_GPU_TOPO_BODY_PX;
/** In-flight status + STOP row. */
const BENCH_RUNNING_ROW_PX = 20;
/** Idle control stack (4 × 18px rows). */
const BENCH_IDLE_PANEL_PX = 84;
/** Extra phosphor height when bench results replace idle controls. */
const BENCH_PHOSPHOR_EXTRA_PX = 64;

/** Fixed hero row baseline (legacy callers) — FusionOverlay now uses flex-1 full height. */
export const FUSION_HERO_ROW_PX = 186;

/**
 * Single-pane Fusion phosphor height (header + full-height SLOTS/TG/PP + 30px command dock).
 * Constant across idle, config drawer overlay, running, and results — ZERO layout shifts.
 */
export const FUSION_PHOSPHOR_FIXED_PX = 256;

/** Dual-stack Fusion pane height (two full-height panes + 2px divider, zero layout shifts). */
const FUSION_DUAL_STACK_PANE_PX = 224;

/** Extra glass height only when the NVRAM Memory Log replaces the live Fusion view. */
const FUSION_MEMORY_LOG_MIN_PX = 296;

/** Alias/port header strip inside fusion overlay. */
const FUSION_HEADER_CHROME_PX = 26;

/** Vertical pad around fusion dashboard stack (not forecast ASSISTED chrome). */
const FUSION_DASHBOARD_PAD_Y_PX = 8;

/** Benchmark tray latch row (drawer lip control + open/stowed margins). */
const FUSION_BENCH_TRAY_LATCH_PX = 28;

/** Stowed latch headroom so OPEN is fully clickable (was clipped to top lip). */
const FUSION_BENCH_LATCH_STOW_HEADROOM_PX = 6;

/**
 * Header + hero + dashboard pad — fusion metrics chrome only.
 * Independent of ASSISTED forecast phosphor height (do not inherit 228/280 slack).
 */
const FUSION_DASHBOARD_TIGHT_CHROME_PX =
  FUSION_HEADER_CHROME_PX + FUSION_HERO_ROW_PX + FUSION_DASHBOARD_PAD_Y_PX;

/**
 * Base fusion phosphor when bench tray is open with idle controls.
 * = chrome + latch + idle bench stack. Forecast height is separate (onboardingDisplay).
 */
const FUSION_PHOSPHOR_BASE_HEIGHT_PX =
  FUSION_DASHBOARD_TIGHT_CHROME_PX + FUSION_BENCH_TRAY_LATCH_PX + BENCH_IDLE_PANEL_PX;

export type BenchPanelLayoutOpts = {
  showResults: boolean;
  tgRunning: boolean;
  ppRunning: boolean;
  sessionMode: BenchSessionMode;
  tgResult: unknown;
  ppResult: unknown;
  compact?: boolean;
  /** Engine stack card — compact controls + results + HIDE only (no share / GPU topo). */
  stackMode?: boolean;
  gpus?: GpuInfo[];
  gpuMask?: string;
  /** SHARE/HIDE in results grid — no separate footer row (fusion overlay). */
  inlineActions?: boolean;
};

function benchResultVisibility(opts: BenchPanelLayoutOpts) {
  const isAnyRunning = opts.tgRunning || opts.ppRunning;
  // Keep result rows collapsed while ANY phase of BOTH is still running.
  const showTgResults =
    !isAnyRunning
    && (opts.sessionMode === "tg" || opts.sessionMode === "both")
    && Boolean(opts.tgResult);
  const showPpResults =
    !isAnyRunning
    && (opts.sessionMode === "pp" || opts.sessionMode === "both")
    && Boolean(opts.ppResult);
  return { isAnyRunning, showTgResults, showPpResults, hasResults: showTgResults || showPpResults };
}

export function isDualBenchResults(opts: BenchPanelLayoutOpts): boolean {
  const { showTgResults, showPpResults } = benchResultVisibility(opts);
  return opts.sessionMode === "both" && showTgResults && showPpResults;
}

function benchResultRowHeightPx(opts: BenchPanelLayoutOpts): number {
  return opts.sessionMode === "both" ? BENCH_RESULT_ROW_DUAL_PX : BENCH_RESULT_ROW_PX;
}

function addBenchResultRowsHeight(
  height: number,
  opts: BenchPanelLayoutOpts,
  showTgResults: boolean,
  showPpResults: boolean,
): number {
  const rowPx = benchResultRowHeightPx(opts);
  if (showTgResults) height += rowPx;
  if (showPpResults) height += rowPx;
  if (isDualBenchResults(opts)) height += BENCH_DUAL_ROW_GAP_PX;
  return height;
}

/** GPU topo block height from entry count (2-column grid + headline). */
function computeBenchGpuTopoHeightPx(gpus?: GpuInfo[], gpuMask?: string): number {
  const entries = gpus ? buildBenchGpuTopoEntries(gpus, gpuMask) : [];
  if (entries.length === 0) return 0;
  const gridRows = Math.ceil(entries.length / 2);
  const bodyPx = 8 + gridRows * BENCH_GPU_TOPO_ROW_PX;
  return BENCH_GPU_TOPO_GAP_PX + bodyPx;
}

export function shouldShowBenchGpuTopo(opts: BenchPanelLayoutOpts): boolean {
  const compact = opts.compact ?? false;
  const stackMode = opts.stackMode ?? false;
  const { isAnyRunning, hasResults } = benchResultVisibility(opts);
  const gpuTopoEntries =
    opts.gpus && hasResults && !isAnyRunning
      ? buildBenchGpuTopoEntries(opts.gpus, opts.gpuMask)
      : [];
  return (
    opts.showResults
    && hasResults
    && !isAnyRunning
    && gpuTopoEntries.length > 0
    && !compact
    && !stackMode
    && !opts.inlineActions
  );
}

/** Share capture logo lockup in bottom-right bezel corner. */
export const FUSION_SHARE_BRAND_LOGO_PX = 30;

/** Results-only body when SHARE/HIDE + GPU topo are docked outside BenchWidget. */
function computeBenchWidgetBodyHeight(opts: BenchPanelLayoutOpts): number {
  const compact = opts.compact ?? false;
  const { isAnyRunning, showTgResults, showPpResults } = benchResultVisibility(opts);

  const idlePanelHeight = compact ? 70 : BENCH_IDLE_PANEL_PX;
  if (!opts.showResults && !isAnyRunning) return idlePanelHeight;

  if (compact) {
    if (!opts.showResults && isAnyRunning) return 52;
    const rows = (showTgResults ? 1 : 0) + (showPpResults ? 1 : 0);
    const compactRowPx = opts.sessionMode === "both" ? 22 : 28;
    let h = 8 + (isAnyRunning ? 16 : 0) + rows * compactRowPx;
    if (isDualBenchResults(opts)) h += BENCH_DUAL_ROW_GAP_PX;
    if (!opts.inlineActions && !isAnyRunning && rows > 0) h += 18;
    return h;
  }

  let height = BENCH_PANEL_PAD_Y;
  if (isAnyRunning) height += BENCH_RUNNING_ROW_PX;
  height = addBenchResultRowsHeight(height, opts, showTgResults, showPpResults);
  if (isAnyRunning) return Math.max(height, 56);
  return height;
}

/** Results body inside the bench slot (fusion overlay docks share actions separately). */
function computeBenchContentHeight(
  opts: BenchPanelLayoutOpts,
  shareFooterVisible: boolean,
): number {
  const total = computeBenchPanelHeight(opts);
  return shareFooterVisible ? Math.max(0, total - BENCH_SHARE_FOOTER_PX) : total;
}

function isBenchPanelExpanded(panelHeight: number): boolean {
  return panelHeight > BENCH_IDLE_PANEL_PX;
}

/** Live fusion phosphor height for overlay + bench panel state. */
function computeFusionPhosphorHeight(benchPanelHeight: number): number {
  if (!isBenchPanelExpanded(benchPanelHeight)) return FUSION_PHOSPHOR_BASE_HEIGHT_PX;
  return FUSION_PHOSPHOR_BASE_HEIGHT_PX + (benchPanelHeight - BENCH_IDLE_PANEL_PX);
}

/** Grow fusion phosphor only when the bench panel is taller than the idle control stack. */
function computeBenchPhosphorExtra(opts: Parameters<typeof computeBenchPanelHeight>[0]): number {
  const panelH = computeBenchPanelHeight(opts);
  return Math.max(0, computeFusionPhosphorHeight(panelH) - FUSION_PHOSPHOR_BASE_HEIGHT_PX);
}

const FUSION_BENCH_SLOT_STUB = {} as unknown;

/** Fusion overlay bench slot — max height across idle / running / results (no state jumps). */
export function computeFusionBenchSlotHeight(
  opts: Pick<BenchPanelLayoutOpts, "gpus" | "gpuMask" | "inlineActions">,
): number {
  const base: BenchPanelLayoutOpts = {
    showResults: false,
    tgRunning: false,
    ppRunning: false,
    sessionMode: "idle",
    tgResult: null,
    ppResult: null,
    inlineActions: opts.inlineActions ?? true,
    gpus: opts.gpus,
    gpuMask: opts.gpuMask,
  };
  const candidates: BenchPanelLayoutOpts[] = [
    base,
    { ...base, showResults: true, tgRunning: true },
    { ...base, showResults: true, ppRunning: true },
    { ...base, showResults: true, sessionMode: "tg", tgResult: FUSION_BENCH_SLOT_STUB, ppResult: null },
    { ...base, showResults: true, sessionMode: "pp", tgResult: null, ppResult: FUSION_BENCH_SLOT_STUB },
    {
      ...base,
      showResults: true,
      sessionMode: "both",
      tgResult: FUSION_BENCH_SLOT_STUB,
      ppResult: FUSION_BENCH_SLOT_STUB,
    },
  ];
  return Math.max(...candidates.map(computeBenchPanelHeight));
}

/** Fixed fusion phosphor height when bench tray is open — chrome + latch + max bench slot. */
function computeFusionPhosphorFixedHeight(
  opts: Pick<BenchPanelLayoutOpts, "gpus" | "gpuMask" | "inlineActions">,
): number {
  return (
    FUSION_DASHBOARD_TIGHT_CHROME_PX
    + FUSION_BENCH_TRAY_LATCH_PX
    + computeFusionBenchSlotHeight(opts)
  );
}

/** Metrics-only phosphor — header + hero + tray latch (no idle bench slack). */
function computeFusionPhosphorStowedHeight(): number {
  return (
    FUSION_DASHBOARD_TIGHT_CHROME_PX
    + FUSION_BENCH_TRAY_LATCH_PX
    + FUSION_BENCH_LATCH_STOW_HEADROOM_PX
  );
}

/**
 * Fusion overlay phosphor height — constant for live Fusion regardless of bench drawer state
 * (the bench config drawer overlays inside the glass for zero layout shifts).
 * `memoryLogOpen` is only set when the NVRAM memory log replaces the Fusion view.
 */
export function computeFusionPhosphorHeightForTray(
  memoryLogOpen: boolean,
  _opts: Pick<BenchPanelLayoutOpts, "gpus" | "gpuMask" | "inlineActions">,
): number {
  return memoryLogOpen ? FUSION_MEMORY_LOG_MIN_PX : FUSION_PHOSPHOR_FIXED_PX;
}

/**
 * Dual stack phosphor height — two constant-height panes + 2px stack divider (zero shifts).
 * Side dual keeps single-pane height (horizontal split).
 */
export function computeDualStackPhosphorHeightForTray(
  memoryLogOpen: boolean,
  _opts: Pick<BenchPanelLayoutOpts, "gpus" | "gpuMask" | "inlineActions">,
): number {
  if (memoryLogOpen) return FUSION_MEMORY_LOG_MIN_PX * 2 + 2;
  return FUSION_DUAL_STACK_PANE_PX * 2 + 2;
}


export function computeBenchPanelHeight(opts: BenchPanelLayoutOpts): number {
  const compact = opts.compact ?? false;
  const { isAnyRunning, hasResults } = benchResultVisibility(opts);
  const showGpuTopo = shouldShowBenchGpuTopo(opts);

  if (compact) {
    if (!opts.showResults && !isAnyRunning) return 70;
    if (!opts.showResults && isAnyRunning) return 52;
    const rows =
      ((opts.sessionMode === "tg" || opts.sessionMode === "both") && Boolean(opts.tgResult) && !opts.tgRunning ? 1 : 0)
      + ((opts.sessionMode === "pp" || opts.sessionMode === "both") && Boolean(opts.ppResult) && !opts.ppRunning ? 1 : 0);
    const compactRowPx = opts.sessionMode === "both" ? 22 : 28;
    let h = 8 + (isAnyRunning ? 16 : 0) + rows * compactRowPx;
    if (isDualBenchResults(opts)) h += BENCH_DUAL_ROW_GAP_PX;
    if (showGpuTopo) h += computeBenchGpuTopoHeightPx(opts.gpus, opts.gpuMask);
    if (!opts.inlineActions && !isAnyRunning && hasResults) h += 18;
    return h;
  }

  let height = computeBenchWidgetBodyHeight(opts);
  if (showGpuTopo) height += computeBenchGpuTopoHeightPx(opts.gpus, opts.gpuMask);
  if (!opts.inlineActions && !isAnyRunning && hasResults) height += BENCH_SHARE_FOOTER_PX;
  return height;
}