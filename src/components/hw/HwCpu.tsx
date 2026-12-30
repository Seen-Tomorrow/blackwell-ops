import type { KeyboardEvent, ReactNode } from "react";
import type { CpuInfo } from "../../lib/types";
import {
  cpuAvgFill,
  cpuClockTitle,
  cpuTempTitle,
  cpuTempTone,
  formatCpuClock,
  formatCpuTemp,
} from "../../lib/hwReadouts";
import type { HwMonitorPlacement } from "./HwMonitor";
import CpuCoreGrid from "./CpuCoreGrid";
import HwFill from "./HwFill";
import styles from "./HwCpu.module.css";

const SURFACE = "phosphor-display-surface";

interface HwCpuProps {
  cpu: CpuInfo;
  coresOpen: boolean;
  onToggleCores: () => void;
  placement: HwMonitorPlacement;
  compact: boolean;
}

export default function HwCpu({ cpu, coresOpen, onToggleCores, placement, compact }: HwCpuProps) {
  const showCores = coresOpen;
  const avg = Math.round(cpu.avg_usage_percent);
  const liveMhz = cpu.current_clock_mhz ?? 0;
  const baseMhz = cpu.max_clock_mhz ?? 0;
  // Cores open → hero readout is live frequency; closed → average usage %.
  const heroVal = showCores
    ? liveMhz > 0
      ? String(liveMhz)
      : baseMhz > 0
        ? String(baseMhz)
        : "—"
    : String(avg);
  const heroUnit = showCores ? "MHz" : "%";
  const heroTitle = showCores ? cpuClockTitle(cpu) : `Average utilization ${avg}%`;

  const hasTemp = cpu.temp_c != null && Number.isFinite(cpu.temp_c) && cpu.temp_c > 0;
  const tempToneVal = hasTemp ? cpuTempTone(cpu.temp_c!) : "none";

  const l3List = cpu.l3_cache_mib ?? [];
  const l3Label = l3List.length > 0 ? `L3 ${l3List.join("+")}M` : "";
  const l3Title =
    l3List.length > 0
      ? l3List
          .map(
            (mib, idx) =>
              `CCD${idx}: ${mib} MiB${cpu.vcache_ccd_idx === idx ? " (3D V-Cache)" : ""}`,
          )
          .join(" · ")
      : "";

  const onHeadKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      onToggleCores();
    }
  };

  const head: ReactNode = (
    <>
      <div className={styles.id}>
        <p className={styles.name} title={cpu.name}>
          {cpu.name}
        </p>
        <p
          className={styles.meta}
          title={l3Title ? `${cpuClockTitle(cpu)} · ${l3Title}` : cpuClockTitle(cpu)}
        >
          {cpu.cores}C/{cpu.threads}T
          {showCores ? ` · ${avg}%` : ` · ${formatCpuClock(cpu)}`}
          {l3Label ? ` · ${l3Label}` : ""}
        </p>
      </div>
      <div className={styles.headRight}>
        <div className={styles.headBadges}>
          <span
            className={styles.temp}
            data-tone={tempToneVal}
            title={cpuTempTitle(cpu)}
          >
            {formatCpuTemp(cpu)}
          </span>
          <span className={styles.coresBadge} data-on={coresOpen ? "true" : "false"}>
            CORES {coresOpen ? "ON" : "OFF"}
          </span>
        </div>
        <div className={styles.hero} data-mhz={showCores ? "true" : "false"} title={heroTitle}>
          <span className={styles.heroVal}>{heroVal}</span>
          <span className={styles.heroUnit}>{heroUnit}</span>
        </div>
      </div>
    </>
  );

  return (
    <div
      className={`${styles.card} ${SURFACE}`}
      data-cores={showCores ? "open" : "closed"}
      data-placement={placement}
      data-compact={compact ? "true" : "false"}
    >
      <div
        className={`${styles.head} ${styles.headToggle}`}
        role="button"
        tabIndex={0}
        onClick={onToggleCores}
        onKeyDown={onHeadKeyDown}
        title={coresOpen ? "Hide per-core grid" : "Show per-core grid"}
        aria-pressed={coresOpen}
      >
        {head}
      </div>
      <div className={styles.track}>
        <HwFill className={styles.fill} fill={cpuAvgFill(avg)} percent={avg} />
      </div>
      {showCores ? <CpuCoreGrid cpu={cpu} /> : null}
    </div>
  );
}
