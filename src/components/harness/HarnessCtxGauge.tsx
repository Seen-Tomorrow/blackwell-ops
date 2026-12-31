import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type { HarnessSeat } from "../../lib/harnessBinding";
import type { HarnessThreadState } from "../../lib/harnessTypes";
import styles from "./HarnessCtxGauge.module.css";

type TokenUsage = HarnessThreadState["tokenUsage"];

type Props = {
  seats: HarnessSeat[];
  /** Backend-probed window of one slot per seat id (matches Codex `models.json`). */
  slotCtxBySeat?: Record<string, number>;
  activeSeat: HarnessSeat | null;
  brainUsage?: TokenUsage;
  workerUsage?: TokenUsage;
  decodeTps?: number | null;
  promptTps?: number | null;
  slotId?: number | null;
  elapsedMs?: number | null;
  compacting?: boolean;
  compactedAt?: number;
  busy?: boolean;
  onCompact?: () => void;
};

function fmtTok(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1000) return `${(n / 1000).toFixed(n >= 100_000 ? 0 : 1)}K`;
  return String(n);
}

/** Backend probe first; before it answers, fall back to the same `n_ctx / parallel` share the backend uses. */
function slotCtxForSeat(seat: HarnessSeat | null, probed?: Record<string, number>): number {
  const fromProbe = seat ? probed?.[seat.seatId] : undefined;
  if (fromProbe && fromProbe > 0) return fromProbe;
  if (!seat?.nCtx || seat.nCtx <= 0) return 131_072;
  const par = Math.max(1, seat.parallel ?? 1);
  return Math.max(4096, Math.floor(seat.nCtx / par));
}

function SeatFuelColumn({
  label,
  seat,
  nCtx,
  usage,
  isDual,
}: {
  label: string;
  seat: HarnessSeat | null;
  nCtx: number;
  usage?: TokenUsage;
  isDual: boolean;
}) {
  const used = usage?.lastInput ?? 0;
  const cached = Math.min(used, usage?.lastCached ?? 0);
  const fresh = Math.max(0, used - cached);
  const out = (usage?.lastOutput ?? 0) + (usage?.lastReasoning ?? 0);
  const free = Math.max(0, nCtx - used);
  const fillPct = Math.min(100, Math.round((used / nCtx) * 1000) / 10);
  const fillLabel = fillPct.toFixed(fillPct >= 10 || fillPct === 0 ? 0 : 1);
  const cachePct = used > 0 ? Math.min(100, Math.round((cached / used) * 100)) : 0;

  const cachedBarPct = Math.min(100, (cached / nCtx) * 100);
  const freshBarPct = Math.min(100 - cachedBarPct, (fresh / nCtx) * 100);
  const outBarPct = Math.min(100 - cachedBarPct - freshBarPct, (out / nCtx) * 100);

  return (
    <div className={styles.col}>
      <div className={styles.popoverHead}>
        <span>{isDual ? label : "Context Window"}</span>
        <span className={styles.pct}>{seat ? `${seat.alias} :${seat.port}` : label}</span>
      </div>

      <div className={styles.heroRow}>
        <span className={styles.heroPct}>{fillLabel}% used</span>
        <span className={styles.heroTokens}>
          {fmtTok(used)} of {fmtTok(nCtx)} tokens
        </span>
      </div>

      <div className={styles.bar} title="Cached KV / Fresh Prompt / Output">
        <div
          className={`${styles.barSeg} ${styles.barCached}`}
          style={{ width: `${cachedBarPct}%` }}
        />
        <div
          className={`${styles.barSeg} ${styles.barFresh}`}
          style={{ width: `${freshBarPct}%` }}
        />
        <div
          className={`${styles.barSeg} ${styles.barOut}`}
          style={{ width: `${outBarPct}%` }}
        />
      </div>

      <div className={styles.breakdownList}>
        <div className={styles.breakdownRow}>
          <span className={styles.breakdownLabel}>
            <span className={`${styles.dot} ${styles.dotCached}`} aria-hidden="true" />
            <span>KV Cache hit</span>
          </span>
          <span className={styles.breakdownVal}>
            {cachePct}% · {fmtTok(cached)}
          </span>
        </div>
        <div className={styles.breakdownRow}>
          <span className={styles.breakdownLabel}>
            <span className={`${styles.dot} ${styles.dotFresh}`} aria-hidden="true" />
            <span>Fresh prompt</span>
          </span>
          <span className={styles.breakdownVal}>{fmtTok(fresh)}</span>
        </div>
        <div className={styles.breakdownRow}>
          <span className={styles.breakdownLabel}>
            <span className={`${styles.dot} ${styles.dotOut}`} aria-hidden="true" />
            <span>Output &amp; thinking</span>
          </span>
          <span className={styles.breakdownVal}>{fmtTok(out)}</span>
        </div>
        <div className={styles.breakdownRow}>
          <span className={styles.breakdownLabel}>
            <span className={`${styles.dot} ${styles.dotFree}`} aria-hidden="true" />
            <span>Free</span>
          </span>
          <span className={styles.breakdownVal}>{fmtTok(free)}</span>
        </div>
      </div>
    </div>
  );
}

