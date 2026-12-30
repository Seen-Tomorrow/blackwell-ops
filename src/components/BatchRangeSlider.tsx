/**
 * Batch / uBatch — one dual-thumb slider, one shared log scale.
 *
 * Left thumb = UB (micro-batch), right thumb = B (batch). The band between
 * them is the batch window. LATENCY / FAST / MAX marks snap both thumbs to a
 * known pair; FAST is the template default. Colors follow the CTX slider
 * language: electric blue → accent → amber.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { UserEditedTemplateParam } from "../lib/types";
import {
  THROUGHPUT_STOPS,
  defaultValueOf,
  detectThroughput,
  formatParamValue,
  pickPercent,
  sortedParamValues,
  throughputDefs,
} from "../lib/engineSurfaces";
import styles from "./BatchRangeSlider.module.css";

interface BatchRangeSliderProps {
  defs: UserEditedTemplateParam[];
  config: Record<string, unknown>;
  onChange: (key: string, value: string | number) => void;
  variant?: "panel" | "grid";
}

type ThumbId = "batch" | "ubatch";

/** Half a thumb, in px — the same inset `CockpitSlider` applies to its marks, so a stop
 *  at 0 or 100% still clears the rail ends and the batch rail can span the whole cell. */
const STOP_PAD = 8;

/** Map a 0..1 rail ratio to a stop position with the thumb pad folded in. */
function stopLeft(ratio: number): string {
  return `calc(${STOP_PAD}px + ${ratio} * (100% - ${STOP_PAD * 2}px))`;
}

