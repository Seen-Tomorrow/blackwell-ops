import styles from "./StackView.module.css";
import { useEffect, useRef, useState } from "react";
import EngineBanner from "./EngineBanner";
import LogLineText from "./LogLineText";
import TabPageHeader from "./TabPageHeader";
import { ConnectClientModal } from "./ConnectClientPresets";

import type { StackEntry } from "../lib/types";
import { sanitizeAlias } from "../lib/types";
import { getActiveStackSlots } from "../lib/engineStack";
import { useFusionSlot } from "../lib/fusionSlotStore";
import { useSlotLogStore } from "../lib/logSlotStore";

interface StackViewProps {
  stack: StackEntry[];
  onStop: (slotIdx: number) => void;
  onStopAll: () => void;
}

/** Compact token count for the CTX column (262144 → 256K). */
function formatCtx(n?: number): string {
  if (!n || n <= 0) return "—";
  if (n >= 1_048_576) return `${Math.round((n / 1_048_576) * 10) / 10}M`;
  if (n >= 1024) return `${Math.round(n / 1024)}K`;
  return String(n);
}

type RowPhase = { key: string; label: string };

function rowPhase(status: string, fusionPhase?: string): RowPhase {
  if (status === "LOADING") return { key: "loading", label: "LOADING" };
  if (status === "ERROR") return { key: "error", label: "ERROR" };
  if (status !== "RUNNING") return { key: "idle", label: status || "IDLE" };
  if (fusionPhase === "PP") return { key: "pp", label: "PREFILL" };
  if (fusionPhase === "TG") return { key: "tg", label: "GENERATING" };
  return { key: "idle", label: "IDLE" };
}

function phaseDotClass(key: string): string {
  switch (key) {
    case "pp": return styles.dotLoading;
    case "tg": return styles.dotOnline;
    case "loading": return styles.dotLoading;
    case "error": return styles.dotError;
    default: return styles.dotOffline;
  }
}

function phaseStateClass(key: string): string {
  switch (key) {
    case "pp": return styles.statePp;
    case "tg": return styles.stateTg;
    case "loading": return styles.stateLoading;
    case "error": return styles.stateError;
    default: return "";
  }
}

/**
 * One engine in the fleet table. The row always subscribes to its fusion lane
 * (phase/TPS); the log tail only mounts while the row is expanded, so a 64-engine
 * fleet does not hold 64 log subscriptions.
 */
