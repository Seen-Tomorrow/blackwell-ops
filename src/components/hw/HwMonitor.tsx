import { memo, useCallback, useEffect, useState, type CSSProperties } from "react";
import { useTelemetry } from "../../context/TelemetryContext";
import { useGpuControl } from "../../hooks/useGpuControl";
import {
  loadHwMonitorCpuCoresOpen,
  loadHwMonitorDensity,
  loadHwMonitorDim,
  loadHwMonitorNvmeOpen,
  loadHwMonitorWidgets,
  saveHwMonitorCpuCoresOpen,
  saveHwMonitorDensity,
  saveHwMonitorDim,
  saveHwMonitorNvmeOpen,
  saveHwMonitorWidgets,
  type HwMonitorDensity,
  type HwMonitorWidgets,
} from "../../lib/storage";
import GpuOverclockPanel from "../GpuOverclockPanel";
import HwCpu from "./HwCpu";
import HwGpu from "./HwGpu";
import HwNvme from "./HwNvme";
import HwTotals from "./HwTotals";
import { useNvmePeaks } from "./useNvmePeaks";
import { usePciePeaks } from "./usePciePeaks";

export type HwMonitorPlacement = "rail" | "below";

const DIM_MIN = 0.2;

/**
 * Hardware monitor shell.
 *
 * Placement decides the SHAPE (rail = vertical column, below = horizontal strip
 * under the display); density decides how much each widget renders. The two are
 * orthogonal — every widget reads `data-density` from this root, and the compact
 * branches drop whole rows in JSX instead of hiding them with CSS.
 *
 * The OC panel is an overlay owned by this header chip in both placements, so no
 * part of the monitor is reserved for it and the rail keeps its full height.
 */
