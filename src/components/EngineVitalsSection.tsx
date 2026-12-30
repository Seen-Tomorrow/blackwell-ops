import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useTauriListen } from "../hooks/useTauriListen";
import { dualPrimaryPaintsFirst } from "../hooks/useFusionDisplayMode";
import { EVENTS, type BenchRunStartedDetail } from "../lib/events";
import { DEFAULT_BINARY_PROFILE, ENV_META, type Env } from "../lib/foundry_constants";
import { aliasRole } from "../lib/harnessBinding";
import {
  loadCatalogEndpointsAbCompare,
  loadVitalsAutoReset,
  saveVitalsAutoReset,
} from "../lib/storage";
import type { EngineVitalsEntry, StackEntry } from "../lib/types";
import styles from "./EngineVitalsSection.module.css";

function shortProfileTag(binaryProfile?: string): string | null {
  const key = (binaryProfile || DEFAULT_BINARY_PROFILE).trim().toLowerCase() as Env;
  const label = ENV_META[key]?.label ?? key.toUpperCase();
  const token = label.trim().split(/\s+/)[0];
  return token ? token.toUpperCase() : null;
}

const LIVE_POLL_MS = 1000;

function slotKey(entry: Pick<EngineVitalsEntry, "slot" | "port">): string {
  return `${entry.slot}:${entry.port}`;
}

function isStaleBaseline(cur: EngineVitalsEntry, base: EngineVitalsEntry): boolean {
  if (cur.cuda && base.cuda) {
    if (cur.cuda.graph_launches < base.cuda.graph_launches) return true;
    if (cur.cuda.graph_captures < base.cuda.graph_captures) return true;
    if (cur.cuda.graph_fallbacks < base.cuda.graph_fallbacks) return true;
    if (cur.cuda.bw_fast_mm_hits < base.cuda.bw_fast_mm_hits) return true;
    if (cur.cuda.bw_fast_moe_hits < base.cuda.bw_fast_moe_hits) return true;
    if (cur.cuda.bw_fast_fattn_hits < base.cuda.bw_fast_fattn_hits) return true;
    if (cur.cuda.bw_fast_fattn_fallbacks < base.cuda.bw_fast_fattn_fallbacks) return true;
    if (cur.cuda.bw_dma_pinned_calls < base.cuda.bw_dma_pinned_calls) return true;
    if (cur.cuda.bw_dma_pool_hits < base.cuda.bw_dma_pool_hits) return true;
    if (cur.cuda.bw_dma_pool_misses < base.cuda.bw_dma_pool_misses) return true;
    if (cur.cuda.bw_vision_calls < base.cuda.bw_vision_calls) return true;
    if (cur.cuda.bw_nvdec_calls < base.cuda.bw_nvdec_calls) return true;
    if (cur.cuda.bw_nvdec_frames < base.cuda.bw_nvdec_frames) return true;
  }
  if (cur.perf && base.perf) {
    if (cur.perf.graphs_reused < base.perf.graphs_reused) return true;
    if (cur.perf.graph_reallocs_same < base.perf.graph_reallocs_same) return true;
    if (cur.perf.graph_reallocs_diff < base.perf.graph_reallocs_diff) return true;
  }
  if (cur.server && base.server) {
    if (cur.server.n_sampl < base.server.n_sampl) return true;
    if (cur.server.n_checkpoints < base.server.n_checkpoints) return true;
    if (cur.server.n_prompt_saves < base.server.n_prompt_saves) return true;
    if (cur.server.n_kv_preempted_tokens < base.server.n_kv_preempted_tokens) return true;
  }
  return false;
}

function applyBaseline(cur: EngineVitalsEntry, base?: EngineVitalsEntry): EngineVitalsEntry {
  if (!base || !cur.supported || !base.supported || isStaleBaseline(cur, base)) {
    return cur;
  }
  const cuda =
    cur.cuda && base.cuda
      ? {
          ...cur.cuda,
          graph_launches: Math.max(0, cur.cuda.graph_launches - base.cuda.graph_launches),
          graph_captures: Math.max(0, cur.cuda.graph_captures - base.cuda.graph_captures),
          graph_fallbacks: Math.max(0, cur.cuda.graph_fallbacks - base.cuda.graph_fallbacks),
          graph_last_fallback_op:
            cur.cuda.graph_fallbacks > base.cuda.graph_fallbacks
              ? cur.cuda.graph_last_fallback_op
              : "",
          bw_fast_mm_hits: Math.max(0, cur.cuda.bw_fast_mm_hits - base.cuda.bw_fast_mm_hits),
          bw_fast_moe_hits: Math.max(0, cur.cuda.bw_fast_moe_hits - base.cuda.bw_fast_moe_hits),
          bw_fast_fattn_hits: Math.max(
            0,
            cur.cuda.bw_fast_fattn_hits - base.cuda.bw_fast_fattn_hits,
          ),
          bw_fast_fattn_fallbacks: Math.max(
            0,
            cur.cuda.bw_fast_fattn_fallbacks - base.cuda.bw_fast_fattn_fallbacks,
          ),
          bw_fast_fattn_last_skip:
            cur.cuda.bw_fast_fattn_fallbacks > base.cuda.bw_fast_fattn_fallbacks
              ? cur.cuda.bw_fast_fattn_last_skip
              : "",
          bw_dma_pinned_calls: Math.max(
            0,
            cur.cuda.bw_dma_pinned_calls - base.cuda.bw_dma_pinned_calls,
          ),
          bw_dma_pinned_mib: Math.max(
            0,
            cur.cuda.bw_dma_pinned_mib - base.cuda.bw_dma_pinned_mib,
          ),
          bw_dma_multi_gpu_calls: Math.max(
            0,
            cur.cuda.bw_dma_multi_gpu_calls - base.cuda.bw_dma_multi_gpu_calls,
          ),
          bw_dma_pool_hits: Math.max(
            0,
            cur.cuda.bw_dma_pool_hits - base.cuda.bw_dma_pool_hits,
          ),
          bw_dma_pool_misses: Math.max(
            0,
            cur.cuda.bw_dma_pool_misses - base.cuda.bw_dma_pool_misses,
          ),
          bw_vision_calls: Math.max(
            0,
            cur.cuda.bw_vision_calls - base.cuda.bw_vision_calls,
          ),
          bw_vision_mpix: Math.max(
            0,
            cur.cuda.bw_vision_mpix - base.cuda.bw_vision_mpix,
          ),
          bw_nvdec_calls: Math.max(
            0,
            cur.cuda.bw_nvdec_calls - base.cuda.bw_nvdec_calls,
          ),
          bw_nvdec_frames: Math.max(
            0,
            cur.cuda.bw_nvdec_frames - base.cuda.bw_nvdec_frames,
          ),
        }
      : cur.cuda;
  const perf =
    cur.perf && base.perf
      ? {
          ...cur.perf,
          graphs_reused: Math.max(0, cur.perf.graphs_reused - base.perf.graphs_reused),
          graph_reallocs_same: Math.max(
            0,
            cur.perf.graph_reallocs_same - base.perf.graph_reallocs_same,
          ),
          graph_reallocs_diff: Math.max(
            0,
            cur.perf.graph_reallocs_diff - base.perf.graph_reallocs_diff,
          ),
        }
      : cur.perf;
  const server =
    cur.server && base.server
      ? (() => {
          const dSampl = Math.max(0, cur.server.n_sampl - base.server.n_sampl);
          const curSamplMs = cur.server.n_sampl * cur.server.avg_t_sampl_ms;
          const baseSamplMs = base.server.n_sampl * base.server.avg_t_sampl_ms;
          const dAvgSamplMs = dSampl > 0 ? Math.max(0, curSamplMs - baseSamplMs) / dSampl : 0;
          return {
            ...cur.server,
            n_sampl: dSampl,
            avg_t_sampl_ms: dAvgSamplMs,
            n_tokens_predicted: Math.max(
              0,
              cur.server.n_tokens_predicted - base.server.n_tokens_predicted,
            ),
            n_checkpoints: Math.max(0, cur.server.n_checkpoints - base.server.n_checkpoints),
            total_checkpoint_ms: Math.max(
              0,
              cur.server.total_checkpoint_ms - base.server.total_checkpoint_ms,
            ),
            n_prompt_saves: Math.max(0, cur.server.n_prompt_saves - base.server.n_prompt_saves),
            total_prompt_save_ms: Math.max(
              0,
              cur.server.total_prompt_save_ms - base.server.total_prompt_save_ms,
            ),
            n_kv_preempted_tokens: Math.max(
              0,
              cur.server.n_kv_preempted_tokens - base.server.n_kv_preempted_tokens,
            ),
          };
        })()
      : cur.server;
  return { ...cur, cuda, perf, server };
}

