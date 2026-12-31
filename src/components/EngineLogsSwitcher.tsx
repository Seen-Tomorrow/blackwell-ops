import { useMemo, useState } from "react";
import styles from "./EngineLogsSwitcher.module.css";

export type ActiveLogSlot = number | "all";

export interface LogSlotMeta {
  slot: number;
  label: string;
  lineCount: number;
  status?: string;
  isRunning: boolean;
  hasSearch: boolean;
}

interface EngineLogsSwitcherProps {
  /** Slot metadata, ordered by slot index. */
  slots: LogSlotMeta[];
  activeLogSlot: ActiveLogSlot;
  onActiveLogSlotChange: (slot: ActiveLogSlot) => void;
  onClearSlotLogs: (slot: number) => void;
  onClearAllLogs: () => void;
  ansiEnabled: boolean;
  onAnsiEnabledChange: (enabled: boolean) => void;
}

/**
 * LOGS rail — one row per engine log slot.
 *
 * A wrapping chip grid stops working past a handful of slots (64 engines filled
 * several rows and buried the log itself). A vertical, filterable list scales:
 * fixed-width names, line counts, live dots, and CLR on the hovered row.
 */
export default function EngineLogsSwitcher({
  slots,
  activeLogSlot,
  onActiveLogSlotChange,
  onClearSlotLogs,
  onClearAllLogs,
  ansiEnabled,
  onAnsiEnabledChange,
}: EngineLogsSwitcherProps) {
  const [slotFilter, setSlotFilter] = useState("");
  const filterNorm = slotFilter.trim().toLowerCase();

  const filteredSlots = useMemo(() => {
    if (!filterNorm) return slots;
    return slots.filter((s) => {
      const hay = `${s.slot + 1} ${s.label} ${s.status ?? ""}`.toLowerCase();
      return hay.includes(filterNorm);
    });
  }, [slots, filterNorm]);

  return (
    <aside className={styles.rail} aria-label="Engine log slots">
      <div className={styles.head}>
        <span className={styles.title}>LOG SLOTS</span>
        <span className={styles.count}>{slots.length}</span>
      </div>

      <div className={styles.filterWrap}>
        <input
          type="text"
          value={slotFilter}
          onChange={(e) => setSlotFilter(e.target.value)}
          placeholder="Filter slots…"
          className={styles.filter}
          aria-label="Filter log slots"
        />
      </div>

      {/* ALL stays pinned above the scroll; it is the "everything" escape hatch. */}
      <button
        type="button"
        onClick={() => onActiveLogSlotChange("all")}
        className={`${styles.row} ${styles.rowAll}${
          activeLogSlot === "all" ? ` ${styles.rowActive}` : ""
        }`}
        title="All slots interleaved"
      >
        <span className={styles.dot} aria-hidden />
        <span className={styles.pick}>
          <span className={styles.name}>ALL LOGS</span>
          <span className={styles.lines}>{slots.length}</span>
        </span>
      </button>

      <div className={`${styles.list} eink-scrollbar`}>
        {filteredSlots.map((meta) => (
          <div
            key={meta.slot}
            className={`${styles.row}${activeLogSlot === meta.slot ? ` ${styles.rowActive}` : ""}`}
          >
            <button
              type="button"
              className={styles.pick}
              onClick={() => onActiveLogSlotChange(meta.slot)}
              title={`${meta.label} — ${meta.lineCount} lines${meta.status ? ` · ${meta.status}` : ""}`}
            >
              <span
                className={`${styles.dot}${meta.isRunning ? ` ${styles.dotLive}` : ""}`}
                aria-hidden
              />
              <span className={styles.name}>{meta.label}</span>
              {meta.hasSearch ? (
                <span className={styles.searchMark} title="Search filter active" aria-hidden>
                  ⌕
                </span>
              ) : null}
              <span className={styles.lines}>{meta.lineCount}</span>
            </button>
            <button
              type="button"
              className={styles.clearBtn}
              title={`Clear log buffer for ${meta.label}`}
              onClick={() => onClearSlotLogs(meta.slot)}
            >
              CLR
            </button>
          </div>
        ))}

        {filterNorm && filteredSlots.length === 0 ? (
          <span className={styles.empty}>No slots match filter</span>
        ) : null}
      </div>

      <div className={styles.foot}>
        <button
          type="button"
          onClick={() => onAnsiEnabledChange(!ansiEnabled)}
          className={`${styles.ansiToggle}${ansiEnabled ? ` ${styles.ansiToggleOn}` : ""}`}
          title={ansiEnabled ? "Styled log colors on — click for plain text" : "Plain text — click for styled log colors"}
        >
          COLOR {ansiEnabled ? "ON" : "OFF"}
        </button>
        <button
          type="button"
          onClick={onClearAllLogs}
          disabled={slots.length === 0}
          className={styles.clearAll}
        >
          CLEAR ALL
        </button>
      </div>
    </aside>
  );
}
