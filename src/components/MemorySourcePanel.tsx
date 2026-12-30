import { useCallback, useEffect, useId, useRef, useState } from "react";
import type { MemorySource } from "../lib/types";
import { MEMORY_SOURCE_LABELS } from "../services/vram/forecast/memorySource";
import {
  EVENTS,
  type CtxSliderDraggingDetail,
} from "../lib/events";
import styles from "./MemorySourcePanel.module.css";

export const reprobeButtonClass = styles.reprobe;

interface MemorySourcePanelProps {
  memorySource: MemorySource;
  /** Optional launch summary included in hover recap. */
  launchSummary?: string;
}

export interface MemorySourceView {
  kindLabel: string;
  accentTone: "probe" | "learned";
  isCurve: boolean;
  isFitProbe: boolean;
  isLearnedExact: boolean;
  isExact: boolean;
  isIncomplete: boolean;
  /** Hero quality mark — EXACT / CURVE / MEASURED / INCOMPLETE */
  idleStatus: "EXACT" | "CURVE" | "MEASURED" | "INCOMPLETE" | null;
  showStatus: boolean;
  canProbe: boolean;
}

const CTX_DRAG_COAST_MS = 300;

/** Listen for CTX slider drag (+ short coast after release). */
function useCtxSliderDragging(): boolean {
  const [dragging, setDragging] = useState(false);
  const [coast, setCoast] = useState(false);

  useEffect(() => {
    let coastTimer: ReturnType<typeof setTimeout> | undefined;
    const onDrag = (ev: Event) => {
      const detail = (ev as CustomEvent<CtxSliderDraggingDetail>).detail;
      const next = Boolean(detail?.dragging);
      clearTimeout(coastTimer);
      coastTimer = undefined;
      if (next) {
        setDragging(true);
        setCoast(false);
      } else {
        setDragging(false);
        setCoast(true);
        coastTimer = setTimeout(() => {
          setCoast(false);
          coastTimer = undefined;
        }, CTX_DRAG_COAST_MS);
      }
    };
    window.addEventListener(EVENTS.ctxSliderDragging, onDrag);
    return () => {
      window.removeEventListener(EVENTS.ctxSliderDragging, onDrag);
      clearTimeout(coastTimer);
    };
  }, []);

  return dragging || coast;
}


/**
 * NEED frame live drive (rAF only) — perimeter rim only.
 * Never paints over need GB / status. Works on every theme.
 * full (RE-PROBE) = chasing highlight around the ring;
 * scan (CTX scrub) = slow breathing rim.
 */
