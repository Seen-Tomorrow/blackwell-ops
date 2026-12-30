import { useState } from "react";
import type { HarnessSeat } from "../../lib/harnessBinding";
import type { HarnessThreadState } from "../../lib/harnessClient";
import styles from "./HarnessCtxGauge.module.css";

type TokenUsage = HarnessThreadState["tokenUsage"];

type Props = {
  seats: HarnessSeat[];
  /** Backend-probed window of one slot per seat id (matches Codex `models.json`). */
  slotCtxBySeat?: Record<string, number>;
  activeSeat: HarnessSeat | null;
  brainUsage?: TokenUsage;
  workerUsage?: TokenUsage;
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
}: {
  label: string;
  seat: HarnessSeat | null;
  nCtx: number;
  usage?: TokenUsage;
}) {
  const used = usage?.lastInput ?? 0;
  const cached = Math.min(used, usage?.lastCached ?? 0);
  const fresh = Math.max(0, used - cached);
  const out = (usage?.lastOutput ?? 0) + (usage?.lastReasoning ?? 0);
  const fillPct = Math.min(100, Math.round((used / nCtx) * 1000) / 10);
  const cachePct = used > 0 ? Math.min(100, Math.round((cached / used) * 100)) : 0;

  const cachedBarPct = Math.min(100, (cached / nCtx) * 100);
  const freshBarPct = Math.min(100 - cachedBarPct, (fresh / nCtx) * 100);
  const outBarPct = Math.min(100 - cachedBarPct - freshBarPct, (out / nCtx) * 100);

  return (
    <div className={styles.col}>
      <div className={styles.popoverHead}>
        <span>{seat ? `${seat.alias} :${seat.port}` : label}</span>
        <span className={styles.pct}>{fillPct.toFixed(1)}%</span>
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
      <div className={styles.grid}>
        <div className={styles.cell}>
          <span className={styles.cellLabel}>CONTEXT</span>
          <span className={styles.cellVal}>
            {fmtTok(used)} / {fmtTok(nCtx)}
          </span>
        </div>
        <div className={styles.cell}>
          <span className={styles.cellLabel}>KV CACHE</span>
          <span className={styles.cellVal}>
            {cachePct}% ({fmtTok(cached)})
          </span>
        </div>
        <div className={styles.cell}>
          <span className={styles.cellLabel}>OUT / THINK</span>
          <span className={styles.cellVal}>{fmtTok(out)}</span>
        </div>
        <div className={styles.cell}>
          <span className={styles.cellLabel}>TOTAL</span>
          <span className={styles.cellVal}>{fmtTok(usage?.totalTokens ?? 0)}</span>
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
  compacting,
  compactedAt,
  busy,
  onCompact,
}: Props) {
  const [open, setOpen] = useState(false);

  const brainSeat = seats.find((s) => s.role === "brain") ?? activeSeat;
  const workerSeat = seats.find((s) => s.role === "worker") ?? null;
  const hasDual = Boolean(brainSeat && workerSeat && brainSeat.seatId !== workerSeat.seatId);

  const nCtx = slotCtxForSeat(brainSeat, slotCtxBySeat);
  const used = brainUsage?.lastInput ?? 0;
  const cached = Math.min(used, brainUsage?.lastCached ?? 0);
  const fillPct = Math.min(100, Math.round((used / nCtx) * 1000) / 10);
  const cachePct = used > 0 ? Math.min(100, Math.round((cached / used) * 100)) : 0;
  const tone = fillPct >= 82 ? "danger" : fillPct >= 60 ? "warn" : "ok";

  const r = 7;
  const circ = 2 * Math.PI * r;
  const dashOffset = circ * (1 - Math.min(1, fillPct / 100));

  const wCtx = slotCtxForSeat(workerSeat, slotCtxBySeat);
  const wUsed = workerUsage?.lastInput ?? 0;
  const wPct = Math.min(100, Math.round((wUsed / wCtx) * 100));

  const ringToneClass =
    tone === "danger" ? styles.ringDanger : tone === "warn" ? styles.ringWarn : styles.ringOk;

  return (
    <div className={styles.wrap}>
      {compacting ? (
        <span className={styles.compacted}>Compacting...</span>
      ) : compactedAt ? (
        <span className={styles.compacted}>Compacted</span>
      ) : null}

      {fillPct >= 75 && onCompact && !compacting && (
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
        type="button"
        className={styles.pill}
        onClick={() => setOpen((v) => !v)}
        title="Context window & KV cache telemetry"
      >
        <svg className={styles.ring} width="18" height="18" viewBox="0 0 18 18" aria-hidden>
          <circle className={styles.ringTrack} cx="9" cy="9" r={r} />
          <circle
            className={`${styles.ringArc} ${ringToneClass}`}
            cx="9"
            cy="9"
            r={r}
            strokeDasharray={circ}
            strokeDashoffset={dashOffset}
          />
        </svg>
        <span className={styles.readout}>
          {fmtTok(used)} / {fmtTok(nCtx)}
        </span>
        <span className={styles.pct}>{fillPct.toFixed(0)}%</span>
        {cached > 0 && <span className={styles.kv}>⚡ {cachePct}%</span>}
        {hasDual && (
          <span className={styles.pct}>
            · W {fmtTok(wUsed)} ({wPct}%)
          </span>
        )}
      </button>

      {open && (
        <div className={`${styles.popover}${hasDual ? ` ${styles.popoverDual}` : ""}`}>
          <div className={hasDual ? styles.dualCols : undefined}>
            <SeatFuelColumn label="BRAIN" seat={brainSeat} nCtx={nCtx} usage={brainUsage} />
            {hasDual && (
              <SeatFuelColumn label="WORKER" seat={workerSeat} nCtx={wCtx} usage={workerUsage} />
            )}
          </div>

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
        </div>
      )}
    </div>
  );
}