function StackRow({
  entry,
  expanded,
  onToggle,
  onStop,
  onConnect,
}: {
  entry: StackEntry;
  expanded: boolean;
  onToggle: () => void;
  onStop: (slotIdx: number) => void;
  onConnect: (slotIdx: number) => void;
}) {
  const fusion = useFusionSlot(entry.idx);
  const phase = rowPhase(entry.status, fusion?.phase);
  const tps =
    fusion?.engine_state === "ACTIVE" && fusion.genTps > 0 ? fusion.genTps : null;
  const alias = entry.alias ? sanitizeAlias(entry.alias).toUpperCase() : `SLOT ${entry.idx + 1}`;
  const vramGb = entry.vram_mib ? (entry.vram_mib / 1024).toFixed(1) : null;

  return (
    <div className={`${styles.item}${expanded ? ` ${styles.itemOpen}` : ""}`}>
      <div
        role="row"
        tabIndex={0}
        aria-expanded={expanded}
        className={styles.row}
        onClick={onToggle}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            onToggle();
          }
        }}
      >
        <span className={`${styles.cell} ${styles.slot}`}>
          {String(entry.idx + 1).padStart(2, "0")}
        </span>
        <span className={`${styles.cell} ${styles.engine}`} title={entry.alias}>
          {alias}
        </span>
        <span className={`${styles.cell} ${styles.model}`} title={entry.model_path || entry.model_name}>
          {entry.model_name && entry.model_name !== "none" ? entry.model_name : "—"}
        </span>
        <span className={`${styles.cell} ${styles.gpu}`}>{entry.gpu || "—"}</span>
        <span className={`${styles.cell} ${styles.port}`}>:{entry.port}</span>
        <span className={`${styles.cell} ${styles.state} ${phaseStateClass(phase.key)}`}>
          <span className={`${styles.dot} ${phaseDotClass(phase.key)}`} aria-hidden />
          {phase.label}
        </span>
        <span className={`${styles.cell} ${styles.tps}${tps != null ? ` ${styles.tpsLive}` : ""}`}>
          {tps != null ? tps.toFixed(1) : "--"}
        </span>
        <span className={`${styles.cell} ${styles.ctx}`}>{formatCtx(entry.n_ctx)}</span>
        <span className={`${styles.cell} ${styles.caret}`} aria-hidden>
          {expanded ? "▾" : "▸"}
        </span>
        <span className={`${styles.cell} ${styles.rowActions}`}>
          <button
            type="button"
            className={styles.stopBtn}
            disabled={entry.status === "IDLE" || entry.status === "ERROR"}
            onClick={(e) => {
              e.stopPropagation();
              onStop(entry.idx);
            }}
            title={`Stop ${alias}`}
          >
            STOP
          </button>
        </span>
      </div>

      {expanded && (
        <div className={styles.detail}>
          <EngineBanner
            slotIndex={entry.idx}
            alias={entry.alias}
            providerName={entry.provider_name}
            providerType={entry.provider_type}
            binaryProfile={entry.binaryProfile}
            status={entry.status}
            gpuMask={entry.gpu}
            buildInfo={entry.build_info}
          />
          {/* Provider/profile are already in the banner above. */}
          <div className={styles.detailStats}>
            <span><b>CTX</b> {formatCtx(entry.n_ctx)}</span>
            <span><b>SPLIT</b> {entry.splitMode || "none"}</span>
            <span><b>PARALLEL</b> {entry.parallel ?? 1}</span>
            <span><b>VRAM</b> {vramGb ? `${vramGb} GB` : "—"}</span>
            {entry.port > 0 && (entry.status === "RUNNING" || entry.status === "LOADING") && (
              <button
                type="button"
                className={styles.stopBtn}
                onClick={() => onConnect(entry.idx)}
                title="Copy 1-click client presets for this engine"
              >
                CONNECT CLIENT
              </button>
            )}
          </div>
          <StackLogTail idx={entry.idx} status={entry.status} />
        </div>
      )}
    </div>
  );
}

/** Mounted only for the expanded row — log subscriptions stay scoped. */
function StackLogTail({ idx, status }: { idx: number; status: string }) {
  const { logs, events } = useSlotLogStore(idx);
  const ref = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const el = ref.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [logs.length, events.length]);

  const visible = logs.slice(-150);

  return (
    <div ref={ref} className={`${styles.detailLog} eink-scrollbar`}>
      {visible.length === 0 && events.length === 0 ? (
        <p className={styles.detailEmpty}>
          {status === "LOADING" ? "WAITING FOR READY…" : "NO OUTPUT YET"}
        </p>
      ) : (
        <>
          {events.map((evt, i) => (
            <p key={`sys-${i}`} className={`${styles.detailLine} ${styles.detailLineSys}`}>
              {evt.text}
            </p>
          ))}
          {visible.map((log) => (
            <p key={log.seq} className={styles.detailLine}>
              <LogLineText text={log.text} />
            </p>
          ))}
        </>
      )}
    </div>
  );
}