function fmtMs(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return "0 ms";
  if (ms < 10) return `${ms.toFixed(2)} ms`;
  if (ms < 1000) return `${ms.toFixed(1)} ms`;
  return `${(ms / 1000).toFixed(2)} s`;
}

function fmtMibOrGib(mib: number): string {
  if (!Number.isFinite(mib) || mib <= 0) return "0.0 MiB";
  if (mib >= 1024) return `${(mib / 1024).toFixed(2)} GiB`;
  return `${mib.toFixed(1)} MiB`;
}

function fmtTransferRate(mib: number, ms: number): string {
  if (!Number.isFinite(mib) || !Number.isFinite(ms) || mib <= 0 || ms <= 0) return "";
  const gibPerSec = mib / 1024 / (ms / 1000);
  if (!Number.isFinite(gibPerSec) || gibPerSec <= 0) return "";
  return ` @ ${gibPerSec >= 10 ? gibPerSec.toFixed(1) : gibPerSec.toFixed(2)} GiB/s`;
}

function fmtSm(cc: number): string {
  if (cc <= 0) return "?";
  const major = Math.floor(cc / 100);
  const minor = Math.floor((cc % 100) / 10);
  return `sm_${major}${minor}`;
}

function fmtP2p(entry: EngineVitalsEntry): { text: string; tone: "ok" | "warn" | "neutral" } {
  const cuda = entry.cuda;
  if (!cuda || cuda.physical_device_count <= 1) {
    return { text: "single GPU", tone: "neutral" };
  }
  if (cuda.p2p_pairs.length === 0) {
    return { text: cuda.p2p_env_enabled ? "none" : "disabled", tone: "neutral" };
  }
  const allOn = cuda.p2p_pairs.every((p) => p.can_access);
  const parts = cuda.p2p_pairs.map((p) => `${p.a}↔${p.b} ${p.can_access ? "P2P" : "STAGED"}`);
  return { text: parts.join(" · "), tone: allOn ? "ok" : "warn" };
}

function fmtDrivers(entry: EngineVitalsEntry): string {
  if (entry.gpu_drivers.length === 0) return "—";
  return entry.gpu_drivers
    .map((g) => `GPU${g.index} ${g.driver_model ?? "?"}`)
    .join(" · ");
}

