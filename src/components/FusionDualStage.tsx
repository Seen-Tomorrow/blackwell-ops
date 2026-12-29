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
import FusionPane, { type FusionPaneProps } from "./FusionPane";
import FusionAbCompareBar from "./FusionAbCompareBar";

export type FusionPaneIdentity = Omit<FusionPaneProps, "active" | "secondary" | "className" | "abLabel">;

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
  const anyLoading = first.engineStatus === "LOADING" || second.engineStatus === "LOADING";

  return (
    <div
      className={`fusion-dual-stage fusion-dual-stage--${orient} flex min-h-0 min-w-0 flex-1 w-full overflow-hidden`}
      data-fusion-dual={orient}
      data-fusion-dual-order={primaryFirst ? "primary-first" : "secondary-first"}
      data-fusion-ab={abCompare ? "1" : undefined}
    >
      <div className="fusion-dual-stage__pane fusion-dual-stage__pane--first min-h-0 min-w-0 flex flex-col overflow-hidden">
        <FusionPane
          {...first}
          active
          live={live}
          secondary={!primaryFirst}
          holdBoot={anyLoading}
          abLabel={abCompare ? "A" : undefined}
        />
      </div>
      {abCompare && !anyLoading ? (
        <FusionAbCompareBar
          orient={orient}
          live={live}
          paneA={{
            slotIdx: first.slotIdx,
            port: first.enginePort,
            profileLabel: first.profileLabel,
            vramMib: first.vramTargetMib,
          }}
          paneB={{
            slotIdx: second.slotIdx,
            port: second.enginePort,
            profileLabel: second.profileLabel,
            vramMib: second.vramTargetMib,
          }}
        />
      ) : (
        <div
          className="fusion-dual-stage__divider"
          aria-hidden
        />
      )}
      <div className="fusion-dual-stage__pane fusion-dual-stage__pane--second min-h-0 min-w-0 flex flex-col overflow-hidden">
        <FusionPane
          {...second}
          active
          live={live}
          secondary={primaryFirst}
          holdBoot={anyLoading}
          abLabel={abCompare ? "B" : undefined}
        />
      </div>
    </div>
  );
}
