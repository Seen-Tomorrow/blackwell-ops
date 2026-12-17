import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import { frontendPollEnabled } from "../lib/debugFlags";
import type { GpuInfo } from "../lib/types";
import { LOAD_PHASE_ORDER, parseGpuMask, type LoadPhaseId } from "../lib/fusionLoadParser";
import {
  elapsedSecForSession,
  getBooterRevision,
  getBooterSession,
  initBooterSession,
  patchBooterSession,
  subscribeBooterSession,
} from "../lib/fusionBooterStore";
import { applyDevGpuTopo } from "../lib/devFakeGpuTopo";

export interface GpuVramLoad {
  index: number;
  usedMib: number;
  targetMib: number;
  pct: number;
}

interface UseFusionBooterStateArgs {
  slotIdx: number;
  port: number;
  gpuMask: string;
  vramTargetMib?: number;
  modelLayerTotal?: number;
  gpuLoadTargetsMib?: Record<number, number>;
  gpus: GpuInfo[];
  active: boolean;
}

/** Matches telemetry.rs — NVMe PHY sanity cap for boot I/O hero (25 GiB/s). */
const MAX_DISK_READ_MIB_PER_S = 25 * 1024;

function clampDiskReadMibPerS(mibPerS: number): number {
  if (!Number.isFinite(mibPerS) || mibPerS < 0) return 0;
  return Math.min(mibPerS, MAX_DISK_READ_MIB_PER_S);
}

export interface FusionBooterState {
  phase: LoadPhaseId;
  tickerLines: string[];
  layerCurrent: number;
  layerTotal: number;
  /** 0..1 from /models/sse; -1 unknown */
  loadProgress01: number;
  loadStage: string;
  /** sse | logs | none — which feed advanced boot progress */
  progressSource: "none" | "sse" | "logs";
  pingAttempts: number;
  elapsedSec: number;
  diskReadMibPerS: number;
  activeGpuIndices: number[];
  gpuVramLoads: GpuVramLoad[];
  liveGpus: GpuInfo[];
  loadFailed: boolean;
  loadErrorReason: string;
}