export default function BatchRangeSlider({
  defs,
  config,
  onChange,
  variant = "panel",
}: BatchRangeSliderProps) {
  const trackRef = useRef<HTMLDivElement>(null);
  const dragRef = useRef<ThumbId | null>(null);
  const dragRectRef = useRef<{ left: number; width: number } | null>(null);
  const [dragging, setDragging] = useState<ThumbId | null>(null);

  const throughput = throughputDefs(defs);
  const batchDef = defs.find((def) => def.key === "batch");
  const ubatchDef = defs.find((def) => def.key === "ubatch");

  const batchValues = useMemo(
    () => (batchDef ? sortedParamValues(batchDef).map(Number).filter(Number.isFinite) : []),
    [batchDef],
  );
  const ubatchValues = useMemo(
    () => (ubatchDef ? sortedParamValues(ubatchDef).map(Number).filter(Number.isFinite) : []),
    [ubatchDef],
  );

  const batch = Number(config.batch ?? (batchDef ? defaultValueOf(batchDef) : 0));
  const ubatch = Number(config.ubatch ?? (ubatchDef ? defaultValueOf(ubatchDef) : 0));

  const { min, max } = useMemo(() => {
    const ubMin = ubatchValues.length ? Math.min(...ubatchValues) : 64;
    const bMax = batchValues.length ? Math.max(...batchValues) : 32768;
    const lo = Math.max(1, Math.min(ubMin, batchValues[0] ?? ubMin));
    return { min: lo, max: Math.max(lo + 1, bMax) };
  }, [batchValues, ubatchValues]);

  const ratioOf = useCallback(
    (value: number) => {
      const lo = Math.log2(min);
      const hi = Math.log2(max);
      const ratio = (Math.log2(Math.max(min, value)) - lo) / (hi - lo);
      return Math.min(1, Math.max(0, ratio));
    },
    [min, max],
  );

  const nearest = useCallback(
    (ratio: number, values: number[]) => {
      let best = values[0] ?? min;
      let bestDist = Number.POSITIVE_INFINITY;
      for (const value of values) {
        const dist = Math.abs(ratioOf(value) - ratio);
        if (dist < bestDist) {
          bestDist = dist;
          best = value;
        }
      }
      return best;
    },
    [ratioOf, min],
  );

  const presets = useMemo(() => {
    if (!batchDef || !ubatchDef) return [];
    return THROUGHPUT_STOPS.map((stop) => {
      const batchValue = stop.defaults
        ? Number(defaultValueOf(batchDef))
        : Number(pickPercent(batchDef, stop.batch ?? 0));
      const ubatchValue = stop.defaults
        ? Number(defaultValueOf(ubatchDef))
        : Number(pickPercent(ubatchDef, stop.ubatch ?? 0));
      return { ...stop, batchValue, ubatchValue };
    }).filter(
      (preset) => Number.isFinite(preset.batchValue) && Number.isFinite(preset.ubatchValue),
    );
  }, [batchDef, ubatchDef]);

  const active = detectThroughput(throughput, config);

  const ratioFromClientX = useCallback((clientX: number) => {
    const cached = dragRectRef.current;
    if (cached && cached.width > 0) {
      return Math.min(1, Math.max(0, (clientX - cached.left) / cached.width));
    }
    const el = trackRef.current;
    if (!el) return 0;
    const rect = el.getBoundingClientRect();
    if (rect.width <= 0) return 0;
    return Math.min(1, Math.max(0, (clientX - rect.left) / rect.width));
  }, []);

  const startDrag = useCallback((kind: ThumbId, e: React.PointerEvent<HTMLButtonElement>) => {
    e.preventDefault();
    e.stopPropagation();
    const el = trackRef.current;
    if (el) {
      const rect = el.getBoundingClientRect();
      dragRectRef.current = rect.width > 0 ? { left: rect.left, width: rect.width } : null;
      el.setPointerCapture(e.pointerId);
    }
    dragRef.current = kind;
    setDragging(kind);
  }, []);

  const moveDrag = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      const kind = dragRef.current;
      if (!kind) return;
      const ratio = ratioFromClientX(e.clientX);
      if (kind === "batch") {
        const next = nearest(ratio, batchValues);
        const floor = batchValues.find((value) => value >= ubatch)
          ?? batchValues[batchValues.length - 1]
          ?? next;
        const clamped = Math.max(next, floor);
        if (clamped !== batch) onChange("batch", clamped);
      } else {
        const next = nearest(ratio, ubatchValues);
        let ceiling = ubatchValues[0] ?? next;
        for (const value of ubatchValues) {
          if (value <= batch) ceiling = value;
        }
        const clamped = Math.min(next, ceiling);
        if (clamped !== ubatch) onChange("ubatch", clamped);
      }
    },
    [ratioFromClientX, nearest, batchValues, ubatchValues, batch, ubatch, onChange],
  );

  const endDrag = useCallback((e: React.PointerEvent<HTMLDivElement>) => {
    if (!dragRef.current) return;
    dragRef.current = null;
    dragRectRef.current = null;
    setDragging(null);
    const el = trackRef.current;
    if (el?.hasPointerCapture(e.pointerId)) el.releasePointerCapture(e.pointerId);
  }, []);

  useEffect(() => {
    const stop = () => {
      dragRef.current = null;
      dragRectRef.current = null;
      setDragging(null);
    };
    window.addEventListener("pointerup", stop);
    window.addEventListener("pointercancel", stop);
    return () => {
      window.removeEventListener("pointerup", stop);
      window.removeEventListener("pointercancel", stop);
    };
  }, []);

  if (!batchDef || !ubatchDef || batchValues.length === 0 || ubatchValues.length === 0) {
    return null;
  }

  const ubRatio = ratioOf(ubatch);
  const batchRatio = ratioOf(batch);
  const ubPct = ubRatio * 100;
  const batchPct = batchRatio * 100;
  const collide = Math.abs(batchPct - ubPct) < 4;

  return (
    <div className={variant === "grid" ? styles.grid : styles.panel}>
      <span className="cockpit-slider-corner-label font-mono">BATCH // UBATCH</span>
      <div className={styles.stage}>
        <div
          className={`${styles.track}${variant === "grid" ? ` ${styles.trackGrid}` : ""}`}
          ref={trackRef}
          onPointerMove={moveDrag}
          onPointerUp={endDrag}
          onPointerCancel={endDrag}
        >
          <div className={styles.rail} aria-hidden />
          <div
            className={styles.band}
            style={{
              left: stopLeft(ubRatio),
              width: `calc(${Math.max(0, batchRatio - ubRatio)} * (100% - ${STOP_PAD * 2}px))`,
            }}
            aria-hidden
          />
          {presets.map((preset) => {
            const ratio = ratioOf(preset.batchValue);
            const isActive = active === preset.id;
            const markToneClass =
              preset.id === "latency"
                ? styles.markLatency
                : preset.id === "balance"
                  ? styles.markBalance
                  : preset.id === "speed"
                    ? styles.markSpeed
                    : "";
            return (
              <button
                key={preset.id}
                type="button"
                className={styles.markWrap}
                style={{ left: stopLeft(ratio) }}
                onClick={() => {
                  onChange("batch", preset.batchValue);
                  onChange("ubatch", preset.ubatchValue);
                }}
                title={preset.blurb}
                aria-label={`Set ${preset.label} batch`}
              >
                <span
                  className={`${styles.mark}${markToneClass ? ` ${markToneClass}` : ""}${
                    isActive ? ` ${styles.markActive}` : ""
                  }`}
                  aria-hidden
                />
                <span
                  className={`${styles.markLabel}${
                    isActive ? ` ${styles.markLabelActive}` : ""
                  }`}
                >
                  {preset.label}
                </span>
              </button>
            );
          })}
          {/* Each thumb carries its own resolved value above it — same above-mark
              grammar as the discrete cockpit sliders, so the readout lives with the
              control instead of in the header. */}
          <div
            className={`${styles.stop} ${styles.stopUb}${
              collide ? ` ${styles.stopCollide}` : ""
            }`}
            style={{ left: stopLeft(ubRatio) }}
          >
            <span className={`${styles.value} ${styles.valueUb}`}>
              {formatParamValue(ubatch)}
            </span>
            <button
              type="button"
              className={`${styles.thumb} ${styles.thumbUb}${
                dragging === "ubatch" ? ` ${styles.thumbDragging}` : ""
              }`}
              onPointerDown={(e) => startDrag("ubatch", e)}
              title={`uBatch ${ubatch}`}
              aria-label="uBatch"
            >
              UB
            </button>
          </div>
          <div
            className={`${styles.stop} ${styles.stopB}${
              collide ? ` ${styles.stopCollide}` : ""
            }`}
            style={{ left: stopLeft(batchRatio) }}
          >
            <span className={`${styles.value} ${styles.valueB}`}>
              {formatParamValue(batch)}
            </span>
            <button
              type="button"
              className={`${styles.thumb} ${styles.thumbB}${
                dragging === "batch" ? ` ${styles.thumbDragging}` : ""
              }`}
              onPointerDown={(e) => startDrag("batch", e)}
              title={`Batch ${batch}`}
              aria-label="Batch"
            >
              B
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
