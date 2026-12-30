import { memo, type ReactNode } from "react";
import { formatTokenCount, type SlotRenderItem } from "./slotModel";
import styles from "./SlotBank.module.css";

interface SlotClassicBankProps {
  items: SlotRenderItem[];
  hoveredIdx: number | null;
  onHoverChange: (idx: number | null) => void;
}

const BARS_PER_ROW = 8;
const MAX_LABELED_SLOTS = 32;
const CLUSTER_COLUMNS = 8;
const equalBarStyle = { flex: "1 1 0%" } as const;

function chunkSlots<T>(items: T[], size: number): T[][] {
  const rows: T[][] = [];
  for (let i = 0; i < items.length; i += size) {
    rows.push(items.slice(i, i + size));
  }
  return rows;
}

function BarTrack({
  slot,
  emptyLabel,
  dense,
  smooth,
  onEnter,
}: {
  slot: SlotRenderItem;
  emptyLabel?: ReactNode;
  dense?: boolean;
  smooth?: boolean;
  onEnter: () => void;
}) {
  const isPp = slot.phase === "PP";
  const isActive = slot.isProcessing || slot.pct > 0;
  const cachedSlicePct =
    isPp && slot.promptCache > 0 && slot.sessionDecoded > 0
      ? Math.min(82, (slot.promptCache / slot.sessionDecoded) * 100)
      : 0;
  return (
    <div
      className={`${styles.barTrack} ${
        isActive ? styles.barTrackActive : styles.barTrackEmpty
      }${slot.speculative ? ` ${styles.barTrackSpec}` : ""}${slot.isRoot ? ` ${styles.barTrackRoot}` : ""}${
        isPp ? ` ${styles.barTrackPp}` : slot.isProcessing ? ` ${styles.barTrackLive}` : ""
      }`}
      onMouseEnter={onEnter}
    >
      {emptyLabel && slot.pct <= 0 && (
        <span className={styles.barPctOverlay}>
          {emptyLabel}
        </span>
      )}
      {slot.pct > 0 && !dense && (
        <span className={styles.barPctOverlay}>
          <span
            className={`${styles.barPct} ${
              slot.isProcessing ? styles.barPctActive : styles.barPctIdle
            }`}
          >
            {`${Math.round(slot.pct)}%`}
          </span>
        </span>
      )}
      {slot.pct > 0 && dense && (
        <span className={styles.barPctOverlayDense}>
          <span
            className={`${styles.barPct} ${
              slot.isProcessing ? styles.barPctActive : styles.barPctIdle
            }`}
          >
            {Math.round(slot.pct)}
          </span>
        </span>
      )}
      {slot.pct > 0 && (
        <div
          className={`${styles.barFill} ${
            isPp
              ? styles.fillPp
              : slot.isProcessing
                ? styles.fillProcessing
                : styles.fillIdle
          }${slot.speculative && !isPp ? ` ${styles.fillSpec}` : ""}`}
          style={{
            height: "100%",
            transformOrigin: "bottom",
            transform: `scaleY(${slot.pct / 100})`,
            transition: smooth ? "transform 0.25s ease" : undefined,
          }}
        />
      )}
      {slot.pct > 0 && cachedSlicePct > 0 && (
        <div
          className={styles.fillCached}
          style={{ height: `${(slot.pct * cachedSlicePct) / 100}%` }}
        />
      )}
      {slot.phase === "TG" && !dense && slot.genTps > 0 && (
        <span className={styles.slotTps} aria-hidden>
          {slot.genTps >= 100 ? Math.round(slot.genTps) : slot.genTps.toFixed(0)}
        </span>
      )}
      {slot.speculative && <span className={styles.specTick} aria-hidden />}
      {slot.isRoot && !slot.speculative && <span className={styles.rootTick} aria-hidden />}
    </div>
  );
}

/**
 * Template 3: BANK — Upgraded classic labeled instrument bank for 1–128 slots.
 * - x1: horizontal solo gauge with 25/50/75% ruler
 * - x2..x32: classic labeled vertical bar rows (now full HUD height)
 * - x48..x128: 8 live cluster banks showing every individual slot's sub-bar
 */
