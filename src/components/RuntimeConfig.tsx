import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { gpuTierIntervalsMs } from "../context/TelemetryContext";
import {
  DEFAULT_SSE_GEN_MS,
  SSE_GEN_CADENCE_OPTIONS,
  TELEMETRY_POLL,
  clampTelemetryPollMs,
  loadPcieThroughputEnabled,
  loadSseGenIntervalMs,
  loadTelemetryPollIntervals,
  savePcieThroughputEnabled,
  saveSseGenIntervalMs,
  saveTelemetryPollMs,
  type TelemetryPollSource,
} from "../lib/storage";
import ConfigTabShell, { configShellStyles } from "./ConfigTabShell";

const MONITOR_ROWS: Array<{ source: TelemetryPollSource; label: string }> = [
  { source: "gpu", label: "GPU" },
  { source: "cpu", label: "CPU" },
  { source: "ram", label: "RAM" },
];

const ENGINE_ROWS: Array<{ source: TelemetryPollSource; label: string }> = [
  { source: "fusion", label: "FUSION" },
  { source: "disk", label: "DISK I/O" },
];

const POLL_ROWS = [...MONITOR_ROWS, ...ENGINE_ROWS];

type RuntimeSettingsStatus = {
  session_log: boolean;
  session_log_active: boolean;
  session_log_env: boolean | null;
  session_dir: string | null;
  cpu_affinity: string;
  cpu_http_split_ccd: boolean;
  cpu_has_dual_ccd: boolean;
  cpu_fast_sampling: boolean;
  large_pages: boolean;
  large_pages_privilege: boolean;
  moe_cache_prewarm: boolean;
  moe_cache_prefetch: string;
  cuda_graph_debug: boolean;
  cuda_pdl: boolean;
  cuda_p2p: boolean;
  cuda_blackwell_fast: boolean;
  cuda_ar_p2p_slots: number;
  cuda_ar_p2p_blocks: number;
  cuda_ar_p2p_spin_ns: number;
  cuda_ar_graph: boolean;
  cuda_bw_min_n: number;
  cuda_bw_moe: boolean;
  cuda_bw_fattn: boolean;
  cuda_bw_repack: "cache" | "stream" | "async";
  cuda_bw_hc: boolean;
  cuda_bw_topk: boolean;
  cuda_bw_mpad: boolean;
  cuda_bw_l2_persist_mb: number;
};

function Chip({
  active,
  disabled,
  label,
  onClick,
}: {
  active: boolean;
  disabled?: boolean;
  label: string;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      disabled={disabled}
      onClick={onClick}
      className={`type-label font-mono px-2 py-0.5 rounded-sm border ${
        active ? "value-chip-active" : "value-chip"
      } disabled:opacity-40`}
    >
      {label}
    </button>
  );
}

