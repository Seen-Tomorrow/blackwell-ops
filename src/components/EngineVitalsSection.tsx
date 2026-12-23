import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useTauriListen } from "../hooks/useTauriListen";
import { EVENTS, type BenchRunStartedDetail } from "../lib/events";
import { loadVitalsAutoReset, saveVitalsAutoReset } from "../lib/storage";
import type { EngineVitalsEntry } from "../lib/types";
import styles from "./EngineVitalsSection.module.css";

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
}: {
  open: boolean;
  onClose: () => void;
  liveEngineCount?: number;
  selectedSlotIdx?: number | null;
}) {
  const [entries, setEntries] = useState<EngineVitalsEntry[]>([]);
  const [baselines, setBaselines] = useState<Record<string, EngineVitalsEntry>>({});
  const [autoReset, setAutoReset] = useState<boolean>(loadVitalsAutoReset);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const inFlightRef = useRef(false);
  const entriesRef = useRef<EngineVitalsEntry[]>([]);
  entriesRef.current = entries;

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

  const orderedEntries = useMemo(() => {
    const mapped = entries.map((e) => applyBaseline(e, baselines[slotKey(e)]));
    if (selectedSlotIdx == null || mapped.length <= 1) return mapped;
    return [...mapped].sort((a, b) => {
      const aSel = a.slot === selectedSlotIdx ? 0 : 1;
      const bSel = b.slot === selectedSlotIdx ? 0 : 1;
      return aSel - bSel || a.slot - b.slot;
    });
  }, [entries, baselines, selectedSlotIdx]);

  const hasBaseline = useMemo(
    () => entries.some((e) => Boolean(baselines[slotKey(e)])),
    [entries, baselines],
  );

  if (!open) return null;

  return (
    <div className={styles.bay}>
      <section className={styles.well} role="region" aria-label="Engine vitals">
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
                orderedEntries.length > 1 && selectedSlotIdx != null && entry.slot === selectedSlotIdx;
              const cardClass = isSelected
                ? `${styles.slotCard} ${styles.slotCardSelected}`
                : styles.slotCard;

              if (!entry.supported) {
                const isBooting =
                  entry.status === "LOADING" ||
                  Boolean(entry.error && /(503|still loading|service unavailable)/i.test(entry.error));
                return (
                  <div key={`${entry.slot}-${entry.port}`} className={cardClass}>
                    <div className={styles.slotHead}>
                      <div>
                        <span className={styles.slotName}>{entry.alias}</span>
                        <span className={styles.slotPort}>:{entry.port}</span>
                      </div>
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
                  ? styles.badgeBad
                  : graphLaunches > 0 || graphReused > 0
                    ? styles.badgeOk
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
                      .map((d) => `D${d.id} ${fmtSm(d.cc)} ${d.nsm}SM${d.vmm ? " VMM" : ""}`)
                      .join(" · ")
                  : "—";

              const largePagesOff = env?.GGML_NO_LARGE_PAGES === "1";

              return (
                <div key={`${entry.slot}-${entry.port}`} className={cardClass}>
                  <div className={styles.slotHead}>
                    <div>
                      <span className={styles.slotName}>{entry.alias}</span>
                      <span className={styles.slotPort}>:{entry.port}</span>
                    </div>
                    <div className={styles.badges}>
                      <span className={`${styles.badge} ${graphBadgeTone}`}>{graphBadgeText}</span>
                      {cuda ? (
                        <span
                          className={`${styles.badge} ${cuda.pdl_enabled ? styles.badgeOk : styles.badgeWarn}`}
                        >
                          PDL {cuda.pdl_enabled ? "ON" : "OFF"}
                        </span>
                      ) : null}
                      {cuda && cuda.physical_device_count > 1 ? (
                        <span
                          className={`${styles.badge} ${
                            p2p.tone === "ok"
                              ? styles.badgeOk
                              : p2p.tone === "warn"
                                ? styles.badgeWarn
                                : ""
                          }`}
                        >
                          {p2p.tone === "ok" ? "P2P ON" : "P2P STAGED"}
                        </span>
                      ) : null}
                      {cuda?.bw_fast_compiled && cuda.bw_fast_supported ? (
                        <span
                          className={`${styles.badge} ${cuda.bw_fast_enabled ? styles.badgeOk : ""}`}
                          title={
                            cuda.bw_fast_enabled
                              ? `Blackwell fast path: MM ${cuda.bw_fast_mm ? `${cuda.bw_fast_mm_hits.toLocaleString("en-US")} hits` : "OFF"} (${cuda.bw_fast_quant_mode || "mxfp8"}) · MOE ${cuda.bw_fast_moe_hits.toLocaleString("en-US")} hits · FA ${cuda.bw_fast_fattn ? `${cuda.bw_fast_fattn_hits.toLocaleString("en-US")} hits, ${cuda.bw_fast_fattn_fallbacks.toLocaleString("en-US")} fb${cuda.bw_fast_fattn_last_skip ? ` (${cuda.bw_fast_fattn_last_skip})` : ""}` : "OFF"} · cache ${cuda.bw_fast_repack_cache_mib.toFixed(1)} MiB`
                              : "Blackwell sm_120a prefill fast-path compiled and supported (enable in CONFIG → RUNTIME)"
                          }
                        >
                          BW FAST {cuda.bw_fast_enabled ? "ON" : "OFF"}
                        </span>
                      ) : cuda?.bw_fast_enabled ? (
                        <span className={`${styles.badge} ${styles.badgeWarn}`}>
                          BW FAST UNSUP
                        </span>
                      ) : null}
                      {cuda?.graph_debug ? (
                        <span className={`${styles.badge} ${styles.badgeWarn}`}>GRAPH DEBUG</span>
                      ) : null}
                    </div>
                  </div>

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
                          ? `${srv.n_checkpoints} · ${fmtMs(srv.total_checkpoint_ms)} total (last ${srv.last_checkpoint_mib.toFixed(1)} MiB)`
                          : `0 (limit ${cfg?.n_ctx_checkpoints ?? 0})`}
                      </span>
                    </div>

                    <div className={styles.row}>
                      <span className={styles.key}>RAM prompt saves</span>
                      <span
                        className={`${styles.val} ${(srv?.n_prompt_saves ?? 0) > 0 ? styles.valWarn : ""}`}
                      >
                        {srv && srv.n_prompt_saves > 0
                          ? `${srv.n_prompt_saves} · ${fmtMs(srv.total_prompt_save_ms)} total (last ${srv.last_prompt_save_mib.toFixed(1)} MiB)`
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
                      >
                        {(srv?.n_kv_preempted_tokens ?? 0).toLocaleString("en-US")} tok · LP{" "}
                        {largePagesOff ? "OFF" : "ON"}
                      </span>
                    </div>

                    <div className={`${styles.row} ${styles.rowFull}`}>
                      <span className={styles.key}>Blackwell fast path</span>
                      <span
                        className={`${styles.val} ${
                          (cuda?.bw_fast_enabled && !cuda.bw_fast_supported) ||
                          (cuda?.bw_fast_enabled &&
                            cuda.bw_fast_fattn_fallbacks > 0 &&
                            cuda.bw_fast_fattn_hits === 0)
                            ? styles.valWarn
                            : ""
                        }`}
                        title={
                          cuda?.bw_fast_enabled
                            ? `quant: ${cuda.bw_fast_quant_mode || "mxfp8"} · MM hits: ${cuda.bw_fast_mm_hits.toLocaleString("en-US")} · MOE hits: ${cuda.bw_fast_moe_hits.toLocaleString("en-US")} · FA hits: ${cuda.bw_fast_fattn_hits.toLocaleString("en-US")} · FA fallbacks: ${cuda.bw_fast_fattn_fallbacks.toLocaleString("en-US")}${cuda.bw_fast_fattn_last_skip ? ` (last skip: ${cuda.bw_fast_fattn_last_skip})` : ""} · repack cache: ${cuda.bw_fast_repack_cache_mib.toFixed(1)} MiB`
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
                                  const cacheStr =
                                    cuda.bw_fast_repack_cache_mib >= 1024
                                      ? `${(cuda.bw_fast_repack_cache_mib / 1024).toFixed(2)} GiB`
                                      : `${cuda.bw_fast_repack_cache_mib.toFixed(1)} MiB`;
                                  return `${mmStr}${moeStr} · ${faStr} · ${cacheStr}`;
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