export default function HarnessCtxGauge({
  seats,
  slotCtxBySeat,
  activeSeat,
  brainUsage,
  workerUsage,
  decodeTps,
  promptTps,
  slotId,
  compacting,
  compactedAt,
  busy,
  onCompact,
}: Props) {
  const [open, setOpen] = useState(false);
  const [popoverPos, setPopoverPos] = useState<{ bottom: number; right: number } | null>(null);
  const btnRef = useRef<HTMLButtonElement | null>(null);
  const popoverRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      const target = e.target as Node;
      if (btnRef.current?.contains(target) || popoverRef.current?.contains(target)) {
        return;
      }
      setOpen(false);
    };
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    const onResize = () => setOpen(false);
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    window.addEventListener("resize", onResize);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
      window.removeEventListener("resize", onResize);
    };
  }, [open]);

  const togglePopover = () => {
    if (open) {
      setOpen(false);
      return;
    }
    const rect = btnRef.current?.getBoundingClientRect();
    if (rect) {
      const bottom = Math.max(10, window.innerHeight - rect.top + 8);
      const right = Math.max(10, window.innerWidth - rect.right);
      setPopoverPos({ bottom, right });
    } else {
      setPopoverPos({ bottom: 64, right: 16 });
    }
    setOpen(true);
  };

  const brainSeat = seats.find((s) => s.role === "brain") ?? activeSeat;
  const workerSeat = seats.find((s) => s.role === "worker") ?? null;
  const hasDual = Boolean(brainSeat && workerSeat && brainSeat.seatId !== workerSeat.seatId);

  const nCtx = slotCtxForSeat(brainSeat, slotCtxBySeat);
  const used = brainUsage?.lastInput ?? 0;
  const cached = Math.min(used, brainUsage?.lastCached ?? 0);
  const fillPct = Math.min(100, Math.round((used / nCtx) * 1000) / 10);
  const cachePct = used > 0 ? Math.min(100, Math.round((cached / used) * 100)) : 0;
  const tone = fillPct >= 82 ? "danger" : fillPct >= 60 ? "warn" : "ok";

  const r = 6;
  const circ = 2 * Math.PI * r;
  const dashOffset = circ * (1 - Math.min(1, fillPct / 100));

  const wCtx = slotCtxForSeat(workerSeat, slotCtxBySeat);
  const wUsed = workerUsage?.lastInput ?? 0;
  const wPct = Math.min(100, Math.round((wUsed / wCtx) * 100));

  const ringToneClass =
    tone === "danger" ? styles.ringDanger : tone === "warn" ? styles.ringWarn : styles.ringOk;

  const hasTelemetry =
    decodeTps != null ||
    promptTps != null ||
    slotId != null ||
    (brainUsage?.totalTokens ?? 0) > 0;

  return (
    <div className={styles.wrap}>
      {compacting ? (
        <span className={styles.compacted}>Compacting...</span>
      ) : compactedAt ? (
        <span className={styles.compacted}>Compacted</span>
      ) : null}

      {fillPct >= 82 && onCompact && !compacting && (
        <button
          type="button"
          className={styles.compactInline}
          disabled={busy}
          onClick={onCompact}
          title="Compact conversation context"
        >
          Compact
        </button>
      )}

      <button
        ref={btnRef}
        type="button"
        className={`${styles.pill}${open ? ` ${styles.pillOpen}` : ""}`}
        data-native-ctx-trigger=""
        aria-expanded={open}
        aria-haspopup="dialog"
        onClick={togglePopover}
        title="Context window & KV cache telemetry"
      >
        <svg className={styles.ring} width="16" height="16" viewBox="0 0 16 16" aria-hidden>
          <circle className={styles.ringTrack} cx="8" cy="8" r={r} />
          <circle
            className={`${styles.ringArc} ${ringToneClass}`}
            cx="8"
            cy="8"
            r={r}
            strokeDasharray={circ}
            strokeDashoffset={dashOffset}
          />
        </svg>
        <span className={styles.pct}>{fillPct.toFixed(0)}%</span>
        {cached > 0 && <span className={styles.kv}>⚡ {cachePct}%</span>}
        {hasDual && wUsed > 0 && <span className={styles.workerTag}>W {wPct}%</span>}
      </button>

      {open &&
        popoverPos &&
        createPortal(
          <div
            ref={popoverRef}
            role="dialog"
            aria-label="Context window details"
            className={`${styles.popover}${hasDual ? ` ${styles.popoverDual}` : ""}`}
            style={{ bottom: `${popoverPos.bottom}px`, right: `${popoverPos.right}px` }}
          >
            <div className={hasDual ? styles.dualCols : undefined}>
              <SeatFuelColumn
                label="BRAIN"
                seat={brainSeat}
                nCtx={nCtx}
                usage={brainUsage}
                isDual={hasDual}
              />
              {hasDual && (
                <SeatFuelColumn
                  label="WORKER"
                  seat={workerSeat}
                  nCtx={wCtx}
                  usage={workerUsage}
                  isDual={hasDual}
                />
              )}
            </div>

            {hasTelemetry && (
              <div className={styles.telemetrySection}>
                <div className={styles.telemetryGrid}>
                  <div className={styles.telemetryCell}>
                    <span className={styles.telemetryLabel}>Decode</span>
                    <span className={styles.telemetryVal}>
                      {decodeTps ? `${decodeTps.toFixed(0)} t/s` : "—"}
                    </span>
                  </div>
                  <div className={styles.telemetryCell}>
                    <span className={styles.telemetryLabel}>Prompt</span>
                    <span className={styles.telemetryVal}>
                      {promptTps ? `${promptTps.toFixed(0)} t/s` : "—"}
                    </span>
                  </div>
                  <div className={styles.telemetryCell}>
                    <span className={styles.telemetryLabel}>Slot</span>
                    <span className={styles.telemetryVal}>
                      {slotId !== null && slotId !== undefined ? `S${slotId}` : "—"}
                    </span>
                  </div>
                  <div className={styles.telemetryCell}>
                    <span className={styles.telemetryLabel}>Total</span>
                    <span className={styles.telemetryVal}>
                      {fmtTok(brainUsage?.totalTokens ?? 0)}
                    </span>
                  </div>
                </div>
              </div>
            )}

            {onCompact && (
              <button
                type="button"
                className={styles.compactBtn}
                disabled={busy || compacting || used === 0}
                onClick={() => {
                  setOpen(false);
                  onCompact();
                }}
              >
                {compacting ? "Compacting..." : "Compact Context"}
              </button>
            )}
          </div>,
          document.body,
        )}
    </div>
  );
}