export function useFusionBooterState({
  slotIdx,
  port,
  gpuMask,
  vramTargetMib = 0,
  modelLayerTotal = 0,
  gpuLoadTargetsMib = {},
  gpus,
  active,
}: UseFusionBooterStateArgs): FusionBooterState {
  useEffect(() => {
    initBooterSession(slotIdx, port, modelLayerTotal);
  }, [slotIdx, port, modelLayerTotal]);

  const subscribe = useCallback(
    (cb: () => void) => subscribeBooterSession(slotIdx, cb),
    [slotIdx],
  );
  const getSnapshot = useCallback(() => getBooterRevision(slotIdx), [slotIdx]);

  const revision = useSyncExternalStore(subscribe, getSnapshot, getSnapshot);

  const session = getBooterSession(slotIdx);

  const [liveGpus, setLiveGpus] = useState<GpuInfo[]>(gpus);
  const [elapsedSec, setElapsedSec] = useState(0);
  const vramBaseline = useRef<Map<number, number>>(new Map());
  const baselineCaptured = useRef(false);

  useEffect(() => {
    if (!session) return;
    vramBaseline.current = new Map(
      Object.entries(session.vramBaseline).map(([k, v]) => [Number(k), v]),
    );
    baselineCaptured.current = session.baselineCaptured;
    setElapsedSec(elapsedSecForSession(session));
  }, [revision, session, slotIdx]);

  const activeGpuIndices = useMemo(() => {
    if (!session) return gpus.map((g) => g.index);
    if (session.logGpuIndices.length > 0) return session.logGpuIndices;
    const mask = parseGpuMask(gpuMask);
    if (mask.length > 0) return mask;
    return gpus.map((g) => g.index);
  }, [session, revision, gpuMask, gpus]);

  useEffect(() => {
    if (!active || !session) return;
    const id = window.setInterval(() => {
      if (document.hidden) return;
      const next = elapsedSecForSession(session);
      setElapsedSec((prev) => (prev === next ? prev : next));
    }, 250);
    return () => window.clearInterval(id);
  }, [active, session]);

  useEffect(() => {
    setLiveGpus(gpus);
  }, [gpus]);

  const pollingActive = active && session != null && !session.loadFailed;

  useEffect(() => {
    if (!pollingActive || !frontendPollEnabled()) return;
    let cancelled = false;
    let inFlight = false;

    const pollGpu = async () => {
      if (inFlight || document.hidden) return;
      inFlight = true;
      try {
        const data = await invoke<GpuInfo[]>("scan_gpus");
        if (!cancelled) setLiveGpus(applyDevGpuTopo(data));
      } catch {
        /* keep last */
      } finally {
        inFlight = false;
      }
    };

    void pollGpu();
    const gpuId = window.setInterval((): void => {
      void pollGpu();
    }, 500);
    return () => {
      cancelled = true;
      window.clearInterval(gpuId);
    };
  }, [pollingActive, slotIdx]);

  useEffect(() => {
    if (!pollingActive || !frontendPollEnabled()) return;
    let cancelled = false;
    let inFlight = false;

    const pollDisk = async () => {
      if (inFlight || document.hidden) return;
      inFlight = true;
      try {
        const data = await invoke<{ read_mib_per_s: number }>("scan_disk_io", { slotIdx });
        const mib = clampDiskReadMibPerS(data.read_mib_per_s ?? 0);
        if (!cancelled) {
          patchBooterSession(slotIdx, { diskReadMibPerS: mib });
        }
      } catch {
        if (!cancelled) patchBooterSession(slotIdx, { diskReadMibPerS: 0 });
      } finally {
        inFlight = false;
      }
    };

    void pollDisk();
    const id = window.setInterval((): void => {
      void pollDisk();
    }, 350);
    return () => {
      cancelled = true;
      window.clearInterval(id);
    };
  }, [pollingActive, slotIdx]);

  useEffect(() => {
    if (!pollingActive || baselineCaptured.current) return;
    for (const idx of activeGpuIndices) {
      const gpu = liveGpus.find((g) => g.index === idx);
      if (gpu) vramBaseline.current.set(idx, gpu.memory_used);
    }
    if (activeGpuIndices.length > 0) {
      baselineCaptured.current = true;
      patchBooterSession(slotIdx, {
        vramBaseline: Object.fromEntries(vramBaseline.current),
        baselineCaptured: true,
      });
    }
  }, [pollingActive, liveGpus, activeGpuIndices, slotIdx]);

  const perGpuShareMib =
    vramTargetMib > 0 && activeGpuIndices.length > 0
      ? vramTargetMib / activeGpuIndices.length
      : 0;

  const loadProgress01 = session?.loadProgress01 ?? -1;

  const gpuVramLoads = useMemo((): GpuVramLoad[] => {
    // SSE primary when engine-load-progress is live; NVML Δ only as fallback.
    const hasSse = loadProgress01 >= 0;
    const sse01 = hasSse ? Math.min(1, Math.max(0, loadProgress01)) : 0;

    return activeGpuIndices.map((idx) => {
      const gpu = liveGpus.find((g) => g.index === idx);
      const forecastMib = gpuLoadTargetsMib[idx] ?? 0;
      const targetMib =
        forecastMib > 0
          ? forecastMib
          : perGpuShareMib > 0
            ? perGpuShareMib
            : gpu?.memory_total ?? 1;

      if (hasSse) {
        const usedMib = targetMib > 0 ? sse01 * targetMib : 0;
        const pct = Math.min(100, sse01 * 100);
        return { index: idx, usedMib, targetMib, pct };
      }

      const base = vramBaseline.current.get(idx) ?? gpu?.memory_used ?? 0;
      const usedMib = gpu ? Math.max(0, gpu.memory_used - base) : 0;
      const pct = Math.min(100, (usedMib / Math.max(targetMib, 1)) * 100);
      return { index: idx, usedMib, targetMib, pct };
    });
  }, [liveGpus, activeGpuIndices, gpuLoadTargetsMib, perGpuShareMib, loadProgress01]);

  const diskReadMibPerS = session?.diskReadMibPerS ?? 0;

  if (!session) {
    return {
      phase: "spawn",
      tickerLines: [],
      layerCurrent: 0,
      layerTotal: modelLayerTotal,
      loadProgress01: -1,
      loadStage: "",
      progressSource: "none",
      pingAttempts: 0,
      elapsedSec: 0,
      diskReadMibPerS: 0,
      activeGpuIndices: gpus.map((g) => g.index),
      gpuVramLoads: [],
      liveGpus: gpus,
      loadFailed: false,
      loadErrorReason: "",
    };
  }

  return {
    phase: session.phase,
    tickerLines: session.tickerLines,
    layerCurrent: session.layerCurrent,
    layerTotal: session.layerTotal || modelLayerTotal,
    loadProgress01: session.loadProgress01,
    loadStage: session.loadStage,
    progressSource: session.progressSource,
    pingAttempts: session.pingAttempts,
    elapsedSec,
    diskReadMibPerS,
    activeGpuIndices,
    gpuVramLoads,
    liveGpus,
    loadFailed: session.loadFailed,
    loadErrorReason: session.loadErrorReason,
  };
}

export function phaseIndex(phase: LoadPhaseId): number {
  return LOAD_PHASE_ORDER.indexOf(phase);
}