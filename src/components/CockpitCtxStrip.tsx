/**
 * CTX rail — one component, two placements (above-dock standalone vs in-cockpit).
 * Hero layout: full-flex track + footer readout (CTX · per-slot · chevrons) + legend.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import CustomSliderParam from "./CustomSliderParam";
import SegmentSwitch from "./SegmentSwitch";
import CtxForecastRibbon from "./CtxForecastRibbon";
import styles from "./CockpitCtxStrip.module.css";
import {
  clampSteppedValue,
  formatCtxChipLabel,
  parseSliderValues,
  interpolateGbAtCtx,
} from "../lib/sliderParamUtils";
import { isDevBuild } from "../lib/build";
import { ribbonTooltip } from "./ctxForecastRibbonMath";
import {
  cycleCtxLearnedMarkMode,
  loadCtxLearnedMarkMode,
  saveCtxLearnedMarkMode,
  type CtxLearnedMarkMode,
} from "../lib/storage";

function useCtxLearnedMarkMode(): {
  mode: CtxLearnedMarkMode;
  cycle: () => void;
} {
  const [mode, setMode] = useState<CtxLearnedMarkMode>(loadCtxLearnedMarkMode);
  const cycle = useCallback(() => {
    setMode((prev) => {
      const next = cycleCtxLearnedMarkMode(prev);
      saveCtxLearnedMarkMode(next);
      return next;
    });
  }, []);
  return { mode, cycle };
}

function CtxLearnedMarkToggle({
  mode,
  onCycle,
  visible,
}: {
  mode: CtxLearnedMarkMode;
  onCycle: () => void;
  visible: boolean;
}) {
  if (!visible) return null;
  const label = mode === "all" ? "ALL" : mode === "regular" ? "REG" : "OFF";
  return (
    <button
      type="button"
      className="full-auto-cockpit__ctx-marks-toggle font-mono"
      onClick={onCycle}
      title={
        mode === "all"
          ? "Learned marks: all (preset + custom). Click → regular presets only"
          : mode === "regular"
            ? "Learned marks: regular CTX presets only. Click → off"
            : "Learned marks off. Click → show all"
      }
    >
      {label}
    </button>
  );
}

export interface CockpitCtxStripProps {
  ctxValue?: number | string;
  ctxDefault?: number | string;
  ctxValues?: (string | number)[];
  ctxStep?: number;
  onCtxChange: (v: number) => void;
  ctxPerSlot?: number;
  ctxSlotCount?: number;
  className?: string;
  learnedMarks?: number[];
  forecastCurve?: Array<{ ctx: number; gb: number }>;
  forecastFreeGb?: number;
  /** Model's trained context window — printed on the scale, not as a mark. */
  trainedCtx?: number | null;
  onPruneCustom?: (ctxs: number[]) => void | Promise<number | void>;
  /** DEV: wipe every LEARNED point for the current model + kv/split, to restart a test. */
  onPruneConfig?: () => void | Promise<number | void>;
  standalone?: boolean;
  /** Unified KV toggle — one cache pool across slots. */
  kvUnified?: boolean;
  onToggleKvUnified?: () => void;
  /** FULL AUTO hero keeps KV policy out of the CTX bar. */
  hideKvControls?: boolean;
}

