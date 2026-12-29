/**
 * Bottom-bezel density + fusion dual/monitor chips.
 * Same segment-switch language as cockpit / top-bezel Device·Split.
 */

import type { DisplayCardsPerRow, FusionDualOrient } from "../lib/storage";
import { GpuSegmentSwitch } from "./GpuAssignPanel";

export interface DisplayBezelGridControlsProps {
  gpuPerRow: DisplayCardsPerRow;
  enginesPerRow: DisplayCardsPerRow;
  onGpuPerRow: (n: DisplayCardsPerRow) => void;
  onEnginesPerRow: (n: DisplayCardsPerRow) => void;
  /** Hide ENG density when no below-display engines strip. */
  showEnginesControl?: boolean;
  /** Running engines panel currently visible under display. */
  enginesPanelVisible?: boolean;
  onToggleEnginesPanel?: () => void;
  /** Live (RUNNING/LOADING) engine count — enables the monitor CYCLE chip. */
  liveEngineCount?: number;
  /** Cycle selected engine to the next live seat (monitor-mode switcher). */
  onCycleEngine?: () => void;
  /** Dual fusion armed (user intent). */
  dualArmed?: boolean;
  dualActive?: boolean;
  canDual?: boolean;
  onToggleDual?: () => void;
  dualOrient?: FusionDualOrient;
  onToggleOrient?: () => void;
  monitorFocus?: boolean;
  onToggleMonitor?: () => void;
  hwMonitorOpen?: boolean;
  onToggleHwMonitor?: () => void;
  /** Show one-click OPEN HARNESS pill when live engine seats are ready. */
  showHarnessOpen?: boolean;
  onOpenHarness?: () => void;
  /** Forecast GPU-density control — hidden while fusion metrics overlay is on. */
  showGpuDensity?: boolean;
  onRescanGpus?: () => void;
  rescanningGpus?: boolean;
  /** Engine vitals (/vitals) downward drawer below the bottom bezel. */
  vitalsOpen?: boolean;
  onToggleVitals?: () => void;
}

