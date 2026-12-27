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
      className={`ctx-bar-track flex-1 min-h-0 w-full overflow-hidden relative ${
        isActive ? "ctx-bar-track--active" : "ctx-bar-track--empty"
      }${slot.speculative ? " ctx-bar-track--spec" : ""}${slot.isRoot ? " ctx-bar-track--root" : ""}${
        isPp ? " ctx-bar-track--pp" : slot.isProcessing ? " ctx-bar-track--live" : ""
      }`}
      onMouseEnter={onEnter}
    >
      {emptyLabel && slot.pct <= 0 && (
        <span className="absolute top-0.5 left-0 right-0 text-center z-10 pointer-events-none px-0.5">
          {emptyLabel}
        </span>
      )}
      {slot.pct > 0 && !dense && (
        <span className="absolute top-0.5 left-0 right-0 text-center z-10 pointer-events-none px-0.5">
          <span
            className={`inline-block type-hairline font-mono font-bold leading-none ctx-bar-fill-pct ${
              slot.isProcessing ? "ctx-bar-fill-pct--active" : "ctx-bar-fill-pct--idle"
            }`}
          >
            {`${Math.round(slot.pct)}%`}
          </span>
        </span>
      )}
      {slot.pct > 0 && dense && (
        <span className="absolute inset-x-0 top-0 z-10 pointer-events-none text-center">
          <span
            className={`inline-block type-hairline font-mono font-bold leading-none ctx-bar-fill-pct ${
              slot.isProcessing ? "ctx-bar-fill-pct--active" : "ctx-bar-fill-pct--idle"
            }`}
          >
            {Math.round(slot.pct)}
          </span>
        </span>
      )}
      {slot.pct > 0 && (
        <div
          className={`ctx-bar-fill absolute bottom-0 left-0 right-0 z-[1] ${
            isPp
              ? "ctx-bar-fill--pp"
              : slot.isProcessing
                ? "ctx-bar-fill--processing"
                : "ctx-bar-fill--idle"
          }${slot.speculative && !isPp ? " ctx-bar-fill--spec" : ""}`}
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
          className="ctx-bar-fill--cached absolute bottom-0 left-0 right-0 z-[2] pointer-events-none"
          style={{ height: `${(slot.pct * cachedSlicePct) / 100}%` }}
        />
      )}
      {slot.phase === "TG" && !dense && slot.genTps > 0 && (
        <span className="ctx-bar-slot-tps font-mono" aria-hidden>
          {slot.genTps >= 100 ? Math.round(slot.genTps) : slot.genTps.toFixed(0)}
        </span>
      )}
      {slot.speculative && <span className="ctx-bar-spec-tick" aria-hidden />}
      {slot.isRoot && !slot.speculative && <span className="ctx-bar-root-tick" aria-hidden />}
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
        ? "ctx-solo-gauge__state--spec"
        : "ctx-solo-gauge__state--live"
      : slot.pct > 0
        ? "ctx-solo-gauge__state--cached"
        : "";

    return (
      <div
        className={`ctx-solo-gauge${slot.isProcessing ? " ctx-solo-gauge--live" : ""}${
          slot.speculative ? " ctx-solo-gauge--spec" : ""
        }`}
        onMouseEnter={() => onHoverChange(0)}
        onMouseLeave={() => onHoverChange(null)}
      >
        <div className="ctx-solo-gauge__readout">
          <div className="ctx-solo-gauge__nums">
            <span className="ctx-solo-gauge__pct">{roundedPct}%</span>
            <span className="ctx-solo-gauge__ratio">
              {formatTokenCount(usedTokens)} / {formatTokenCount(slot.capacity)}
            </span>
          </div>
          <span className={`ctx-solo-gauge__state ${stateClass}`}>{stateLabel}</span>
        </div>

        <div
          className={`ctx-solo-gauge__track ctx-bar-track ${
            slot.isProcessing || slot.pct > 0 ? "ctx-bar-track--active" : "ctx-bar-track--empty"
          }${slot.speculative ? " ctx-bar-track--spec" : ""}${
            slot.isProcessing ? " ctx-bar-track--live" : ""
          }`}
        >
          <span className="ctx-solo-gauge__tick" style={{ left: "25%" }} aria-hidden />
          <span className="ctx-solo-gauge__tick" style={{ left: "50%" }} aria-hidden />
          <span className="ctx-solo-gauge__tick" style={{ left: "75%" }} aria-hidden />
          {slot.pct > 0 && (
            <div
              className={`ctx-solo-gauge__fill ctx-bar-fill ${
                slot.isProcessing ? "ctx-bar-fill--processing" : "ctx-bar-fill--idle"
              }${slot.speculative ? " ctx-bar-fill--spec" : ""}`}
              style={{ transform: `scaleX(${Math.max(2, slot.pct) / 100})` }}
            />
          )}
        </div>

        <div className="ctx-solo-gauge__scale" aria-hidden>
          <span className={slot.isRoot ? "ctx-bar-slot-label--root" : undefined}>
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
        className="flex flex-col flex-1 min-h-0 h-full min-w-0"
        onMouseLeave={() => onHoverChange(null)}
      >
        <div className="relative flex gap-0.5 flex-1 min-h-[28px] h-full items-stretch min-w-0">
          {items.map((slot) => (
            <div key={slot.index} className="flex flex-col min-w-0 h-full" style={equalBarStyle}>
              <BarTrack
                slot={slot}
                smooth
                emptyLabel={
                  <span className="ctx-bar-capacity-chip fusion-slot-cap-chip">
                    {formatTokenCount(slot.capacity)}
                  </span>
                }
                onEnter={() => onHoverChange(slot.index)}
              />
            </div>
          ))}
        </div>

        <div className="flex gap-0.5 mt-0.5 flex-shrink-0 min-w-0">
          {items.map((slot) => (
            <div
              key={slot.index}
              className="flex flex-col items-center min-w-0"
              style={equalBarStyle}
              onMouseEnter={() => onHoverChange(slot.index)}
            >
              <span
                className={`ctx-bar-slot-label type-micro font-mono px-1 py-0.5 rounded-sm leading-none${
                  slot.phase === "PP"
                    ? " ctx-bar-slot-label--pp"
                    : slot.isProcessing
                      ? " ctx-bar-slot-label--live"
                      : ""
                }${slot.speculative ? " ctx-bar-slot-label--spec" : ""}${
                  slot.isRoot ? " ctx-bar-slot-label--root" : ""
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
      className="flex flex-col flex-1 min-h-0 h-full gap-0.5 min-w-0"
      data-slot-bank-rows={rows.length}
      onMouseLeave={() => onHoverChange(null)}
    >
      {rows.map((row, rowIdx) => (
        <div
          key={rowIdx}
          className="flex flex-1 min-h-0 gap-px items-stretch min-w-0"
          style={{ flex: "1 1 0%" }}
        >
          {row.map((slot) => (
            <div
              key={slot.index}
              className="flex flex-col min-w-0 h-full gap-px"
              style={equalBarStyle}
              onMouseEnter={() => onHoverChange(slot.index)}
            >
              <BarTrack
                slot={slot}
                dense
                onEnter={() => onHoverChange(slot.index)}
              />
              <span
                className={`ctx-bar-slot-label text-center font-mono leading-none rounded-sm flex-shrink-0 ${
                  slot.phase === "PP"
                    ? "ctx-bar-slot-label--pp"
                    : slot.isProcessing
                      ? "ctx-bar-slot-label--live"
                      : ""
                }${slot.speculative ? " ctx-bar-slot-label--spec" : ""}${
                  slot.isRoot ? " ctx-bar-slot-label--root" : ""
                }`}
                style={{ fontSize: numSlots > 16 ? 6 : 7, padding: "1px 0" }}
              >
                {slot.isRoot ? "R" : slot.index + 1}
              </span>
            </div>
          ))}
          {row.length < BARS_PER_ROW &&
            Array.from({ length: BARS_PER_ROW - row.length }, (_, pad) => (
              <div key={`pad-${pad}`} className="min-w-0" style={equalBarStyle} aria-hidden />
            ))}
        </div>
      ))}
    </div>
  );
});

export default SlotClassicBank;
