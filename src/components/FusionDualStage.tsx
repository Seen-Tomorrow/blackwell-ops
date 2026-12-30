/**
 * Side-by-side or stacked dual fusion panes.
 * Each pane owns share/bench for its engine; secondary is layout order only.
 * Visual order follows RUNNING ENGINES / eject (lower stack idx first:
 * left in side, top in stack) — not catalog selection.
 */

import { useEffect, useState } from "react";
import { loadCatalogEndpointsAbCompare, type FusionDualOrient } from "../lib/storage";
import { EVENTS } from "../lib/events";
import { dualPrimaryPaintsFirst } from "../hooks/useFusionDisplayMode";
import type { AbVramSource } from "../lib/abCompare";
import FusionPane, { type FusionPaneProps } from "./FusionPane";
import FusionAbCompareBar from "./FusionAbCompareBar";
import styles from "./FusionDualStage.module.css";

export interface FusionPaneIdentity
  extends Omit<FusionPaneProps, "active" | "secondary" | "className" | "abLabel"> {
  /** Live per-engine VRAM in MiB (NVML on dedicated GPUs, launch ledger on shared GPUs). */
  liveVramMib?: number;
  liveVramSource?: AbVramSource;
}

export interface FusionDualStageProps {
  orient: FusionDualOrient;
  primary: FusionPaneIdentity;
  secondary: FusionPaneIdentity;
  live?: boolean;
}

export default function FusionDualStage({
  orient,
  primary,
  secondary,
  live = true,
}: FusionDualStageProps) {
  const [abCompare, setAbCompare] = useState<boolean>(() => loadCatalogEndpointsAbCompare());

  useEffect(() => {
    const sync = (e: Event) => {
      const detail = (e as CustomEvent<{ on?: boolean }>).detail;
      setAbCompare(typeof detail?.on === "boolean" ? detail.on : loadCatalogEndpointsAbCompare());
    };
    window.addEventListener(EVENTS.catalogEndpointsAbCompareChanged, sync);
    return () => window.removeEventListener(EVENTS.catalogEndpointsAbCompareChanged, sync);
  }, []);

  const primaryFirst = dualPrimaryPaintsFirst(primary.slotIdx, secondary.slotIdx);
  const first = primaryFirst ? primary : secondary;
  const second = primaryFirst ? secondary : primary;
  const {
    liveVramMib: firstLiveVramMib,
    liveVramSource: firstLiveVramSource,
    ...firstPaneProps
  } = first;
  const {
    liveVramMib: secondLiveVramMib,
    liveVramSource: secondLiveVramSource,
    ...secondPaneProps
  } = second;
  const anyLoading =
    firstPaneProps.engineStatus === "LOADING" || secondPaneProps.engineStatus === "LOADING";

  const compareBar =
    abCompare && !anyLoading ? (
      <FusionAbCompareBar
        orient={orient}
        live={live}
        paneA={{
          slotIdx: firstPaneProps.slotIdx,
          port: firstPaneProps.enginePort,
          profileLabel: firstPaneProps.profileLabel,
          vramMib: firstLiveVramMib ?? firstPaneProps.vramTargetMib,
          vramSource: firstLiveVramSource ?? "ledger",
        }}
        paneB={{
          slotIdx: secondPaneProps.slotIdx,
          port: secondPaneProps.enginePort,
          profileLabel: secondPaneProps.profileLabel,
          vramMib: secondLiveVramMib ?? secondPaneProps.vramTargetMib,
          vramSource: secondLiveVramSource ?? "ledger",
        }}
      />
    ) : null;

  const firstNode = (
    <div className={styles.pane}>
      <FusionPane
        {...firstPaneProps}
        active
        live={live}
        secondary={!primaryFirst}
        holdBoot={anyLoading}
        abLabel={abCompare ? "A" : undefined}
      />
    </div>
  );

  const secondNode = (
    <div className={styles.pane}>
      <FusionPane
        {...secondPaneProps}
        active
        live={live}
        secondary={primaryFirst}
        holdBoot={anyLoading}
        abLabel={abCompare ? "B" : undefined}
      />
    </div>
  );

  return (
    <div
      className={`${styles.stage}${orient === "stack" ? ` ${styles.stack}` : ""}`}
      data-fusion-dual={orient}
      data-fusion-dual-order={primaryFirst ? "primary-first" : "secondary-first"}
      data-fusion-ab={abCompare ? "1" : undefined}
    >
      {orient === "side" ? (
        <>
          <div className={styles.panes}>
            {firstNode}
            <div className={styles.divider} aria-hidden />
            {secondNode}
          </div>
          {compareBar}
        </>
      ) : (
        <>
          {firstNode}
          {compareBar ?? <div className={styles.divider} aria-hidden />}
          {secondNode}
        </>
      )}
    </div>
  );
}