export default function DisplayBezelGridControls({
  gpuPerRow,
  enginesPerRow,
  onGpuPerRow,
  onEnginesPerRow,
  showEnginesControl = true,
  enginesPanelVisible = true,
  onToggleEnginesPanel,
  liveEngineCount = 0,
  onCycleEngine,
  dualArmed = false,
  dualActive = false,
  canDual = false,
  onToggleDual,
  dualOrient = "side",
  onToggleOrient,
  monitorFocus = false,
  onToggleMonitor,
  hwMonitorOpen = false,
  onToggleHwMonitor,
  showHarnessOpen = false,
  onOpenHarness,
  showGpuDensity = true,
  onRescanGpus,
  rescanningGpus = false,
  vitalsOpen = false,
  onToggleVitals,
}: DisplayBezelGridControlsProps) {

  const showFusionControls = Boolean(
    onToggleDual ||
      onToggleMonitor ||
      onCycleEngine ||
      (showHarnessOpen && onOpenHarness),
  );

  return (
    <div
      className="industrial-display-frame__bottom-chrome"
      data-frame-bottom-chrome
    >
      <div className="display-bezel-grid-controls flex items-center gap-3 min-w-0">
        {showGpuDensity ? (
          <div className="display-bezel-grid-controls__group flex items-center gap-1.5 min-w-0">
            <span className="display-bezel-grid-controls__label font-mono uppercase tracking-wider">
              SHOW GPU
            </span>
            <GpuSegmentSwitch
              ariaLabel="VRAM GPU cards per row"
              title="GPU forecast cards per row — 2 or 3 (manual density)"
              options={[
                { id: "2", label: "2", title: "2 per row" },
                { id: "3", label: "3", title: "3 per row" },
              ]}
              selectedId={String(gpuPerRow)}
              onSelect={(id) => onGpuPerRow(id === "3" ? 3 : 2)}
            />
            {onRescanGpus ? (
              <button
                type="button"
                disabled={rescanningGpus}
                onClick={onRescanGpus}
                title="Re-initialize NVML to detect hot-plugged GPUs (e.g. TB3 eGPU) or WDDM/TCC switches"
                className="display-bezel-fusion-chip display-bezel-fusion-chip--compact font-mono uppercase tracking-wider"
              >
                {rescanningGpus ? "SCAN…" : "RESCAN"}
              </button>
            ) : null}
          </div>
        ) : null}
        {(showEnginesControl || onToggleVitals) && liveEngineCount > 0 ? (
          <div className="display-bezel-engines-center">
            {showEnginesControl ? (
              <>
                <button
                  type="button"
                  onClick={onToggleEnginesPanel}
                  className="display-bezel-engines-banner font-mono uppercase"
                  data-open={enginesPanelVisible ? "1" : undefined}
                  aria-expanded={enginesPanelVisible}
                  title={
                    enginesPanelVisible
                      ? "Collapse running engines tray"
                      : "Expand running engines tray"
                  }
                >
                  {enginesPanelVisible ? "▼" : "▶"} RUNNING ENGINES ({liveEngineCount})
                </button>
                {enginesPanelVisible ? (
                  <GpuSegmentSwitch
                    ariaLabel="Running engines cards per row"
                    title="Running engines cards per row — 2 or 3 (manual density)"
                    options={[
                      { id: "2", label: "2", title: "2 per row" },
                      { id: "3", label: "3", title: "3 per row" },
                    ]}
                    selectedId={String(enginesPerRow)}
                    onSelect={(id) => onEnginesPerRow(id === "3" ? 3 : 2)}
                  />
                ) : null}
              </>
            ) : null}
            {onToggleVitals ? (
              <button
                type="button"
                onClick={onToggleVitals}
                aria-expanded={vitalsOpen}
                data-vitals-open={vitalsOpen ? "1" : undefined}
                title={
                  vitalsOpen
                    ? "Collapse Engine Vitals in eject tray (Esc)"
                    : "Expand Engine Vitals (/vitals) inside eject tray — CUDA graphs, PDL, P2P, checkpoints, sampling"
                }
                className={`display-bezel-fusion-chip display-bezel-fusion-chip--compact font-mono uppercase tracking-wider${
                  vitalsOpen ? " display-bezel-fusion-chip--active" : ""
                }`}
              >
                {vitalsOpen ? "▼" : "▶"} VITALS
              </button>
            ) : null}
          </div>
        ) : null}

        {showFusionControls ? (
          <div className="display-bezel-grid-controls__group display-bezel-grid-controls__group--fusion flex items-center gap-1.5 min-w-0 ml-auto">
            {showHarnessOpen && onOpenHarness ? (
              <button
                type="button"
                onClick={onOpenHarness}
                title="Open Harness workspace"
                className="display-bezel-fusion-chip display-bezel-fusion-chip--harness-ready font-mono uppercase tracking-wider"
              >
                HARNESS ↗
              </button>
            ) : null}
            {monitorFocus && onToggleHwMonitor ? (
              <button
                type="button"
                onClick={onToggleHwMonitor}
                title={
                  hwMonitorOpen
                    ? "Hide HW monitor"
                    : "Show HW monitor"
                }
                className={`display-bezel-fusion-chip font-mono uppercase tracking-wider${
                  hwMonitorOpen ? " display-bezel-fusion-chip--active" : ""
                }`}
              >
                HW
              </button>
            ) : null}
            {onToggleDual ? (
              <button
                type="button"
                onClick={onToggleDual}
                disabled={!canDual && !dualArmed}
                title={
                  canDual
                    ? dualArmed
                      ? dualActive
                        ? "Dual fusion on — click for single pane"
                        : "Dual armed — waiting for 2 live engines"
                      : "Show two live engines side-by-side / stacked"
                    : dualArmed
                      ? "Dual armed — need 2 running engines"
                      : "Need 2 running engines for dual fusion"
                }
                className={`display-bezel-fusion-chip font-mono uppercase tracking-wider${
                  dualActive
                    ? " display-bezel-fusion-chip--active"
                    : dualArmed
                      ? " display-bezel-fusion-chip--armed"
                      : ""
                }`}
              >
                DUAL
              </button>
            ) : null}
            {onToggleOrient && (dualArmed || dualActive) ? (
              <button
                type="button"
                onClick={onToggleOrient}
                title={
                  dualOrient === "side"
                    ? "Dual layout: side-by-side — click for STACK A/B"
                    : "Dual layout: STACK A/B — click for side-by-side"
                }
                className="display-bezel-fusion-chip font-mono uppercase tracking-wider display-bezel-fusion-chip--armed"
              >
                {dualOrient === "side" ? "SIDE" : "STACK A/B"}
              </button>
            ) : null}
            {onToggleMonitor ? (
              <button
                type="button"
                onClick={onToggleMonitor}
                title={
                  monitorFocus
                    ? "Exit focus HUD (show app chrome)"
                    : "Focus HUD — fusion display + HW only"
                }
                className={`display-bezel-fusion-chip font-mono uppercase tracking-wider${
                  monitorFocus
                    ? " display-bezel-fusion-chip--active"
                    : liveEngineCount >= 1
                      ? " display-bezel-fusion-chip--harness-ready"
                      : ""
                }`}
              >
                FOCUS
              </button>
            ) : null}
            {onCycleEngine && monitorFocus && !dualActive && liveEngineCount >= 2 ? (
              <button
                type="button"
                onClick={onCycleEngine}
                title="Cycle to the next live engine (RUNNING/LOADING)"
                className="display-bezel-fusion-chip display-bezel-fusion-chip--compact font-mono uppercase tracking-wider"
              >
                CYCLE
              </button>
            ) : null}
          </div>
        ) : null}
      </div>
    </div>
  );
}