const SlotClassicBank = memo(function SlotClassicBank({
  items,
  hoveredIdx,
  onHoverChange,
}: SlotClassicBankProps) {
  const numSlots = items.length;

  if (numSlots === 1) {
    const slot = items[0]!;
    const roundedPct = Math.round(slot.pct);
    const usedTokens =
      slot.sessionDecoded > 0
        ? slot.sessionDecoded
        : Math.round((slot.pct / 100) * slot.capacity);
    const stateLabel = slot.isProcessing
      ? slot.speculative
        ? "SPEC"
        : "LIVE"
      : slot.pct > 0
        ? "CACHED"
        : "IDLE";
    const stateClass = slot.isProcessing
      ? slot.speculative
        ? styles.soloStateSpec
        : styles.soloStateLive
      : slot.pct > 0
        ? styles.soloStateCached
        : "";

    return (
      <div
        className={`${styles.soloGauge}${slot.isProcessing ? ` ${styles.soloGaugeLive}` : ""}`}
        onMouseEnter={() => onHoverChange(0)}
        onMouseLeave={() => onHoverChange(null)}
      >
        <div className={styles.soloReadout}>
          <div className={styles.soloNums}>
            <span className={styles.soloPct}>{roundedPct}%</span>
            <span className={styles.soloRatio}>
              {formatTokenCount(usedTokens)} / {formatTokenCount(slot.capacity)}
            </span>
          </div>
          <span className={`${styles.soloState}${stateClass ? ` ${stateClass}` : ""}`}>{stateLabel}</span>
        </div>

        <div
          className={`${styles.soloTrack} ${
            slot.isProcessing || slot.pct > 0 ? styles.barTrackActive : styles.barTrackEmpty
          }${slot.speculative ? ` ${styles.barTrackSpec}` : ""}${
            slot.isProcessing ? ` ${styles.barTrackLive}` : ""
          }`}
        >
          <span className={styles.soloTick} style={{ left: "25%" }} aria-hidden />
          <span className={styles.soloTick} style={{ left: "50%" }} aria-hidden />
          <span className={styles.soloTick} style={{ left: "75%" }} aria-hidden />
          {slot.pct > 0 && (
            <div
              className={`${styles.soloFill} ${
                slot.isProcessing ? styles.fillProcessing : styles.fillIdle
              }${slot.speculative ? ` ${styles.fillSpec}` : ""}`}
              style={{ transform: `scaleX(${Math.max(2, slot.pct) / 100})` }}
            />
          )}
        </div>

        <div className={styles.soloScale} aria-hidden>
          <span className={slot.isRoot ? styles.slotLabelRoot : undefined}>
            {slot.isRoot ? "S1·ROOT" : "S1"}
          </span>
          <span>25%</span>
          <span>50%</span>
          <span>75%</span>
          <span>{formatTokenCount(slot.capacity)}</span>
        </div>
      </div>
    );
  }

  // 48–128: 8 cluster banks, each exposing every live slot sub-bar (no aggregate collapse)
  if (numSlots > MAX_LABELED_SLOTS) {
    const perCluster = Math.ceil(numSlots / CLUSTER_COLUMNS);
    const clusters = chunkSlots(items, perCluster);
    return (
      <div
        className={styles.clusterGrid}
        onMouseLeave={() => onHoverChange(null)}
      >
        {clusters.map((group, clusterIdx) => {
          const firstNum = group[0]!.index + 1;
          const lastNum = group[group.length - 1]!.index + 1;
          const hasPp = group.some((s) => s.phase === "PP");
          const hasTg = group.some((s) => s.phase === "TG" || s.isProcessing);
          return (
            <div key={clusterIdx} className={styles.clusterCol}>
              <div
                className={`${styles.clusterWell} ${
                  hasPp ? styles.clusterWellPp : hasTg ? styles.clusterWellLive : ""
                }`}
              >
                {group.map((slot) => {
                  const isPp = slot.phase === "PP";
                  const isTg = slot.phase === "TG" || (slot.isProcessing && !isPp);
                  const active = isPp || isTg;
                  const fillPct = active ? Math.max(3, slot.pct) : slot.pct;
                  return (
                    <div
                      key={slot.index}
                      className={`${styles.clusterSubTrack} ${
                        hoveredIdx === slot.index ? styles.clusterSubTrackHover : ""
                      }`}
                      onMouseEnter={() => onHoverChange(slot.index)}
                    >
                      {fillPct > 0 && (
                        <div
                          className={`${styles.clusterSubFill} ${
                            isPp
                              ? styles.clusterSubFillPp
                              : isTg
                                ? styles.clusterSubFillTg
                                : styles.clusterSubFillCached
                          }`}
                          style={{ transform: `scaleY(${Math.min(1, fillPct / 100)})` }}
                        />
                      )}
                    </div>
                  );
                })}
              </div>
              <span
                className={`${styles.clusterLabel} ${hasPp || hasTg ? styles.clusterLabelLive : ""}`}
              >
                {firstNum}–{lastNum}
              </span>
            </div>
          );
        })}
      </div>
    );
  }

  // 2–8: full-height labeled vertical columns
  if (numSlots <= BARS_PER_ROW) {
    return (
      <div
        className={styles.colWrap}
        onMouseLeave={() => onHoverChange(null)}
      >
        <div className={styles.barsRow}>
          {items.map((slot) => (
            <div key={slot.index} className={styles.barCol} style={equalBarStyle}>
              <BarTrack
                slot={slot}
                smooth
                emptyLabel={
                  <span className={styles.capChip}>
                    {formatTokenCount(slot.capacity)}
                  </span>
                }
                onEnter={() => onHoverChange(slot.index)}
              />
            </div>
          ))}
        </div>

        <div className={styles.labelsRow}>
          {items.map((slot) => (
            <div
              key={slot.index}
              className={styles.labelCol}
              style={equalBarStyle}
              onMouseEnter={() => onHoverChange(slot.index)}
            >
              <span
                className={`${styles.slotLabel} ${styles.slotLabelStd}${
                  slot.phase === "PP"
                    ? ` ${styles.slotLabelPp}`
                    : slot.isProcessing
                      ? ` ${styles.slotLabelLive}`
                      : ""
                }${slot.speculative ? ` ${styles.slotLabelSpec}` : ""}${
                  slot.isRoot ? ` ${styles.slotLabelRoot}` : ""
                }`}
              >
                {slot.isRoot ? `S${slot.index + 1}·ROOT` : `S${slot.index + 1}`}
              </span>
            </div>
          ))}
        </div>
      </div>
    );
  }

  // 9–32: multi-row labeled 8-column bank (full height gives plenty of vertical breathing room)
  const rows = chunkSlots(items, BARS_PER_ROW);
  return (
    <div
      className={styles.multiWrap}
      data-slot-bank-rows={rows.length}
      onMouseLeave={() => onHoverChange(null)}
    >
      {rows.map((row, rowIdx) => (
        <div
          key={rowIdx}
          className={styles.multiRow}
          style={{ flex: "1 1 0%" }}
        >
          {row.map((slot) => (
            <div
              key={slot.index}
              className={styles.multiCol}
              style={equalBarStyle}
              onMouseEnter={() => onHoverChange(slot.index)}
            >
              <BarTrack
                slot={slot}
                dense
                onEnter={() => onHoverChange(slot.index)}
              />
              <span
                className={`${styles.slotLabel} ${styles.slotLabelDense}${
                  slot.phase === "PP"
                    ? ` ${styles.slotLabelPp}`
                    : slot.isProcessing
                      ? ` ${styles.slotLabelLive}`
                      : ""
                }${slot.speculative ? ` ${styles.slotLabelSpec}` : ""}${
                  slot.isRoot ? ` ${styles.slotLabelRoot}` : ""
                }`}
                style={{ fontSize: numSlots > 16 ? 6 : 7, padding: "1px 0" }}
              >
                {slot.isRoot ? "R" : slot.index + 1}
              </span>
            </div>
          ))}
          {row.length < BARS_PER_ROW &&
            Array.from({ length: BARS_PER_ROW - row.length }, (_, pad) => (
              <div key={`pad-${pad}`} className={styles.multiPad} style={equalBarStyle} aria-hidden />
            ))}
        </div>
      ))}
    </div>
  );
});

export default SlotClassicBank;