export default function StackView({ stack, onStop, onStopAll }: StackViewProps) {
  const activeSlots = getActiveStackSlots(stack);
  const onlineCount = activeSlots.filter((e) => e.status === "RUNNING").length;
  const loadingCount = activeSlots.filter((e) => e.status === "LOADING").length;
  const errorCount = activeSlots.filter((e) => e.status === "ERROR").length;

  const [openSlot, setOpenSlot] = useState<number | null>(null);
  const [connectSlotIdx, setConnectSlotIdx] = useState<number | null>(null);
  const [connectOpen, setConnectOpen] = useState(false);

  // One or two engines: keep the inspector open so the tab is not a lone row.
  // A fleet: rows stay collapsed until the user picks one.
  const slotKey = activeSlots.map((e) => e.idx).join(",");
  useEffect(() => {
    setOpenSlot((prev) => {
      if (prev != null && activeSlots.some((e) => e.idx === prev)) return prev;
      return activeSlots.length > 0 && activeSlots.length <= 2 ? activeSlots[0].idx : null;
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [slotKey]);

  return (
    <div className={styles.page}>
      <TabPageHeader
        title="ENGINE STACK"
        meta={(
          <span className={styles.meta}>
            {activeSlots.length} ENGINES
            {onlineCount > 0 ? ` · ${onlineCount} RUNNING` : ""}
            {loadingCount > 0 ? ` · ${loadingCount} LOADING` : ""}
            {errorCount > 0 ? ` · ${errorCount} ERROR` : ""}
          </span>
        )}
        actions={(
          <div className={styles.actions}>
            <button
              type="button"
              onClick={() => {
                setConnectSlotIdx(openSlot ?? activeSlots[0]?.idx ?? null);
                setConnectOpen(true);
              }}
              disabled={onlineCount + loadingCount === 0}
              className={styles.actionBtn}
              title="1-click API presets for Codex, Claude Code, Cline, Roo Code, OpenCode, Open WebUI, Continue"
            >
              CONNECT CLIENT
            </button>
            <button
              onClick={onStopAll}
              disabled={activeSlots.length === 0}
              className={styles.actionBtn}
            >
              STOP ALL
            </button>
          </div>
        )}
      />

      <div className={`${styles.scroll} eink-scrollbar`}>
        {activeSlots.length === 0 ? (
          <div className={styles.empty}>
            <svg width="48" height="48" viewBox="0 0 28 28" fill="none" className={styles.emptyIcon}>
              <path d="M14 2L6 8v10l8 6 8-6V8L14 2z" stroke="currentColor" strokeWidth="1.5" fill="none" />
            </svg>
            <p className={styles.emptyTitle}>NO ENGINES RUNNING</p>
            <p className={styles.emptyNote}>
              LAUNCH A MODEL ON OPERATIONS — THE FLEET APPEARS HERE
            </p>
          </div>
        ) : (
          <div className={styles.table} role="table" aria-label="Running engines">
            <div className={styles.tableHead} role="row">
              <span className={styles.cell}>SLOT</span>
              <span className={styles.cell}>ENGINE</span>
              <span className={styles.cell}>MODEL</span>
              <span className={`${styles.cell} ${styles.gpu}`}>GPU</span>
              <span className={styles.cell}>PORT</span>
              <span className={styles.cell}>STATE</span>
              <span className={`${styles.cell} ${styles.cellRight}`}>TPS</span>
              <span className={`${styles.cell} ${styles.cellRight} ${styles.ctx}`}>CTX</span>
              <span className={styles.cell} />
              <span className={styles.cell} />
            </div>

            {activeSlots.map((entry) => (
              <StackRow
                key={`slot-${entry.idx}`}
                entry={entry}
                expanded={openSlot === entry.idx}
                onToggle={() => setOpenSlot((prev) => (prev === entry.idx ? null : entry.idx))}
                onStop={onStop}
                onConnect={(idx) => {
                  setConnectSlotIdx(idx);
                  setConnectOpen(true);
                }}
              />
            ))}
          </div>
        )}
      </div>

      <ConnectClientModal
        open={connectOpen}
        engines={activeSlots}
        initialSlotIdx={connectSlotIdx}
        onClose={() => setConnectOpen(false)}
      />
    </div>
  );
}
