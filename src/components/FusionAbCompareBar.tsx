/**
 * Center A/B comparison strip mounted on the seam between dual Fusion panes.
 * Subscribes directly to both slots and both bench port stores so parent trees
 * stay completely off 25–40 Hz telemetry ticks.
 */
import { useEffect, useState } from "react";
import type { FusionDualOrient } from "../lib/storage";
import { useFusionSlot } from "../lib/fusionSlotStore";
import { getBenchPortState, subscribeBenchPortStore } from "../lib/benchPortStore";
import {
  computeAbCompare,
  formatSignedPct,
  formatSignedTps,
  type AbLabel,
} from "../lib/abCompare";
import styles from "./FusionAbCompareBar.module.css";

export interface FusionAbComparePaneMeta {
  slotIdx: number | null | undefined;
  port?: number;
  profileLabel?: string;
  vramMib?: number;
}

interface FusionAbCompareBarProps {
  orient: FusionDualOrient;
  paneA: FusionAbComparePaneMeta;
  paneB: FusionAbComparePaneMeta;
  live?: boolean;
}

function signTone(val: number, lowerIsBetter = false): string {
  if (Math.abs(val) < 0.5) return styles.neu;
  const good = lowerIsBetter ? val < 0 : val > 0;
  return good ? styles.pos : styles.neg;
}