function HwMonitor({
  placement,
  modelLoading = false,
}: {
  placement: HwMonitorPlacement;
  modelLoading?: boolean;
}) {
  const { gpus, cpu, nvmeDrives, systemInfo } = useTelemetry();
  const [density, setDensity] = useState<HwMonitorDensity>(loadHwMonitorDensity);
  const [dim, setDim] = useState(loadHwMonitorDim);
  const [cpuCoresOpen, setCpuCoresOpen] = useState(loadHwMonitorCpuCoresOpen);
  const [nvmeOpen, setNvmeOpen] = useState(loadHwMonitorNvmeOpen);
  const [widgets, setWidgets] = useState<HwMonitorWidgets>(loadHwMonitorWidgets);
  const [ocOpen, setOcOpen] = useState(false);
  const compact = density === "compact";
  const hasGpus = gpus.length > 0;
  const { peaks, paused: pciePeakPaused } = usePciePeaks(gpus, modelLoading);
  const nvmePeaks = useNvmePeaks(nvmeDrives);
  const {
    ocMode,
    syncGroup,
    selectedGpuIndex,
    sliderDevice,
    activePreset,
    busy,
    elevated,
    devices,
    initialLoading,
    error,
    status,
    ocActive,
    getOverlay,
    isOcTarget,
    handleModeChange,
    patchActivePreset,
    handleApply,
    handleResetAll,
    handleResetGpu,
    handleSetDriverModel,
    handleSelectGpu,
  } = useGpuControl({ pollDevices: ocOpen });

  const setDensityMode = useCallback((next: HwMonitorDensity) => {
    setDensity(next);
    saveHwMonitorDensity(next);
  }, []);

  const toggleCores = useCallback(() => {
    setCpuCoresOpen((prev) => {
      const next = !prev;
      saveHwMonitorCpuCoresOpen(next);
      return next;
    });
  }, []);

  const toggleNvme = useCallback(() => {
    setNvmeOpen((prev) => {
      const next = !prev;
      saveHwMonitorNvmeOpen(next);
      return next;
    });
  }, []);

  const toggleWidget = useCallback((key: keyof HwMonitorWidgets) => {
    setWidgets((prev) => {
      const next = { ...prev, [key]: !prev[key] };
      saveHwMonitorWidgets(next);
      return next;
    });
  }, []);

  const changeDim = useCallback((value: number) => {
    const next = Math.min(1, Math.max(DIM_MIN, value));
    setDim(next);
    saveHwMonitorDim(next);
  }, []);

  useEffect(() => {
    if (!ocOpen) return;
    const onKey = (event: globalThis.KeyboardEvent) => {
      if (event.key === "Escape") setOcOpen(false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [ocOpen]);

  const ocPanelProps = {
    ocActive,
    ocMode,
    syncGroupCount: syncGroup.length,
    syncGroupName: syncGroup[0]?.name ?? "",
    selectedGpuIndex,
    sliderDevice,
    activePreset,
    busy,
    elevated,
    devicesCount: devices.length,
    initialLoading,
    error,
    status,
    onModeChange: handleModeChange,
    onPatchPreset: patchActivePreset,
    onApply: handleApply,
    onResetAll: handleResetAll,
    onResetGpu: handleResetGpu,
    onSetDriverModel: handleSetDriverModel,
  };

  const hasDrives = nvmeDrives.length > 0;
  const showTotals = widgets.totals;
  const showCpu = widgets.cpu && cpu != null;
  const showDrive = widgets.drive && hasDrives;
  const showGpus = widgets.gpus && hasGpus;
  const anyVisible = showTotals || showCpu || showDrive || showGpus;

  const widgetToggleChips = (
    <div className="hw-mon__mod-toggles" role="group" aria-label="HW monitor widgets">
      <button
        type="button"
        className="hw-mon__mod-btn"
        data-active={widgets.totals ? "1" : undefined}
        onClick={() => toggleWidget("totals")}
        aria-pressed={widgets.totals}
        title={widgets.totals ? "Hide Power / VRAM / RAM totals" : "Show Power / VRAM / RAM totals"}
      >
        PWR
      </button>
      <button
        type="button"
        className="hw-mon__mod-btn"
        data-active={widgets.cpu ? "1" : undefined}
        onClick={() => toggleWidget("cpu")}
        aria-pressed={widgets.cpu}
        title={widgets.cpu ? "Hide CPU widget" : "Show CPU widget"}
      >
        CPU
      </button>
      {(hasDrives || !widgets.drive) && (
        <button
          type="button"
          className="hw-mon__mod-btn"
          data-active={widgets.drive ? "1" : undefined}
          onClick={() => toggleWidget("drive")}
          aria-pressed={widgets.drive}
          title={widgets.drive ? "Hide NVMe drive widget" : "Show NVMe drive widget"}
        >
          {placement === "rail" ? "DRV" : "DRIVE"}
        </button>
      )}
      {hasGpus && (
        <button
          type="button"
          className="hw-mon__mod-btn"
          data-active={widgets.gpus ? "1" : undefined}
          onClick={() => toggleWidget("gpus")}
          aria-pressed={widgets.gpus}
          title={widgets.gpus ? "Hide GPU widgets" : "Show GPU widgets"}
        >
          {placement === "rail" ? "GPU" : "GPUS"}
        </button>
      )}
    </div>
  );

  const ocChip = hasGpus ? (
    <button
      type="button"
      className={`hw-mon__chip hw-mon__chip--oc${ocOpen ? " hw-mon__chip--on" : ""}${
        ocActive && !ocOpen ? " hw-mon__chip--alert" : ""
      }`}
      onClick={() => setOcOpen((v) => !v)}
      aria-expanded={ocOpen}
      title={
        ocOpen
          ? "Close the GPU overclock panel"
          : ocActive
            ? "Overclock is applied — open the GPU overclock panel"
            : "Open the GPU overclock panel"
      }
    >
      O/C
    </button>
  ) : null;

  const densityAndDim = (
    <>
      <div className="hw-mon__seg" role="group" aria-label="HW monitor density">
        <button
          type="button"
          className="hw-mon__seg-btn"
          data-active={compact ? "1" : undefined}
          onClick={() => setDensityMode("compact")}
          title="Compact widgets (hide GPU clocks and PCIe rows)"
        >
          COMPACT
        </button>
        <button
          type="button"
          className="hw-mon__seg-btn"
          data-active={!compact ? "1" : undefined}
          onClick={() => setDensityMode("full")}
          title="Full readings (show GPU clocks and PCIe rows)"
        >
          FULL
        </button>
      </div>
      <span className="hw-mon__sep" aria-hidden="true" />
      <label
        className="hw-mon__dim"
        title={`HW monitor dim — ${Math.round(dim * 100)}% (widgets only; header stays full)`}
      >
        <span className="hw-mon__dim-label">DIM</span>
        <input
          type="range"
          className="hw-mon__dim-slider"
          min={20}
          max={100}
          step={1}
          value={Math.round(dim * 100)}
          onChange={(e) => changeDim(Number(e.target.value) / 100)}
          aria-label="HW monitor dim"
        />
      </label>
    </>
  );

  return (
    <div
      className="hw-mon"
      data-placement={placement}
      data-density={density}
      data-oc-open={ocOpen ? "true" : "false"}
      style={{ "--hw-monitor-dim": dim } as CSSProperties}
    >
      <div className="hw-mon__header">
        <div className="hw-mon__identity">
          <span className="hw-mon__pulse" aria-hidden="true" />
          <span className="hw-mon__title">{placement === "rail" ? "HW" : "HW MONITOR"}</span>
        </div>

        {placement === "below" ? (
          <>
            <div className="hw-mon__group hw-mon__group--modules">
              {widgetToggleChips}
              {ocChip && (
                <>
                  <span className="hw-mon__group-div" aria-hidden="true" />
                  {ocChip}
                </>
              )}
            </div>
            <div className="hw-mon__group hw-mon__group--view">
              {densityAndDim}
            </div>
          </>
        ) : (
          <div className="hw-mon__controls">
            {ocChip}
            {densityAndDim}
          </div>
        )}
      </div>

      {placement === "rail" && (
        <div className="hw-mon__rail-modules">
          {widgetToggleChips}
        </div>
      )}

      {ocOpen && hasGpus && (
        <div className="hw-mon__oc" role="region" aria-label="GPU overclock">
          <GpuOverclockPanel
            layout="rail"
            defaultExpanded
            onClose={() => setOcOpen(false)}
            {...ocPanelProps}
          />
        </div>
      )}

      <div className="hw-mon__body">
        {showTotals && <HwTotals gpus={gpus} systemInfo={systemInfo} />}
        {showCpu && (
          <HwCpu cpu={cpu} coresOpen={cpuCoresOpen} onToggleCores={toggleCores} />
        )}
        {showDrive && (
          <HwNvme
            drives={nvmeDrives}
            placement={placement}
            compact={compact}
            drivesOpen={nvmeOpen}
            peaks={nvmePeaks}
            onToggleDrives={toggleNvme}
          />
        )}
        {showGpus &&
          gpus.map((gpu) => (
            <HwGpu
              key={gpu.index}
              gpu={gpu}
              oc={getOverlay(gpu.index)}
              selected={isOcTarget(gpu.index)}
              busy={busy}
              compact={compact}
              peak={peaks[gpu.index]}
              peakPaused={pciePeakPaused}
              onSelect={() => handleSelectGpu(gpu.index)}
            />
          ))}
        {!cpu && !hasGpus && <p className="hw-mon__empty">Scanning hardware…</p>}
        {(cpu || hasGpus) && !anyVisible && (
          <p className="hw-mon__empty">All widgets hidden — toggle one above.</p>
        )}
      </div>
    </div>
  );
}

/*
 * Memoized on purpose: the monitor is mounted under `EngineConfigPanel`, which re-renders on
 * every fusion tick (~40 Hz). Without this, the whole HW subtree re-rendered 40×/s for data
 * that changes 4×/s — measured as 125 ms/s of extra main-thread JS (158 vs 33 with the
 * monitor closed). Context updates (the actual telemetry) still re-render it normally.
 */
export default memo(HwMonitor);

