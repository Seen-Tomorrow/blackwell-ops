import { useState } from "react";
import type { HarnessSeat } from "../../lib/harnessBinding";
import type { HarnessThreadState } from "../../lib/harnessClient";

type TokenUsage = HarnessThreadState["tokenUsage"];

type Props = {
  seats: HarnessSeat[];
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

function SeatFuelColumn({
  label,
  seat,
  usage,
}: {
  label: string;
  seat: HarnessSeat | null;
  usage?: TokenUsage;
}) {
  const nCtx = seat?.nCtx && seat.nCtx > 0 ? seat.nCtx : 131_072;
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
    <div className="harness-ctx-col">
      <div className="harness-ctx-popover__head">
        <span>{seat ? `${seat.alias} :${seat.port}` : label}</span>
        <span className="harness-ctx-pct">{fillPct.toFixed(1)}%</span>
      </div>
      <div className="harness-ctx-bar" title="Cached KV / Fresh Prompt / Output">
        <div
          className="harness-ctx-bar__seg harness-ctx-bar__seg--cached"
          style={{ width: `${cachedBarPct}%` }}
        />
        <div
          className="harness-ctx-bar__seg harness-ctx-bar__seg--fresh"
          style={{ width: `${freshBarPct}%` }}
        />
        <div
          className="harness-ctx-bar__seg harness-ctx-bar__seg--out"
          style={{ width: `${outBarPct}%` }}
        />
      </div>
      <div className="harness-ctx-grid">
        <div className="harness-ctx-cell">
          <span className="harness-ctx-cell__label">CONTEXT</span>
          <span className="harness-ctx-cell__val">
            {fmtTok(used)} / {fmtTok(nCtx)}
          </span>
        </div>
        <div className="harness-ctx-cell">
          <span className="harness-ctx-cell__label">KV CACHE</span>
          <span className="harness-ctx-cell__val">
            {cachePct}% ({fmtTok(cached)})
          </span>
        </div>
        <div className="harness-ctx-cell">
          <span className="harness-ctx-cell__label">OUT / THINK</span>
          <span className="harness-ctx-cell__val">{fmtTok(out)}</span>
        </div>
        <div className="harness-ctx-cell">
          <span className="harness-ctx-cell__label">TOTAL</span>
          <span className="harness-ctx-cell__val">{fmtTok(usage?.totalTokens ?? 0)}</span>
        </div>
      </div>
    </div>
  );
}

export default function HarnessCtxGauge({
  seats,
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

  const nCtx = brainSeat?.nCtx && brainSeat.nCtx > 0 ? brainSeat.nCtx : 131_072;
  const used = brainUsage?.lastInput ?? 0;
  const cached = Math.min(used, brainUsage?.lastCached ?? 0);
  const fillPct = Math.min(100, Math.round((used / nCtx) * 1000) / 10);
  const cachePct = used > 0 ? Math.min(100, Math.round((cached / used) * 100)) : 0;
  const tone = fillPct >= 82 ? "danger" : fillPct >= 60 ? "warn" : "ok";

  const r = 7;
  const circ = 2 * Math.PI * r;
  const dashOffset = circ * (1 - Math.min(1, fillPct / 100));

  const wCtx = workerSeat?.nCtx && workerSeat.nCtx > 0 ? workerSeat.nCtx : 131_072;
  const wUsed = workerUsage?.lastInput ?? 0;
  const wPct = Math.min(100, Math.round((wUsed / wCtx) * 100));

  return (
    <div className="harness-ctx-wrap">
      {compacting ? (
        <span className="harness-ctx-compacted">Compacting...</span>
      ) : compactedAt ? (
        <span className="harness-ctx-compacted">Compacted</span>
      ) : null}

      {fillPct >= 75 && onCompact && !compacting && (
        <button
          type="button"
          className="harness-ctx-compact-inline"
          disabled={busy}
          onClick={onCompact}
          title="Compact conversation context"
        >
          Compact
        </button>
      )}

      <button
        type="button"
        className={`harness-ctx-pill harness-ctx-pill--${tone}`}
        onClick={() => setOpen((v) => !v)}
        title="Context window & KV cache telemetry"
      >
        <svg className="harness-ctx-ring" width="18" height="18" viewBox="0 0 18 18" aria-hidden>
          <circle className="harness-ctx-ring__track" cx="9" cy="9" r={r} />
          <circle
            className={`harness-ctx-ring__arc harness-ctx-ring__arc--${tone}`}
            cx="9"
            cy="9"
            r={r}
            strokeDasharray={circ}
            strokeDashoffset={dashOffset}
          />
        </svg>
        <span className="harness-ctx-readout">
          {fmtTok(used)} / {fmtTok(nCtx)}
        </span>
        <span className="harness-ctx-pct">{fillPct.toFixed(0)}%</span>
        {cached > 0 && <span className="harness-ctx-kv">⚡ {cachePct}%</span>}
        {hasDual && (
          <span className="harness-ctx-pct">
            · W {fmtTok(wUsed)} ({wPct}%)
          </span>
        )}
      </button>

      {open && (
        <div className={`harness-ctx-popover ${hasDual ? "harness-ctx-popover--dual" : ""}`}>
          <div className={hasDual ? "harness-ctx-dual-cols" : ""}>
            <SeatFuelColumn label="BRAIN" seat={brainSeat} usage={brainUsage} />
            {hasDual && (
              <SeatFuelColumn label="WORKER" seat={workerSeat} usage={workerUsage} />
            )}
          </div>

          {onCompact && (
            <button
              type="button"
              className="harness-btn harness-btn--primary harness-ctx-compact-btn"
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
