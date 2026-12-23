import { useEffect, useMemo, useRef, useState } from "react";
import type { CpuInfo } from "../../lib/types";
import { CPU_GRID_COLS_MIN, cpuCoreFill, resolveCpuGridColumns } from "../../lib/cpuGridLayout";
import HwFill from "./HwFill";
import styles from "./CpuCoreGrid.module.css";

interface CpuCoreGridProps {
  cpu: CpuInfo;
  className?: string;
}

interface CcdSlice {
  ccdIdx: number;
  start: number;
  count: number;
  l3Mib: number;
  isVcache: boolean;
}

export default function CpuCoreGrid({ cpu, className = "" }: CpuCoreGridProps) {
  const wrapRef = useRef<HTMLDivElement>(null);
  const [cols, setCols] = useState(CPU_GRID_COLS_MIN);

  const ccdSlices = useMemo<CcdSlice[] | null>(() => {
    const counts = cpu.ccd_thread_counts ?? [];
    if (counts.length < 2) return null;
    const total = counts.reduce((acc, n) => acc + n, 0);
    if (total !== cpu.core_usages.length) return null;
    const l3 = cpu.l3_cache_mib ?? [];
    let cursor = 0;
    return counts.map((count, ccdIdx) => {
      const start = cursor;
      cursor += count;
      return {
        ccdIdx,
        start,
        count,
        l3Mib: l3[ccdIdx] ?? 0,
        isVcache: cpu.vcache_ccd_idx === ccdIdx,
      };
    });
  }, [cpu.ccd_thread_counts, cpu.core_usages.length, cpu.l3_cache_mib, cpu.vcache_ccd_idx]);

  const layoutThreads = ccdSlices ? ccdSlices[0].count : cpu.threads;

  useEffect(() => {
    const el = wrapRef.current;
    if (!el) return;

    const measure = () => {
      setCols(
        resolveCpuGridColumns(el.clientWidth, undefined, undefined, undefined, undefined, layoutThreads),
      );
    };

    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [layoutThreads]);

  if (ccdSlices) {
    return (
      <div ref={wrapRef} className={`${styles.ccdStack}${className ? ` ${className}` : ""}`}>
        {ccdSlices.map((slice) => {
          const usages = cpu.core_usages.slice(slice.start, slice.start + slice.count);
          const ccdAvg =
            usages.length > 0
              ? Math.round(usages.reduce((a, b) => a + b, 0) / usages.length)
              : 0;
          const label = `CCD${slice.ccdIdx}${slice.l3Mib > 0 ? ` · ${slice.l3Mib}M` : ""}${slice.isVcache ? " 3D" : ""}`;
          const roleHint = slice.isVcache
            ? `CCD${slice.ccdIdx} (3D V-Cache ${slice.l3Mib} MiB L3 — LPs ${slice.start}–${slice.start + slice.count - 1})`
            : `CCD${slice.ccdIdx} (${slice.l3Mib} MiB L3 — LPs ${slice.start}–${slice.start + slice.count - 1})`;
          return (
            <div key={slice.ccdIdx} className={styles.ccdGroup}>
              <div className={styles.ccdHead} title={roleHint}>
                <span className={slice.isVcache ? styles.ccdTagVcache : undefined}>{label}</span>
                <span className={styles.ccdAvg}>{ccdAvg}%</span>
              </div>
              <div
                className={styles.ccdGrid}
                style={{ gridTemplateColumns: `repeat(${cols}, minmax(0, 1fr))` }}
              >
                {usages.map((usage, localIdx) => {
                  const lp = slice.start + localIdx;
                  return (
                    <div
                      key={lp}
                      className="hw-cpu__core"
                      title={`CCD${slice.ccdIdx}${slice.isVcache ? " (3D)" : ""} · CPU ${lp}: ${usage.toFixed(0)}%`}
                    >
                      <HwFill
                        className="hw-cpu__core-fill"
                        fill={cpuCoreFill(usage)}
                        percent={usage}
                        stepPct={5}
                        animateDeltaPct={10}
                      />
                    </div>
                  );
                })}
              </div>
            </div>
          );
        })}
      </div>
    );
  }

  return (
    <div
      ref={wrapRef}
      className={`hw-cpu__grid${className ? ` ${className}` : ""}`}
      style={{ gridTemplateColumns: `repeat(${cols}, minmax(0, 1fr))` }}
    >
      {cpu.core_usages.map((usage, index) => (
        <div key={index} className="hw-cpu__core" title={`CPU ${index}: ${usage.toFixed(0)}%`}>
          <HwFill
            className="hw-cpu__core-fill"
            fill={cpuCoreFill(usage)}
            percent={usage}
            stepPct={5}
            animateDeltaPct={10}
          />
        </div>
      ))}
    </div>
  );
}
