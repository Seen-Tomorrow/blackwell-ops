import type { KeyboardEvent } from "react";
import type { NvmeDriveInfo } from "../../lib/types";
import {
  formatDiskSize,
  formatNvmeTemp,
  formatPcieRate,
  nvmeActiveFill,
  nvmeCapacityFill,
  nvmeSummary,
  nvmeTempTone,
} from "../../lib/hwReadouts";
import type { HwMonitorPlacement } from "./HwMonitor";
import type { NvmePeakMap, NvmeTracePoint } from "./useNvmePeaks";
import HwFill from "./HwFill";
import styles from "./HwNvme.module.css";

const SURFACE = "phosphor-display-surface";

interface HwNvmeProps {
  drives: NvmeDriveInfo[];
  placement: HwMonitorPlacement;
  compact: boolean;
  drivesOpen: boolean;
  peaks: NvmePeakMap;
  onToggleDrives: () => void;
}

function IoSparkline({ history }: { history: NvmeTracePoint[] }) {
  const W = 120;
  const H = 36;
  const maxSeen = history.reduce((m, p) => Math.max(m, p.read, p.write), 0);
  // Keep a clean floor (100 MB/s) so idle jitter stays quiet at the baseline.
  const ceil = Math.max(100, maxSeen * 1.15);
  const count = history.length;

  const toCoords = (pick: (p: NvmeTracePoint) => number): string => {
    if (count === 0) return `0,${H} ${W},${H}`;
    if (count === 1) {
      const y = H - Math.min(1, pick(history[0]) / ceil) * (H - 3) - 1;
      return `0,${y.toFixed(1)} ${W},${y.toFixed(1)}`;
    }
    return history
      .map((pt, i) => {
        const x = (i / (count - 1)) * W;
        const y = H - Math.min(1, pick(pt) / ceil) * (H - 3) - 1;
        return `${x.toFixed(1)},${y.toFixed(1)}`;
      })
      .join(" ");
  };

  const readPts = toCoords((p) => p.read);
  const writePts = toCoords((p) => p.write);
  const readArea = `0,${H} ${readPts} ${W},${H}`;

  return (
    <div
      className={styles.sparkBox}
      title={`Live I/O trace (cyan = Read, amber = Write · scale ${formatPcieRate(ceil)})`}
    >
      <svg
        className={styles.sparkSvg}
        viewBox={`0 0 ${W} ${H}`}
        preserveAspectRatio="none"
        aria-hidden="true"
      >
        <line x1={0} y1={H * 0.5} x2={W} y2={H * 0.5} className={styles.sparkGridLine} />
        <polygon points={readArea} className={styles.sparkReadArea} />
        <polyline points={writePts} className={styles.sparkWriteLine} />
        <polyline points={readPts} className={styles.sparkReadLine} />
      </svg>
      <span className={styles.sparkScale}>{formatPcieRate(ceil)}</span>
    </div>
  );
}

/**
 * Shared NVMe / SSD telemetry widget for the HW monitor.
 *
 * - `rail`: stays vertically tight (header + R/W + active bar + collapsible per-drive list).
 * - `below`: fills the stretched horizontal strip height with 2-col READ/WRITE cells,
 *   a live rolling dual-trace I/O sparkline, and a mounted volume capacity / active % footer.
 */