export default function EngineVitalsSection({
  open,
  onClose,
  liveEngineCount = 0,
  selectedSlotIdx = null,
  dualActive = false,
  secondarySlotIdx = null,
  stack = [],
}: {
  open: boolean;
  onClose: () => void;
  liveEngineCount?: number;
  selectedSlotIdx?: number | null;
  dualActive?: boolean;
  secondarySlotIdx?: number | null;
  stack?: StackEntry[];
}) {
  const [entries, setEntries] = useState<EngineVitalsEntry[]>([]);
  const [baselines, setBaselines] = useState<Record<string, EngineVitalsEntry>>({});
  const [autoReset, setAutoReset] = useState<boolean>(loadVitalsAutoReset);
  const [abCompare, setAbCompare] = useState<boolean>(() => loadCatalogEndpointsAbCompare());
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const inFlightRef = useRef(false);
  const entriesRef = useRef<EngineVitalsEntry[]>([]);
  entriesRef.current = entries;

  useEffect(() => {
    const sync = (e: Event) => {
      const detail = (e as CustomEvent<{ on?: boolean }>).detail;
      setAbCompare(typeof detail?.on === "boolean" ? detail.on : loadCatalogEndpointsAbCompare());
    };
    window.addEventListener(EVENTS.catalogEndpointsAbCompareChanged, sync);
    return () => window.removeEventListener(EVENTS.catalogEndpointsAbCompareChanged, sync);
  }, []);

  const refresh = useCallback(async (opts?: { silent?: boolean }) => {
    if (inFlightRef.current) return;
    inFlightRef.current = true;
    const silent = opts?.silent === true;
    if (!silent) setBusy(true);
    try {
      const next = await invoke<EngineVitalsEntry[]>("get_engine_vitals");
      setEntries(next);
      // Drop any stale baseline when an engine restarts on the same slot/port.
      setBaselines((prev) => {
        if (Object.keys(prev).length === 0) return prev;
        let changed = false;
        const cleaned = { ...prev };
        for (const item of next) {
          const k = slotKey(item);
          if (cleaned[k] && isStaleBaseline(item, cleaned[k])) {
            delete cleaned[k];
            changed = true;
          }
        }
        return changed ? cleaned : prev;
      });
      setError(null);
    } catch (err) {
      setError(String(err));
    } finally {
      inFlightRef.current = false;
      if (!silent) setBusy(false);
    }
  }, []);

  const snapshotBaseline = useCallback(async (targetPort?: number) => {
    try {
      const fresh = await invoke<EngineVitalsEntry[]>("get_engine_vitals");
      setEntries(fresh);
      setBaselines((prev) => {
        const next = { ...prev };
        for (const item of fresh) {
          if (!item.supported) continue;
          if (targetPort != null && item.port !== targetPort) continue;
          next[slotKey(item)] = item;
        }
        return next;
      });
      setError(null);
    } catch {
      // Fallback to already-fetched entries if live snapshot fails.
      setBaselines((prev) => {
        const next = { ...prev };
        for (const item of entriesRef.current) {
          if (!item.supported) continue;
          if (targetPort != null && item.port !== targetPort) continue;
          next[slotKey(item)] = item;
        }
        return next;
      });
    }
  }, []);

  const toggleAutoReset = useCallback(() => {
    setAutoReset((prev) => {
      const next = !prev;
      saveVitalsAutoReset(next);
      return next;
    });
  }, []);

  useEffect(() => {
    if (!autoReset) return;
    const onBenchStart = (event: Event) => {
      const detail = (event as CustomEvent<BenchRunStartedDetail>).detail;
      void snapshotBaseline(detail?.port);
    };
    window.addEventListener(EVENTS.benchRunStarted, onBenchStart);
    return () => window.removeEventListener(EVENTS.benchRunStarted, onBenchStart);
  }, [autoReset, snapshotBaseline]);

  useEffect(() => {
    if (!open) return;
    void refresh();
  }, [open, liveEngineCount, refresh]);

  // Real-time 1 Hz polling strictly while the vitals bay is open and engines are live.
  // Pauses when the tab/window is hidden and stops immediately on close.
  useEffect(() => {
    if (!open || liveEngineCount <= 0) return;
    const id = window.setInterval(() => {
      if (document.hidden) return;
      void refresh({ silent: true });
    }, LIVE_POLL_MS);
    return () => window.clearInterval(id);
  }, [open, liveEngineCount, refresh]);

  useTauriListen<{ phase?: string }>(
    "nvram-snapshot-changed",
    () => {
      if (open) void refresh({ silent: true });
    },
    [open, refresh],
  );

  useEffect(() => {
    if (!open) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, onClose]);

  const abSlots = useMemo((): { a: number; b: number } | null => {
    if (!abCompare || !dualActive || selectedSlotIdx == null || secondarySlotIdx == null) {
      return null;
    }
    const primaryFirst = dualPrimaryPaintsFirst(selectedSlotIdx, secondarySlotIdx);
    return {
      a: primaryFirst ? selectedSlotIdx : secondarySlotIdx,
      b: primaryFirst ? secondarySlotIdx : selectedSlotIdx,
    };
  }, [abCompare, dualActive, selectedSlotIdx, secondarySlotIdx]);

  const stackBySlot = useMemo(() => {
    const map = new Map<number, StackEntry>();
    for (const s of stack) map.set(s.idx, s);
    return map;
  }, [stack]);

  const orderedEntries = useMemo(() => {
    const mapped = entries.map((e) => applyBaseline(e, baselines[slotKey(e)]));
    if (mapped.length <= 1) return mapped;
    if (abSlots) {
      const rank = (slot: number) => (slot === abSlots.a ? 0 : slot === abSlots.b ? 1 : 2);
      return [...mapped].sort((a, b) => rank(a.slot) - rank(b.slot) || a.slot - b.slot);
    }
    if (selectedSlotIdx == null) return mapped;
    return [...mapped].sort((a, b) => {
      const aSel = a.slot === selectedSlotIdx ? 0 : 1;
      const bSel = b.slot === selectedSlotIdx ? 0 : 1;
      return aSel - bSel || a.slot - b.slot;
    });
  }, [entries, baselines, selectedSlotIdx, abSlots]);

  const hasBaseline = useMemo(
    () => entries.some((e) => Boolean(baselines[slotKey(e)])),
    [entries, baselines],
  );

  if (!open) return null;

  return (
    <div className={styles.bay}>
      <section
        className={
          dualActive || orderedEntries.length > 1
            ? `${styles.well} ${styles.wellMulti}`
            : styles.well
        }
        role="region"
        aria-label="Engine vitals"
      >
        <div className={styles.header}>
          <div className={styles.titleRow}>
            <span className={styles.title}>ENGINE VITALS (/vitals)</span>
            {orderedEntries.length > 0 ? (
              <>
                <span className={styles.count}>{orderedEntries.length} ACTIVE</span>
                <span className={styles.liveTag} title="Updating automatically every 1s while open">
                  <span className={styles.liveDot} aria-hidden />
                  LIVE 1s
                </span>
                {hasBaseline ? (
                  <span
                    className={styles.deltaTag}
                    title="Showing delta since last reset / benchmark start"
                  >
                    Δ RESET
                  </span>
                ) : null}
              </>
            ) : null}
          </div>
          <div className={styles.actions}>
            <button
              type="button"
              className={`${styles.actionBtn} ${autoReset ? styles.actionBtnActive : ""}`}
              onClick={toggleAutoReset}
              aria-pressed={autoReset}
              title={
                autoReset
                  ? "Auto-reset counters at each benchmark start: ON (click to disable)"
                  : "Auto-reset counters at each benchmark start: OFF (click to enable)"
              }
            >
              BENCH RST {autoReset ? "ON" : "OFF"}
            </button>
            <button
              type="button"
              className={styles.actionBtn}
              disabled={busy || entries.length === 0}
              onClick={() => void snapshotBaseline()}
              title="Zero displayed counters from this point forward"
            >
              RESET
            </button>
            {hasBaseline ? (
              <button
                type="button"
                className={styles.actionBtn}
                onClick={() => setBaselines({})}
                title="Show cumulative totals since engine boot"
              >
                TOTAL
              </button>
            ) : null}
            <button
              type="button"
              className={styles.actionBtn}
              disabled={busy}
              onClick={() => void refresh()}
            >
              {busy ? "SYNCING…" : "REFRESH"}
            </button>
            <button
              type="button"
              className={styles.actionBtn}
              onClick={onClose}
              title="Collapse Engine Vitals (Esc)"
            >
              HIDE
            </button>
          </div>
        </div>

        <div className={styles.scroll}>
          {error ? <div className={styles.error}>{error}</div> : null}
          {orderedEntries.length === 0 ? (
            <div className={styles.empty}>
              {busy
                ? "Querying active engine slots…"
                : "No live engine vitals available yet."}
            </div>
          ) : (
            orderedEntries.map((entry) => {
              const isSelected =
                !abSlots &&
                orderedEntries.length > 1 &&
                selectedSlotIdx != null &&
                entry.slot === selectedSlotIdx;
              const cardClass = isSelected
                ? `${styles.slotCard} ${styles.slotCardSelected}`
                : styles.slotCard;
              const stackEntry = stackBySlot.get(entry.slot);
              const abLabel: "A" | "B" | null = abSlots
                ? entry.slot === abSlots.a
                  ? "A"
                  : entry.slot === abSlots.b
                    ? "B"
                    : null
                : null;
              const abProfile = abLabel ? shortProfileTag(stackEntry?.binaryProfile) : null;
              const hideRoleAlias = abCompare && aliasRole(entry.alias) != null;
              const displayName = hideRoleAlias
                ? stackEntry?.model_name?.trim() || entry.alias
                : entry.alias;
              const slotTitleNode = (
                <div className={styles.slotIdent}>
                  {abLabel ? (
                    <span
                      className={`${styles.abBadge} ${abLabel === "A" ? styles.abBadgeA : styles.abBadgeB}`}
                    >
                      {abLabel}
                    </span>
                  ) : null}
                  {abProfile ? (
                    <span
                      className={`${styles.abProfile}${abLabel === "B" ? ` ${styles.abProfileB}` : ""}`}
                    >
                      {abProfile}
                    </span>
                  ) : null}
                  <span className={styles.slotName}>{displayName}</span>
                  <span className={styles.slotPort}>:{entry.port}</span>
                </div>
              );

              if (!entry.supported) {
                const isBooting =
                  entry.status === "LOADING" ||
                  Boolean(entry.error && /(503|still loading|service unavailable)/i.test(entry.error));
                return (
                  <div key={`${entry.slot}-${entry.port}`} className={cardClass}>
                    <div className={styles.slotHead}>
                      {slotTitleNode}
                      <span className={`${styles.badge} ${isBooting ? "" : styles.badgeWarn}`}>
                        {isBooting ? "LOADING…" : "NO /VITALS"}
                      </span>
                    </div>
                    <div className={styles.note}>
                      {isBooting
                        ? "Model is still loading — vitals will populate automatically once ready."
                        : (entry.error ?? "Engine binary does not expose /vitals.")}
                    </div>
                  </div>
                );
              }

              const cuda = entry.cuda;
              const perf = entry.perf;
              const srv = entry.server;
              const cfg = entry.config;
              const env = entry.env;
              const p2p = fmtP2p(entry);

              const graphFallbacks = cuda?.graph_fallbacks ?? 0;
              const graphReused = perf?.graphs_reused ?? 0;
              const graphLaunches = cuda?.graph_launches ?? 0;
              const graphCaptures = cuda?.graph_captures ?? 0;
              const graphZeroInTg =
                (srv?.n_tokens_predicted ?? 0) >= 16 && graphLaunches === 0 && graphReused === 0;

              const graphBadgeTone =
                graphFallbacks > 0 || graphZeroInTg
                  ? styles.kernelBadgeBad
                  : graphLaunches > 0 || graphReused > 0
                    ? styles.kernelBadgeOk
                    : "";
              const graphBadgeText =
                graphFallbacks > 0
                  ? `GRAPH FALLBACK (${cuda?.graph_last_fallback_op || "?"})`
                  : graphZeroInTg
                    ? "GRAPHS 0 IN TG"
                    : cuda?.graph_compiled
                      ? `GRAPHS ${graphLaunches > 0 ? graphLaunches.toLocaleString("en-US") : "READY"}`
                      : "GRAPHS OFF";

              const ppDiffMs =
                srv && srv.last_server_prompt_ms > 0 && srv.last_lib_prompt_ms > 0
                  ? srv.last_server_prompt_ms - srv.last_lib_prompt_ms
                  : null;

              const devicesSummary =
                cuda && cuda.devices.length > 0
                  ? cuda.devices
                      .map(
                        (d) =>
                          `D${d.id} ${fmtSm(d.cc)} ${d.nsm}SM${
                            d.l2_cache_mib > 0 ? ` ${Math.round(d.l2_cache_mib)}M L2` : ""
                          }${d.vmm ? " VMM" : ""}`,
                      )
                      .join(" · ")
                  : "—";

              // Blackwell-fork binary patches (large pages, Split-CCD thread pinning, fast SSE2 CPU sampling)
              // travel together in the blackwell-exp fork alongside bw_fast_compiled.
              const hasBlackwellPatches = Boolean(cuda?.bw_fast_compiled);
              const largePagesOff = env?.GGML_NO_LARGE_PAGES === "1";

              // Live CPU L3 working-set pressure (logits + cur[] sampling buffer vs pinned CCD L3).
              const hostL3 = entry.host_cpu_l3_mib ?? [];
              const vcacheIdx = entry.host_cpu_vcache_idx;
              const l3BudgetMib =
                vcacheIdx != null && hostL3[vcacheIdx] != null
                  ? hostL3[vcacheIdx]
                  : hostL3.length > 0
                    ? hostL3[0]
                    : 0;
              const fastSamplingOn = hasBlackwellPatches && env?.LLAMA_FAST_CPU_SAMPLING !== "0";
              const splitCcdOn =
                hasBlackwellPatches &&
                Boolean(env?.LLAMA_SERVER_MAIN_CPU_MASK && env?.LLAMA_SERVER_HTTP_CPU_MASK);
              const nVocab = cfg?.n_vocab ?? 0;
              const maxSlots = Math.max(1, cfg?.n_parallel ?? 1);
              const activeSlots = srv?.n_slots_active ?? 0;
              const bytesPerSlot = nVocab * (fastSamplingOn ? 4 : 16);
              const l3MaxMib = (maxSlots * bytesPerSlot) / (1024 * 1024);
              const l3LiveMib =
                activeSlots > 0 ? (activeSlots * bytesPerSlot) / (1024 * 1024) : l3MaxMib;
              const l3Pct = l3BudgetMib > 0 ? (l3LiveMib / l3BudgetMib) * 100 : 0;
              const l3MaxPct = l3BudgetMib > 0 ? (l3MaxMib / l3BudgetMib) * 100 : 0;
              const l3Overfill = l3BudgetMib > 0 && nVocab > 0 && l3MaxPct > 100;
              const l3Tone =
                l3Pct > 100
                  ? "bad"
                  : l3Pct >= 80
                    ? "warn"
                    : "ok";

              // Live GPU L2 working-set pressure (active per-GPU KV read + P2P AR ring vs GPU L2).
              const gpuL2Mib = cuda?.devices?.[0]?.l2_cache_mib ?? 0;
              const nDev = Math.max(1, cuda?.device_count ?? 1);
              const arRingMib =
                cuda &&
                cuda.physical_device_count > 1 &&
                cfg?.split_mode === "tensor" &&
                p2p.tone === "ok"
                  ? Math.max(1, cuda.ar_p2p_slots || 2)
                  : 0;
              const kvTotalPerGpuMib = (cfg?.kv_vram_total_mib ?? 0) / nDev;
              const nCtxTotal = cfg?.n_ctx_total ?? 0;
              const liveKvTokens =
                (srv?.n_kv_tokens_active ?? 0) > 0
                  ? (srv?.n_kv_tokens_active ?? 0)
                  : (srv?.n_kv_tokens_cached ?? 0);
              const kvActivePerGpuMib =
                nCtxTotal > 0 && kvTotalPerGpuMib > 0
                  ? kvTotalPerGpuMib * (liveKvTokens / nCtxTotal)
                  : 0;
              const gpuHotMib = kvActivePerGpuMib + arRingMib;
              const gpuL2Pct = gpuL2Mib > 0 ? (gpuHotMib / gpuL2Mib) * 100 : 0;
              const gpuL2Tone =
                arRingMib >= 16 || gpuL2Pct > 100
                  ? "warn"
                  : gpuL2Pct >= 80
                    ? "warn"
                    : "ok";

              const bwFastActive = Boolean(
                cuda?.bw_fast_compiled && cuda.bw_fast_supported && cuda.bw_fast_enabled,
              );
              const bwHcOn =
                bwFastActive &&
                (cuda?.bw_fast_hc != null
                  ? cuda.bw_fast_hc
                  : env?.GGML_CUDA_BW_HC !== "0");
              const bwTopkOn =
                bwFastActive &&
                (cuda?.bw_fast_topk != null
                  ? cuda.bw_fast_topk
                  : env?.GGML_CUDA_BW_TOPK_COMPACT !== "0");
              const bwMpadOn =
                bwFastActive &&
                (cuda?.bw_fast_mpad != null
                  ? cuda.bw_fast_mpad
                  : env?.GGML_CUDA_BW_MM_MPAD !== "0");
              const bwTmaOn = Boolean(
                bwFastActive && cuda?.bw_fast_fattn && cuda.bw_fast_tma === true,
              );
              const bwDmaOn = Boolean(cuda?.bw_dma_enabled === true);
              const bwVisActive = Boolean(
                cuda?.bw_vision_enabled === true && (cuda?.bw_vision_calls ?? 0) > 0,
              );
              const bwNvdecActive = Boolean((cuda?.bw_nvdec_calls ?? 0) > 0);
              const dmaPoolTotal =
                (cuda?.bw_dma_pool_hits ?? 0) + (cuda?.bw_dma_pool_misses ?? 0);
              const dmaPoolHitPct =
                dmaPoolTotal > 0
                  ? Math.round(((cuda?.bw_dma_pool_hits ?? 0) / dmaPoolTotal) * 100)
                  : null;
              const dmaPoolHeldMib =
                (cuda?.bw_dma_pool_live_mib ?? 0) + (cuda?.bw_dma_pool_free_mib ?? 0);
              const bwL2PersistMb =
                cuda?.bw_l2_persist_mb != null
                  ? cuda.bw_l2_persist_mb
                  : env?.GGML_CUDA_L2_PERSIST_MB
                    ? Math.max(0, Number.parseInt(env.GGML_CUDA_L2_PERSIST_MB, 10) || 0)
                    : 0;
              const bwStatsWarn = Boolean(
                (cuda?.bw_fast_enabled && !cuda.bw_fast_supported) ||
                  (cuda?.bw_fast_enabled &&
                    cuda.bw_fast_fattn_fallbacks > 0 &&
                    cuda.bw_fast_fattn_hits === 0),
              );
              const bwStatsMuted = !cuda?.bw_fast_compiled || !cuda.bw_fast_enabled;

              return (
                <div key={`${entry.slot}-${entry.port}`} className={cardClass}>
                  <div className={styles.slotHead}>{slotTitleNode}</div>

                  <div className={styles.grid}>
                    <div className={styles.row}>
                      <span className={styles.key}>CUDA graphs</span>
                      <span
                        className={`${styles.val} ${
                          graphFallbacks > 0 || graphZeroInTg ? styles.valBad : ""
                        }`}
                      >
                        {graphLaunches.toLocaleString("en-US")} launch · {graphCaptures} cap ·{" "}
                        {graphReused.toLocaleString("en-US")} reused
                        {cuda ? ` · TTL ${cuda.graph_ttl_s > 0 ? `${cuda.graph_ttl_s}s` : "∞"}` : ""}
                      </span>
                    </div>

                    <div className={styles.row}>
                      <span className={styles.key}>Graph reallocs / fallbacks</span>
                      <span className={`${styles.val} ${graphFallbacks > 0 ? styles.valBad : ""}`}>
                        {perf?.graph_reallocs_same ?? 0} same / {perf?.graph_reallocs_diff ?? 0} diff ·{" "}
                        {graphFallbacks} fb
                        {cuda?.graph_last_fallback_op ? ` (${cuda.graph_last_fallback_op})` : ""}
                      </span>
                    </div>

                    <div className={styles.row}>
                      <span className={styles.key}>CUDA devices</span>
                      <span className={styles.val} title={entry.system_info ?? undefined}>
                        {devicesSummary}
                      </span>
                    </div>

                    <div className={styles.row}>
                      <span className={styles.key}>P2P / driver mode</span>
                      <span className={`${styles.val} ${p2p.tone === "warn" ? styles.valWarn : ""}`}>
                        {p2p.text} · {fmtDrivers(entry)}
                      </span>
                    </div>

                    <div className={styles.row}>
                      <span className={styles.key}>CPU sampling</span>
                      <span className={styles.val}>
                        {srv && srv.n_sampl > 0
                          ? `${srv.avg_t_sampl_ms.toFixed(2)} ms/tok (${srv.n_sampl.toLocaleString("en-US")})`
                          : "—"}
                      </span>
                    </div>

                    <div className={styles.row}>
                      <span className={styles.key}>Last PP server vs lib</span>
                      <span
                        className={`${styles.val} ${ppDiffMs != null && ppDiffMs > 25 ? styles.valWarn : ""}`}
                      >
                        {srv && srv.last_server_prompt_ms > 0
                          ? `${fmtMs(srv.last_server_prompt_ms)} vs ${fmtMs(srv.last_lib_prompt_ms)}${
                              ppDiffMs != null
                                ? ` (${ppDiffMs >= 0 ? "+" : ""}${ppDiffMs.toFixed(1)} ms)`
                                : ""
                            }`
                          : "—"}
                      </span>
                    </div>

                    <div className={styles.row}>
                      <span className={styles.key}>SWA checkpoints</span>
                      <span
                        className={`${styles.val} ${(srv?.n_checkpoints ?? 0) > 0 ? styles.valWarn : ""}`}
                      >
                        {srv && srv.n_checkpoints > 0
                          ? `${srv.n_checkpoints} · ${fmtMs(srv.total_checkpoint_ms)} total (last ${fmtMibOrGib(srv.last_checkpoint_mib)}${fmtTransferRate(srv.last_checkpoint_mib, srv.last_checkpoint_ms)})`
                          : `0 (limit ${cfg?.n_ctx_checkpoints ?? 0})`}
                      </span>
                    </div>

                    <div className={styles.row}>
                      <span className={styles.key}>RAM prompt saves</span>
                      <span
                        className={`${styles.val} ${(srv?.n_prompt_saves ?? 0) > 0 ? styles.valWarn : ""}`}
                      >
                        {srv && srv.n_prompt_saves > 0
                          ? `${srv.n_prompt_saves} · ${fmtMs(srv.total_prompt_save_ms)} total (last ${fmtMibOrGib(srv.last_prompt_save_mib)}${fmtTransferRate(srv.last_prompt_save_mib, srv.last_prompt_save_ms)})`
                          : `0 (ram ${cfg?.cache_ram_mib ?? 0} MiB)`}
                      </span>
                    </div>

                    <div className={styles.row}>
                      <span className={styles.key}>Batch / FA / split</span>
                      <span className={styles.val}>
                        b {cfg?.n_batch ?? 0} / ub {cfg?.n_ubatch ?? 0} · np {cfg?.n_parallel ?? 1} · FA{" "}
                        {cfg?.flash_attn || "?"} · {cfg?.split_mode || "?"}
                      </span>
                    </div>

                    <div className={styles.row}>
                      <span className={styles.key}>KV preempt / large pages</span>
                      <span
                        className={`${styles.val} ${
                          (srv?.n_kv_preempted_tokens ?? 0) > 0 ? styles.valWarn : ""
                        }`}
                        title={
                          hasBlackwellPatches
                            ? undefined
                            : "Windows 2 MiB large pages patch is BLACKWELL-only (not compiled into VANILLA/EXP)"
                        }
                      >
                        {(srv?.n_kv_preempted_tokens ?? 0).toLocaleString("en-US")} tok · LP{" "}
                        {!hasBlackwellPatches ? "n/a" : largePagesOff ? "OFF" : "ON"}
                      </span>
                    </div>

                    {l3BudgetMib > 0 && nVocab > 0 ? (
                      <div className={styles.row}>
                        <span className={styles.key}>
                          CPU L3 ({vcacheIdx != null ? `CCD${vcacheIdx} ` : ""}
                          {l3BudgetMib}M)
                        </span>
                        <span
                          className={`${styles.val} ${styles.valWithBar} ${
                            l3Tone === "bad"
                              ? styles.valBad
                              : l3Tone === "warn"
                                ? styles.valWarn
                                : ""
                          }`}
                          title={`Vocab ${nVocab.toLocaleString("en-US")} · ${
                            fastSamplingOn
                              ? "Fast SSE2 sampling (4 B/tok, read-only)"
                              : hasBlackwellPatches
                                ? "Full-vocab cur[] copy (16 B/tok R/W)"
                                : "Vanilla CPU sampling (16 B/tok R/W — fast SSE2 sampling is BLACKWELL-only)"
                          } · ${
                            activeSlots > 0
                              ? `Live ×${activeSlots}: ${l3LiveMib.toFixed(1)} MiB (${Math.round(l3Pct)}%) · `
                              : ""
                          }Full ×${maxSlots}: ${l3MaxMib.toFixed(1)} MiB / ${l3BudgetMib} MiB (${Math.round(l3MaxPct)}%)${
                            splitCcdOn
                              ? ` · Split-CCD (main 0x${env?.LLAMA_SERVER_MAIN_CPU_MASK} / http 0x${env?.LLAMA_SERVER_HTTP_CPU_MASK})`
                              : ""
                          }`}
                        >
                          <span className={styles.cacheTrack} aria-hidden>
                            <span
                              className={`${styles.cacheFill} ${
                                l3Tone === "bad"
                                  ? styles.cacheFillBad
                                  : l3Tone === "warn"
                                    ? styles.cacheFillWarn
                                    : ""
                              }`}
                              style={{ width: `${Math.min(100, Math.max(2, Math.round(l3Pct)))}%` }}
                            />
                          </span>
                          <span>
                            {l3LiveMib.toFixed(1)} / {l3BudgetMib}M ({Math.round(l3Pct)}%
                            {l3Pct > 100 ? " OVERFILL" : ""} @ ×
                            {activeSlots > 0 ? activeSlots : maxSlots}) ·{" "}
                            {fastSamplingOn ? "FAST" : "FULL"}
                          </span>
                        </span>
                      </div>
                    ) : null}

                    {gpuL2Mib > 0 ? (
                      <div className={styles.row}>
                        <span className={styles.key}>GPU L2 ({Math.round(gpuL2Mib)}M/GPU)</span>
                        <span
                          className={`${styles.val} ${styles.valWithBar} ${
                            gpuL2Tone === "warn" ? styles.valWarn : ""
                          }`}
                          title={`Per-GPU L2: ${gpuL2Mib.toFixed(0)} MiB · Active KV read/step: ${kvActivePerGpuMib.toFixed(1)} MiB/GPU (${liveKvTokens.toLocaleString("en-US")} tok / ${nCtxTotal.toLocaleString("en-US")} ctx, total KV pool ${kvTotalPerGpuMib.toFixed(0)} MiB/GPU)${
                            arRingMib > 0
                              ? ` · P2P AR ring: ${arRingMib} MiB (${cuda?.ar_p2p_slots || 2} slots)`
                              : ""
                          }`}
                        >
                          <span className={styles.cacheTrack} aria-hidden>
                            <span
                              className={`${styles.cacheFill} ${
                                gpuL2Tone === "warn" ? styles.cacheFillWarn : ""
                              }`}
                              style={{
                                width: `${Math.min(100, Math.max(gpuHotMib > 0 ? 2 : 0, Math.round(gpuL2Pct)))}%`,
                              }}
                            />
                          </span>
                          <span>
                            KV {kvActivePerGpuMib.toFixed(1)}M
                            {arRingMib > 0 ? ` + AR ${arRingMib}M` : ""} (
                            {Math.round(gpuL2Pct)}%{gpuL2Pct > 100 ? " VRAM" : " L2"})
                          </span>
                        </span>
                      </div>
                    ) : null}

                  </div>

                  <div className={styles.kernelBar}>
                    <div className={styles.kernelBadges}>
                      <span className={`${styles.kernelBadge} ${graphBadgeTone}`}>
                        {graphBadgeText}
                      </span>
                      {cuda ? (
                        <span
                          className={`${styles.kernelBadge} ${
                            cuda.pdl_enabled ? styles.kernelBadgeOk : styles.kernelBadgeWarn
                          }`}
                        >
                          PDL {cuda.pdl_enabled ? "ON" : "OFF"}
                        </span>
                      ) : null}
                      {cuda && cuda.physical_device_count > 1 ? (
                        <span
                          className={`${styles.kernelBadge} ${
                            p2p.tone === "ok"
                              ? styles.kernelBadgeOk
                              : p2p.tone === "warn"
                                ? styles.kernelBadgeWarn
                                : ""
                          }`}
                        >
                          {p2p.tone === "ok" ? "P2P ON" : "P2P STAGED"}
                        </span>
                      ) : null}
                      {cuda?.bw_fast_compiled && cuda.bw_fast_supported ? (
                        <span
                          className={`${styles.kernelBadge} ${
                            cuda.bw_fast_enabled ? styles.kernelBadgeOk : ""
                          }`}
                          title={
                            cuda.bw_fast_enabled
                              ? `Blackwell fast path: MM ${cuda.bw_fast_mm ? `${cuda.bw_fast_mm_hits.toLocaleString("en-US")} hits` : "OFF"} (${cuda.bw_fast_quant_mode || "mxfp8"}) · MOE ${cuda.bw_fast_moe_hits.toLocaleString("en-US")} hits · FA ${cuda.bw_fast_fattn ? `${cuda.bw_fast_fattn_hits.toLocaleString("en-US")} hits, ${cuda.bw_fast_fattn_fallbacks.toLocaleString("en-US")} fb${cuda.bw_fast_fattn_last_skip ? ` (${cuda.bw_fast_fattn_last_skip})` : ""}` : "OFF"} · cache ${cuda.bw_fast_repack_cache_mib.toFixed(1)} MiB`
                              : "Blackwell sm_120a prefill fast-path compiled and supported (enable in CONFIG → RUNTIME)"
                          }
                        >
                          BW FAST {cuda.bw_fast_enabled ? "ON" : "OFF"}
                        </span>
                      ) : cuda?.bw_fast_enabled ? (
                        <span className={`${styles.kernelBadge} ${styles.kernelBadgeWarn}`}>
                          BW FAST UNSUP
                        </span>
                      ) : null}
                      {cuda?.bw_fast_enabled &&
                      (cuda.bw_fast_quant_mode === "nvfp4" ||
                        cuda.bw_fast_quant_mode === "nvfp4_full") ? (
                        <span
                          className={`${styles.kernelBadge} ${styles.kernelBadgeOk}`}
                          title={
                            cuda.bw_fast_quant_mode === "nvfp4_full"
                              ? "Dense prefill 2.4 PFLOPS NVFP4 MAX (all transformer dense matmuls in NVFP4, lm_head MXFP8, -45% repack cache)"
                              : "Dense prefill 2.4 PFLOPS hybrid NVFP4 (lm_head + ffn_down protected on MXFP8, -33% repack cache)"
                          }
                        >
                          {cuda.bw_fast_quant_mode === "nvfp4_full" ? "NVFP4 MAX" : "NVFP4"}
                        </span>
                      ) : null}
                      {bwHcOn ? (
                        <span
                          className={`${styles.kernelBadge} ${styles.kernelBadgeOk}`}
                          title="Vectorized 128-bit Hyper-Connections sidecar (bw-hc.cuh)"
                        >
                          HC
                        </span>
                      ) : null}
                      {bwTopkOn ? (
                        <span
                          className={`${styles.kernelBadge} ${styles.kernelBadgeOk}`}
                          title="64-aligned QSA top-k row compaction + empty KV block skip (bw-topk-rows.cuh)"
                        >
                          TOPK
                        </span>
                      ) : null}
                      {bwMpadOn ? (
                        <span
                          className={`${styles.kernelBadge} ${styles.kernelBadgeOk}`}
                          title="M-padded MXFP8 cuBLASLt for non-32-aligned dense matrices (bw-mm-quant.cu)"
                        >
                          M-PAD
                        </span>
                      ) : null}
                      {bwTmaOn ? (
                        <span
                          className={`${styles.kernelBadge} ${styles.kernelBadgeOk}`}
                          title="Single-CTA TMA (cp.async.bulk + hardware sleep-wait mbarrier + zero-padding XOR-swizzled SMEM) in bw-fattn (D=64/128/256/512)"
                        >
                          TMA
                        </span>
                      ) : null}
                      {bwDmaOn ? (
                        <span
                          className={`${styles.kernelBadge} ${styles.kernelBadgeOk}`}
                          title={`Dedicated hardware Copy Engines + reusable pinned state pool (bw-dma): ${(cuda?.bw_dma_pinned_calls ?? 0).toLocaleString("en-US")} transfers (${fmtMibOrGib(cuda?.bw_dma_pinned_mib ?? 0)} moved${(cuda?.bw_dma_multi_gpu_calls ?? 0) > 0 ? `, ${(cuda?.bw_dma_multi_gpu_calls ?? 0).toLocaleString("en-US")} multi-GPU` : ""})${dmaPoolHitPct != null ? ` · pool ${dmaPoolHitPct}% hit (${(cuda?.bw_dma_pool_hits ?? 0).toLocaleString("en-US")}/${dmaPoolTotal.toLocaleString("en-US")})` : ""} · ${fmtMibOrGib(cuda?.bw_dma_pool_live_mib ?? 0)} live / ${fmtMibOrGib(cuda?.bw_dma_pool_free_mib ?? 0)} warm`}
                        >
                          DMA
                        </span>
                      ) : null}
                      {bwVisActive ? (
                        <span
                          className={`${styles.kernelBadge} ${styles.kernelBadgeOk}`}
                          title={`Blackwell CUDA bit-exact image preprocess (bw-vision.cu): ${(cuda?.bw_vision_calls ?? 0).toLocaleString("en-US")} GPU resizes (${(cuda?.bw_vision_mpix ?? 0).toFixed(1)} MP)`}
                        >
                          VIS
                        </span>
                      ) : null}
                      {bwNvdecActive ? (
                        <span
                          className={`${styles.kernelBadge} ${styles.kernelBadgeOk}`}
                          title={`Blackwell hardware CUVID/NVDEC video ingest: ${(cuda?.bw_nvdec_calls ?? 0).toLocaleString("en-US")} clips (${(cuda?.bw_nvdec_frames ?? 0).toLocaleString("en-US")} frames decoded on NVDEC)`}
                        >
                          NVDEC
                        </span>
                      ) : null}
                      {bwL2PersistMb > 0 ? (
                        <span
                          className={`${styles.kernelBadge} ${styles.kernelBadgeOk}`}
                          title={`Persisting L2 cache window (${bwL2PersistMb} MiB)`}
                        >
                          L2 {bwL2PersistMb}M
                        </span>
                      ) : null}
                      {cuda?.graph_debug ? (
                        <span className={`${styles.kernelBadge} ${styles.kernelBadgeWarn}`}>
                          GRAPH DEBUG
                        </span>
                      ) : null}
                      {splitCcdOn ? (
                        <span
                          className={`${styles.kernelBadge} ${styles.kernelBadgeOk}`}
                          title={`Main/sampler mask 0x${env?.LLAMA_SERVER_MAIN_CPU_MASK} · HTTP I/O mask 0x${env?.LLAMA_SERVER_HTTP_CPU_MASK}`}
                        >
                          SPLIT CCD
                        </span>
                      ) : null}
                      {l3Overfill ? (
                        <span
                          className={`${styles.kernelBadge} ${styles.kernelBadgeBad}`}
                          title={
                            hasBlackwellPatches
                              ? `Sampling working set (${l3MaxMib.toFixed(1)} MiB at ×${maxSlots}) exceeds ${l3BudgetMib} MiB L3 cache and spills to RAM — enable FAST SAMPLING in CONFIG → RUNTIME`
                              : `Vanilla CPU sampling working set (${l3MaxMib.toFixed(1)} MiB at ×${maxSlots}) exceeds ${l3BudgetMib} MiB L3 cache and spills to RAM (use BLACKWELL profile or GPU SMPL)`
                          }
                        >
                          L3 OVERFILL
                        </span>
                      ) : null}
                    </div>

                    <div className={styles.kernelRight}>
                      <span className={styles.kernelSep} aria-hidden>
                        |
                      </span>
                      <span
                        className={`${styles.kernelStats} ${
                          bwStatsWarn
                            ? styles.kernelStatsWarn
                            : bwStatsMuted
                              ? styles.kernelStatsMuted
                              : ""
                        }`}
                        title={
                          cuda?.bw_fast_enabled
                            ? `quant: ${cuda.bw_fast_quant_mode || "mxfp8"} · MM hits: ${cuda.bw_fast_mm_hits.toLocaleString("en-US")} · MOE hits: ${cuda.bw_fast_moe_hits.toLocaleString("en-US")} · FA hits: ${cuda.bw_fast_fattn_hits.toLocaleString("en-US")}${bwTmaOn ? " (TMA)" : ""} · FA fallbacks: ${cuda.bw_fast_fattn_fallbacks.toLocaleString("en-US")}${cuda.bw_fast_fattn_last_skip ? ` (last skip: ${cuda.bw_fast_fattn_last_skip})` : ""} · repack cache: ${fmtMibOrGib(cuda.bw_fast_repack_cache_mib)}${bwDmaOn ? ` · DMA: ${cuda.bw_dma_pinned_calls.toLocaleString("en-US")} calls (${fmtMibOrGib(cuda.bw_dma_pinned_mib)}${cuda.bw_dma_multi_gpu_calls > 0 ? `, ${cuda.bw_dma_multi_gpu_calls.toLocaleString("en-US")} mGPU` : ""}${dmaPoolHitPct != null ? `, ${dmaPoolHitPct}% pool hit` : ""}, ${fmtMibOrGib(cuda.bw_dma_pool_live_mib)} live / ${fmtMibOrGib(cuda.bw_dma_pool_free_mib)} warm)` : ""}`
                            : undefined
                        }
                      >
                        {!cuda?.bw_fast_compiled
                          ? "not in binary"
                          : !cuda.bw_fast_supported
                            ? "sm_120a only"
                            : !cuda.bw_fast_enabled
                              ? "OFF"
                              : (() => {
                                  const mmStr = !cuda.bw_fast_mm
                                    ? "MM OFF"
                                    : cuda.bw_fast_mm_hits > 0
                                      ? `MM ${cuda.bw_fast_mm_hits.toLocaleString("en-US")}`
                                      : "MM ON";
                                  const moeStr =
                                    cuda.bw_fast_moe_hits > 0
                                      ? ` · MOE ${cuda.bw_fast_moe_hits.toLocaleString("en-US")}`
                                      : "";
                                  const faStr = !cuda.bw_fast_fattn
                                    ? "FA OFF"
                                    : cuda.bw_fast_fattn_fallbacks > 0
                                      ? `FA ${cuda.bw_fast_fattn_hits.toLocaleString("en-US")} (${cuda.bw_fast_fattn_fallbacks.toLocaleString("en-US")} fb${cuda.bw_fast_fattn_last_skip ? `: ${cuda.bw_fast_fattn_last_skip}` : ""})`
                                      : cuda.bw_fast_fattn_hits > 0
                                        ? `FA ${cuda.bw_fast_fattn_hits.toLocaleString("en-US")}`
                                        : "FA ON";
                                  const cacheStr = fmtMibOrGib(cuda.bw_fast_repack_cache_mib);
                                  const dmaStr = !bwDmaOn
                                    ? ""
                                    : cuda.bw_dma_pinned_calls > 0
                                      ? ` · DMA ${cuda.bw_dma_pinned_calls.toLocaleString("en-US")} (${fmtMibOrGib(cuda.bw_dma_pinned_mib)}${dmaPoolHitPct != null ? ` · ${dmaPoolHitPct}%` : ""})`
                                      : dmaPoolHeldMib > 0
                                        ? ` · DMA ${fmtMibOrGib(dmaPoolHeldMib)} pin`
                                        : "";
                                  const visStr =
                                    cuda.bw_vision_calls > 0
                                      ? ` · VIS ${cuda.bw_vision_calls.toLocaleString("en-US")} (${cuda.bw_vision_mpix.toFixed(1)}MP)`
                                      : "";
                                  const nvdecStr =
                                    cuda.bw_nvdec_frames > 0
                                      ? ` · NVDEC ${cuda.bw_nvdec_frames.toLocaleString("en-US")}f`
                                      : "";
                                  return `${mmStr}${moeStr} · ${faStr} · ${cacheStr}${dmaStr}${visStr}${nvdecStr}`;
                                })()}
                      </span>
                    </div>
                  </div>
                </div>
              );
            })
          )}
        </div>
      </section>
    </div>
  );
}
