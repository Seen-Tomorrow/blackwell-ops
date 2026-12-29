/**
 * Isolated per-slot fusion subscriber — keeps parent off 25–40 Hz ticks.
 * One pane = one useFusionSlot. Dual stage mounts two of these.
 * Each pane owns its own bench tray (per-port BenchWidget).
 */

import { useRef } from "react";
import type { FusionUpdate, GpuInfo } from "../lib/types";
import type { FusionShareLaunchConfig } from "../lib/fusionShareCapture";
import { useFusionSlot } from "../lib/fusionSlotStore";
import FusionOverlay from "./FusionOverlay";

export interface FusionPaneProps {
  active: boolean;
  /** When false (e.g. tab hidden under keepOpsAlive), stays mounted without 40 Hz re-renders. */
  live?: boolean;
  slotIdx: number | null | undefined;
  alias?: string;
  enginePort?: number;
  supportsFusion?: boolean;
  engineStatus?: string;
  gpus?: GpuInfo[];
  gpuMask?: string;
  vramTargetMib?: number;
  modelLayerTotal?: number;
  gpuLoadTargetsMib?: Record<number, number>;
  modelName?: string;
  modelQuant?: string;
  providerName?: string;
  providerBuildVersion?: string;
  profileLabel?: string;
  cudaVersion?: string;
  launchConfig?: FusionShareLaunchConfig;
  hwTopo?: string;
  /** Dim chrome for secondary dual pane (layout order only — still has bench). */
  secondary?: boolean;
  /** Dual-mode boot sync: keep boot view mounted until both panes are ready. */
  holdBoot?: boolean;
  hideBenchTray?: boolean;
  /** Concurrency chip values from this engine's provider template `parallel` param. */
  benchParallelOptions?: number[];
  /** A/B comparison badge (`A` or `B`) shown in front of the TG hero when A/B compare is on. */
  abLabel?: "A" | "B";
  className?: string;
}

export default function FusionPane({
  active,
  live = true,
  slotIdx,
  alias,
  enginePort,
  supportsFusion = true,
  engineStatus,
  gpus = [],
  gpuMask = "",
  vramTargetMib,
  modelLayerTotal,
  gpuLoadTargetsMib,
  modelName,
  modelQuant,
  providerName,
  providerBuildVersion,
  profileLabel,
  cudaVersion,
  launchConfig,
  hwTopo,
  secondary = false,
  holdBoot = false,
  hideBenchTray = false,
  benchParallelOptions,
  abLabel,
  className = "",
}: FusionPaneProps) {
  const subscribedSlot = active && live ? slotIdx : null;
  const liveFusion = useFusionSlot(subscribedSlot);
  const lastFusionRef = useRef<FusionUpdate | null>(null);
  if (liveFusion !== null) {
    lastFusionRef.current = liveFusion;
  } else if (!active) {
    lastFusionRef.current = null;
  }
  const fusion = live ? liveFusion : (liveFusion ?? lastFusionRef.current);
  if (!active) return null;

  return (
    <div
      className={`relative z-10 flex-1 min-h-0 w-full overflow-hidden flex flex-col fusion-overlay-fill fusion-pane${
        secondary ? " fusion-pane--secondary" : ""
      } ${className}`.trim()}
      data-fusion-pane={secondary ? "secondary" : "primary"}
      data-fusion-slot={slotIdx ?? -1}
      style={{ animation: secondary ? undefined : "fadeIn 0.2s ease" }}
    >
      <FusionOverlay
        alias={alias}
        enginePort={enginePort}
        fusion={fusion}
        supportsFusion={supportsFusion}
        engineStatus={engineStatus}
        slotIdx={slotIdx ?? -1}
        gpus={gpus}
        gpuMask={gpuMask}
        vramTargetMib={vramTargetMib}
        modelLayerTotal={modelLayerTotal}
        gpuLoadTargetsMib={gpuLoadTargetsMib}
        modelName={modelName}
        modelQuant={modelQuant}
        providerName={providerName}
        providerBuildVersion={providerBuildVersion}
        profileLabel={profileLabel}
        cudaVersion={cudaVersion}
        launchConfig={launchConfig}
        hwTopo={hwTopo}
        holdBoot={holdBoot}
        hideBenchTray={hideBenchTray}
        benchParallelOptions={benchParallelOptions}
        abLabel={abLabel}
      />
    </div>
  );
}
