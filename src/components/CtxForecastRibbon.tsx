/**
 * DEV overlay under the CTX hero rail — forecast ribbon + LEARNED pips + hover.
 * Does not edit CustomSliderParam. Mount only from CockpitCtxStrip when DEV.
 */

import { useMemo, useRef, useState, type PointerEvent } from "react";
import {
  ribbonCssGradient,
  ribbonTooltip,
  sampleRibbonStops,
} from "./ctxForecastRibbonMath";
import styles from "./CtxForecastRibbon.module.css";

type CtxForecastRibbonPlace = "track" | "marks";

export type CtxForecastRibbonProps = {
  min: number;
  max: number;
  forecastCurve: Array<{ ctx: number; gb: number }>;
  forecastFreeGb: number;
  learnedMarks?: number[];
  ctxValues?: (string | number)[];
  /** track = fill the hero rail; marks = thin strip at tick bottoms. */
  place?: CtxForecastRibbonPlace;
  onHover?: (text: string | null) => void;
};

export default function CtxForecastRibbon({
  min,
  max,
  forecastCurve,
  forecastFreeGb,
  learnedMarks = [],
  ctxValues = [],
  place = "marks",
  onHover,
}: CtxForecastRibbonProps) {
  const [hover, setHover] = useState<{ pct: number; text: string } | null>(null);
  const rectRef = useRef<{ left: number; width: number } | null>(null);
  const lastHoverTextRef = useRef<string | null>(null);

  const stops = useMemo(
    () => sampleRibbonStops(min, max, forecastFreeGb, forecastCurve),
    [min, max, forecastFreeGb, forecastCurve],
  );
  const gradient = useMemo(() => ribbonCssGradient(stops), [stops]);


  if (stops.length < 2 || !(max > min)) return null;

  const onEnter = (e: PointerEvent<HTMLDivElement>) => {
    const rect = e.currentTarget.getBoundingClientRect();
    rectRef.current = rect.width > 0 ? { left: rect.left, width: rect.width } : null;
  };

  const onMove = (e: PointerEvent<HTMLDivElement>) => {
    const rect = rectRef.current ?? e.currentTarget.getBoundingClientRect();
    if (!(rect.width > 0)) return;
    const pct = Math.min(1, Math.max(0, (e.clientX - rect.left) / rect.width));
    const ctx = min + pct * (max - min);
    const nearest = stops.reduce((best, s) =>
      Math.abs(s.ctx - ctx) < Math.abs(best.ctx - ctx) ? s : best,
    );
    const text = ribbonTooltip(nearest.ctx, nearest.gb, forecastFreeGb, learnedMarks);
    if (place !== "track") {
      const pctRounded = Math.round(pct * 200) / 2;
      setHover((prev) =>
        prev && prev.pct === pctRounded && prev.text === text
          ? prev
          : { pct: pctRounded, text },
      );
    }
    if (lastHoverTextRef.current !== text) {
      lastHoverTextRef.current = text;
      onHover?.(text);
    }
  };

  return (
    <div
      className={`${styles.ribbon}${place === "marks" ? ` ${styles.ribbonMarks}` : ""}`}
      onPointerEnter={onEnter}
      onPointerMove={onMove}
      onPointerLeave={() => {
        rectRef.current = null;
        if (place !== "track") setHover(null);
        if (lastHoverTextRef.current !== null) {
          lastHoverTextRef.current = null;
          onHover?.(null);
        }
      }}
    >
      <div className={styles.rail} style={{ background: gradient }} />
      {hover && place !== "track" ? (
        <span className={styles.tip} style={{ left: `${hover.pct}%` }}>
          {hover.text}
        </span>
      ) : null}
    </div>
  );
}
