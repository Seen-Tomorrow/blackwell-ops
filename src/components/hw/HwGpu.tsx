import type { ReactNode } from "react";
import type { GpuInfo } from "../../lib/types";
import type { GpuOcOverlay } from "../../hooks/useGpuControl";
import { formatGpuDriverVersion } from "../../lib/benchHwTopo";
import {
  pcieReadout,
  powerFill,
  tempTone,
  throttleHot,
  throttleText,
  utilFill,
} from "../../lib/hwReadouts";
import type { HwMonitorPlacement } from "./HwMonitor";
import HwFill from "./HwFill";
import styles from "./HwGpu.module.css";

const SURFACE = "phosphor-display-surface";

interface HwGpuProps {
  gpu: GpuInfo;
  /** OC overlay for applied offsets/clocks — undefined until the control hook lands. */
  oc?: GpuOcOverlay;
  selected: boolean;
  busy: boolean;
  placement: HwMonitorPlacement;
  ocOpen: boolean;
  /** Compact drops the clocks and PCIe rows, and the power bar goes thin. */
  compact: boolean;
  peak?: { rx: number; tx: number };
  peakPaused?: boolean;
  onSelect: () => void;
}

function Cell({
  label,
  children,
}: {
  label: string;
  children: ReactNode;
}) {
  return (
    <div className={styles.cell}>
      <span className={styles.label}>{label}</span>
      {children}
    </div>
  );
}

