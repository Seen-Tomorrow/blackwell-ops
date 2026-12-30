import { useCallback, useEffect, useMemo, useState } from "react";
import type { SlotCtxInfo } from "../lib/types";
import {
  KEYS,
  loadFusionSlotTemplate,
  saveFusionSlotTemplate,
  subscribeStorage,
  type FusionSlotTemplate,
} from "../lib/storage";
import {
  buildSlotRenderModel,
  formatSlotHoverReadout,
  formatSlotSummaryReadout,
  formatTokenCount,
  fusionSlotColumnLayout,
} from "./slots/slotModel";
import SlotDieMatrix from "./slots/SlotDieMatrix";
import SlotSpectrumBank from "./slots/SlotSpectrumBank";
import SlotClassicBank from "./slots/SlotClassicBank";
import styles from "./slots/SlotBank.module.css";

export { formatTokenCount, fusionSlotColumnLayout };

interface SlotCtxBarsProps {
  slotCtx: SlotCtxInfo[];
  ctxTotal: number;
  ctxPerSlot: number;
  parallel: number;
  unifiedKv?: boolean;
  /** Slot index physically pinned to the BRAIN root orchestrator (0 = S1). */
  rootSlotIndex?: number;
}

const TEMPLATE_OPTIONS: ReadonlyArray<{
  id: FusionSlotTemplate;
  label: string;
  title: string;
}> = [
  { id: "die", label: "DIE", title: "Compute Die — balanced silicon core wafer (1–128 slots)" },
  { id: "spec", label: "SPEC", title: "VU Spectrum — tall equalizer channels (1–128 slots)" },
  { id: "bank", label: "BANK", title: "Classic Bank — labeled bars (1–32) and cluster banks (48–128)" },
];

function SlotCtxBars({
  slotCtx,
  ctxTotal,
  ctxPerSlot,
  parallel,
  unifiedKv,
  rootSlotIndex,
}: SlotCtxBarsProps) {
  const [template, setTemplate] = useState<FusionSlotTemplate>(() => loadFusionSlotTemplate());
  const [hoveredIdx, setHoveredIdx] = useState<number | null>(null);

  // Sync across dual panes when the user toggles template in either pane.
  useEffect(
    () => subscribeStorage(KEYS.fusionSlotTemplate, () => setTemplate(loadFusionSlotTemplate())),
    [],
  );

  const selectTemplate = useCallback((next: FusionSlotTemplate) => {
    setTemplate(next);
    setHoveredIdx(null);
    saveFusionSlotTemplate(next);
  }, []);

  const model = useMemo(
    () => buildSlotRenderModel(slotCtx, parallel, ctxPerSlot, ctxTotal, rootSlotIndex, unifiedKv),
    [slotCtx, parallel, ctxPerSlot, ctxTotal, rootSlotIndex, unifiedKv],
  );

  const { items, summary } = model;
  const bankLive = summary.activeCount > 0;
  const hoveredSlot =
    hoveredIdx != null && hoveredIdx >= 0 && hoveredIdx < items.length
      ? items[hoveredIdx]!
      : null;

  const footerText = hoveredSlot
    ? formatSlotHoverReadout(hoveredSlot)
    : formatSlotSummaryReadout(summary);

  return (
    <div
      className={`fusion-slot-bank flex w-full h-full min-h-0${bankLive ? " fusion-slot-bank--live" : ""}`}
    >
      <div className="fusion-slot-bank__well flex flex-col flex-1 min-w-0 h-full min-h-0">
        <div className="fusion-slot-bank__chrome flex items-center justify-between gap-1 flex-shrink-0">
          <div className={styles.headerLeft}>
            <span className="fusion-slot-bank__title">SLOTS</span>
            <div className={styles.modeToggle} role="group" aria-label="Slot visualizer mode">
              {TEMPLATE_OPTIONS.map((opt) => (
                <button
                  key={opt.id}
                  type="button"
                  onClick={() => selectTemplate(opt.id)}
                  title={opt.title}
                  aria-pressed={template === opt.id}
                  className={`${styles.modeBtn}${template === opt.id ? ` ${styles.modeBtnActive}` : ""}`}
                >
                  {opt.label}
                </button>
              ))}
            </div>
          </div>
          <span className="fusion-slot-bank__meta">
            ×{summary.total}
            {summary.perSlotBudget > 0 ? ` · ${formatTokenCount(summary.perSlotBudget)}` : ""}
            {summary.activeCount > 0 ? ` · ${summary.activeCount}↑` : ""}
          </span>
        </div>

        <div className="fusion-slot-bank__body flex flex-col flex-1 min-h-0 min-w-0">
          {template === "die" && (
            <SlotDieMatrix
              items={items}
              hoveredIdx={hoveredIdx}
              onHoverChange={setHoveredIdx}
            />
          )}
          {template === "spec" && (
            <SlotSpectrumBank
              items={items}
              hoveredIdx={hoveredIdx}
              onHoverChange={setHoveredIdx}
            />
          )}
          {template === "bank" && (
            <SlotClassicBank
              items={items}
              hoveredIdx={hoveredIdx}
              onHoverChange={setHoveredIdx}
            />
          )}
        </div>

        <div className={`${styles.footerRail}${hoveredSlot ? ` ${styles.footerRailHover}` : ""}`}>
          <span className={styles.footerText}>{footerText}</span>
          {summary.ppCount > 0 ? (
            <span className={styles.footerPpDot} aria-hidden />
          ) : summary.tgCount > 0 ? (
            <span className={styles.footerLiveDot} aria-hidden />
          ) : null}
        </div>
      </div>
    </div>
  );
}

export default SlotCtxBars;
