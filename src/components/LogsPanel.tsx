import styles from "./LogsPanel.module.css";
import logLineStyles from "./LogLineText.module.css";
/**
 * The LOGS tab.
 *
 * Extracted from `App` so that engine log batches — which arrive on the same 25 ms
 * tick as telemetry and always carry new lines — re-render this panel instead of the
 * whole shell. It subscribes to `logSlotStore` directly; `App` holds no log state.
 *
 * Mounted only while the LOGS tab is open, so a 40 Hz subscription here costs one
 * panel rather than Layout, ModelCatalog, EngineGpuForecast, VramBadge and
 * EngineConfigPanel.
 */
import { lazy, memo, Suspense, useCallback, useDeferredValue, useEffect, useMemo, useRef, useState } from "react";

import type { StackEntry } from "../lib/types";
import { getActiveStackSlots, isActiveEngineSlot } from "../lib/engineStack";
import {
  loadLogSearchBySlot,
  saveLogSearchBySlot,
  loadLogsAnsiEnabled,
  saveLogsAnsiEnabled,
} from "../lib/storage";
import {
  clearAllLogs,
  clearSlotLogs,
  getLogSlotKeys,
  getSlotLogSummaries,
  getSlotLogs,
  getTotalLogLines,
  hasLogSlot,
  useLogStoreRevision,
} from "../lib/logSlotStore";
import type { StoredLogEntry } from "../lib/logSlotStore";
import { parseLlamaLogLine } from "../lib/llamaLogFormat";

import TabPageHeader from "./TabPageHeader";
import type { LogSlotMeta } from "./EngineLogsSwitcher";
import LogLineText from "./LogLineText";

const EngineLogsSwitcher = lazy(() => import("./EngineLogsSwitcher"));

function TabFallback() {
  return <div className={styles.fallback} aria-hidden />;
}

/** Render window per slot — the store keeps a longer buffer for scroll-back. */
const RENDER_WINDOW = 500;

interface LogLineRowProps {
  text: string;
  alias?: string;
  highlightQuery: string;
  colorEnabled: boolean;
}

const LogLineRow = memo(function LogLineRow({
  text,
  alias,
  highlightQuery,
  colorEnabled,
}: LogLineRowProps) {
  const parsed = useMemo(
    () => (colorEnabled && !text.includes("\x1b") ? parseLlamaLogLine(text) : undefined),
    [text, colorEnabled],
  );

  const rowClass =
    parsed?.severity === "error"
      ? `${styles.logLine} ${styles.logLineError}`
      : parsed?.severity === "warn"
        ? `${styles.logLine} ${styles.logLineWarn}`
        : parsed?.isTiming
          ? `${styles.logLine} ${styles.logLineTiming}`
          : styles.logLine;

  return (
    <p className={rowClass}>
      {alias !== undefined && <span className={styles.logAlias}>[{alias}] </span>}
      <LogLineText
        text={text}
        highlightQuery={highlightQuery}
        ansiEnabled={colorEnabled}
        parsed={parsed}
      />
    </p>
  );
});

interface LogSlotSectionProps {
  slot: number;
  alias: string;
  entries: readonly StoredLogEntry[];
  showHeader: boolean;
  isFirstHeader: boolean;
  showAlias: boolean;
  highlightQuery: string;
  colorEnabled: boolean;
}

/**
 * Memoized on the raw slot array reference from `logSlotStore`: when another engine
 * streams a batch, untouched slots keep their array identity and skip slicing/rendering.
 */
const LogSlotSection = memo(function LogSlotSection({
  slot,
  alias,
  entries,
  showHeader,
  isFirstHeader,
  showAlias,
  highlightQuery,
  colorEnabled,
}: LogSlotSectionProps) {
  const visible = useMemo(() => entries.slice(-RENDER_WINDOW), [entries]);
  return (
    <div className={styles.slotGroup}>
      {showHeader && (
        <div className={`${styles.slotHeaderWrap}${isFirstHeader ? ` ${styles.slotHeaderWrapFirst}` : ""}`}>
          <div className={styles.slotHeader}>
            {alias} <span className={styles.slotCount}>({visible.length} lines)</span>
          </div>
        </div>
      )}
      {visible.map((entry) => (
        <LogLineRow
          // Keyed on the store's monotonic seq, not the index: once a slot passes the
          // render window the slice slides from the front, so index keys stop identifying
          // lines and every line in the window would re-parse on every batch.
          key={`${slot}:${entry.seq}`}
          text={entry.text}
          alias={showAlias ? entry.alias : undefined}
          highlightQuery={highlightQuery}
          colorEnabled={colorEnabled}
        />
      ))}
    </div>
  );
});