export default function HwGpu({
  gpu,
  oc,
  selected,
  busy,
  placement,
  ocOpen,
  compact,
  peak,
  peakPaused = false,
  onSelect,
}: HwGpuProps) {
  const usedVramGb = gpu.memory_used / 1024;
  const totalVramGb = (gpu.memory_total_manufactured || gpu.memory_total) / 1024;
  // `memory_used` already contains the driver reservation, and NVML's `memory_free` already
  // excludes it: subtracting a reserved estimate again understated free by ~1.75 GB.
  const freeVramGb = Math.max(0, gpu.memory_free / 1024);
  const powerPercent = gpu.power_limit > 0 ? (gpu.power_draw / gpu.power_limit) * 100 : 0;

  const driverVer = formatGpuDriverVersion(gpu.driver_version);
  const throttle = throttleText(gpu.throttle_reasons);
  const hot = throttleHot(gpu.throttle_reasons);

  // Compact hides these rows, so it never builds their readouts at all.
  const clocks = compact
    ? null
    : {
        core: gpu.core_clock_mhz ?? (oc ? oc.coreClockMhz : null),
        coreOffset: oc && oc.coreOffsetMhz > 0 ? oc.coreOffsetMhz : 0,
        mem: gpu.mem_clock_mhz != null ? gpu.mem_clock_mhz * 2 : oc ? oc.memClockMhz * 2 : null,
        memOffset: oc && oc.memOffsetMhz > 0 ? oc.memOffsetMhz * 2 : 0,
      };
  const pcie = compact ? null : pcieReadout(gpu, peak);

  return (
    <button
      type="button"
      className={`${styles.card} ${SURFACE}`}
      data-selected={selected ? "true" : "false"}
      data-compact={compact ? "true" : "false"}
      data-placement={placement}
      data-oc-open={ocOpen ? "true" : "false"}
      disabled={busy}
      onClick={onSelect}
      aria-pressed={selected}
      title={`GPU ${gpu.index} — click to target the overclock panel`}
    >
      <div className={styles.head}>
        <div className={styles.headTop}>
          <span className={styles.name} title={gpu.name}>
            {gpu.name}
          </span>
          <span
            className={styles.temp}
            data-tone={tempTone(gpu.temperature_gpu)}
            title={`GPU temperature ${gpu.temperature_gpu}°C`}
          >
            {gpu.temperature_gpu > 0 ? `${gpu.temperature_gpu}°C` : "—"}
          </span>
        </div>
        <p className={styles.meta}>
          <span
            className={styles.thr}
            title={throttle ? `NVML throttle: ${throttle}` : "No active throttle"}
          >
            <span className={styles.label}>THR</span>{" "}
            <span className={styles.thrText} data-hot={hot ? "true" : "false"}>
              {throttle ?? "—"}
            </span>
          </span>
          <span
            className={styles.metaText}
            title={gpu.l2_cache_mib ? `L2 cache: ${gpu.l2_cache_mib} MiB` : undefined}
          >
            GPU-{gpu.index}
            {driverVer ? ` · drv ${driverVer}` : ""}
            {gpu.l2_cache_mib ? ` · L2 ${gpu.l2_cache_mib}M` : ""}
          </span>
          {selected ? (
            <span
              className={styles.target}
              data-active={oc?.profileActive ? "true" : "false"}
            >
              OC TARGET
            </span>
          ) : null}
        </p>
      </div>

      <div className={styles.body}>
        {clocks && (
          <div className={styles.pair}>
            <Cell label="CORE">
              <p className={styles.value}>
                {clocks.core != null ? (
                  <>
                    {clocks.core}
                    {clocks.coreOffset > 0 && (
                      <span className={styles.offset}> +{clocks.coreOffset}</span>
                    )}
                    {" MHz"}
                  </>
                ) : (
                  <span className={styles.empty}>—</span>
                )}
              </p>
            </Cell>
            <Cell label="MEM">
              <p className={styles.value}>
                {clocks.mem != null ? (
                  <>
                    {clocks.mem}
                    {clocks.memOffset > 0 && (
                      <span className={styles.offset}> +{clocks.memOffset}</span>
                    )}
                    {" MT/s"}
                  </>
                ) : (
                  <span className={styles.empty}>—</span>
                )}
              </p>
            </Cell>
          </div>
        )}

        <div className={styles.pair}>
          <Cell label="GPU UTIL">
            <p className={styles.value}>
              {gpu.utilization_gpu}%
            </p>
            <div className={styles.track}>
              <HwFill
                className={styles.fill}
                fill={utilFill("gpu", gpu.utilization_gpu)}
                percent={gpu.utilization_gpu}
              />
            </div>
          </Cell>
          <Cell label="MEM % · USED / FREE">
            <p className={`${styles.value} ${styles.valueRow}`}>
              <span>{gpu.utilization_memory}%</span>
              <span className={styles.vdiv} aria-hidden="true" />
              <span
                className={styles.memGb}
                title={`VRAM used ${usedVramGb.toFixed(1)} GB · free ${freeVramGb.toFixed(1)} GB`}
              >
                {usedVramGb.toFixed(1)}
                <span className={styles.dim}> / </span>
                {freeVramGb.toFixed(1)}
                <span className={styles.dim}> GB</span>
              </span>
            </p>
            <div className={styles.track}>
              <HwFill
                className={styles.fill}
                fill={utilFill("mem", gpu.utilization_memory)}
                percent={gpu.utilization_memory}
              />
            </div>
          </Cell>
        </div>

        <div className={styles.power}>
          <div className={styles.powerHead}>
            <span className={styles.label}>POWER</span>
            <span className={styles.powerVal}>
              <span className={styles.powerWatt}>{gpu.power_draw.toFixed(0)}W</span>
              <span className={styles.dim}>
                {" / "}
                {gpu.power_limit.toFixed(0)}W
                {oc && oc.configPowerLimitW !== Math.round(gpu.power_limit) && (
                  <span className={styles.powerTarget}> →{oc.configPowerLimitW}W</span>
                )}
              </span>
            </span>
          </div>
          <div className={styles.powerTrack}>
            <HwFill
              className={styles.powerFill}
              fill={powerFill(powerPercent)}
              percent={powerPercent}
            />
          </div>
          {pcie && (
            <div className={styles.io}>
              <span className={`${styles.label} ${styles.ioLabel}`}>PCIE</span>
              <span className={styles.ioLink} data-tone={pcie.tone} title={pcie.title}>
                {pcie.gen != null ? `Gen${pcie.gen}` : "—"}
                {pcie.width != null ? ` · x${pcie.width}` : ""}
              </span>
              <span className={styles.ioReads}>
                <span className={styles.ioRate}>
                  RX {pcie.rx}
                  <span
                    className={styles.peak}
                    data-paused={peakPaused ? "true" : undefined}
                    title={peakPaused ? "Peak paused during model load" : "5s rolling RX peak (excludes model loads)"}
                  >
                    {" // "}
                    {pcie.peakRx}
                  </span>
                </span>
                <span className={styles.ioRate}>
                  TX {pcie.tx}
                  <span
                    className={styles.peak}
                    data-paused={peakPaused ? "true" : undefined}
                    title={peakPaused ? "Peak paused during model load" : "5s rolling TX peak (excludes model loads)"}
                  >
                    {" // "}
                    {pcie.peakTx}
                  </span>
                </span>
              </span>
            </div>
          )}
        </div>
      </div>
    </button>
  );
}