export default function RuntimeConfig() {
  const [status, setStatus] = useState<RuntimeSettingsStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  // Telemetry cadences — persisted, and TelemetryContext re-arms on the storage notify.
  const [pollMs, setPollMs] = useState(loadTelemetryPollIntervals);
  const [pcieOn, setPcieOn] = useState(loadPcieThroughputEnabled);
  const [sseGenMs, setSseGenMs] = useState(loadSseGenIntervalMs);

  const setPoll = (source: TelemetryPollSource, ms: number) => {
    saveTelemetryPollMs(source, ms);
    setPollMs((prev) => ({ ...prev, [source]: clampTelemetryPollMs(source, ms) }));
  };

  const setPcie = (on: boolean) => {
    setPcieOn(on);
    savePcieThroughputEnabled(on);
  };

  const setSseGen = (ms: number) => {
    saveSseGenIntervalMs(ms);
    setSseGenMs(loadSseGenIntervalMs());
  };

  const resetPoll = () => {
    for (const { source } of POLL_ROWS) {
      saveTelemetryPollMs(source, TELEMETRY_POLL[source].defaultMs);
    }
    savePcieThroughputEnabled(true);
    saveSseGenIntervalMs(DEFAULT_SSE_GEN_MS);
    setPollMs(loadTelemetryPollIntervals());
    setPcieOn(true);
    setSseGenMs(DEFAULT_SSE_GEN_MS);
  };

  const gpuTiers = gpuTierIntervalsMs(pollMs.gpu);

  const renderPollRow = ({ source, label }: { source: TelemetryPollSource; label: string }) => {
    const spec = TELEMETRY_POLL[source];
    const ms = pollMs[source];
    const title =
      source === "fusion"
        ? `FUSION tick — ${ms} ms (shared stderr flush and SSE fusion meter cadence)`
        : source === "disk"
          ? `DISK I/O PDH sampler — ${ms} ms, active only while a model is booting`
          : `${label} polling — ${ms} ms`;
    return (
      <label key={source} className="cfg-poll-row" title={title}>
        <span className="cfg-poll-row__label">{label}</span>
        <input
          type="range"
          className="cfg-poll-slider"
          min={spec.minMs}
          max={spec.maxMs}
          step={spec.stepMs}
          value={ms}
          onChange={(e) => setPoll(source, Number(e.target.value))}
          aria-label={`${label} polling interval`}
        />
        <span className="cfg-poll-row__value">
          {ms} ms
          <span className="cfg-poll-row__hz"> · {(1000 / ms).toFixed(1)} Hz</span>
        </span>
      </label>
    );
  };

  const load = useCallback(async () => {
    try {
      setError(null);
      const next = await invoke<RuntimeSettingsStatus>("get_runtime_settings");
      setStatus(next);
    } catch (e) {
      setError(typeof e === "string" ? e : String(e));
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  const save = async (patch: {
    session_log?: boolean;
    cpu_affinity?: string;
    cpu_http_split_ccd?: boolean;
    cpu_fast_sampling?: boolean;
    large_pages?: boolean;
    moe_cache_prewarm?: boolean;
    moe_cache_prefetch?: string;
    cuda_graph_debug?: boolean;
    cuda_pdl?: boolean;
    cuda_p2p?: boolean;
    cuda_blackwell_fast?: boolean;
    cuda_ar_p2p_slots?: number;
    cuda_ar_p2p_blocks?: number;
    cuda_ar_p2p_spin_ns?: number;
    cuda_ar_graph?: boolean;
    cuda_bw_min_n?: number;
    cuda_bw_moe?: boolean;
    cuda_bw_fattn?: boolean;
    cuda_bw_repack?: "cache" | "stream" | "async";
    cuda_bw_hc?: boolean;
    cuda_bw_topk?: boolean;
    cuda_bw_mpad?: boolean;
    cuda_bw_l2_persist_mb?: number;
  }) => {
    if (!status) return;
    setBusy(true);
    setError(null);
    try {
      const next = await invoke<RuntimeSettingsStatus>("set_runtime_settings", {
        sessionLog: patch.session_log ?? status.session_log,
        cpuAffinity: patch.cpu_affinity ?? status.cpu_affinity,
        cpuHttpSplitCcd: patch.cpu_http_split_ccd ?? status.cpu_http_split_ccd,
        cpuFastSampling: patch.cpu_fast_sampling ?? status.cpu_fast_sampling,
        largePages: patch.large_pages ?? status.large_pages,
        moeCachePrewarm: patch.moe_cache_prewarm ?? status.moe_cache_prewarm,
        moeCachePrefetch: patch.moe_cache_prefetch ?? status.moe_cache_prefetch,
        cudaGraphDebug: patch.cuda_graph_debug ?? status.cuda_graph_debug,
        cudaPdl: patch.cuda_pdl ?? status.cuda_pdl,
        cudaP2p: patch.cuda_p2p ?? status.cuda_p2p,
        cudaBlackwellFast: patch.cuda_blackwell_fast ?? status.cuda_blackwell_fast,
        cudaArP2pSlots: patch.cuda_ar_p2p_slots ?? status.cuda_ar_p2p_slots,
        cudaArP2pBlocks: patch.cuda_ar_p2p_blocks ?? status.cuda_ar_p2p_blocks,
        cudaArP2pSpinNs: patch.cuda_ar_p2p_spin_ns ?? status.cuda_ar_p2p_spin_ns,
        cudaArGraph: patch.cuda_ar_graph ?? status.cuda_ar_graph,
        cudaBwMinN: patch.cuda_bw_min_n ?? status.cuda_bw_min_n,
        cudaBwMoe: patch.cuda_bw_moe ?? status.cuda_bw_moe,
        cudaBwFattn: patch.cuda_bw_fattn ?? status.cuda_bw_fattn,
        cudaBwRepack: patch.cuda_bw_repack ?? status.cuda_bw_repack,
        cudaBwHc: patch.cuda_bw_hc ?? status.cuda_bw_hc,
        cudaBwTopk: patch.cuda_bw_topk ?? status.cuda_bw_topk,
        cudaBwMpad: patch.cuda_bw_mpad ?? status.cuda_bw_mpad,
        cudaBwL2PersistMb: patch.cuda_bw_l2_persist_mb ?? status.cuda_bw_l2_persist_mb,
      });
      setStatus(next);
    } catch (e) {
      setError(typeof e === "string" ? e : String(e));
    } finally {
      setBusy(false);
    }
  };

  if (!status) {
    return (
      <div className="flex-1 flex items-center justify-center">
        <span className="type-body font-mono cfg-mut animate-pulse">LOADING RUNTIME…</span>
      </div>
    );
  }

  const envLocked = status.session_log_env != null;
  const affinityMode = status.cpu_affinity;
  const sessionLogOn = (status.session_log && !envLocked) || status.session_log_env === true;
  const affinityLabel =
    affinityMode === "auto" ? "PIN 8T" : affinityMode === "vcache16" ? "PIN 16T" : "OFF";

  return (
    <ConfigTabShell
      kicker="RUNTIME"
      left={
        <>
          <div className={configShellStyles.pills}>
            <span className={`${configShellStyles.pill} ${sessionLogOn ? configShellStyles.pillOk : ""}`}>
              SESSION LOG {sessionLogOn ? "ON" : "OFF"}
            </span>
            <span className={`${configShellStyles.pill} ${affinityMode !== "off" ? configShellStyles.pillOk : ""}`}>
              AFFINITY {affinityLabel}
              {affinityMode !== "off" && status.cpu_http_split_ccd && status.cpu_has_dual_ccd
                ? " · SPLIT"
                : ""}
            </span>
            {!status.cpu_fast_sampling ? (
              <span className={configShellStyles.pill}>FAST SAMPLING OFF</span>
            ) : null}
            <span
              className={`${configShellStyles.pill} ${
                status.large_pages && status.large_pages_privilege ? configShellStyles.pillOk : ""
              }`}
            >
              LARGE PAGES {status.large_pages ? "ON" : "OFF"}
            </span>
            <span
              className={`${configShellStyles.pill} ${
                status.moe_cache_prewarm ? configShellStyles.pillOk : ""
              }`}
            >
              MOE PRE-WARM {status.moe_cache_prewarm ? "ON" : "OFF"}
            </span>
            <span className={`${configShellStyles.pill} ${pcieOn ? configShellStyles.pillOk : ""}`}>
              PCIE {pcieOn ? "ON" : "OFF"}
            </span>
            <span className={`${configShellStyles.pill} ${status.cuda_pdl ? configShellStyles.pillOk : ""}`}>
              PDL {status.cuda_pdl ? "ON" : "OFF"}
            </span>
            {status.cuda_p2p ? (
              <span className={`${configShellStyles.pill} ${configShellStyles.pillOk}`}>
                P2P ON
              </span>
            ) : null}
            {status.cuda_blackwell_fast ? (
              <span className={`${configShellStyles.pill} ${configShellStyles.pillOk}`}>
                BW FAST ON
                {status.cuda_bw_repack !== "cache"
                  ? ` · ${status.cuda_bw_repack.toUpperCase()}`
                  : ""}
                {status.cuda_bw_l2_persist_mb > 0
                  ? ` · L2 ${status.cuda_bw_l2_persist_mb}M`
                  : ""}
              </span>
            ) : null}
            {status.cuda_graph_debug ? (
              <span className={`${configShellStyles.pill} ${configShellStyles.pillOk}`}>
                GRAPH DEBUG ON
              </span>
            ) : null}
          </div>
          <span className={configShellStyles.hint}>
            Host process policy, not model parameters. Session log writes under config/logs/sessions.
          </span>
        </>
      }
      banner={
        error ? (
          <div className={`${configShellStyles.banner} ${configShellStyles.bannerError}`}>
            {error}
          </div>
        ) : null
      }
    >
      <div className="space-y-3">
        <div className="theme-surface-row rounded-sm p-3 flex flex-col gap-2">
          <div className="flex items-start justify-between gap-3">
            <div className="min-w-0">
              <p className="type-body font-mono theme-accent-text tracking-wider">SESSION LOG</p>
              <p className="type-tiny font-mono cfg-mut mt-0.5 leading-relaxed">
                Engine stderr, stdout, and launch.cmd. On by default. BLACKWELL_SESSION_LOG=0/1
                overrides this switch.
              </p>
            </div>
            <div className="flex gap-1 flex-shrink-0">
              <Chip
                label="ON"
                active={status.session_log && !envLocked || status.session_log_env === true}
                disabled={busy || envLocked}
                onClick={() => void save({ session_log: true })}
              />
              <Chip
                label="OFF"
                active={!status.session_log && !envLocked || status.session_log_env === false}
                disabled={busy || envLocked}
                onClick={() => void save({ session_log: false })}
              />
            </div>
          </div>
          <p className="type-tiny font-mono cfg-mut--a70">
            {envLocked
              ? `Env lock: BLACKWELL_SESSION_LOG=${status.session_log_env ? "1" : "0"} — switch ignored.`
              : status.session_log_active
                ? "Capturing this session."
                : "Capture paused. New lines are not written until you turn it back on."}
            {status.session_dir ? ` ${status.session_dir}` : ""}
          </p>
        </div>

        <div className="theme-surface-row rounded-sm p-3 flex flex-col gap-2">
          <div className="flex items-start justify-between gap-3">
            <div className="min-w-0">
              <p className="type-body font-mono theme-accent-text tracking-wider">
                CPU AFFINITY &amp; SAMPLING
              </p>
              <p className="type-tiny font-mono cfg-mut mt-0.5 leading-relaxed">
                PIN 8T pins the high half of the V-Cache CCD (8 threads). PIN 16T pins the full
                V-Cache CCD (16 threads). HTTP SPLIT (dual-CCD X3D only) keeps main loop + sampling
                on V-Cache CCD0 while offloading HTTP/SSE streaming workers to compute CCD1
                (LLAMA_SERVER_MAIN_CPU_MASK / LLAMA_SERVER_HTTP_CPU_MASK) to prevent CCD0
                oversubscription at high concurrency (&times;48–&times;64). FAST SAMPLING enables
                SSE2 read-only argmax / top-K pre-filtering to eliminate the 3 MiB/slot vocab copy
                (OFF sets LLAMA_FAST_CPU_SAMPLING=0 for A/B).
              </p>
            </div>
            <div className="flex flex-col items-end gap-1.5 flex-shrink-0">
              <div className="flex items-center gap-1">
                <span className="type-tiny font-mono cfg-mut--a70 mr-1">AFFINITY</span>
                <Chip
                  label="PIN 8T"
                  active={affinityMode === "auto"}
                  disabled={busy}
                  onClick={() => void save({ cpu_affinity: "auto" })}
                />
                <Chip
                  label="PIN 16T"
                  active={affinityMode === "vcache16"}
                  disabled={busy}
                  onClick={() => void save({ cpu_affinity: "vcache16" })}
                />
                <Chip
                  label="OFF"
                  active={affinityMode === "off"}
                  disabled={busy}
                  onClick={() => void save({ cpu_affinity: "off" })}
                />
              </div>
              {affinityMode !== "off" && (
                <div className="flex items-center gap-1">
                  <span className="type-tiny font-mono cfg-mut--a70 mr-1">HTTP SPLIT</span>
                  <Chip
                    label="CCD1"
                    active={status.cpu_http_split_ccd}
                    disabled={busy || !status.cpu_has_dual_ccd}
                    onClick={() => void save({ cpu_http_split_ccd: true })}
                  />
                  <Chip
                    label="SAME"
                    active={!status.cpu_http_split_ccd}
                    disabled={busy || !status.cpu_has_dual_ccd}
                    onClick={() => void save({ cpu_http_split_ccd: false })}
                  />
                </div>
              )}
              <div className="flex items-center gap-1">
                <span className="type-tiny font-mono cfg-mut--a70 mr-1">FAST SAMPLING</span>
                <Chip
                  label="ON"
                  active={status.cpu_fast_sampling}
                  disabled={busy}
                  onClick={() => void save({ cpu_fast_sampling: true })}
                />
                <Chip
                  label="OFF"
                  active={!status.cpu_fast_sampling}
                  disabled={busy}
                  onClick={() => void save({ cpu_fast_sampling: false })}
                />
              </div>
            </div>
          </div>
          <p className="type-tiny font-mono cfg-mut--a70">
            {status.cpu_has_dual_ccd
              ? "Asymmetric dual-CCD X3D topology detected — HTTP SPLIT available."
              : "Single-CCD or symmetric CPU detected — HTTP SPLIT inactive."}{" "}
            Engine needs restart (model reload) for these settings to take effect.
          </p>
        </div>

        <div className="theme-surface-row rounded-sm p-3 flex flex-col gap-2">
          <div className="flex items-start justify-between gap-3">
            <div className="min-w-0">
              <p className="type-body font-mono theme-accent-text tracking-wider">
                LARGE PAGES (2 MiB)
              </p>
              <p className="type-tiny font-mono cfg-mut mt-0.5 leading-relaxed">
                Uses Windows 2 MiB pages for host CPU weight arenas (&ge; 64 MiB) on DIO/none
                loads — cuts page-table teardown on exit and reduces TLB pressure on large MoE
                offloads. OFF sets GGML_NO_LARGE_PAGES=1 on spawned engines for A/B testing.
              </p>
            </div>
            <div className="flex gap-1 flex-shrink-0">
              <Chip
                label="ON"
                active={status.large_pages}
                disabled={busy}
                onClick={() => void save({ large_pages: true })}
              />
              <Chip
                label="OFF"
                active={!status.large_pages}
                disabled={busy}
                onClick={() => void save({ large_pages: false })}
              />
            </div>
          </div>
          <p className="type-tiny font-mono cfg-mut--a70">
            {status.large_pages_privilege
              ? "SeLockMemoryPrivilege held on this account."
              : "SeLockMemoryPrivilege not assigned — Windows will fall back to 4 KiB pages until Lock Pages in Memory is granted."}{" "}
            Engine needs restart (model reload) for this to take effect.
          </p>
        </div>

        <div className="theme-surface-row rounded-sm p-3 flex flex-col gap-2">
          <div className="flex items-start justify-between gap-3">
            <div className="min-w-0">
              <p className="type-body font-mono theme-accent-text tracking-wider">
                MOE SMART CACHE
              </p>
              <p className="type-tiny font-mono cfg-mut mt-0.5 leading-relaxed">
                Persists per-model expert hotness profiles (MCP1) under config/cache/moe-profiles
                to bulk-DMA pre-warm VRAM cache slots on boot (instant hot hit rate from token 1)
                and unlock entropy-guided SMART layer trimming. NVMe prefetch runs a low-priority
                direct-I/O read-ahead ring on SSD-paged (--no-host) models; AUTO self-throttles
                below 15% prediction accuracy.
              </p>
            </div>
            <div className="flex flex-col items-end gap-1.5 flex-shrink-0">
              <div className="flex items-center gap-1">
                <span className="type-tiny font-mono cfg-mut--a70 mr-1">PRE-WARM</span>
                <Chip
                  label="ON"
                  active={status.moe_cache_prewarm}
                  disabled={busy}
                  onClick={() => void save({ moe_cache_prewarm: true })}
                />
                <Chip
                  label="OFF"
                  active={!status.moe_cache_prewarm}
                  disabled={busy}
                  onClick={() => void save({ moe_cache_prewarm: false })}
                />
              </div>
              <div className="flex items-center gap-1">
                <span className="type-tiny font-mono cfg-mut--a70 mr-1">NVME PREFETCH</span>
                <Chip
                  label="AUTO"
                  active={status.moe_cache_prefetch === "auto"}
                  disabled={busy}
                  onClick={() => void save({ moe_cache_prefetch: "auto" })}
                />
                <Chip
                  label="ON"
                  active={status.moe_cache_prefetch === "on"}
                  disabled={busy}
                  onClick={() => void save({ moe_cache_prefetch: "on" })}
                />
                <Chip
                  label="OFF"
                  active={status.moe_cache_prefetch === "off"}
                  disabled={busy}
                  onClick={() => void save({ moe_cache_prefetch: "off" })}
                />
              </div>
            </div>
          </div>
          <p className="type-tiny font-mono cfg-mut--a70">
            Applied automatically on next MoE engine launch.
          </p>
        </div>

        <div className="theme-surface-row rounded-sm p-3 flex flex-col gap-2">
          <div className="flex items-start justify-between gap-3">
            <div className="min-w-0">
              <p className="type-body font-mono theme-accent-text tracking-wider">
                CUDA INTERNALS &amp; VITALS
              </p>
              <p className="type-tiny font-mono cfg-mut mt-0.5 leading-relaxed">
                Launch-time CUDA scheduler switches for diagnostics and A/B testing. GRAPH DEBUG
                sets GGML_CUDA_GRAPH_DEBUG=1 to log the exact op whenever CUDA graphs fall back or
                rebuild. PDL controls Programmatic Dependent Launch (GGML_CUDA_PDL=0 when OFF).
                CUDA P2P sets GGML_CUDA_P2P=1 to enable direct GPU↔GPU peer access and VMM peer
                grants (active in TCC mode on P2P-capable topologies). BW FAST sets
                GGML_CUDA_BLACKWELL_FAST=1 to enable the opt-in sm_120a prefill fast-path (NVFP4 /
                MXFP8 cuBLASLt GEMM + MXFP8 FlashAttention). Live /vitals readouts appear in the
                bottom-bezel VITALS eject tray.
              </p>
            </div>
            <div className="flex flex-col items-end gap-1.5 flex-shrink-0">
              <div className="flex items-center gap-1">
                <span className="type-tiny font-mono cfg-mut--a70 mr-1">GRAPH DEBUG</span>
                <Chip
                  label="ON"
                  active={status.cuda_graph_debug}
                  disabled={busy}
                  onClick={() => void save({ cuda_graph_debug: true })}
                />
                <Chip
                  label="OFF"
                  active={!status.cuda_graph_debug}
                  disabled={busy}
                  onClick={() => void save({ cuda_graph_debug: false })}
                />
              </div>
              <div className="flex items-center gap-1">
                <span className="type-tiny font-mono cfg-mut--a70 mr-1">CUDA PDL</span>
                <Chip
                  label="ON"
                  active={status.cuda_pdl}
                  disabled={busy}
                  onClick={() => void save({ cuda_pdl: true })}
                />
                <Chip
                  label="OFF"
                  active={!status.cuda_pdl}
                  disabled={busy}
                  onClick={() => void save({ cuda_pdl: false })}
                />
              </div>
              <div className="flex items-center gap-1">
                <span className="type-tiny font-mono cfg-mut--a70 mr-1">CUDA P2P</span>
                <Chip
                  label="ON"
                  active={status.cuda_p2p}
                  disabled={busy}
                  onClick={() => void save({ cuda_p2p: true })}
                />
                <Chip
                  label="OFF"
                  active={!status.cuda_p2p}
                  disabled={busy}
                  onClick={() => void save({ cuda_p2p: false })}
                />
              </div>
              <div className="flex items-center gap-1">
                <span className="type-tiny font-mono cfg-mut--a70 mr-1">BW FAST</span>
                <Chip
                  label="ON"
                  active={status.cuda_blackwell_fast}
                  disabled={busy}
                  onClick={() => void save({ cuda_blackwell_fast: true })}
                />
                <Chip
                  label="OFF"
                  active={!status.cuda_blackwell_fast}
                  disabled={busy}
                  onClick={() => void save({ cuda_blackwell_fast: false })}
                />
              </div>
            </div>
          </div>
          <p className="type-tiny font-mono cfg-mut--a70">
            Engine needs restart (model reload) for these switches to take effect.
          </p>
        </div>

        {(status.cuda_p2p || status.cuda_blackwell_fast) && (
          <div className="theme-surface-row rounded-sm p-3 flex flex-col gap-2">
            <div className="flex items-start justify-between gap-3">
              <div className="min-w-0">
                <p className="type-body font-mono theme-accent-text tracking-wider">
                  P2P ALLREDUCE &amp; BLACKWELL A/B TUNING
                </p>
                <p className="type-tiny font-mono cfg-mut mt-0.5 leading-relaxed">
                  Experimental launch knobs for A/B benchmarking P2P AllReduce decode overhead
                  (AR RING slots, CTA BLOCKS, local-VRAM SPIN) and Blackwell fast-path batch cutoff
                  (MIN BATCH + per-track MOE / FATTN gates). Only non-default values emit env vars.
                </p>
              </div>
              <div className="flex gap-1 flex-shrink-0">
                <Chip
                  label="DEFAULTS"
                  active={false}
                  disabled={busy}
                  onClick={() =>
                    void save({
                      cuda_ar_p2p_slots: 2,
                      cuda_ar_p2p_blocks: 0,
                      cuda_ar_p2p_spin_ns: 20,
                      cuda_ar_graph: true,
                      cuda_bw_min_n: 64,
                      cuda_bw_moe: true,
                      cuda_bw_fattn: true,
                      cuda_bw_repack: "cache",
                      cuda_bw_hc: true,
                      cuda_bw_topk: true,
                      cuda_bw_mpad: true,
                      cuda_bw_l2_persist_mb: 0,
                    })
                  }
                />
              </div>
            </div>
            <div className="flex flex-col gap-1.5">
              {status.cuda_p2p && (
                <>
                  <div className="flex items-center justify-between gap-2">
                    <span className="type-tiny font-mono cfg-mut--a70">
                      AR RING (GGML_CUDA_AR_P2P_SLOTS — 2=L2-hot default; 16/32/64 for A/B)
                    </span>
                    <div className="flex items-center gap-1 flex-shrink-0">
                      {[2, 16, 32, 64].map((v) => (
                        <Chip
                          key={v}
                          label={String(v)}
                          active={status.cuda_ar_p2p_slots === v}
                          disabled={busy}
                          onClick={() => void save({ cuda_ar_p2p_slots: v })}
                        />
                      ))}
                    </div>
                  </div>
                  <div className="flex items-center justify-between gap-2">
                    <span className="type-tiny font-mono cfg-mut--a70">
                      AR BLOCKS (GGML_CUDA_AR_P2P_BLOCKS — AUTO=8 CTAs; 1/2/4 for A/B)
                    </span>
                    <div className="flex items-center gap-1 flex-shrink-0">
                      {[0, 1, 2, 4, 8].map((v) => (
                        <Chip
                          key={v}
                          label={v === 0 ? "AUTO" : String(v)}
                          active={status.cuda_ar_p2p_blocks === v}
                          disabled={busy}
                          onClick={() => void save({ cuda_ar_p2p_blocks: v })}
                        />
                      ))}
                    </div>
                  </div>
                  <div className="flex items-center justify-between gap-2">
                    <span className="type-tiny font-mono cfg-mut--a70">
                      AR SPIN (GGML_CUDA_AR_P2P_SPIN_NS — local VRAM arrival poll)
                    </span>
                    <div className="flex items-center gap-1 flex-shrink-0">
                      {[0, 20, 100].map((v) => (
                        <Chip
                          key={v}
                          label={`${v}ns`}
                          active={status.cuda_ar_p2p_spin_ns === v}
                          disabled={busy}
                          onClick={() => void save({ cuda_ar_p2p_spin_ns: v })}
                        />
                      ))}
                    </div>
                  </div>
                  <div className="flex items-center justify-between gap-2">
                    <span className="type-tiny font-mono cfg-mut--a70">
                      AR GRAPH (GGML_CUDA_AR_GRAPH — whole-model 1-graph/GPU over P2P AR)
                    </span>
                    <div className="flex items-center gap-1 flex-shrink-0">
                      <Chip
                        label="ON"
                        active={status.cuda_ar_graph}
                        disabled={busy}
                        onClick={() => void save({ cuda_ar_graph: true })}
                      />
                      <Chip
                        label="OFF"
                        active={!status.cuda_ar_graph}
                        disabled={busy}
                        onClick={() => void save({ cuda_ar_graph: false })}
                      />
                    </div>
                  </div>
                </>
              )}
              {status.cuda_blackwell_fast && (
                <>
                  <div className="flex items-center justify-between gap-2">
                    <span className="type-tiny font-mono cfg-mut--a70">
                      BW MIN BATCH (GGML_CUDA_BLACKWELL_FAST_MIN_N — 64=default; &lt;32 hurts x24 TG)
                    </span>
                    <div className="flex items-center gap-1 flex-shrink-0">
                      {[16, 24, 32, 64].map((v) => (
                        <Chip
                          key={v}
                          label={String(v)}
                          active={status.cuda_bw_min_n === v}
                          disabled={busy}
                          onClick={() => void save({ cuda_bw_min_n: v })}
                        />
                      ))}
                    </div>
                  </div>
                  <div className="flex items-center justify-between gap-2">
                    <span className="type-tiny font-mono cfg-mut--a70">
                      BW SUB-TRACKS (isolate MXFP8 MoE / FA / HC / Top-K / M-Pad sidecars for A/B)
                    </span>
                    <div className="flex items-center gap-1 flex-shrink-0">
                      <Chip
                        label={`MOE ${status.cuda_bw_moe ? "ON" : "OFF"}`}
                        active={status.cuda_bw_moe}
                        disabled={busy}
                        onClick={() => void save({ cuda_bw_moe: !status.cuda_bw_moe })}
                      />
                      <Chip
                        label={`FATTN ${status.cuda_bw_fattn ? "ON" : "OFF"}`}
                        active={status.cuda_bw_fattn}
                        disabled={busy}
                        onClick={() => void save({ cuda_bw_fattn: !status.cuda_bw_fattn })}
                      />
                      <Chip
                        label={`HC ${status.cuda_bw_hc ? "ON" : "OFF"}`}
                        active={status.cuda_bw_hc}
                        disabled={busy}
                        onClick={() => void save({ cuda_bw_hc: !status.cuda_bw_hc })}
                      />
                      <Chip
                        label={`TOPK ${status.cuda_bw_topk ? "ON" : "OFF"}`}
                        active={status.cuda_bw_topk}
                        disabled={busy}
                        onClick={() => void save({ cuda_bw_topk: !status.cuda_bw_topk })}
                      />
                      <Chip
                        label={`M-PAD ${status.cuda_bw_mpad ? "ON" : "OFF"}`}
                        active={status.cuda_bw_mpad}
                        disabled={busy}
                        onClick={() => void save({ cuda_bw_mpad: !status.cuda_bw_mpad })}
                      />
                    </div>
                  </div>
                  <div className="flex items-center justify-between gap-2">
                    <span className="type-tiny font-mono cfg-mut--a70">
                      BW REPACK (CACHE=persistent MXFP8 · STREAM/ASYNC=0 GiB on-the-fly)
                    </span>
                    <div className="flex items-center gap-1 flex-shrink-0">
                      {(
                        [
                          { id: "cache", label: "CACHE" },
                          { id: "stream", label: "STREAM" },
                          { id: "async", label: "ASYNC" },
                        ] as const
                      ).map((opt) => (
                        <Chip
                          key={opt.id}
                          label={opt.label}
                          active={status.cuda_bw_repack === opt.id}
                          disabled={busy}
                          onClick={() => void save({ cuda_bw_repack: opt.id })}
                        />
                      ))}
                    </div>
                  </div>
                  <div className="flex items-center justify-between gap-2">
                    <span
                      className="type-tiny font-mono cfg-mut--a70"
                      title="Opt-in CUDA persisting L2 window (clamped to GPU hardware cap: 80 MiB RTX PRO 6000 / 60 MiB RTX 5090). Measured fastest OFF on dense and Qwen4 MoE (cuBLASLt MXFP8 uses full 128 MiB normal L2); exposed for A/B."
                    >
                      L2 PERSIST MiB (GGML_CUDA_L2_PERSIST_MB — OFF=fastest default; HW cap 80M/60M)
                    </span>
                    <div className="flex items-center gap-1 flex-shrink-0">
                      {[0, 16, 32, 48, 64].map((mb) => (
                        <Chip
                          key={mb}
                          label={mb === 0 ? "OFF" : `${mb}M`}
                          active={status.cuda_bw_l2_persist_mb === mb}
                          disabled={busy}
                          onClick={() => void save({ cuda_bw_l2_persist_mb: mb })}
                        />
                      ))}
                    </div>
                  </div>
                </>
              )}
            </div>
            <p className="type-tiny font-mono cfg-mut--a70">
              Engine needs restart (model reload) for tuning overrides to take effect.
            </p>
          </div>
        )}

        <div className="theme-surface-row rounded-sm p-3 flex flex-col gap-2">
          <div className="flex items-start justify-between gap-3">
            <div className="min-w-0">
              <p className="type-body font-mono theme-accent-text tracking-wider">
                TELEMETRY POLLING
              </p>
              <p className="type-tiny font-mono cfg-mut mt-0.5 leading-relaxed">
                Refresh cadence for the hardware monitor (GPU / CPU / RAM) and the app-wide engine
                ticks (FUSION drives stderr log batching and SSE fusion meters, DISK I/O is the PDH
                sampler). Lower is fresher and costs more CPU/GPU — 250 ms is 4 Hz, 100 ms is
                10 Hz.
              </p>
            </div>
            <div className="flex gap-1 flex-shrink-0">
              <Chip label="DEFAULT" active={false} onClick={resetPoll} />
            </div>
          </div>
          <div className="cfg-poll-rows flex flex-col gap-1.5">
            {MONITOR_ROWS.map(renderPollRow)}
            <div className="cfg-poll-row cfg-poll-row--toggle">
              <span className="cfg-poll-row__label">PCIE</span>
              <span
                className="cfg-poll-row__note"
                title="nvmlDeviceGetPcieThroughput costs ~32 ms per call per card. One card refreshes per scan, cached 1 s; OFF reads no link counters at all."
              >
                Link counters ~32 ms/card — one card per scan, 1 s cache
              </span>
              <div className="flex items-center gap-1 flex-shrink-0">
                <Chip label="ON" active={pcieOn} onClick={() => setPcie(true)} />
                <Chip label="OFF" active={!pcieOn} onClick={() => setPcie(false)} />
              </div>
            </div>
            <div className="cfg-poll-divider" aria-hidden="true" />
            <div className="cfg-poll-row cfg-poll-row--toggle">
              <span className="cfg-poll-row__label">ENGINE SSE</span>
              <span
                className="cfg-poll-row__note"
                title="Live /events/sse decode-progress cadence on llama-server (auto-scales up to 500 ms/slot above 8 busy slots). MIN suppresses mid-decode frames completely while keeping exact end-of-run TG / PP / SPEC ACC."
              >
                Live decode stream (auto-scales at 9+ slots; MIN = end-of-run only)
              </span>
              <div className="flex items-center gap-1 flex-shrink-0">
                {SSE_GEN_CADENCE_OPTIONS.map((opt) => (
                  <Chip
                    key={opt.ms}
                    label={opt.label}
                    active={sseGenMs === opt.ms}
                    onClick={() => setSseGen(opt.ms)}
                  />
                ))}
              </div>
            </div>
            {ENGINE_ROWS.map(renderPollRow)}
          </div>
          <p className="type-tiny font-mono cfg-mut--a70">
            GPU background {gpuTiers.normal} ms · idle {gpuTiers.idle} ms. ENGINE SSE controls
            llama-server&apos;s live decode push rate (reconnects live, no engine restart). FUSION
            is the app render/stderr tick. DISK I/O only samples while a model boots. All changes
            apply immediately.
          </p>
        </div>
      </div>
    </ConfigTabShell>
  );
}