export default function HwNvme({
  drives,
  placement,
  compact,
  drivesOpen,
  peaks,
  onToggleDrives,
}: HwNvmeProps) {
  if (drives.length === 0) return null;

  const summary = nvmeSummary(drives);
  const canExpand = drives.length > 1;
  const showDrives = canExpand && drivesOpen;
  const isBelowRich = placement === "below" && !showDrives;
  const tempToneVal = nvmeTempTone(summary.hottestTempC);
  const hasVolume = summary.volumeTotalGb > 0;

  const onHeadKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (!canExpand) return;
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      onToggleDrives();
    }
  };

  return (
    <div
      className={`${styles.card} ${SURFACE}`}
      data-placement={placement}
      data-compact={compact ? "true" : "false"}
      data-drives={showDrives ? "open" : "closed"}
    >
      <div
        className={`${styles.head}${canExpand ? ` ${styles.headToggle}` : ""}`}
        role={canExpand ? "button" : undefined}
        tabIndex={canExpand ? 0 : undefined}
        onClick={canExpand ? onToggleDrives : undefined}
        onKeyDown={canExpand ? onHeadKeyDown : undefined}
        aria-pressed={canExpand ? drivesOpen : undefined}
        title={
          canExpand
            ? drivesOpen
              ? "Hide per-drive NVMe breakdown"
              : "Show per-drive NVMe breakdown"
            : summary.title
        }
      >
        <div className={styles.id}>
          <p className={styles.name} title={summary.title}>
            {summary.title}
          </p>
          {(!compact || isBelowRich) && summary.meta && (
            <p className={styles.meta} title={summary.meta}>
              {summary.meta}
            </p>
          )}
        </div>
        <div className={styles.headRight}>
          <div className={styles.badges}>
            <span
              className={styles.temp}
              data-tone={tempToneVal}
              title={
                summary.hottestTempC != null
                  ? `Hottest NVMe temperature ${summary.hottestTempC.toFixed(0)}°C`
                  : "NVMe temperature unavailable"
              }
            >
              {formatNvmeTemp(summary.hottestTempC)}
            </span>
            {canExpand && (
              <span
                className={styles.toggleBadge}
                data-on={drivesOpen ? "true" : "false"}
              >
                DRIVES {drivesOpen ? "ON" : "OFF"}
              </span>
            )}
          </div>
          {!compact && (
            <div
              className={styles.hero}
              title={`Combined live throughput ${formatPcieRate(summary.totalIoMib)}`}
            >
              <span>{formatPcieRate(summary.totalIoMib)}</span>
            </div>
          )}
        </div>
      </div>

      {isBelowRich ? (
        <div className={styles.belowBody}>
          <div className={styles.rwGrid}>
            <div className={styles.rwCell}>
              <span className={`${styles.cellLabel} ${styles.cellLabelRead}`}>READ</span>
              <p className={styles.cellVal}>{formatPcieRate(summary.totalReadMib)}</p>
              {!compact && (
                <span className={styles.cellPeak} title="5s rolling read peak">
                  // {formatPcieRate(peaks.total.read)}
                </span>
              )}
            </div>
            <div className={styles.rwCell}>
              <span className={`${styles.cellLabel} ${styles.cellLabelWrite}`}>WRITE</span>
              <p className={styles.cellVal}>{formatPcieRate(summary.totalWriteMib)}</p>
              {!compact && (
                <span className={styles.cellPeak} title="5s rolling write peak">
                  // {formatPcieRate(peaks.total.write)}
                </span>
              )}
            </div>
          </div>

          <IoSparkline history={peaks.history} />

          <div className={styles.footer}>
            {hasVolume ? (
              <>
                <div className={styles.footerHead}>
                  <span className={styles.cellLabel}>
                    SPACE · ACT {Math.round(summary.maxActivePct)}%
                  </span>
                  <span
                    className={styles.footerVal}
                    title={`Used ${formatDiskSize(summary.volumeUsedGb)} of ${formatDiskSize(summary.volumeTotalGb)} (${Math.round(summary.volumeUsedPct)}%)`}
                  >
                    {formatDiskSize(summary.volumeUsedGb)}
                    <span className={styles.footerDim}>
                      {" / "}
                      {formatDiskSize(summary.volumeTotalGb)}
                    </span>
                  </span>
                </div>
                <div className={styles.track}>
                  <HwFill
                    className={styles.fill}
                    fill={nvmeCapacityFill(summary.volumeUsedPct)}
                    percent={summary.volumeUsedPct}
                  />
                </div>
              </>
            ) : (
              <>
                <div className={styles.footerHead}>
                  <span className={styles.cellLabel}>ACTIVE</span>
                  <span className={styles.footerVal}>
                    {Math.round(summary.maxActivePct)}%
                  </span>
                </div>
                <div className={styles.track}>
                  <HwFill
                    className={styles.fill}
                    fill={nvmeActiveFill(summary.maxActivePct)}
                    percent={summary.maxActivePct}
                  />
                </div>
              </>
            )}
          </div>
        </div>
      ) : (
        <div className={styles.summaryBody}>
          <div className={styles.ioRow}>
            <span className={styles.ioPair}>
              <span className={styles.ioRate}>
                <span className={styles.ioLabel}>R</span>
                {formatPcieRate(summary.totalReadMib)}
                {!compact && (
                  <span className={styles.peak} title="5s rolling read peak">
                    {" // "}
                    {formatPcieRate(peaks.total.read)}
                  </span>
                )}
              </span>
              <span className={styles.ioRate}>
                <span className={styles.ioLabel}>W</span>
                {formatPcieRate(summary.totalWriteMib)}
                {!compact && (
                  <span className={styles.peak} title="5s rolling write peak">
                    {" // "}
                    {formatPcieRate(peaks.total.write)}
                  </span>
                )}
              </span>
            </span>
            {!compact && (
              <span
                className={styles.activePct}
                title={`Peak drive active time ${Math.round(summary.maxActivePct)}%`}
              >
                {Math.round(summary.maxActivePct)}%
              </span>
            )}
          </div>

          <div className={styles.track}>
            <HwFill
              className={styles.fill}
              fill={nvmeActiveFill(summary.maxActivePct)}
              percent={summary.maxActivePct}
            />
          </div>
        </div>
      )}

      {showDrives && (
        <div className={styles.driveList}>
          {drives.map((drive) => {
            const drivePeak = peaks.byDrive[drive.index];
            const size = formatDiskSize(drive.size_gb);
            const activePct = Math.round(drive.active_percent);
            return (
              <div key={drive.index} className={styles.driveRow}>
                <div className={styles.driveRowTop}>
                  <div className={styles.driveIdent}>
                    {drive.letters && (
                      <span className={styles.driveLetters}>{drive.letters}</span>
                    )}
                    <span className={styles.driveModel} title={drive.name}>
                      {drive.name}
                    </span>
                    {!compact && size && (
                      <span className={styles.driveSize}>{size}</span>
                    )}
                  </div>
                  <span
                    className={styles.temp}
                    data-tone={nvmeTempTone(drive.temp_c)}
                    title={
                      drive.temp_c != null
                        ? `${drive.name} temperature ${drive.temp_c.toFixed(0)}°C`
                        : "Temperature unavailable"
                    }
                  >
                    {formatNvmeTemp(drive.temp_c)}
                  </span>
                </div>

                <div className={styles.driveMetrics}>
                  <span className={styles.ioPair}>
                    <span className={styles.ioRate}>
                      R {formatPcieRate(drive.read_mib_per_s)}
                      {!compact && drivePeak && (
                        <span className={styles.peak} title="5s rolling read peak">
                          {" // "}
                          {formatPcieRate(drivePeak.read)}
                        </span>
                      )}
                    </span>
                    <span className={styles.ioRate}>
                      W {formatPcieRate(drive.write_mib_per_s)}
                      {!compact && drivePeak && (
                        <span className={styles.peak} title="5s rolling write peak">
                          {" // "}
                          {formatPcieRate(drivePeak.write)}
                        </span>
                      )}
                    </span>
                  </span>
                  {!compact && <span>{activePct}%</span>}
                </div>

                <div className={styles.miniTrack}>
                  <HwFill
                    className={styles.fill}
                    fill={nvmeActiveFill(drive.active_percent)}
                    percent={drive.active_percent}
                    stepPct={2}
                    animateDeltaPct={2}
                  />
                </div>
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}
