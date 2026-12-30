/**
 * Full-width A/B comparison ribbon mounted between stacked Fusion panes or along the
 * bottom edge (directly above RUNNING ENGINES) in side-by-side view. Subscribes directly
 * to both slots and both bench port stores so parent trees stay off 25–40 Hz telemetry ticks.
 */
import { useEffect, useRef, useState } from "react";
import { dispatchBenchRunEnded, dispatchBenchRunStarted } from "../lib/events";
import type { FusionDualOrient } from "../lib/storage";
import { useFusionSlot } from "../lib/fusionSlotStore";
import {
  getBenchPortRunner,
  getBenchPortState,
  subscribeBenchPortStore,
} from "../lib/benchPortStore";
import {
  computeAbCompare,
  formatSignedPct,
  formatSignedTps,
  type AbLabel,
  type AbVramSource,
} from "../lib/abCompare";
import styles from "./FusionAbCompareBar.module.css";

interface FusionAbComparePaneMeta {
  slotIdx: number | null | undefined;
  port?: number;
  profileLabel?: string;
  vramMib?: number;
  vramSource?: AbVramSource;
}

interface FusionAbCompareBarProps {
  orient: FusionDualOrient;
  paneA: FusionAbComparePaneMeta;
  paneB: FusionAbComparePaneMeta;
  live?: boolean;
}