export default function CockpitCtxStrip({
  ctxValue,
  ctxDefault,
  ctxValues,
  ctxStep = 1024,
  onCtxChange,
  ctxPerSlot,
  ctxSlotCount = 1,
  className = "",
  learnedMarks,
  forecastCurve,
  forecastFreeGb,
  trainedCtx = null,
  onPruneCustom,
  onPruneConfig,
  standalone = true,
  kvUnified = true,
  onToggleKvUnified,
  hideKvControls = false,
}: CockpitCtxStripProps) {
  const { mode, cycle } = useCtxLearnedMarkMode();
  const [ribbonPlace, setRibbonPlace] = useState<"track" | "marks">("track");
  const [ribbonHover, setRibbonHover] = useState<string | null>(null);
  const [legendOpen, setLegendOpen] = useState(false);
  const [legendPos, setLegendPos] = useState<{ right: number; bottom: number } | null>(null);
  const legendBtnRef = useRef<HTMLButtonElement>(null);
  const legendPopRef = useRef<HTMLDivElement>(null);
  const hoverRectRef = useRef<{ left: number; width: number } | null>(null);

  useEffect(() => {
    if (!legendOpen) return;
    let rafId = 0;
    const syncPos = () => {
      const btn = legendBtnRef.current;
      if (!btn) return;
      const r = btn.getBoundingClientRect();
      const right = Math.max(8, window.innerWidth - r.right);
      const bottom = Math.max(8, window.innerHeight - r.top + 6);
      setLegendPos((prev) =>
        prev && prev.right === right && prev.bottom === bottom ? prev : { right, bottom },
      );
    };
    const scheduleSync = () => {
      if (rafId) return;
      rafId = requestAnimationFrame(() => {
        rafId = 0;
        syncPos();
      });
    };
    syncPos();
    const onPointerDown = (e: MouseEvent) => {
      const t = e.target as Node;
      if (legendBtnRef.current?.contains(t) || legendPopRef.current?.contains(t)) return;
      setLegendOpen(false);
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setLegendOpen(false);
    };
    window.addEventListener("resize", scheduleSync);
    window.addEventListener("scroll", scheduleSync, true);
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      if (rafId) cancelAnimationFrame(rafId);
      window.removeEventListener("resize", scheduleSync);
      window.removeEventListener("scroll", scheduleSync, true);
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [legendOpen]);
  const hasLearned = (learnedMarks?.length ?? 0) > 0;
  const customCtxs = useMemo(() => {
    const presets = new Set(parseSliderValues(ctxValues ?? []));
    return (learnedMarks ?? []).filter((m) => !presets.has(m));
  }, [ctxValues, learnedMarks]);
  const sliderRange = useMemo(() => {
    const nums = parseSliderValues(ctxValues ?? []);
    return {
      min: nums.length ? Math.min(...nums) : 2048,
      max: nums.length ? Math.max(...nums) : 524288,
    };
  }, [ctxValues]);
  const showRibbon =
    isDevBuild()
    && (forecastCurve?.length ?? 0) > 0
    && forecastFreeGb != null
    && forecastFreeGb > 0;
  const showMarks = showRibbon && ribbonPlace === "marks";

  const hasGhost =
    (forecastCurve?.length ?? 0) > 0 && forecastFreeGb != null && forecastFreeGb > 0;
  const hasTrained = trainedCtx != null && trainedCtx > 0;
  const legendIdle = !hasLearned && !hasGhost && !hasTrained;
  const ribbonProps = {
    min: sliderRange.min,
    max: sliderRange.max,
    forecastCurve: forecastCurve ?? [],
    forecastFreeGb: forecastFreeGb ?? 0,
    learnedMarks,
    ctxValues,
    onHover: setRibbonHover,
  };

  const ctxNumeric = useMemo(() => {
    if (typeof ctxValue === "number" && Number.isFinite(ctxValue)) return ctxValue;
    const n = parseInt(String(ctxValue ?? ""), 10);
    return Number.isFinite(n) ? n : sliderRange.min;
  }, [ctxValue, sliderRange.min]);

  const ctxLabel = Number.isFinite(ctxNumeric)
    ? formatCtxChipLabel(ctxNumeric)
    : String(ctxValue ?? "");

  const showPerSlot =
    ctxPerSlot != null && ctxPerSlot > 0 && ctxSlotCount != null && ctxSlotCount > 1;
  const perSlotLabel = showPerSlot ? formatCtxChipLabel(ctxPerSlot!) : "";
  const perSlotTitle = showPerSlot
    ? kvUnified
      ? `${ctxLabel} (${ctxNumeric}) ÷ ${ctxSlotCount} slots = ${perSlotLabel} avg/slot (unified pool — one active slot can use up to ${ctxLabel})`
      : `${ctxLabel} (${ctxNumeric}) ÷ ${ctxSlotCount} slots = ${perSlotLabel} per slot`
    : undefined;

  const nudgeCtx = useCallback(
    (dir: -1 | 1) => {
      onCtxChange(
        clampSteppedValue(
          ctxNumeric + dir * ctxStep,
          sliderRange.min,
          sliderRange.max,
          ctxStep,
        ),
      );
    },
    [onCtxChange, ctxNumeric, ctxStep, sliderRange.min, sliderRange.max],
  );

  return (
    <div
      className={`full-auto-cockpit__ctx-hero full-auto-cockpit__ctx-hero--has-footer${standalone ? " full-auto-cockpit__ctx-hero--standalone" : ""} ${className}`}
    >
      <div className="full-auto-cockpit__ctx-hero-main">
        <div className="full-auto-cockpit__ctx-slider min-w-0">
          <div
            className="full-auto-cockpit__ctx-slider-host"
            onPointerEnter={(e) => {
              if (!showRibbon || !forecastCurve || forecastFreeGb == null) return;
              const rect = e.currentTarget.getBoundingClientRect();
              hoverRectRef.current = rect.width > 0 ? { left: rect.left, width: rect.width } : null;
            }}
            onPointerMove={(e) => {
              if (!showRibbon || !forecastCurve || forecastFreeGb == null) return;
              const rect = hoverRectRef.current ?? e.currentTarget.getBoundingClientRect();
              if (!(rect.width > 0)) return;
              const pct = Math.min(1, Math.max(0, (e.clientX - rect.left) / rect.width));
              const ctx = sliderRange.min + pct * (sliderRange.max - sliderRange.min);
              const gb = interpolateGbAtCtx(forecastCurve, ctx);
              const next =
                gb == null ? null : ribbonTooltip(ctx, gb, forecastFreeGb, learnedMarks ?? []);
              setRibbonHover((prev) => (prev === next ? prev : next));
            }}
            onPointerLeave={() => {
              hoverRectRef.current = null;
              setRibbonHover((prev) => (prev === null ? prev : null));
            }}
          >
            <CustomSliderParam
              paramKey="ctx"
              currentValue={ctxValue}
              defaultValue={ctxDefault}
              onChange={onCtxChange}
              step={ctxStep}
              values={ctxValues}
              learnedMarks={learnedMarks}
              learnedMarkMode={mode}
              layout="hero"
              forecastCurve={forecastCurve}
              forecastFreeGb={forecastFreeGb}
              trainedCtx={trainedCtx}
              forecastRibbonOnTrack={ribbonPlace !== "marks"}
            />
          </div>
          {showMarks ? <CtxForecastRibbon {...ribbonProps} place="marks" /> : null}
        </div>
      </div>

      <div className="full-auto-cockpit__ctx-footer font-mono">
        {/* One grid cell for the left side: the footer is a 3-column grid, so the prune pair and
            the hover readout must share column 1 or every column shifts. */}
        <div className="full-auto-cockpit__ctx-footer-left">
        <span className="full-auto-cockpit__ctx-prune font-mono">
          {isDevBuild() && onPruneConfig && hasLearned ? (
            <button
              type="button"
              className="full-auto-cockpit__ctx-marks-toggle full-auto-cockpit__ctx-marks-toggle--prune font-mono"
              onClick={() => {
                void onPruneConfig();
              }}
              title="DEV: remove every LEARNED point for this model + kv/split/batch, so the current knob set starts clean"
            >
              PRUNE this cfg
            </button>
          ) : null}
          {onPruneCustom && customCtxs.length > 0 ? (
            <button
              type="button"
              className="full-auto-cockpit__ctx-marks-toggle full-auto-cockpit__ctx-marks-toggle--prune font-mono"
              onClick={() => {
                void onPruneCustom(customCtxs);
              }}
              title={`Remove ${customCtxs.length} custom LEARNED CTX mark${customCtxs.length === 1 ? "" : "s"} for this model + kv/spec/split (preset ticks stay)`}
            >
              PRUNE custom {customCtxs.length}
            </button>
          ) : null}
        </span>

        <span className="full-auto-cockpit__ctx-footer-hover font-mono">
          {ribbonHover || "\u00a0"}
        </span>
        </div>

        <div className="full-auto-cockpit__ctx-footer-readout" aria-label="Context length">
          <span className="full-auto-cockpit__ctx-value font-mono" title={`${ctxNumeric} tokens`}>
            {ctxLabel}
          </span>
          <span
            className={`full-auto-cockpit__ctx-slot-block${showPerSlot ? "" : " full-auto-cockpit__ctx-slot-block--empty"}`}
            title={perSlotTitle}
            aria-hidden={!showPerSlot || undefined}
          >
            <span className="full-auto-cockpit__ctx-sep font-mono" aria-hidden>
              |
            </span>
            <span className="full-auto-cockpit__ctx-per-slot font-mono">
              {showPerSlot ? `${perSlotLabel} / slot` : "\u00a0"}
            </span>
          </span>
          <span className="full-auto-cockpit__ctx-nudge" role="group" aria-label="Nudge context by 1K">
            <button
              type="button"
              className="full-auto-cockpit__ctx-chevron font-mono"
              onClick={() => nudgeCtx(-1)}
              disabled={ctxNumeric <= sliderRange.min}
              title={`−${formatCtxChipLabel(ctxStep)} (fine)`}
              aria-label={`Decrease context by ${ctxStep}`}
            >
              ‹
            </button>
            <button
              type="button"
              className="full-auto-cockpit__ctx-chevron font-mono"
              onClick={() => nudgeCtx(1)}
              disabled={ctxNumeric >= sliderRange.max}
              title={`+${formatCtxChipLabel(ctxStep)} (fine)`}
              aria-label={`Increase context by ${ctxStep}`}
            >
              ›
            </button>
          </span>
        </div>

        <span className="full-auto-cockpit__ctx-footer-right">
          {onToggleKvUnified && !hideKvControls ? (
            <span className="full-auto-cockpit__ctx-kv-unit">
              <span className="full-auto-cockpit__ctx-kv-label">KV</span>
              <SegmentSwitch
                ariaLabel="KV cache mode"
                title={
                  kvUnified
                    ? "Unified KV — one cache pool shared by all slots"
                    : "Per-slot KV — each slot gets ctx ÷ parallel"
                }
                options={[
                  { id: "unified", label: "UNIFIED" },
                  { id: "slot", label: "SLOT" },
                ]}
                selectedId={kvUnified ? "unified" : "slot"}
                onSelect={(id) => {
                  const nextUnified = id === "unified";
                  if (nextUnified !== kvUnified) onToggleKvUnified();
                }}
                size="compact"
                tone="accent"
                className="segment-switch--gpu-bezel segment-switch--cockpit-flag"
              />
            </span>
          ) : null}
          <span
            className={`full-auto-cockpit__ctx-footer-actions${legendIdle && !showRibbon ? " full-auto-cockpit__ctx-footer-actions--idle" : ""}`}
          >
            {showRibbon ? (
              <button
                type="button"
                className="full-auto-cockpit__ctx-marks-toggle font-mono"
                onClick={() => {
                  setRibbonPlace((p) => (p === "track" ? "marks" : "track"));
                }}
                title="DEV ribbon: over track or under marks"
              >
                {ribbonPlace === "track" ? "RIBBON TRACK" : "RIBBON MARKS"}
              </button>
            ) : null}
            {hasLearned ? (
              <>
                <CtxLearnedMarkToggle mode={mode} onCycle={cycle} visible />
              </>
            ) : (
              <span className="full-auto-cockpit__ctx-marks-toggle full-auto-cockpit__ctx-marks-toggle--slot" aria-hidden>
                ALL
              </span>
            )}
          </span>
          {!legendIdle ? (
            <span className={styles.legendWrap}>
              <button
                ref={legendBtnRef}
                type="button"
                className="full-auto-cockpit__ctx-marks-toggle font-mono"
                aria-label="CTX scale legend"
                aria-expanded={legendOpen}
                aria-haspopup="dialog"
                onClick={() => setLegendOpen((v) => !v)}
              >
                ?
              </button>
              {legendOpen && legendPos
                ? createPortal(
                    <div
                      ref={legendPopRef}
                      className={`${styles.legendPopover} font-mono`}
                      style={{ right: `${legendPos.right}px`, bottom: `${legendPos.bottom}px` }}
                      role="dialog"
                      aria-label="CTX scale legend"
                    >
                      {hasLearned ? (
                        <>
                          <div className={styles.legendRow}>
                            <span className={`${styles.swatch} ${styles.swatchLearned}`} aria-hidden />
                            <span className={styles.legendText}>LEARNED</span>
                            <span className={styles.legendHint}>preset launch · snap</span>
                          </div>
                          <div className={styles.legendRow}>
                            <span className={`${styles.swatch} ${styles.swatchCustom}`} aria-hidden />
                            <span className={styles.legendText}>CUSTOM</span>
                            <span className={styles.legendHint}>custom launch · snap</span>
                          </div>
                        </>
                      ) : null}
                      {hasTrained ? (
                        <div className={styles.legendRow}>
                          <span className={styles.swatchTrained} aria-hidden>T</span>
                          <span className={styles.legendText}>TRAINED</span>
                          <span className={styles.legendHint}>model context window</span>
                        </div>
                      ) : null}
                      {hasGhost ? (
                        <div className={styles.legendRow}>
                          <span className={`${styles.swatch} ${styles.swatchLimit}`} aria-hidden />
                          <span className={styles.legendText}>VRAM LIMIT</span>
                          <span className={styles.legendHint}>fits in free pool</span>
                        </div>
                      ) : null}
                    </div>,
                    document.body,
                  )
                : null}
            </span>
          ) : null}
        </span>
      </div>
    </div>
  );
}
