import { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useTauriListen } from "./useTauriListen";
import type { GpuInfo, ModelMetadata } from "../lib/types";
import {
  budgetsFromFree,
  buildTrimOtPattern,
  hasNonUniformExpertLayers,
  planFromLive,
  runtimeOverheadMibForDevice,
  selectTrimLayerIndices,
  type GpuCalibrationRow,
  type LayerPlan,
  type TrimStrategy,
} from "../lib/vramLayerPlan";
import {
  computeGpuAvailableList,
  kvBytesForQuant,
  type RunningSlotInfo,
} from "../services/vram/shared";

/** Exact per-block sizes, as read from the GGUF tensor table. */
type ColdForecast = {
  weights_mib: number;
  kv_mib: number;
  compute_mib: number;
  total_mib: number;
  basis?: { arch?: string; layers?: number; points?: unknown[]; kv_layer_ratio?: number };
};

type MoeProfileSummary = {
  path: string;
  n_layer: number;
  n_expert: number;
  total_tokens: number;
  updated_unix_s: number;
  profiled_layers: number;
  layers: Array<{
    layer: number;
    tokens: number;
    entropy: number | null;
    top10_share: number | null;
  }>;
};

type LayerBytes = {
  per_block_mib: number[];
  /** Routed-expert bytes (`ffn_*_exps`) per block, MiB — subtracted for `0..nCpuMoe`. */
  per_block_expert_mib?: number[];
  /** Bytes one token of KV costs in one attention block (0 when unknown). */
  kv_bytes_per_token_per_layer: number;
  lookup_mib: number;
  token_embd_mib: number;
  output_mib: number;
  other_mib: number;
};

/**
 * Layer-split plan for the selected model, from metadata + live free VRAM + calibration.
 *
 * Nothing here touches the forecast: the plan is a second opinion that the overlay shows
 * beside FIT and LEARNED, so a wrong plan is visible rather than silently steering a launch.
 */
/** KV cache per layer for the planned context, MiB. 2 tensors (K and V). */
function kvMibPerLayer(args: {
  ctxTokens?: number;
  kvQuant?: string;
  nHead?: number;
  nHeadKv?: number;
  nEmbd?: number;
}): number {
  const ctx = args.ctxTokens ?? 0;
  const nHead = args.nHead ?? 0;
  const nHeadKv = args.nHeadKv ?? 0;
  const nEmbd = args.nEmbd ?? 0;
  if (!(ctx > 0) || !(nHead > 0) || !(nHeadKv > 0) || !(nEmbd > 0)) return 0;
  const headDim = nEmbd / nHead;
  const bytes = 2 * nHeadKv * headDim * kvBytesForQuant(args.kvQuant) * ctx;
  return bytes / (1024 * 1024);
}