/**
 * Selected slot, kept at module scope so it survives switching tabs and coming back.
 * Mirrors the App state it replaces: session-only, not persisted across restarts.
 * LogsPanel unmounts when the LOGS tab closes, so no hook could hold this.
 */
let lastActiveLogSlot: number | "all" | null = null;

/** First slot that has logs (or an active engine), else ALL. */
function firstLogSlot(stack: StackEntry[]): number | "all" {
  const ids = [
    ...getLogSlotKeys(),
    ...getActiveStackSlots(stack).map((s) => s.idx),
  ];
  return ids.length > 0 ? Math.min(...ids) : "all";
}

export default function LogsPanel({ stack }: { stack: StackEntry[] }) {
  const revision = useLogStoreRevision();

  // Default to the first engine, not ALL: a 64-engine fleet must not render every
  // buffer on open. An explicit ALL choice is remembered across tab switches.
  const [activeLogSlot, setActiveLogSlot] = useState<number | "all">(
    () => lastActiveLogSlot ?? firstLogSlot(stack),
  );
  const [logSearchBySlot, setLogSearchBySlot] = useState<Record<number, string>>(() => loadLogSearchBySlot());
  const [logsAnsiEnabled, setLogsAnsiEnabled] = useState(() => loadLogsAnsiEnabled());

  const logsScrollRef = useRef<HTMLDivElement>(null);
  const autoScrollRef = useRef(true);
  const logSearchHitIndexRef = useRef(0);

  useEffect(() => {
    lastActiveLogSlot = activeLogSlot;
  }, [activeLogSlot]);

  const searchSaveTimerRef = useRef<number | null>(null);

  useEffect(() => () => {
    if (searchSaveTimerRef.current !== null) window.clearTimeout(searchSaveTimerRef.current);
  }, []);

  const clearSlotLogSearch = useCallback((slot: number) => {
    logSearchHitIndexRef.current = 0;
    setLogSearchBySlot((prev) => {
      if (!(slot in prev)) return prev;
      const next = { ...prev };
      delete next[slot];
      saveLogSearchBySlot(next);
      return next;
    });
  }, []);

  const setSlotLogSearch = useCallback((slot: number, query: string) => {
    logSearchHitIndexRef.current = 0;
    setLogSearchBySlot((prev) => {
      const next = { ...prev };
      if (!query.trim()) delete next[slot];
      else next[slot] = query;
      if (searchSaveTimerRef.current !== null) window.clearTimeout(searchSaveTimerRef.current);
      searchSaveTimerRef.current = window.setTimeout(() => {
        saveLogSearchBySlot(next);
        searchSaveTimerRef.current = null;
      }, 250);
      return next;
    });
  }, []);

  const scrollToLogSearchHit = useCallback((hitIndex: number, behavior: ScrollBehavior = "smooth") => {
    const root = logsScrollRef.current;
    if (!root) return 0;
    const hits = root.querySelectorAll<HTMLElement>("[data-log-search-hit]");
    if (hits.length === 0) return 0;
    const idx = ((hitIndex % hits.length) + hits.length) % hits.length;
    hits.forEach((el, i) => {
      el.classList.toggle(logLineStyles.hitCurrent, i === idx);
    });
    hits[idx]?.scrollIntoView({ block: "center", behavior });
    return hits.length;
  }, []);

  const stepLogSearchHit = useCallback(() => {
    const count = scrollToLogSearchHit(logSearchHitIndexRef.current + 1);
    if (count > 0) {
      logSearchHitIndexRef.current = (logSearchHitIndexRef.current + 1) % count;
    }
  }, [scrollToLogSearchHit]);

  const handleClearSlotLogs = useCallback((slot: number) => {
    clearSlotLogs(slot);
    clearSlotLogSearch(slot);
  }, [clearSlotLogSearch]);

  const handleClearAllLogs = useCallback(() => {
    clearAllLogs(stack.filter(isActiveEngineSlot).map((s) => s.idx));
    setLogSearchBySlot({});
    saveLogSearchBySlot({});
  }, [stack]);

  const handleLogsScroll = useCallback((e: React.UIEvent<HTMLDivElement>) => {
    const el = e.currentTarget;
    const distFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
    autoScrollRef.current = distFromBottom < 80;
  }, []);

  const slotSummaries = useMemo(() => getSlotLogSummaries(), [revision]);

  /** Rail rows — every slot with a buffer or an active engine on it. */
  const logSlots = useMemo<LogSlotMeta[]>(() => {
    const ids = new Set<number>();
    for (const slot of slotSummaries.keys()) ids.add(slot);
    for (const entry of getActiveStackSlots(stack)) ids.add(entry.idx);
    return Array.from(ids)
      .sort((a, b) => a - b)
      .map((slot) => {
        const summary = slotSummaries.get(slot);
        const stackEntry = stack.find((s) => s.idx === slot);
        const status = stackEntry?.status;
        return {
          slot,
          label: stackEntry?.alias || summary?.firstAlias || `SLOT ${slot + 1}`,
          lineCount: summary?.lineCount ?? 0,
          status,
          isRunning: status === "RUNNING" || status === "LOADING",
          hasSearch: Boolean(logSearchBySlot[slot]?.trim()),
        };
      });
  }, [slotSummaries, stack, logSearchBySlot]);

  const activeEngineCount = getActiveStackSlots(stack).length;
  const activeSlotMeta =
    activeLogSlot === "all" ? null : logSlots.find((s) => s.slot === activeLogSlot) ?? null;
  const activeSlotLabel =
    activeLogSlot === "all"
      ? "ALL LOGS"
      : activeSlotMeta?.label ?? `SLOT ${activeLogSlot + 1}`;

  const dropSlotSearchEntries = useCallback((slots: number[]) => {
    const persisted = loadLogSearchBySlot();
    let touched = false;
    for (const s of slots) {
      if (s in persisted) {
        delete persisted[s];
        touched = true;
      }
    }
    if (!touched) return;
    saveLogSearchBySlot(persisted);
    setLogSearchBySlot((prev) => {
      const next = { ...prev };
      for (const s of slots) delete next[s];
      return next;
    });
  }, []);

  // The old App reducer auto-focused a slot the first time it produced output. App no
  // longer owns that state, so the behaviour is reproduced from the slot keys seen so
  // far — seeded on mount so opening the tab does not jump away from ALL.
  const seenSlotsRef = useRef<Set<number> | null>(null);
  useEffect(() => {
    const keys = getLogSlotKeys();
    if (seenSlotsRef.current === null) {
      seenSlotsRef.current = new Set(keys);
      return;
    }
    const seen = seenSlotsRef.current;
    const live = new Set(keys);
    const fresh = keys.find((k) => !seen.has(k));
    const gone = [...seen].filter((k) => !live.has(k));
    seenSlotsRef.current = live;
    if (gone.length > 0) {
      // A released slot must not keep its filter: restarting an engine on the same
      // index would otherwise reopen this panel with a search still applied to it.
      dropSlotSearchEntries(gone);
      setActiveLogSlot((prev) =>
        typeof prev === "number" && gone.includes(prev) ? (keys[0] ?? "all") : prev,
      );
    }
    if (fresh !== undefined) setActiveLogSlot(fresh);
  }, [revision, dropSlotSearchEntries]);

  const slotKeys =
    activeLogSlot === "all"
      ? getLogSlotKeys()
      : hasLogSlot(activeLogSlot)
        ? [activeLogSlot]
        : [];

  const totalLogLines = getTotalLogLines();
  const displayedLineCount = slotKeys.reduce((sum, s) => sum + getSlotLogs(s).length, 0);
  const hasAnySlot = slotSummaries.size > 0;

  // ALL view keeps one query under the synthetic key -1 so it can search across every slot.
  const logSearchKey = activeLogSlot === "all" ? -1 : (activeLogSlot as number);
  const activeLogSearchQuery = useMemo(() => {
    if (activeLogSlot !== "all" && typeof activeLogSlot !== "number") return "";
    return logSearchBySlot[logSearchKey]?.trim() ?? "";
  }, [activeLogSlot, logSearchKey, logSearchBySlot]);
  const deferredSearchQuery = useDeferredValue(activeLogSearchQuery);

  const searchAll = activeLogSlot === "all";
  const searchValue = logSearchBySlot[logSearchKey] ?? "";
  const searchAvailable = searchAll || Boolean(activeSlotMeta);

  // Auto-scroll to the bottom on new lines in the viewed slot(s), unless the user scrolled up.
  const prevDisplayedLineCountRef = useRef(0);
  useEffect(() => {
    const root = logsScrollRef.current;
    if (!root) return;
    if (displayedLineCount > prevDisplayedLineCountRef.current && autoScrollRef.current) {
      root.scrollTo({ top: root.scrollHeight });
    }
    prevDisplayedLineCountRef.current = displayedLineCount;
  }, [displayedLineCount]);

  // Re-anchor search highlights after deferred <mark> nodes commit.
  useEffect(() => {
    logSearchHitIndexRef.current = 0;
    if (!deferredSearchQuery) {
      logsScrollRef.current
        ?.querySelectorAll("[data-log-search-hit]")
        .forEach((el) => el.classList.remove(logLineStyles.hitCurrent));
      return;
    }
    autoScrollRef.current = false;
    const frame = requestAnimationFrame(() => scrollToLogSearchHit(0, "auto"));
    return () => cancelAnimationFrame(frame);
  }, [deferredSearchQuery, activeLogSlot, logsAnsiEnabled, scrollToLogSearchHit]);

  return (
    <div className={styles.page}>
      <TabPageHeader
        title="ENGINE LOGS"
        meta={
          <span className={styles.headerCount}>
            {logSlots.length} log slot{logSlots.length === 1 ? "" : "s"}
            {activeEngineCount > 0 ? ` · ${activeEngineCount} active` : ""}
          </span>
        }
      />

      <div className={styles.body}>
        <Suspense fallback={<TabFallback />}>
          <EngineLogsSwitcher
            slots={logSlots}
            activeLogSlot={activeLogSlot}
            onActiveLogSlotChange={setActiveLogSlot}
            onClearSlotLogs={handleClearSlotLogs}
            onClearAllLogs={handleClearAllLogs}
            ansiEnabled={logsAnsiEnabled}
            onAnsiEnabledChange={(enabled) => {
              setLogsAnsiEnabled(enabled);
              saveLogsAnsiEnabled(enabled);
            }}
          />
        </Suspense>

        <div className={styles.pane}>
          <div className={styles.paneHead}>
            <span className={styles.paneTitle}>{activeSlotLabel}</span>
            <span className={styles.paneMeta}>
              {activeLogSlot === "all"
                ? `${logSlots.length} slots · ${totalLogLines} lines`
                : `${activeSlotMeta?.lineCount ?? 0} lines${
                    activeSlotMeta?.status ? ` · ${activeSlotMeta.status}` : ""
                  }`}
            </span>
            {searchAvailable ? (
              <div className={styles.searchBar}>
                <span className={styles.searchLabel}>
                  {searchAll ? "SEARCH ALL LOGS" : "SEARCH IN LOG"}
                </span>
                <input
                  type="text"
                  value={searchValue}
                  onChange={(e) => setSlotLogSearch(logSearchKey, e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" && searchValue.trim()) {
                      e.preventDefault();
                      stepLogSearchHit();
                    }
                  }}
                  placeholder="error, timeout | cuda"
                  className={styles.searchInput}
                  title="Enter — jump to next match"
                />
                <span className={styles.searchHint}>
                  Enter = next
                </span>
                <button
                  type="button"
                  title="Reset search highlight"
                  onClick={() => clearSlotLogSearch(logSearchKey)}
                  disabled={!searchValue.trim()}
                  className={styles.resetSearch}
                >
                  RESET SEARCH
                </button>
              </div>
            ) : null}
          </div>

          <div
            ref={logsScrollRef}
            className={styles.scroll}
            onScroll={handleLogsScroll}
          >
            {!hasAnySlot && getActiveStackSlots(stack).length === 0 ? (
              <p className={styles.emptyLine}>NO LOGS YET — LAUNCH AN ENGINE TO SEE OUTPUT</p>
            ) : totalLogLines === 0 ? (
              <p className={styles.emptyLine}>LOG BUFFER CLEARED — WAITING FOR OUTPUT</p>
            ) : slotKeys.length === 0 ? (
              <p className={styles.emptyLine}>NO LOGS FOR SELECTED SLOT</p>
            ) : (
              slotKeys.map((slot, slotIdx) => {
                const entries = getSlotLogs(slot);
                const stackEntry = stack.find((s) => s.idx === slot);
                const alias = stackEntry?.alias || entries[0]?.alias || `SLOT ${slot}`;
                return (
                  <LogSlotSection
                    key={`slot-${slot}`}
                    slot={slot}
                    alias={alias}
                    entries={entries}
                    showHeader={activeLogSlot === "all"}
                    isFirstHeader={slotIdx === 0}
                    showAlias={activeLogSlot === "all"}
                    highlightQuery={deferredSearchQuery}
                    colorEnabled={logsAnsiEnabled}
                  />
                );
              })
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
