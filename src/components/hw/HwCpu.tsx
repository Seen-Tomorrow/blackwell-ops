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
import CpuCoreGrid from "./CpuCoreGrid";
import HwFill from "./HwFill";

const SURFACE = "phosphor-display-surface";

interface HwCpuProps {
  cpu: CpuInfo;
  coresOpen: boolean;
  onToggleCores: () => void;
}

export default function HwCpu({ cpu, coresOpen, onToggleCores }: HwCpuProps) {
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
      <div className="hw-cpu__id">
        <p className="hw-cpu__name" title={cpu.name}>
          {cpu.name}
        </p>
        <p
          className="hw-cpu__meta"
          title={l3Title ? `${cpuClockTitle(cpu)} · ${l3Title}` : cpuClockTitle(cpu)}
        >
          {cpu.cores}C/{cpu.threads}T
          {showCores ? ` · ${avg}%` : ` · ${formatCpuClock(cpu)}`}
          {l3Label ? ` · ${l3Label}` : ""}
        </p>
      </div>
      <div className="hw-cpu__head-right">
        <div className="hw-cpu__head-badges">
          <span
            className="hw-cpu__temp"
            data-tone={tempToneVal}
            title={cpuTempTitle(cpu)}
          >
            {formatCpuTemp(cpu)}
          </span>
          <span className="hw-cpu__cores-badge" data-on={coresOpen ? "true" : "false"}>
            CORES {coresOpen ? "ON" : "OFF"}
          </span>
        </div>
        <div className="hw-cpu__hero" data-mhz={showCores ? "true" : "false"} title={heroTitle}>
          <span className="hw-cpu__hero-val">{heroVal}</span>
          <span className="hw-cpu__hero-unit">{heroUnit}</span>
        </div>
      </div>
    </>
  );

  return (
    <div className={`hw-cpu ${SURFACE}`} data-cores={showCores ? "open" : "closed"}>
      <div
        className="hw-cpu__head hw-cpu__head--toggle"
        role="button"
        tabIndex={0}
        onClick={onToggleCores}
        onKeyDown={onHeadKeyDown}
        title={coresOpen ? "Hide per-core grid" : "Show per-core grid"}
        aria-pressed={coresOpen}
      >
        {head}
      </div>
      <div className="hw-cpu__track">
        <HwFill className="hw-cpu__fill" fill={cpuAvgFill(avg)} percent={avg} />
      </div>
      {showCores ? <CpuCoreGrid cpu={cpu} /> : null}
    </div>
  );
}