export function useLayerPlan(
  modelPath: string | null | undefined,
  gpus: GpuInfo[],
  calibration: GpuCalibrationRow[],
  knobs?: {
    ctxTokens?: number;
    kvQuant?: string;
    splitMode?: string;
    batch?: number;
    ubatch?: number;
    /** Slot count of the launch — it moves the compute buffers and is part of the key. */
    parallel?: number;
    /** Changes on every engine state change, so a finished launch is picked up without
     *  nudging the ctx slider (`LOADING -> RUNNING -> IDLE`). */
    stackSig?: string;
    /** Vision projector bytes, when the launch loads mmproj (fixed on device 0). */
    visionMib?: number;
    /** DIRECT-mode `-ncmoe N`: offload routed experts of N layers to host RAM. */
    nCpuMoe?: number;
    /** DIRECT trim selection strategy: first (`-ncmoe N`), light (`-ot`), or smart (`-ot` size × entropy). */
    ncmoeStrategy?: TrimStrategy;
    /** Fixed MoE cache MiB allocated on GPU-0 during DIRECT + TRIM (balances `-ts`). */
    gpu0MoeCacheMib?: number;
    /** When true, reserve GPU-0 headroom for auto-sized DIRECT MoE cache (up to trimmed experts). */
    gpu0MoeCacheAuto?: boolean;
    /** External draft model VRAM footprint in MiB (placed on last GPU for DFlash/DSpark layer split). */
    draftMib?: number;
    /** True when DFlash/DSpark is co-located on the last active GPU (`--spec-draft-device CUDA<last>`). */
    draftOnLastGpu?: boolean;
    /** On-the-fly Virtual REAP expert pruning percentage (`0..50`, 0 when disabled or recording). */
    reapPrunePct?: number;
    modelMeta?: ModelMetadata | null;
  },
  /**
   * Live committed engines. The plan must budget from the SAME free VRAM the gate uses:
   * NVML free minus our own not-yet-attributed allocation. Raw `memory_free` made the plan
   * and the forecast disagree for the first seconds after a launch.
   */
  runningSlots: RunningSlotInfo[] = [],
): {
  plan: LayerPlan | null;
  /** `-ts` the launch should write for the byte-balanced boundaries; null before the table lands. */
  applyTs: number[] | null;
  layerBytes: LayerBytes | null;
  kvMibPerLayer: number;
  /** measured | profile | geometry | none — geometry is an upper bound, not a forecast. */
  kvSource: "measured" | "profile" | "geometry" | "none";
  /** true when the measured run had to shrink parameters to fit (slower, same inventory). */
  squeezed: boolean;
  /** Scanner projection for this config, when the model has no measurement here. */
  fitProjectionMib: number | null;
  fitProjectionExact: boolean;
  /** Exact routed-expert MiB offloaded to host RAM by `knobs.nCpuMoe` (0 when inactive). */
  ncmoeOffloadedMib: number;
  /** Exact routed-expert VRAM MiB reclaimed on load by Virtual REAP (`knobs.reapPrunePct`). */
  reapSavedMib: number;
  /** Selected block indices for DIRECT trim (`0..N-1`, lightest N, or SMART entropy-guided N on GPU-0). */
  ncmoeTrimIndices: number[];
  /** `-ot` regex when `light` or `smart` trim is active; null for standard `-ncmoe N`. */
  ncmoeOtPattern: string | null;
  /** True when routed-expert block sizes vary noticeably across layers (dynamic quants). */
  hasVariableExpertLayers: boolean;
  /** True when a saved MCP1 routing profile has enough tokens to drive SMART entropy trimming. */
  hasSmartProfile: boolean;
  /** Total tokens accumulated in the model's MCP1 profile (0 when unprofiled). */
  moeProfileTokens: number;
  /** Total transformer block count from the GGUF header (0 before loaded). */
  blockCount: number;
  loading: boolean;
} {
  const [layerBytes, setLayerBytes] = useState<LayerBytes | null>(null);
  const [moeProfile, setMoeProfile] = useState<MoeProfileSummary | null>(null);
  const [measuredKv, setMeasuredKv] = useState<{
    kvMib: number;
    ctx: number;
    computeMib: number[];
    /** Weights the engine actually held on the GPUs (GGUF total differs by host tensors). */
    modelMib: number;
    /** Recurrent-state + vision buffers, part of the launch inventory. */
    rsMib: number;
    /** The launch total (vram_mib). Overhead = total - weights - KV, which cannot disagree
     *  with the terms it is made of. */
    vramMib: number;
    /** true = the engine shrank parameters to fit (slower for the same inventory). */
    fitChanged: boolean | null;
  } | null>(null);
  // No launch of this model yet: forecast it from launches of the same shape.
  const [cold, setCold] = useState<ColdForecast | null>(null);
  // The FIT scanner's own projection for this config - a model-specific prior (~1.5% below the
  // real inventory), used when this model has no measurement at this ctx.
  const [fitProj, setFitProj] = useState<{ vramMib: number; exact: boolean } | null>(null);
  const [loading, setLoading] = useState(false);
  // Bumped whenever a launch persists a learned row; feeds the lookup deps below.
  const [storeVersion, setStoreVersion] = useState(0);
  useTauriListen<null>("learned-vram-changed", () => {
    setStoreVersion((v) => v + 1);
  });

  useEffect(() => {
    if (!modelPath) {
      setLayerBytes(null);
      return;
    }
    let cancelled = false;
    setLoading(true);
    void invoke<LayerBytes>("get_model_layer_bytes", { modelPath })
      .then((bytes) => {
        if (!cancelled) setLayerBytes(bytes?.per_block_mib?.length ? bytes : null);
      })
      .catch(() => {
        if (!cancelled) setLayerBytes(null);
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [modelPath]);

  const runningSig = runningSlots.map((s) => s.alias).join("|");
  useEffect(() => {
    if (!modelPath) {
      setMoeProfile(null);
      return;
    }
    let cancelled = false;
    void invoke<MoeProfileSummary | null>("get_moe_layer_entropy", { modelPath })
      .then((prof) => {
        if (!cancelled) setMoeProfile(prof?.layers?.length ? prof : null);
      })
      .catch(() => {
        if (!cancelled) setMoeProfile(null);
      });
    return () => {
      cancelled = true;
    };
  }, [modelPath, knobs?.stackSig, storeVersion, runningSig]);

  const shapesKey = [modelPath, measuredKv ? 1 : 0, knobs?.ctxTokens, knobs?.kvQuant, knobs?.splitMode, knobs?.batch, knobs?.ubatch].join("|");
  useEffect(() => {
    if (!modelPath || measuredKv) {
      setCold(null);
      return;
    }
    let cancelled = false;
    const timer = setTimeout(() => {
      void invoke<ColdForecast>("get_cold_forecast", {
        modelPath,
        ctx: knobs?.ctxTokens ?? 0,
        kvQuant: knobs?.kvQuant ?? "",
        split: knobs?.splitMode ?? "none",
        batch: knobs?.batch ?? 0,
        ubatch: knobs?.ubatch ?? 0,
        excludeModel: null,
      })
        .then((hit) => {
          if (!cancelled) setCold(hit && hit.total_mib > 0 ? hit : null);
        })
        .catch(() => {
          if (!cancelled) setCold(null);
        });
    }, 260);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [shapesKey]);
  // KV from the last real launch beats any formula: hybrid-attention models (Qwen3.8-Flash
  // carries KV in 12 of 48 blocks) make a per-block estimate off by 4x.
  useEffect(() => {
    if (!modelPath) {
      setMeasuredKv(null);
      return;
    }
    let cancelled = false;
    // Debounce: the ctx slider changes this on every step.
    const timer = setTimeout(() => {
    void invoke<{
      kv_mib?: number;
      ctx_tokens?: number;
      compute_mib?: number[];
      vram_mib?: number;
      fit_changed?: boolean | null;
      model_mib?: number;
      rs_mib?: number;
    } | null>("get_learned_vram_for_model", {
      modelPath,
      // Ask for the planned configuration: the nearest-ctx launch gives both the KV
      // baseline and the compute buffers that belong to that context.
      ctx: knobs?.ctxTokens != null ? String(knobs.ctxTokens) : null,
      kvQuant: knobs?.kvQuant ?? null,
      split: null,
      parallel: knobs?.parallel ?? 1,
    })
      .then((hit) => {
        if (cancelled) return;
        if (hit && hit.kv_mib && hit.kv_mib > 0 && hit.ctx_tokens && hit.ctx_tokens > 0) {
          setMeasuredKv({
            kvMib: hit.kv_mib,
            ctx: hit.ctx_tokens,
            computeMib: Array.isArray(hit.compute_mib) ? hit.compute_mib : [],
            modelMib: hit.model_mib ?? 0,
            rsMib: hit.rs_mib ?? 0,
            vramMib: hit.vram_mib ?? 0,
            fitChanged: hit.fit_changed ?? null,
          });
        } else {
          setMeasuredKv(null);
        }
      })
      .catch(() => {
        if (!cancelled) setMeasuredKv(null);
      });
    }, 220);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [modelPath, knobs?.ctxTokens, knobs?.kvQuant, knobs?.splitMode, knobs?.batch, knobs?.ubatch, knobs?.parallel, knobs?.stackSig, storeVersion]);

  const kvPerLayer = kvMibPerLayer({
    ctxTokens: knobs?.ctxTokens,
    kvQuant: knobs?.kvQuant,
    nHead: knobs?.modelMeta?.n_head,
    nHeadKv: knobs?.modelMeta?.n_head_kv,
    nEmbd: knobs?.modelMeta?.n_embd,
  });

  const blocks = layerBytes?.per_block_mib.length ?? 0;
  const ctxForKv = knobs?.ctxTokens ?? 0;
  const kvPerBlock = useMemo(() => {
    if (!blocks) return 0;
    if (measuredKv && ctxForKv > 0) {
      // KV is linear in ctx; scale the measured figure to the planned context.
      return (measuredKv.kvMib * (ctxForKv / measuredKv.ctx)) / blocks;
    }
    if (cold && cold.kv_mib > 0) return cold.kv_mib / blocks;
    if (kvPerLayer > 0) return kvPerLayer;
    return 0;
  }, [blocks, measuredKv, ctxForKv, kvPerLayer, cold]);

  // The GGUF total counts tensors the engine keeps on the HOST; a launch reports what it
  // actually placed on the GPUs (+1.3 GB on Q6_K, +0.7 GB on UD-IQ3_XXS). token_embd is a
  // CUDA_Host buffer, so it does not belong on either card's weight term.
  const ggufWeightsMib = layerBytes
    ? layerBytes.per_block_mib.reduce((sum, mib) => sum + mib, 0) +
      (layerBytes.output_mib ?? 0) +
      (layerBytes.other_mib ?? 0)
    : 0;
  const weightScale =
    measuredKv && measuredKv.modelMib > 0 && ggufWeightsMib > 0
      ? measuredKv.modelMib / ggufWeightsMib
      : 1;

  // Overhead is the measured total minus the terms we know: weights on the GPUs and KV.
  // Deriving it beats transporting per-device compute arrays, which arrived short and made a
  // card look free. The per-device SPLIT is not layer-proportional, though: measured compute
  // was 6,539/11,328 MiB on DeepSeek-V4.1 at 512K and 1,655/1,385 MiB on Qwen3.8-27B at 64K,
  // so the sign flips with shape. Use the measured pair only when the ctx matches, else an
  // even split — a layer-count split invents GiB on whichever card carries fewer bytes.
  const overheadTotalMib = measuredKv
    ? Math.max(0, measuredKv.vramMib - measuredKv.modelMib - measuredKv.kvMib)
    : cold?.compute_mib;
  const overheadMib = useMemo(() => {
    if (!overheadTotalMib || overheadTotalMib <= 0) return [];
    const perDevice = measuredKv?.computeMib;
    if (
      perDevice
      && perDevice.length === gpus.length
      && measuredKv?.ctx === ctxForKv
      && perDevice.every((mib) => Number.isFinite(mib) && mib >= 0)
    ) {
      const sum = perDevice.reduce((total, mib) => total + mib, 0);
      if (sum > 0) return perDevice.map((mib) => (overheadTotalMib * mib) / sum);
    }
    return gpus.map(() => overheadTotalMib / gpus.length);
  }, [overheadTotalMib, measuredKv, ctxForKv, gpus.length]);

  // Same free pool the gate/forecast uses (NVML free minus our own lag). A value key keeps
  // a freshly-allocated stack array from rebuilding the plan on every render.
  const slotsKey = runningSlots
    .map(
      (s) =>
        `${s.alias}:${Math.round(s.vramMib)}:${(s.gpuBreakdownMib ?? [])
          .map((mib) => Math.round(mib))
          .join("+")}`,
    )
    .join("|");

  const ncmoeCount = Math.max(0, Math.round(knobs?.nCpuMoe ?? 0));
  const ncmoeStrategy: TrimStrategy =
    ncmoeCount > 0 ? (knobs?.ncmoeStrategy ?? "first") : "first";
  const hasVariableExpertLayers = useMemo(
    () => hasNonUniformExpertLayers(layerBytes?.per_block_expert_mib),
    [layerBytes],
  );
  const moeProfileTokens = moeProfile?.total_tokens ?? 0;
  const hasSmartProfile =
    moeProfileTokens >= 32 && (moeProfile?.profiled_layers ?? 0) >= 2;
  const layerEntropy = useMemo(
    () => (moeProfile ? moeProfile.layers.map((l) => l.entropy) : null),
    [moeProfile],
  );
  // Keep LIGHT/SMART-trimmed layers within GPU-0's prefix so llama_moe_cache pools them into one
  // device cache (single-GPU in-graph lookup + shared LRU).
  const lightPrefixCap = blocks > 0 && gpus.length >= 2 ? Math.max(1, Math.floor(blocks * 0.55)) : blocks;
  const ncmoeTrimIndices = useMemo(() => {
    if (!layerBytes || ncmoeCount <= 0) return [];
    return selectTrimLayerIndices(
      layerBytes.per_block_expert_mib,
      ncmoeCount,
      ncmoeStrategy,
      ncmoeStrategy !== "first" ? lightPrefixCap : undefined,
      ncmoeStrategy === "smart" ? layerEntropy : undefined,
    );
  }, [layerBytes, ncmoeCount, ncmoeStrategy, lightPrefixCap, layerEntropy]);

  const ncmoeOtPattern = useMemo(
    () => (ncmoeStrategy !== "first" ? buildTrimOtPattern(ncmoeTrimIndices) : null),
    [ncmoeStrategy, ncmoeTrimIndices],
  );

  const reapPrunePct = Math.max(0, Math.min(50, Math.round(knobs?.reapPrunePct ?? 0)));
  const reapKeepRatio = 1 - reapPrunePct / 100;

  const ncmoeOffloadedMib = useMemo(() => {
    if (!layerBytes || ncmoeTrimIndices.length === 0) return 0;
    const exp = layerBytes.per_block_expert_mib;
    if (!exp?.length) return 0;
    let sum = 0;
    for (const idx of ncmoeTrimIndices) {
      sum += Math.max(0, exp[idx] ?? 0) * reapKeepRatio * weightScale;
    }
    return sum;
  }, [layerBytes, ncmoeTrimIndices, reapKeepRatio, weightScale]);

  const reapSavedMib = useMemo(() => {
    if (!layerBytes || reapPrunePct <= 0) return 0;
    const exp = layerBytes.per_block_expert_mib;
    if (!exp?.length) return 0;
    const trimmedSet = new Set(ncmoeTrimIndices);
    const pruneFrac = reapPrunePct / 100;
    let sum = 0;
    for (let i = 0; i < exp.length; i++) {
      if (trimmedSet.has(i)) continue;
      sum += Math.max(0, exp[i] ?? 0) * pruneFrac * weightScale;
    }
    return sum;
  }, [layerBytes, reapPrunePct, ncmoeTrimIndices, weightScale]);

  const gpu0MoeCacheAuto = Boolean(knobs?.gpu0MoeCacheAuto) && ncmoeOffloadedMib > 0;
  const gpu0MoeCacheManualMib = !gpu0MoeCacheAuto && ncmoeOffloadedMib > 0
    ? Math.max(0, knobs?.gpu0MoeCacheMib ?? 0)
    : 0;
  const draftTotalMib = Math.max(0, knobs?.draftMib ?? 0);
  const draftOnLastGpu = Boolean(knobs?.draftOnLastGpu);

  const plan: LayerPlan | null = useMemo(() => {
    if (!layerBytes || gpus.length < 2) return null;
    const exp = layerBytes.per_block_expert_mib;
    const trimmedSet = new Set(ncmoeTrimIndices);
    const perBlockMib = layerBytes.per_block_mib.map((mib, i) => {
      const expMib = Math.max(0, exp?.[i] ?? 0);
      const removed = trimmedSet.has(i) ? expMib : expMib * (reapPrunePct / 100);
      return Math.max(0, mib - removed) * weightScale;
    });
    const outputScaledMib = (layerBytes.output_mib ?? 0) * weightScale;
    const otherScaledMib = (layerBytes.other_mib ?? 0) * weightScale;
    const visionMib = Math.max(0, knobs?.visionMib ?? 0);
    const freeMib = computeGpuAvailableList(gpus, runningSlots).map(
      (gb) => Math.max(0, gb) * 1024,
    );
    const draftMib =
      draftTotalMib > 0
        ? gpus.map((_, i) =>
            draftOnLastGpu ? (i === gpus.length - 1 ? draftTotalMib : 0) : i === 0 ? draftTotalMib : 0,
          )
        : undefined;
    let plannedCacheMib = gpu0MoeCacheManualMib;
    if (gpu0MoeCacheAuto) {
      // Size auto DIRECT cache to the pool headroom across all active GPUs (minus 1.75 GiB/card
      // safety margin) so the DP shifts layers from GPU-1 onto GPU-0 until both cards balance.
      const calOverheads = freeMib.map((_, i) => runtimeOverheadMibForDevice(i, calibration));
      const budgets = budgetsFromFree(freeMib, calOverheads, draftMib);
      const budgetSum = budgets.reduce((s, m) => s + m, 0);
      const blocksSum = perBlockMib.reduce((s, m) => s + m, 0);
      const kvSum = kvPerBlock > 0 ? kvPerBlock * perBlockMib.length : 0;
      const rawOvSum =
        overheadMib.length > 0
          ? overheadMib.reduce((s, m) => s + m, 0)
          : Math.max(0, overheadTotalMib ?? 0);
      // Before any launch is recorded for this model, compute buffers are unknown (0); assume
      // ~2 GiB/GPU compute slack so auto-cache never starves GPU-1..N of layer capacity.
      const ovSum = rawOvSum > 0 ? rawOvSum : 2048 * gpus.length;
      const baseTotal = blocksSum + outputScaledMib + otherScaledMib + kvSum + ovSum + visionMib;
      const poolSlackMib = Math.max(0, budgetSum - baseTotal - 2048 * gpus.length);
      plannedCacheMib = Math.min(ncmoeOffloadedMib, poolSlackMib);
    }
    return planFromLive({
      perBlockMib,
      kvMibPerLayer: kvPerBlock > 0 ? kvPerBlock : undefined,
      outputMib: outputScaledMib,
      otherMib: otherScaledMib,
      freeMib,
      overheadMib,
      overheadTotalMib,
      gpu0ExtraMib: visionMib,
      gpu0CacheMib: plannedCacheMib,
      draftMib,
      // rs + vision buffers belong to the launch inventory too (598 + 248 MiB on the 27B).
      calibration,
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps -- slotsKey stands in for the array
  }, [
    layerBytes,
    gpus,
    slotsKey,
    calibration,
    kvPerBlock,
    measuredKv,
    cold,
    weightScale,
    overheadMib,
    overheadTotalMib,
    knobs?.visionMib,
    ncmoeTrimIndices,
    ncmoeOffloadedMib,
    reapPrunePct,
    gpu0MoeCacheAuto,
    gpu0MoeCacheManualMib,
    draftTotalMib,
    draftOnLastGpu,
  ]);

  const kvSource: "measured" | "profile" | "geometry" | "none" =
    measuredKv && measuredKv.kvMib > 0
      ? "measured"
      : cold && cold.kv_mib > 0
        ? "profile"
        : kvPerBlock > 0
          ? "geometry"
          : "none";

  // `batch` is not an input: the FIT projection moves with ctx/ubatch, not batch.
  const fitKey = [
    modelPath,
    measuredKv ? 1 : 0,
    knobs?.ctxTokens,
    knobs?.kvQuant,
    knobs?.ubatch,
  ].join("|");
  useEffect(() => {
    if (!modelPath || measuredKv) {
      setFitProj(null);
      return;
    }
    let cancelled = false;
    const timer = setTimeout(() => {
      void invoke<{ vram_mib: number; exact: boolean } | null>("get_fit_projection", {
        modelPath,
        ctx: knobs?.ctxTokens ?? 0,
        kvQuant: knobs?.kvQuant ?? "",
        batch: knobs?.batch ?? 0,
      })
        .then((hit) => {
          if (!cancelled) setFitProj(hit && hit.vram_mib > 0 ? { vramMib: hit.vram_mib, exact: hit.exact } : null);
        })
        .catch(() => {
          if (!cancelled) setFitProj(null);
        });
    }, 260);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [fitKey]);

  // Journal the plan whenever the configuration changes, so it can be compared against the
  // FIT estimate and the measured launch in `forecast-log.jsonl` (same file, same join).
  const planSigRef = useRef<string>("");
  useEffect(() => {
    if (!plan || !modelPath) return;
    const signature = [
      modelPath,
      knobs?.ctxTokens ?? 0,
      knobs?.kvQuant ?? "",
      knobs?.splitMode ?? "",
      kvSource,
      // The boundaries (and their -ts) are the plan's identity, not the knob set alone.
      plan.ts.join(","),
    ].join("|");
    if (planSigRef.current === signature) return;
    planSigRef.current = signature;
    const overheadMib = plan.totalMib.map(
      (mib, i) => mib - (plan.weightsMib[i] ?? 0) - (plan.kvMib[i] ?? 0),
    );
    void invoke("record_plan_forecast", {
      row: {
        model_path: modelPath,
        ctx: knobs?.ctxTokens ?? null,
        kv_quant: knobs?.kvQuant ?? null,
        split: knobs?.splitMode ?? null,
        plan_total_mib: plan.sumMib,
        gpu_mib: plan.totalMib,
        weights_mib: plan.weightsMib,
        kv_mib: plan.kvMib,
        overhead_mib: overheadMib,
        budgets_mib: plan.budgetsMib,
        ts: plan.ts,
        boundaries: plan.boundaries,
        device_layers: plan.deviceLayers,
        gpu_count: plan.totalMib.length,
        boundary: plan.boundary,
        layers: plan.layerCount,
        kv_mib_per_layer: kvPerBlock,
        // "measured" = scaled from a real launch; "geometry" = header-only guess, which is
        // an upper bound because hybrid-attention models do not cache every block.
        kv_source: measuredKv ? "measured" : cold ? "profile" : kvPerBlock > 0 ? "geometry" : "none",
        // Diagnostics: which raw terms this plan used. The 400K case showed KV from the
        // launch row but only a third of its compute buffers, so the next reproduction has to
        // show the inputs, not just the result.
        measured_compute_mib: measuredKv?.computeMib ?? null,
        measured_model_mib: measuredKv?.modelMib ?? null,
        measured_rs_mib: measuredKv?.rsMib ?? null,
        cold_compute_mib: cold?.compute_mib ?? null,
        weight_scale: weightScale,
        fit_changed: measuredKv?.fitChanged ?? null,
        fit_projection_mib: fitProj?.vramMib ?? null,
      },
    }).catch(() => {
      // Journaling is diagnostic; never let it break the plan.
    });
  }, [plan, modelPath, knobs?.ctxTokens, knobs?.kvQuant, knobs?.splitMode, kvPerBlock, measuredKv, cold, kvSource]);
  return {
    plan,
    /** `-ts` the launch should write for the byte-balanced boundaries. */
    applyTs: plan?.applyTs ?? null,
    layerBytes,
    kvMibPerLayer: kvPerBlock,
    kvSource,
    squeezed: measuredKv?.fitChanged === true,
    fitProjectionMib: fitProj?.vramMib ?? null,
    fitProjectionExact: fitProj?.exact ?? false,
    ncmoeOffloadedMib,
    reapSavedMib,
    ncmoeTrimIndices,
    ncmoeOtPattern,
    hasVariableExpertLayers,
    hasSmartProfile,
    moeProfileTokens,
    blockCount: blocks,
    loading,
  };
}
