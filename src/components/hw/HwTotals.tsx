import type { GpuInfo, SystemInfo } from "../../lib/types";
import { hwTotals } from "../../lib/hwReadouts";
import type { HwMonitorPlacement } from "./HwMonitor";
import HwFill from "./HwFill";
import styles from "./HwTotals.module.css";

/** Same display face as the rest of the HUD — chrome lives in HwTotals.module.css. */
const SURFACE = "phosphor-display-surface";

type TotalTone = "power" | "vram" | "ram";

const CELL_TONE_CLASS: Record<TotalTone, string> = {
  power: styles.cellPower,
  vram: "",
  ram: "",
};

const VALUE_TONE_CLASS: Record<TotalTone, string> = {
  power: styles.valuePower,
  vram: styles.valueVram,
  ram: styles.valueRam,
};

function TotalCell({
  tone,
  label,
  shortLabel,
  value,
  denom,
  percent,
}: {
  tone: TotalTone;
  label: string;
  shortLabel: string;
  value: string;
  denom: string;
  percent: number;
}) {
  return (
    <div className={`${styles.cell}${CELL_TONE_CLASS[tone] ? ` ${CELL_TONE_CLASS[tone]}` : ""} ${SURFACE}`}>
      <div className={styles.row}>
        <span className={styles.label}>
          <span className={styles.labelFull}>{label}</span>
          <span className={styles.labelShort}>{shortLabel}</span>
        </span>
        <span className={`${styles.value} ${VALUE_TONE_CLASS[tone]}`}>
          {value}
          <span className={styles.denom}>{denom}</span>
        </span>
      </div>
      <div className={styles.track}>
        <HwFill className={styles.fill} fill={tone} percent={percent} />
      </div>
    </div>
  );
}

export default function HwTotals({
  gpus,
  systemInfo,
  placement,
  compact,
}: {
  gpus: GpuInfo[];
  systemInfo: SystemInfo | null;
  placement: HwMonitorPlacement;
  compact: boolean;
}) {
  const totals = hwTotals(gpus, systemInfo);

  return (
    <div
      className={styles.totals}
      data-placement={placement}
      data-compact={compact ? "true" : "false"}
    >
      {gpus.length > 0 && (
        <TotalCell
          tone="power"
          label="TOTAL GPU POWER"
          shortLabel="GPU PWR"
          value={totals.powerW.toFixed(0)}
          denom={
            totals.powerLimitW > 0
              ? ` / ${totals.powerLimitW.toFixed(0)} W`
              : " W"
          }
          percent={totals.powerPct}
        />
      )}
      <div className={styles.pair}>
        <TotalCell
          tone="vram"
          label="TOTAL VRAM USED"
          shortLabel="VRAM"
          value={totals.vramUsedGb.toFixed(1)}
          denom={` / ${totals.vramTotalGb.toFixed(0)} GB`}
          percent={totals.vramPct}
        />
        {totals.ramTotalGb > 0 && (
          <TotalCell
            tone="ram"
            label="TOTAL RAM USED"
            shortLabel="RAM"
            value={totals.ramUsedGb.toFixed(1)}
            denom={` / ${totals.ramTotalGb.toFixed(0)} GB`}
            percent={totals.ramPct}
          />
        )}
      </div>
    </div>
  );
}
