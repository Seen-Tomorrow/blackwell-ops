/**
 * CockpitSlider — discrete option slider for the Full Auto cockpit rows.
 * Similar to the CTX slider but with labeled marks as choices.
 */

import React, { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import styles from "./CockpitSlider.module.css";

const THUMB_WIDTH = 16;
/** Rail weight — same 8px channel the dual-thumb BATCH rail uses. */
const TRACK_HEIGHT = 8;
/** Option ticks are tall bars, not nubs: the BATCH mark grammar, shared by all four. */
const MARK_HEIGHT = 14;
/** Value strip sits this far above the track top (2px higher than the nub era). */
const ABOVE_LABEL_OFFSET = 13;
const TRACK_AREA_BASE = 32;
const TRACK_AREA_WITH_ABOVE = 46;

interface CockpitSliderOption {
  id: string;
  label: string;
  blurb?: string;
  disabled?: boolean;
  /** Strikethrough label (e.g. multi-agent locked while MTP is on). */
  strike?: boolean;
  /**
   * Accent when available — NGRAM=cyan, MTP=green, DFlash=violet.
   * Unavailable options stay monochrome like Agents / Memory.
   */
  badgeColor?: "cyan" | "green" | "violet";
  emphasize?: boolean;
  /** Tiny status above the mark (e.g. "draft ready"). */
  aboveLabel?: string;
  /** `aboveLabel` is a literal value (kv_quant, …), not a word: keep its case. */
  aboveRaw?: boolean;
  /** User-added / non-preset factory value — slightly different mark style. */
  custom?: boolean;
}

interface CockpitSliderProps {
  options: CockpitSliderOption[];
  value: string;
  onChange: (value: string) => void;
  label: string;
  /** Optional right-side badge showing the value (e.g. "x8"). */
  valueBadge?: string;
  /** Reserved width for the badge (prevents layout shift). */
  badgeWidth?: string;
  /** Use hero-style badge (larger, CTX hero formatting). */
  heroBadge?: boolean;
  /**
   * Put the label in the cell's top-left corner instead of a left gutter, so every
   * cell in the cockpit grid starts its track at the same x. The 46px band is then
   * always reserved (above-mark values sit below the corner label) and all four
   * cells keep one height.
   */
  cornerLabel?: boolean;
  /** Center the track inside a cockpit grid cell with equal horizontal inset. */
  insetTrack?: boolean;
  /**
   * Tiny control pinned under one option mark (e.g. DFlash2 draft sampling).
   * It is positioned with the same mark geometry, so it stays centered under
   * the option as the track resizes.
   */
  subControl?: { optionId: string; content: React.ReactNode };
  className?: string;
}

function useTrackWidth() {
  const [trackWidthPx, setTrackWidthPx] = useState(0);
  const observerRef = useRef<ResizeObserver | null>(null);

  const trackRef = useCallback((node: HTMLDivElement | null) => {
    observerRef.current?.disconnect();
    observerRef.current = null;

    if (!node) return;

    const measure = () => {
      const width = node.getBoundingClientRect().width;
      if (width > 0) setTrackWidthPx(width);
    };

    measure();
    const ro = new ResizeObserver(() => measure());
    ro.observe(node);
    observerRef.current = ro;
  }, []);

  useLayoutEffect(() => {
    return () => {
      observerRef.current?.disconnect();
      observerRef.current = null;
    };
  }, []);

  return { trackRef, trackWidthPx };
}

/** Position a thumb at the given index in a list of options. */
function thumbPercent(idx: number, count: number, trackWidthPx: number): number {
  if (count <= 1 || trackWidthPx <= 0) return 0;
  const ratio = idx / (count - 1);
  const centerPx = THUMB_WIDTH / 2 + ratio * (trackWidthPx - THUMB_WIDTH);
  return (centerPx / trackWidthPx) * 100;
}

/** Map client X to the nearest option index. */
function indexFromClientX(
  clientX: number,
  trackLeft: number,
  trackWidth: number,
  count: number,
): number {
  if (trackWidth <= THUMB_WIDTH) return 0;
  const ratio = (clientX - trackLeft - THUMB_WIDTH / 2) / (trackWidth - THUMB_WIDTH);
  const clamped = Math.max(0, Math.min(1, ratio));
  return Math.round(clamped * (count - 1));
}

export default function CockpitSlider({
  options,
  value,
  onChange,
  label,
  valueBadge,
  badgeWidth = "3rem",
  heroBadge = false,
  cornerLabel = false,
  insetTrack = false,
  subControl,
  className = "",
}: CockpitSliderProps) {
  const { trackRef, trackWidthPx } = useTrackWidth();
  const [dragging, setDragging] = useState(false);
  const dragRef = useRef(false);
  const dragRectRef = useRef<{ left: number; width: number } | null>(null);

  const hasAbove = options.some((o) => Boolean(o.aboveLabel));
  // The corner label shares the top strip with the above-mark values, so that strip
  // is reserved even when no option publishes one.
  const reserveAbove = hasAbove || cornerLabel;
  const subControlIdx = subControl
    ? options.findIndex((option) => option.id === subControl.optionId)
    : -1;
  const hasSubControl = subControlIdx >= 0;
  const baseTrackAreaH = reserveAbove ? TRACK_AREA_WITH_ABOVE : TRACK_AREA_BASE;
  const trackAreaH = baseTrackAreaH + (hasSubControl ? 22 : 0);
  const trackTop = (baseTrackAreaH - TRACK_HEIGHT) / 2 + (reserveAbove ? 4 : 0);

  const selectedIdx = Math.max(0, options.findIndex((o) => o.id === value));

  const commitIndex = useCallback(
    (idx: number) => {
      const safe = Math.max(0, Math.min(options.length - 1, idx));
      const opt = options[safe];
      if (opt && !opt.disabled && opt.id !== value) onChange(opt.id);
    },
    [options, onChange, value],
  );

  const updateFromClientX = useCallback(
    (clientX: number, trackEl: HTMLDivElement) => {
      const rect = dragRectRef.current ?? trackEl.getBoundingClientRect();
      commitIndex(indexFromClientX(clientX, rect.left, rect.width, options.length));
    },
    [commitIndex, options.length],
  );

  const handleTrackPointerDown = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      if ((e.target as HTMLElement).closest("[data-cockpit-mark]")) return;
      const rect = e.currentTarget.getBoundingClientRect();
      dragRectRef.current = rect.width > 0 ? { left: rect.left, width: rect.width } : null;
      dragRef.current = true;
      setDragging(true);
      e.currentTarget.setPointerCapture(e.pointerId);
      updateFromClientX(e.clientX, e.currentTarget);
    },
    [updateFromClientX],
  );

  const handleTrackPointerMove = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      if (!dragRef.current) return;
      updateFromClientX(e.clientX, e.currentTarget);
    },
    [updateFromClientX],
  );

  const endDrag = useCallback((e: React.PointerEvent<HTMLDivElement>) => {
    if (!dragRef.current) return;
    dragRef.current = false;
    dragRectRef.current = null;
    setDragging(false);
    if (e.currentTarget.hasPointerCapture(e.pointerId)) {
      e.currentTarget.releasePointerCapture(e.pointerId);
    }
  }, []);

  useEffect(() => {
    const stop = () => {
      dragRef.current = false;
      dragRectRef.current = null;
      setDragging(false);
    };
    window.addEventListener("pointerup", stop);
    window.addEventListener("pointercancel", stop);
    return () => {
      window.removeEventListener("pointerup", stop);
      window.removeEventListener("pointercancel", stop);
    };
  }, []);

  const thumbPct = thumbPercent(selectedIdx, options.length, trackWidthPx);

  return (
    <div className={`${styles.row}${className ? ` ${className}` : ""}`}>
      {cornerLabel || !label ? null : (
        <span className={styles.rowLabel}>
          {label}
        </span>
      )}
      <div className={styles.body}>
        {cornerLabel ? (
          <span className={styles.cornerLabel}>{label}</span>
        ) : null}
        <div
          ref={trackRef}
          className={`${styles.trackHost}${insetTrack ? ` ${styles.trackHostInset}` : ""}`}
          style={{ height: `${trackAreaH}px` }}
          onPointerDown={handleTrackPointerDown}
          onPointerMove={handleTrackPointerMove}
          onPointerUp={endDrag}
          onPointerCancel={endDrag}
        >
          {/* Track line + the filled run up to the thumb — the BATCH rail/band pair,
              monochrome. The batch keeps its colour because it carries two thumbs. */}
          <div
            className={styles.track}
            style={{ top: `${trackTop}px`, height: `${TRACK_HEIGHT}px` }}
          />
          <div
            className={styles.fill}
            style={{
              top: `${trackTop}px`,
              height: `${TRACK_HEIGHT}px`,
              width: `${thumbPct}%`,
            }}
            aria-hidden
          />

          {/* Option marks — always visible */}
          {options.map((opt, idx) => {
            const pct = trackWidthPx > 0 ? thumbPercent(idx, options.length, trackWidthPx) : 0;
            const isSelected = idx === selectedIdx;
            const emphasize = Boolean(opt.emphasize && opt.badgeColor && !opt.disabled);
            const markColorClass =
              opt.badgeColor === "cyan"
                ? styles.markCyan
                : opt.badgeColor === "green"
                  ? styles.markGreen
                  : opt.badgeColor === "violet"
                    ? styles.markViolet
                    : "";
            const labelColorClass =
              opt.badgeColor === "cyan"
                ? styles.markLabelCyan
                : opt.badgeColor === "green"
                  ? styles.markLabelGreen
                  : opt.badgeColor === "violet"
                    ? styles.markLabelViolet
                    : "";
            return (
              <div
                key={opt.id}
                data-cockpit-mark
                className={`${styles.markWrap}${
                  opt.disabled ? ` ${styles.markWrapDisabled}` : ""
                }${opt.strike ? ` ${styles.markWrapStrike}` : ""}${
                  opt.custom ? ` ${styles.markWrapCustom}` : ""
                }`}
                style={{
                  left: `${pct}%`,
                  visibility: trackWidthPx > 0 ? "visible" : "hidden",
                }}
                onPointerDown={(e) => e.stopPropagation()}
                onClick={() => commitIndex(idx)}
                title={opt.blurb || opt.label}
                role="button"
                aria-label={`Select ${opt.label}`}
                aria-disabled={opt.disabled || undefined}
                tabIndex={opt.disabled ? -1 : 0}
              >
                {opt.aboveLabel ? (
                  <span
                    className={`${styles.aboveLabel}${
                      isSelected ? ` ${styles.aboveLabelSelected}` : ""
                    }${opt.aboveRaw ? ` ${styles.aboveLabelRaw}` : ""}`}
                    style={{ top: `${Math.max(0, trackTop - ABOVE_LABEL_OFFSET)}px` }}
                  >
                    {opt.aboveLabel}
                  </span>
                ) : null}
                <span
                  aria-hidden
                  className={`${styles.mark}${
                    isSelected ? ` ${styles.markSelected}` : ""
                  }${
                    emphasize && markColorClass
                      ? ` ${markColorClass}${isSelected ? "" : ` ${styles.markTint}`}`
                      : ""
                  }`}
                  style={{
                    top: `${trackTop + TRACK_HEIGHT / 2 - MARK_HEIGHT / 2}px`,
                    height: `${MARK_HEIGHT}px`,
                  }}
                />
                {opt.label ? (
                <span
                  className={`${styles.markLabel}${
                    isSelected ? ` ${styles.markLabelSelected}` : ""
                  }${emphasize && labelColorClass ? ` ${labelColorClass}` : ""}${
                    opt.disabled ? ` ${styles.markLabelMuted}` : ""
                  }${opt.strike ? ` ${styles.markLabelStrike}` : ""}${
                    opt.custom ? ` ${styles.markLabelCustom}` : ""
                  }`}
                  style={{ top: `${trackTop + TRACK_HEIGHT + 4}px` }}
                >
                  {opt.custom ? `·${opt.label}` : opt.label}
                </span>
                ) : null}
              </div>
            );
          })}

          {/* Thumb */}
          <div
            className={`${styles.thumb}${dragging ? ` ${styles.thumbDragging}` : ""}`}
            style={{
              top: `${trackTop + TRACK_HEIGHT / 2}px`,
              left: `${thumbPct}%`,
              width: `${THUMB_WIDTH}px`,
              height: `${THUMB_WIDTH}px`,
              transform: "translate(-50%, -50%)",
              visibility: trackWidthPx > 0 ? "visible" : "hidden",
            }}
            aria-hidden
          />

          {hasSubControl && subControl ? (
            <div
              className={styles.subcontrol}
              style={{
                left: `${trackWidthPx > 0 ? thumbPercent(subControlIdx, options.length, trackWidthPx) : 0}%`,
                top: `${baseTrackAreaH + 4}px`,
              }}
              onPointerDown={(e) => e.stopPropagation()}
            >
              {subControl.content}
            </div>
          ) : null}
        </div>

        {/* Value badge — only rendered when there is one. */}
        {valueBadge ? (
          <div
            className={styles.badgeWrap}
            style={{ paddingLeft: heroBadge ? "2ch" : "0.4rem", minWidth: badgeWidth }}
          >
            <span className={`${styles.badge}${heroBadge ? ` ${styles.badgeHero}` : ""}`}>
              {valueBadge}
            </span>
          </div>
        ) : null}
      </div>
    </div>
  );
}