function signTone(val: number, lowerIsBetter = false, neutralEps = 0.5): string {
  if (Math.abs(val) < neutralEps) return styles.neu;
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
  const [runMode, setRunMode] = useState<"seq" | "sim">("seq");
  const [abPhase, setAbPhase] = useState<"A" | "B" | "AB" | null>(null);
  const abAbortRef = useRef(false);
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
  const anyPaneRunning = Boolean(
    abPhase != null
    || benchA?.tgRunning
    || benchA?.ppRunning
    || benchB?.tgRunning
    || benchB?.ppRunning,
  );
  const canRunAb = Boolean(paneA.port && paneB.port && paneA.port !== paneB.port);

  const handleRunAb = async () => {
    if (!canRunAb || anyPaneRunning) return;
    const runnerA = getBenchPortRunner(paneA.port!);
    const runnerB = getBenchPortRunner(paneB.port!);
    if (!runnerA || !runnerB) return;

    abAbortRef.current = false;
    dispatchBenchRunStarted({ port: 0, mode: "ab" });
    try {
      if (runMode === "sim") {
        setAbPhase("AB");
        await Promise.all([runnerA.runBoth(true), runnerB.runBoth(true)]);
      } else {
        setAbPhase("A");
        await runnerA.runBoth(true);
        if (abAbortRef.current) return;
        setAbPhase("B");
        await runnerB.runBoth(true);
      }
    } finally {
      setAbPhase(null);
      dispatchBenchRunEnded({ port: 0, mode: "ab", aborted: abAbortRef.current });
    }
  };

  const handleStopAb = async () => {
    abAbortRef.current = true;
    const runnerA = paneA.port ? getBenchPortRunner(paneA.port) : undefined;
    const runnerB = paneB.port ? getBenchPortRunner(paneB.port) : undefined;
    await Promise.allSettled([runnerA?.stop(), runnerB?.stop()]);
  };

  const cmp = computeAbCompare(
    {
      label: "A",
      profileLabel: paneA.profileLabel,
      vramMib: paneA.vramMib,
      vramSource: paneA.vramSource,
      fusion: fusionA,
      bench: benchA,
    },
    {
      label: "B",
      profileLabel: paneB.profileLabel,
      vramMib: paneB.vramMib,
      vramSource: paneB.vramSource,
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

  const vramNode = cmp.vram ? (
    <span
      className={styles.metric}
      title={`VRAM (${cmp.vram.source === "nvml" ? "NVML live" : "launch ledger"}): ${cmp.baseline} ${cmp.vram.baseGib.toFixed(1)} GB → ${cmp.candidate} ${cmp.vram.candGib.toFixed(1)} GB (${cmp.vram.deltaGib > 0.05 ? "+" : cmp.vram.deltaGib < -0.05 ? "\u2212" : ""}${Math.abs(cmp.vram.deltaGib).toFixed(1)} GB)`}
    >
      <span className={styles.lab}>VRAM</span>
      {Math.abs(cmp.vram.deltaGib) >= 0.05 ? (
        <>
          <span className={`${styles.val} ${signTone(cmp.vram.deltaGib, true, 0.25)}`}>
            {cmp.vram.deltaGib > 0 ? "+" : "\u2212"}
            {Math.abs(cmp.vram.deltaGib).toFixed(1)} GB
          </span>
          <span className={styles.sub}>
            ({cmp.vram.baseGib.toFixed(1)}→{cmp.vram.candGib.toFixed(1)})
          </span>
        </>
      ) : (
        <>
          <span className={`${styles.val} ${styles.neu}`}>
            {cmp.vram.baseGib.toFixed(1)} GB
          </span>
          <span className={styles.sub}>(=)</span>
        </>
      )}
    </span>
  ) : null;

  const hasAnyMetricOrMismatch = Boolean(cmp.tg || cmp.pp || cmp.tgMismatch || cmp.ppMismatch);

  return (
    <div
      className={`${styles.barStack}${orient === "side" ? ` ${styles.barBottom}` : ""}`}
      role="status"
      aria-label="A/B benchmark comparison"
    >
      <div className={styles.leftGroup}>
        <button
          type="button"
          className={styles.dirBtn}
          onClick={() => setBaseline((prev) => (prev === "A" ? "B" : "A"))}
          title={`Comparing ${cmp.candidate} against baseline ${cmp.baseline} — click to flip baseline`}
        >
          <span>{dirLabel}</span>
          <span className={styles.dirSwap} aria-hidden>⇄</span>
        </button>
        {cmp.recipeTag && (
          <span
            className={styles.recipeTag}
            title="Verified matching benchmark prompt style & TG context depth on both A and B"
          >
            {cmp.recipeTag}
          </span>
        )}
      </div>

      {abPhase != null ? (
        <div className={styles.items}>
          <span className={styles.waiting}>
            {abPhase === "AB"
              ? "RUNNING A + B SIMULTANEOUSLY (CLR KV → PP → TG)…"
              : `RUNNING ${abPhase} OF A/B (CLR KV → PP → TG)…`}
          </span>
          {vramNode && (
            <>
              <span className={styles.sep} aria-hidden>│</span>
              {vramNode}
            </>
          )}
        </div>
      ) : hasAnyMetricOrMismatch ? (
        <div className={styles.items}>
          {cmp.tg ? (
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
              <span className={styles.sub}>
                ({formatSignedTps(cmp.tg.delta)} t/s)
              </span>
            </span>
          ) : cmp.tgMismatch ? (
            <span
              className={styles.metric}
              title={`TG recipe mismatch (${cmp.tgMismatch}) — click RUN A/B to run identical settings on both engines`}
            >
              <span className={styles.lab}>TG</span>
              <span className={styles.mismatch}>MISMATCH</span>
              <span className={styles.sub}>({cmp.tgMismatch})</span>
            </span>
          ) : null}

          {cmp.itl && (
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

          {cmp.pp ? (
            <>
              {(cmp.tg || cmp.tgMismatch) && <span className={styles.sep} aria-hidden>│</span>}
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
          ) : cmp.ppMismatch ? (
            <>
              {(cmp.tg || cmp.tgMismatch) && <span className={styles.sep} aria-hidden>│</span>}
              <span
                className={styles.metric}
                title={`PP recipe mismatch (${cmp.ppMismatch}) — click RUN A/B to run identical settings on both engines`}
              >
                <span className={styles.lab}>PP</span>
                <span className={styles.mismatch}>MISMATCH</span>
                <span className={styles.sub}>({cmp.ppMismatch})</span>
              </span>
            </>
          ) : null}

          {cmp.specDeltaPp != null && !cmp.tgMismatch && (
            <>
              <span className={styles.sep} aria-hidden>│</span>
              <span
                className={styles.metric}
                title="Speculative draft acceptance difference (percentage points)"
              >
                <span className={styles.lab}>SPEC</span>
                <span className={`${styles.val} ${signTone(cmp.specDeltaPp, false, 1.5)}`}>
                  {cmp.specDeltaPp > 0.05 ? "+" : cmp.specDeltaPp < -0.05 ? "\u2212" : ""}
                  {Math.abs(cmp.specDeltaPp).toFixed(1)}pp
                </span>
              </span>
            </>
          )}

          {vramNode && (
            <>
              <span className={styles.sep} aria-hidden>│</span>
              {vramNode}
            </>
          )}
        </div>
      ) : (
        <div className={styles.items}>
          <span className={styles.waiting}>
            A/B READY · CLICK RUN A/B TO COMPARE
          </span>
          {vramNode && (
            <>
              <span className={styles.sep} aria-hidden>│</span>
              {vramNode}
            </>
          )}
        </div>
      )}

      {canRunAb && (
        <div className={styles.runGroup} data-fusion-share-exclude>
          <button
            type="button"
            className={styles.modeBtn}
            disabled={anyPaneRunning}
            onClick={() => setRunMode((m) => (m === "seq" ? "sim" : "seq"))}
            title={
              runMode === "seq"
                ? "Sequential A/B (recommended): clears KV and runs A alone, then B alone — zero CPU/L3/PSU contention. Click to switch to Simultaneous."
                : "Simultaneous A/B: clears KV and runs A + B at the same time (for 2+ dedicated GPUs; may contend on CPU/PCIe). Click to switch to Sequential."
            }
          >
            {runMode === "seq" ? "SEQ" : "SIM"}
          </button>
          {anyPaneRunning ? (
            <button
              type="button"
              className={`${styles.runBtn} ${styles.runBtnStop}`}
              onClick={() => { void handleStopAb(); }}
              title="Abort running A/B benchmark on both engines"
            >
              STOP A/B
            </button>
          ) : (
            <button
              type="button"
              className={styles.runBtn}
              onClick={() => { void handleRunAb(); }}
              title={
                runMode === "seq"
                  ? "Run identical PP + TG bench with fresh KV clear sequentially on A then B"
                  : "Run identical PP + TG bench with fresh KV clear simultaneously on A and B"
              }
            >
              RUN A/B
            </button>
          )}
        </div>
      )}
    </div>
  );
}
