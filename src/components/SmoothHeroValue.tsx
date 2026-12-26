import { memo, useEffect, useLayoutEffect, useRef } from "react";
import { stepSmoothScalar } from "../lib/smoothScalar";
import { subscribeUiTicker } from "../lib/uiTicker";

interface SmoothHeroValueProps {
  /** Authoritative numeric target, or null when inactive/suppressed (renders `fallback`). */
  value: number | null;
  /** Referentially stable formatter (e.g. module-level function) for the animated number. */
  format: (v: number) => string;
  /** Snap tolerance (< half of formatted display step, e.g. 0.04 for 1dp, 0.4 for int). */
  snapEps: number;
  /** Exponential glide time constant in milliseconds. */
  tauMs?: number;
  /** Change to snap immediately instead of gliding across engines/slots (e.g. engine port). */
  resetKey?: string | number;
  className?: string;
  fallback?: string;
}

interface AnimState {
  displayed: number | null;
  target: number | null;
  resetKey: string | number | undefined;
  lastText: string;
  lastFrameMs: number;
  unsub: (() => void) | null;
  format: (v: number) => string;
  snapEps: number;
  tauMs: number;
}

/**
 * VSync-locked 30 Hz exponentially-smoothed numeric readout with zero per-frame React renders.
 *
 * Writes directly to the leaf `<span>`'s `textContent` on the shared `uiTicker` clock and
 * unsubscribes as soon as the readout snaps onto the exact authoritative target. First reading
 * after idle (`null`) or an engine/port switch (`resetKey`) appears immediately without
 * ramping up from zero.
 */
const SmoothHeroValue = memo(function SmoothHeroValue({
  value,
  format,
  snapEps,
  tauMs = 100,
  resetKey,
  className,
  fallback = "--",
}: SmoothHeroValueProps) {
  const spanRef = useRef<HTMLSpanElement | null>(null);
  const animRef = useRef<AnimState>({
    displayed: null,
    target: null,
    resetKey,
    lastText: "",
    lastFrameMs: 0,
    unsub: null,
    format,
    snapEps,
    tauMs,
  });

  useEffect(() => {
    const anim = animRef.current;
    return () => {
      if (anim.unsub) {
        anim.unsub();
        anim.unsub = null;
      }
    };
  }, []);

  useLayoutEffect(() => {
    const anim = animRef.current;
    anim.format = format;
    anim.snapEps = snapEps;
    anim.tauMs = tauMs;

    const writeText = (text: string) => {
      const el = spanRef.current;
      if (!el) return;
      if (text !== anim.lastText || el.textContent === "") {
        el.textContent = text;
        anim.lastText = text;
      }
    };

    const stopTick = () => {
      if (anim.unsub) {
        anim.unsub();
        anim.unsub = null;
      }
    };

    const validValue =
      value != null && Number.isFinite(value) && value > 0 ? value : null;
    const keyChanged = anim.resetKey !== resetKey;
    anim.resetKey = resetKey;

    if (validValue == null) {
      stopTick();
      anim.displayed = null;
      anim.target = null;
      writeText(fallback);
      return;
    }

    if (keyChanged || anim.displayed == null) {
      stopTick();
      anim.displayed = validValue;
      anim.target = validValue;
      writeText(format(validValue));
      return;
    }

    anim.target = validValue;
    if (Math.abs(validValue - anim.displayed) <= snapEps) {
      stopTick();
      anim.displayed = validValue;
      writeText(format(validValue));
      return;
    }

    if (!anim.unsub) {
      anim.lastFrameMs = performance.now();
      anim.unsub = subscribeUiTicker((nowMs) => {
        if (anim.displayed == null || anim.target == null) {
          stopTick();
          return;
        }
        const dt = Math.max(0, nowMs - anim.lastFrameMs);
        anim.lastFrameMs = nowMs;
        const step = stepSmoothScalar(
          anim.displayed,
          anim.target,
          dt,
          anim.tauMs,
          anim.snapEps,
        );
        anim.displayed = step.value;
        writeText(anim.format(step.value));
        if (step.settled) {
          stopTick();
        }
      });
    }
  }, [value, format, snapEps, tauMs, resetKey, fallback]);

  return <span ref={spanRef} className={className} />;
});

export default SmoothHeroValue;