export default function FusionAbCompareBar({
  orient,
  paneA,
  paneB,
  live = true,
}: FusionAbCompareBarProps) {
  const [baseline, setBaseline] = useState<AbLabel>("A");
  const [, setBenchTick] = useState(0);

  const fusionA = useFusionSlot(live ? paneA.slotIdx : null);
  const fusionB = useFusionSlot(live ? paneB.slotIdx : null);

  useEffect(() => {
    const unsubs: Array<() => void> = [];
    if (paneA.port && paneA.port > 0) {
      unsubs.push(subscribeBenchPortStore(paneA.port, () => setBenchTick((n) => n + 1)));
    }
    if (paneB.port && paneB.port > 0 && paneB.port !== paneA.port) {
      unsubs.push(subscribeBenchPortStore(paneB.port, () => setBenchTick((n) => n + 1)));
    }
    return () => {
      for (const u of unsubs) u();
    };
  }, [paneA.port, paneB.port]);

  const benchA = paneA.port ? getBenchPortState(paneA.port) : null;
  const benchB = paneB.port ? getBenchPortState(paneB.port) : null;

  const cmp = computeAbCompare(
    {
      label: "A",
      profileLabel: paneA.profileLabel,
      vramMib: paneA.vramMib,
      fusion: fusionA,
      bench: benchA,
    },
    {
      label: "B",
      profileLabel: paneB.profileLabel,
      vramMib: paneB.vramMib,
      fusion: fusionB,
      bench: benchB,
    },
    baseline,
  );

  const distinctProfiles =
    cmp.baseProfile != null && cmp.candProfile != null && cmp.baseProfile !== cmp.candProfile;
  const dirLabel = distinctProfiles
    ? `${cmp.candidate} ${cmp.candProfile} vs ${cmp.baseline} ${cmp.baseProfile}`
    : `${cmp.candidate} vs ${cmp.baseline}`;

  const content = (
    <>
      <button
        type="button"
        className={styles.dirBtn}
        onClick={() => setBaseline((prev) => (prev === "A" ? "B" : "A"))}
        title={`Comparing ${cmp.candidate} against baseline ${cmp.baseline} — click to flip baseline`}
      >
        <span>{dirLabel}</span>
        <span className={styles.dirSwap} aria-hidden>⇄</span>
      </button>

      {cmp.tg || cmp.pp ? (
        <div className={styles.items}>
          {cmp.tg && (
            <span
              className={styles.metric}
              title={`TG (${cmp.tg.source}): ${cmp.baseline} ${cmp.tg.base.toFixed(1)} vs ${cmp.candidate} ${cmp.tg.cand.toFixed(1)} tok/s`}
            >
              <span className={styles.lab}>TG</span>
              <span className={`${styles.val} ${styles.valHero} ${signTone(cmp.tg.pct)}`}>
                {formatSignedPct(cmp.tg.pct)}
              </span>
              <span className={`${styles.val} ${signTone(cmp.tg.pct)}`}>
                {cmp.tg.ratio.toFixed(2)}×
              </span>
              {orient === "stack" && (
                <span className={styles.sub}>
                  ({formatSignedTps(cmp.tg.delta)} t/s)
                </span>
              )}
            </span>
          )}

          {cmp.itl && orient === "stack" && (
            <>
              <span className={styles.sep} aria-hidden>│</span>
              <span
                className={styles.metric}
                title={`Per-slot ITL: ${cmp.baseline} ${cmp.itl.baseMs.toFixed(2)}ms → ${cmp.candidate} ${cmp.itl.candMs.toFixed(2)}ms`}
              >
                <span className={styles.lab}>ITL</span>
                <span className={`${styles.val} ${signTone(cmp.itl.pct, true)}`}>
                  {formatSignedPct(cmp.itl.pct)}
                </span>
                <span className={styles.sub}>
                  ({cmp.itl.baseMs.toFixed(1)}→{cmp.itl.candMs.toFixed(1)}ms)
                </span>
              </span>
            </>
          )}

          {cmp.pp && (
            <>
              {cmp.tg && <span className={styles.sep} aria-hidden>│</span>}
              <span
                className={styles.metric}
                title={`PP (${cmp.pp.source}): ${cmp.baseline} ${cmp.pp.base.toFixed(0)} vs ${cmp.candidate} ${cmp.pp.cand.toFixed(0)} tok/s`}
              >
                <span className={styles.lab}>PP</span>
                <span className={`${styles.val} ${signTone(cmp.pp.pct)}`}>
                  {formatSignedPct(cmp.pp.pct)}
                </span>
                <span className={styles.sub}>
                  {cmp.pp.ratio.toFixed(2)}×
                </span>
              </span>
            </>
          )}

          {cmp.specDeltaPp != null && orient === "stack" && (
            <>
              <span className={styles.sep} aria-hidden>│</span>
              <span
                className={styles.metric}
                title="Speculative draft acceptance difference (percentage points)"
              >
                <span className={styles.lab}>SPEC</span>
                <span className={`${styles.val} ${signTone(cmp.specDeltaPp)}`}>
                  {cmp.specDeltaPp > 0.05 ? "+" : cmp.specDeltaPp < -0.05 ? "\u2212" : ""}
                  {Math.abs(cmp.specDeltaPp).toFixed(1)}pp
                </span>
              </span>
            </>
          )}

          {cmp.vramDeltaGib != null && orient === "stack" && (
            <>
              <span className={styles.sep} aria-hidden>│</span>
              <span
                className={styles.metric}
                title={`VRAM delta (${cmp.candidate} − ${cmp.baseline})`}
              >
                <span className={styles.lab}>VRAM</span>
                <span className={`${styles.val} ${signTone(cmp.vramDeltaGib, true)}`}>
                  {cmp.vramDeltaGib > 0 ? "+" : "\u2212"}
                  {Math.abs(cmp.vramDeltaGib).toFixed(1)} GB
                </span>
              </span>
            </>
          )}
        </div>
      ) : (
        <span className={styles.waiting}>
          A/B READY · RUN BENCH ON A &amp; B TO COMPARE
        </span>
      )}
    </>
  );

  if (orient === "side") {
    return (
      <div className={styles.barSideWrap}>
        <div className={styles.barSidePill} role="status" aria-label="A/B benchmark comparison">
          {content}
        </div>
      </div>
    );
  }

  return (
    <div className={styles.barStack} role="status" aria-label="A/B benchmark comparison">
      {content}
    </div>
  );
}