function useNeedFrameLiveDrive(active: boolean, mode: "full" | "scan") {
  const rimRef = useRef<HTMLSpanElement | null>(null);
  const tickRef = useRef<HTMLSpanElement | null>(null);
  useEffect(() => {
    if (!active) return;
    const rim = rimRef.current;
    const tickEl = tickRef.current;
    if (!rim) return;

    let raf = 0;
    const t0 = performance.now();
    const full = mode === "full";

    const tick = (now: number) => {
      const t = (now - t0) / 1000;
      if (full) {
        const deg = (t * 125) % 360;
        rim.style.setProperty("--rim-angle", `${deg.toFixed(1)}deg`);
        rim.style.opacity = (0.72 + 0.16 * Math.sin(t * 2.4)).toFixed(3);
        if (tickEl) {
          tickEl.style.setProperty("--rim-angle", `${deg.toFixed(1)}deg`);
          tickEl.style.opacity = (0.55 + 0.28 * Math.sin(t * 2.4 + 0.8)).toFixed(3);
        }
      } else {
        const deg = (t * 80) % 360;
        rim.style.setProperty("--rim-angle", `${deg.toFixed(1)}deg`);
        rim.style.opacity = (0.5 + 0.14 * Math.sin(t * 1.6)).toFixed(3);
        if (tickEl) tickEl.style.opacity = "0";
      }
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => {
      cancelAnimationFrame(raf);
      rim.style.removeProperty("--rim-angle");
      rim.style.opacity = "";
      if (tickEl) {
        tickEl.style.removeProperty("--rim-angle");
        tickEl.style.opacity = "";
      }
    };
  }, [active, mode]);
  return { rimRef, tickRef };
}

function kindDisplayLabel(kind: MemorySource["kind"]): string {
  if (kind === "learned_curve" || kind === "learned") return "LEARNED";
  return MEMORY_SOURCE_LABELS[kind];
}

interface RecapBits {
  summary?: string;
  kindLabel: string;
  detail?: string;
  breakdown?: string;
  secondary?: string;
}

function collectRecap(
  memorySource: MemorySource,
  kindLabel: string,
  launchSummary?: string,
): RecapBits {
  return {
    summary: launchSummary?.trim() || undefined,
    kindLabel,
    detail: memorySource.detail?.trim() || undefined,
    breakdown: memorySource.breakdown?.trim() || undefined,
    secondary: memorySource.breakdownSecondary?.trim() || undefined,
  };
}

function sourceRecapLabel(memorySource: MemorySource): string {
  if (memorySource.kind === "learned") {
    return memorySource.exact === false
      ? "LEARNED · INCOMPLETE CURVE (1 point, KV-scaled)"
      : "LEARNED · EXACT (previous launch)";
  }
  if (memorySource.kind === "learned_curve") return "LEARNED · CURVE";
  if (memorySource.kind === "fit_probe") {
    if (memorySource.state === "probe_curve") {
      return "FIT PROBE · INCOMPLETE CURVE (2 probes)";
    }
    if (memorySource.state === "probe_anchored") {
      return "FIT PROBE · INCOMPLETE CURVE (launch + probes)";
    }
    return memorySource.exact === false
      ? "FIT PROBE · INCOMPLETE (scaled from its probe CTX)"
      : "FIT PROBE · MEASURED";
  }
  return MEMORY_SOURCE_LABELS[memorySource.kind];
}

/** Derive SOURCE view flags (status mark, probe eligibility, accents). */
export function getMemorySourceView(
  memorySource: MemorySource,
  opts?: { onValidate?: () => void; hideValidate?: boolean },
): MemorySourceView {
  const isCurve = memorySource.kind === "learned_curve";
  const isFitProbe = memorySource.kind === "fit_probe";
  // EXACT is a promise about THIS CTX: a learned row measured somewhere else is INCOMPLETE.
  const isLearnedExact = memorySource.kind === "learned" && memorySource.exact !== false;
  const isExact = memorySource.exact !== false && !isCurve;
  const isIncomplete = isCurve || memorySource.exact === false;
  const idleStatus: MemorySourceView["idleStatus"] = isLearnedExact
    ? "EXACT"
    : isCurve
      ? "CURVE"
      : isExact
        ? "MEASURED"
        : "INCOMPLETE";

  return {
    kindLabel: kindDisplayLabel(memorySource.kind),
    accentTone: isFitProbe ? "probe" : "learned",
    isCurve,
    isFitProbe,
    isLearnedExact,
    isExact,
    isIncomplete,
    idleStatus,
    showStatus: Boolean(idleStatus),
    // Exact LEARNED is a quality mark, not a lock — border/offload points need a re-probe.
    canProbe: Boolean(opts?.onValidate) && !opts?.hideValidate,
  };
}

export interface MemorySourceNeedOverlayProps {
  memorySource: MemorySource;
  isValidating?: boolean;
  onValidate?: () => void;
  hideValidate?: boolean;
}

/**
 * Live cue on the NEED frame — perimeter rim only (no face veil).
 * RE-PROBE: chasing rim spark. CTX scrub: slow rim breathe.
 * Mount last so paint order owns stacking.
 */
export function MemorySourceNeedOverlay({
  memorySource,
  isValidating = false,
  onValidate,
  hideValidate = false,
}: MemorySourceNeedOverlayProps) {
  const view = getMemorySourceView(memorySource, { onValidate, hideValidate });
  const ctxDragging = useCtxSliderDragging();
  const scrubbing =
    ctxDragging && (view.isIncomplete || view.isFitProbe || view.isCurve);
  const probing = isValidating;
  const liveActive = probing || scrubbing;
  const mode: "full" | "scan" = probing ? "full" : "scan";
  const { rimRef, tickRef } = useNeedFrameLiveDrive(liveActive, mode);

  if (!liveActive) return null;

  return (
    <div
      className={`${styles.live} ${probing ? styles.liveFull : styles.liveScan}`}
      data-live-mode={mode}
      data-live="1"
      aria-hidden
    >
      <span ref={rimRef} className={styles.liveRim} />
      {mode === "full" ? <span ref={tickRef} className={styles.liveTick} /> : null}
    </div>
  );
}


export interface MemorySourceReprobeProps {
  memorySource: MemorySource;
  isValidating?: boolean;
  onValidate?: () => void;
  hideValidate?: boolean;
  className?: string;
}

export function MemorySourceReprobe({
  memorySource,
  isValidating = false,
  onValidate,
  hideValidate = false,
  className,
}: MemorySourceReprobeProps) {
  const view = getMemorySourceView(memorySource, { onValidate, hideValidate });
  if (!view.canProbe) return null;

  const wrap = className ? ` ${className}` : "";
  const fire = (e: { stopPropagation: () => void }) => {
    e.stopPropagation();
    onValidate?.();
  };

  return (
    <span className={`${styles.reprobePair}${wrap}`}>
      <button
        type="button"
        className={`${styles.reprobe} ${styles.reprobeHeader}`}
        data-probe-state={isValidating ? "probing" : "reprobe"}
        disabled={isValidating}
        onClick={fire}
        title="Full-need FIT at this CTX"
      >
        {isValidating ? "PROBING…" : "RE-PROBE"}
      </button>
    </span>
  );
}

export interface MemorySourceStatusMarkProps {
  memorySource: MemorySource;
  className?: string;
}

export function MemorySourceStatusMark({
  memorySource,
  className,
}: MemorySourceStatusMarkProps) {
  const view = getMemorySourceView(memorySource);
  if (!view.idleStatus) return null;

  return (
    <div
      className={`${styles.statusRow}${className ? ` ${className}` : ""}`}
      data-source-kind={memorySource.kind}
      data-has-status="1"
      data-precision={memorySource.confidence}
    >
      <div className={styles.statusStack}>
        <span
          className={`${styles.status} ${
            view.isExact ? styles.statusExact : styles.statusIncomplete
          }`}
          data-status={view.idleStatus}
          title={
            view.isLearnedExact
              ? "EXACT · 4/4 — launch measurement at this CTX"
              : view.isCurve
                ? "CURVE · 3/4 — between two LEARNED launches (~95%)"
                : view.isFitProbe
                  ? view.isExact
                    ? "MEASURED · 2/4 — FIT probe at this CTX"
                    : memorySource.state === "probe_curve"
                      || memorySource.state === "probe_anchored"
                      ? "INCOMPLETE · 1/4 — FIT probe line, not a launch"
                      : "INCOMPLETE · 1/4 — one probe, scaled by its measured KV"
                  : "INCOMPLETE · 1/4 — one launch, scaled by its measured KV"
          }
        >
          {view.idleStatus}
        </span>
        <span className={styles.precision} aria-label={`Precision ${memorySource.confidence} of 4`}>
          <span className={styles.precisionLabel}>precision</span>
          {[1, 2, 3, 4].map((n) => (
            <span
              key={n}
              className={`${styles.pip}${n <= memorySource.confidence ? ` ${styles.pipOn}` : ""}`}
            />
          ))}
        </span>
      </div>
    </div>
  );
}
/** MEMORY FORECAST SOURCE identity — lab + kind + pips; hover recap. */
export default function MemorySourcePanel({
  memorySource,
  launchSummary,
}: MemorySourcePanelProps) {

  const view = getMemorySourceView(memorySource);
  const recap = collectRecap(memorySource, view.kindLabel, launchSummary);
  const tipId = useId();
  const rootRef = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);

  const show = useCallback(() => setOpen(true), []);
  const hide = useCallback(() => setOpen(false), []);

  const accentClass =
    view.accentTone === "probe" ? styles.accentProbe : styles.accentLearned;

  return (
    <div
      ref={rootRef}
      className={styles.root}
      data-source-kind={memorySource.kind}
      data-source-exact={view.isExact ? "1" : "0"}
      data-source-layout="inline"
      data-tip-open={open ? "1" : undefined}
      onMouseEnter={show}
      onMouseLeave={hide}
      onFocus={show}
      onBlur={hide}
    >
      <div className={styles.head}>
        <div className={styles.line1}>
          <span className={styles.lab}>MEMORY FORECAST SOURCE</span>
          <span className={`${styles.kind} ${accentClass}`}>
            <span className={styles.kindLab}>
              {view.kindLabel}
            </span>
          </span>
        </div>
        <div className={styles.line2}>
          {memorySource.confidence <= 2 ? (
            <span className={styles.curveHint}>
              Do two LAUNCHES on any CTX to get best precision
            </span>
          ) : (
            <span className={`${styles.curveHint} ${styles.curveHintSlot}`} aria-hidden>
              Do two LAUNCHES on any CTX to get best precision
            </span>
          )}
        </div>
      </div>

      {open ? (
        <div
          id={tipId}
          className={styles.recap}
          role="tooltip"
          data-source-kind={memorySource.kind}
        >
          {recap.summary ? (
            <div className={styles.recapSummary}>{recap.summary}</div>
          ) : null}
          <div className={styles.recapRow}>
            <span className={styles.recapK}>SOURCE</span>
            <span className={`${styles.recapV} ${styles.recapVKind} ${accentClass}`}>
              {sourceRecapLabel(memorySource)}
            </span>
          </div>
          {recap.detail ? (
            <div className={styles.recapRow}>
              <span className={styles.recapK}>WHEN</span>
              <span className={styles.recapV}>{recap.detail}</span>
            </div>
          ) : null}
          {recap.breakdown ? (
            <div className={styles.recapBlock}>
              <span className={styles.recapK}>SPLIT</span>
              <span className={`${styles.recapV} ${styles.recapVMono}`}>{recap.breakdown}</span>
            </div>
          ) : null}
          {recap.secondary ? (
            <div className={styles.recapBlock}>
              <span className={styles.recapK}>HOST</span>
              <span className={`${styles.recapV} ${styles.recapVMono}`}>{recap.secondary}</span>
            </div>
          ) : null}
          {view.isIncomplete ? (
            <div className={styles.recapFoot}>
              prediction — RE-PROBE at this CTX to lock a measured point
            </div>
          ) : (
            <div className={styles.recapFoot}>hover recap · cockpit has the knobs</div>
          )}
        </div>
      ) : null}
    </div>
  );
}

