import type {
  EngineConfig,
  GpuInfo,
  ModelMetadata,
  VramManifest,
} from "../../../lib/types";
import type { RunningSlotInfo } from "../shared";
import type { GpuCalibrationRow } from "../../../lib/vramLayerPlan";

/**
 * Measured-only forecast input.
 * No GGUF formula path — paint requires a launch point, a launch curve, or a FIT probe.
 * The FIT library sweep is deliberately not an input: it measures fixed q4_0 knobs.
 */
export interface ForecastInput {
  modelMeta: ModelMetadata;
  engineConfig: EngineConfig;
  gpus: GpuInfo[];
  runningSlots: RunningSlotInfo[];
  ramAvailableGb: number;
  ramManufacturedGb: number;
  /**
   * Per-device measured runtime cost (CUDA context, graph pools, allocator slack).
   * The engine's buffer table never prints these bytes, so the number and the gate both
   * have to add them or "fits" is a promise the card cannot keep.
   */
  gpuCalibration?: GpuCalibrationRow[];
  mmprojSizeMib?: number;
  /** Vision projector is actually loaded for this launch. */
  visionOn?: boolean;
  /** External draft GGUF size (MiB) — FIT probe never loads draft. */
  draftSizeMib?: number;
  autoVramLaunch?: boolean;
  fullAutoMode?: boolean;
  fitStyle?: string;
  excludedAutoSplitGpus?: number[];
  /**
   * Per-card planned MiB from the layer table when the launch carries an applied `-ts`.
   * `-ts` is a fraction of layers and layer bytes are not that fraction, so the bars must
   * paint this instead of splitting the total by the fraction.
   */
  layerSplitMib?: number[];

  learnedVramMib?: number;
  /** VRAM reserved by `-cmoe`'s expert cache (`--moe-cache-mib`); 0 when the launch caches none. */
  moeCacheMib?: number;
  /** `-cmoe`: host model weights are the chosen expert placement, not a VRAM spill. */
  moeCpuExperts?: boolean;
  /** When true under `-cmoe`, size the expert cache dynamically across active GPUs from live free VRAM. */
  moeCacheAuto?: boolean;
  /** DIRECT-mode `-ncmoe N`: first N layers' routed experts placed in host RAM. */
  ncmoeLayers?: number;
  /** Exact routed-expert GiB offloaded to host RAM by `ncmoeLayers` (from GGUF layer table). */
  ncmoeOffloadedGb?: number;
  /** On-the-fly Virtual REAP expert pruning percentage (`0..50`). */
  reapPrunePct?: number;
  /** Exact routed-expert VRAM GiB reclaimed on load by Virtual REAP (from GGUF layer table). */
  reapSavedGb?: number;
  /** Backend says whether `learnedVramMib` already includes the external draft. */
  learnedSpecIncluded?: boolean;
  learnedHostMib?: number;
  /** Host model column from the learned entry — weights, not buffer. */
  learnedHostModelMib?: number;
  /** Host-resident lookup table (Engram / PLE) from the learned launch snapshot. */
  learnedEngramMib?: number;
  /** Compute-buffer MiB borrowed by the MoE cache during decode from the learned launch snapshot. */
  learnedMoeBorrowMib?: number;
  /** Model-level lookup table size from the GGUF header — survives any knob change. */
  modelEngramMib?: number;
  learnedGpuBreakdownMib?: number[];
  learnedGpuComponentsMib?: Array<{ model_mib: number; ctx_mib: number; compute_mib: number }>;
  learnedLaunchProfile?: string;
  learnedMeasuredAt?: string;
  learnedSpilledHostMib?: number;
  learnedSpilledAt?: string;
  learnedSpecContextMib?: number;
  learnedAnchorCtx?: number;
  learnedCurve?: Array<{
    ctx: number;
    vramMib: number;
    hostMib?: number;
    kvMib?: number;
    engramMib?: number;
    hostModelMib?: number;
  }>;

  fitProbeVramMib?: number;
  fitProbeHostMib?: number;
  /** FIT Host model column (weight on host) when printed. */
  fitProbeHostModelMib?: number;
  /** Exact lazy-read host table (Engram / PLE) from `Host ... lazy=N` via `llama_model_lazy_size`. */
  fitProbeEngramMib?: number;
  /** Compute-buffer MiB borrowed by the MoE cache during decode (`borrow=N`). */
  fitProbeMoeBorrowMib?: number;
  /** Min max-tokens threshold for compute-buffer borrowing across active GPUs (`borrow_tok=N`). */
  fitProbeMoeBorrowNTokens?: number;
  fitProbeGpuBreakdownMib?: number[];
  /** Per-GPU model/ctx/compute from the probe table — tooltip breakdown. */
  fitProbeComponentsMib?: VramManifest["validatedComponentsMib"];
  /**
   * A short probe sequence at two CTXs, run on demand when no launch curve exists.
   * Two points make the footprint affine in CTX, so the incomplete curve captures compute
   * growth instead of only KV.
   */
  fitProbeCurve?: Array<{ ctx: number; vramMib: number; hostMib?: number; kvMib?: number }>;
  fitProbePlacementKey?: string;
  fitProbeAnchorCtx?: number;
  /** Display clock when probe completed (session). */
  fitProbeMeasuredAt?: string;
  /** True when `llama-fit-params --fit-print json` probed the draft/MTP context natively. */
  fitProbeDraftIncluded?: boolean;
  /** True when `llama-fit-params --fit-print json` ran with `LLAMA_REAP_PROFILE` active. */
  fitProbeReapIncluded?: boolean;
  /** True when Blackwell `BW_FAST` dense repack cache was active during the probe. */
  fitProbeBwFastActive?: boolean;
  /** Per-GPU unconstrained `BW_FAST` repack cache potential in MiB (capped against NVML free). */
  fitProbeBwRepackMib?: number[];
  /** Free-VRAM floor in GiB preserved by `bw_repack_insert` (default 12 GiB). */
  fitProbeBwRepackFloorGib?: number;
}

export interface ForecastAdapter {
  /** Provider ids this adapter owns (lowercase). */
  readonly ids: readonly string[];
  /**
   * Build a measured manifest, or null while waiting for probe/learned.
   * Never invents GGUF formula GB.
   */
  evaluate(input: ForecastInput): VramManifest | null;
}
