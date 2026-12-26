import { useEffect, useMemo, useRef, useState } from "react";
import { loadCatalogEndpoints, type EndpointSet } from "../lib/catalogQuickAccess";
import { getFusionSlot, subscribeFusionSlot } from "../lib/fusionSlotStore";
import { deriveHarnessSeats } from "../lib/harnessBinding";
import { KEYS, readStorage, writeStorage } from "../lib/storage";
import {
  SWARM_SAMPLE_INTERVAL_MS,
  getSwarmHistory,
  recordSwarmThreadTransitions,
  sampleSwarmHistory,
  syncSwarmEngines,
} from "../lib/swarmHistoryStore";
import type { HarnessThreadState } from "../lib/harnessClient";
import type { FusionUpdate, StackEntry } from "../lib/types";
import FusionDualStage, { type FusionPaneIdentity } from "./FusionDualStage";
import FusionPane from "./FusionPane";
import HarnessSwarmStrip from "./harness/HarnessSwarmStrip";
import { buildSwarmSummary } from "./harness/swarmTelemetry";

type FusionLayout = "swarm" | "side" | "stack" | "single";

type Props = {
  stack: StackEntry[];
  endpoints?: EndpointSet;
  selectedSeatId?: string;
  visible?: boolean;
  threads?: Record<string, HarnessThreadState>;
  activeThreadId?: string | null;
  onWatchThread?: (thread: HarnessThreadState) => void;
};

function readLayout(): FusionLayout {
  const raw = readStorage(KEYS.harnessFusionLayout);
  if (raw === "swarm" || raw === "stack" || raw === "single" || raw === "side") return raw;
  return "side";
}

function toPane(entry: StackEntry): FusionPaneIdentity {
  return {
    slotIdx: entry.idx,
    alias: entry.alias,
    enginePort: entry.port,
    supportsFusion: entry.supportsFusion ?? true,
    engineStatus: entry.status,
    gpuMask: entry.gpu,
    modelName: entry.model_name,
    providerName: entry.provider_name,
    hideBenchTray: true,
  };
}

export default function HarnessFusionStrip({
  stack,
  endpoints,
  selectedSeatId,
  visible = true,
  threads,
  activeThreadId,
  onWatchThread,
}: Props) {
  const [collapsed, setCollapsed] = useState<boolean>(
    () => readStorage(KEYS.harnessFusionCollapsed) === "1",
  );
  const [layout, setLayout] = useState<FusionLayout>(readLayout);

  const liveEntries = useMemo(() => {
    const seats = deriveHarnessSeats(stack, endpoints ?? loadCatalogEndpoints());
    const byIdx = new Map(stack.map((s) => [s.idx, s]));
    return seats
      .map((seat) => byIdx.get(seat.slotIdx))
      .filter((e): e is StackEntry => Boolean(e));
  }, [stack, endpoints]);

  const toggleCollapsed = () => {
    const next = !collapsed;
    setCollapsed(next);
    writeStorage(KEYS.harnessFusionCollapsed, next ? "1" : "0");
  };

  const chooseLayout = (next: FusionLayout) => {
    setLayout(next);
    writeStorage(KEYS.harnessFusionLayout, next);
  };

  const singleEntry = useMemo(() => {
    if (liveEntries.length === 0) return null;
    if (selectedSeatId?.startsWith("seat:")) {
      const idx = Number(selectedSeatId.slice(5));
      const matched = liveEntries.find((e) => e.idx === idx);
      if (matched) return matched;
    }
    return liveEntries[0];
  }, [liveEntries, selectedSeatId]);

  const isDual = liveEntries.length >= 2 && (layout === "side" || layout === "stack");
  const anyLoading = liveEntries.some((e) => e.status === "LOADING");
  const entryKey = liveEntries.map((e) => `${e.idx}:${e.port}:${e.parallel ?? 1}`).join("|");

  const snapshotsRef = useRef<Map<number, FusionUpdate>>(new Map());
  const entriesRef = useRef(liveEntries);
  entriesRef.current = liveEntries;
  const threadsRef = useRef(threads ?? {});
  threadsRef.current = threads ?? {};
  const activeThreadIdRef = useRef(activeThreadId ?? null);
  activeThreadIdRef.current = activeThreadId ?? null;

  // Keep the 30s SWARM ring buffers warm across layout switches (SIDE / STACK / SINGLE / collapsed),
  // but run ONLY on the visible Harness tab (prevents duplicate 10 Hz samplers when both Codex
  // and Native Harness workspaces stay mounted) and pause when the window is hidden.
  useEffect(() => {
    syncSwarmEngines(liveEntries.length === 0 ? "" : entryKey);
    if (!visible || liveEntries.length === 0 || anyLoading) {
      return;
    }

    for (const e of entriesRef.current) {
      const snap = getFusionSlot(e.idx);
      if (snap) snapshotsRef.current.set(e.idx, snap);
    }
    const unsubs = entriesRef.current.map((e) =>
      subscribeFusionSlot(e.idx, () => {
        const snap = getFusionSlot(e.idx);
        if (snap) snapshotsRef.current.set(e.idx, snap);
      }),
    );

    const pushSample = () => {
      if (document.hidden) return;
      const summary = buildSwarmSummary(
        entriesRef.current,
        snapshotsRef.current,
        threadsRef.current,
        activeThreadIdRef.current,
      );
      sampleSwarmHistory(summary, performance.now());
    };

    if (!document.hidden && performance.now() - getSwarmHistory().lastSampleAt >= SWARM_SAMPLE_INTERVAL_MS) {
      pushSample();
    }
    const timer = setInterval(pushSample, SWARM_SAMPLE_INTERVAL_MS);

    return () => {
      clearInterval(timer);
      for (const u of unsubs) u();
    };
  }, [visible, entryKey, anyLoading, liveEntries.length]);

  useEffect(() => {
    if (entriesRef.current.length === 0 || anyLoading) return;
    const summary = buildSwarmSummary(
      entriesRef.current,
      snapshotsRef.current,
      threadsRef.current,
      activeThreadIdRef.current,
    );
    recordSwarmThreadTransitions(summary, threadsRef.current, performance.now());
  }, [threads, entryKey, anyLoading]);

  const modeOptions: readonly FusionLayout[] =
    liveEntries.length >= 2 ? ["swarm", "side", "stack", "single"] : ["swarm", "single"];
  const effectiveSwarm = layout === "swarm" && !anyLoading && liveEntries.length > 0;

  return (
    <div className="harness-fusion">
      <div className={`harness-fusion-bar ${!collapsed ? "harness-fusion-bar--open" : ""}`}>
        <div className="harness-topbar__group">
          <button
            type="button"
            className="harness-btn type-label"
            onClick={toggleCollapsed}
          >
            {collapsed ? "▸ FUSION TELEMETRY" : "▾ FUSION TELEMETRY"}
          </button>
          {collapsed && liveEntries.length > 0 && (
            <span className="type-tiny harness-fusion-summary">
              {liveEntries.map((e) => `${e.alias || e.model_name} :${e.port}`).join(" · ")}
            </span>
          )}
        </div>

        {!collapsed && liveEntries.length >= 1 && (
          <div className="harness-topbar__group">
            {modeOptions.map((mode) => (
              <button
                key={mode}
                type="button"
                className={`harness-fusion-mode-btn type-tiny ${
                  layout === mode ? "harness-fusion-mode-btn--active" : ""
                }`}
                onClick={() => chooseLayout(mode)}
              >
                {mode === "swarm" ? "FLUX" : mode.toUpperCase()}
              </button>
            ))}
          </div>
        )}
      </div>

      {!collapsed && visible && (
        <div
          className={`harness-fusion-screen phosphor-screen-inner phosphor-display-surface ${
            effectiveSwarm
              ? "harness-fusion-screen--swarm"
              : isDual && layout === "stack"
                ? "harness-fusion-screen--stack"
                : ""
          }`}
        >
          {liveEntries.length === 0 ? (
            <div className="harness-fusion-empty type-label">
              No running engines — launch endpoints in OPS for live fusion telemetry.
            </div>
          ) : anyLoading ? (
            <div className="harness-boot-strip">
              {liveEntries.map((entry) => {
                const loading = entry.status === "LOADING";
                return (
                  <div key={entry.idx} className="harness-boot-card">
                    <div className="harness-boot-card__top">
                      <span className="type-label">
                        {entry.alias || entry.model_name} · :{entry.port}
                      </span>
                      <span
                        className={`harness-boot-pill type-tiny ${
                          loading ? "harness-boot-pill--loading" : "harness-boot-pill--ready"
                        }`}
                      >
                        {loading ? "BOOTING" : "READY"}
                      </span>
                    </div>
                    <div className="harness-boot-bar">
                      <div
                        className={`harness-boot-bar__fill ${
                          loading ? "harness-boot-bar__fill--loading" : "harness-boot-bar__fill--ready"
                        }`}
                      />
                    </div>
                  </div>
                );
              })}
            </div>
          ) : layout === "swarm" ? (
            <HarnessSwarmStrip
              entries={liveEntries}
              threads={threads ?? {}}
              activeThreadId={activeThreadId ?? null}
              onWatchThread={onWatchThread}
            />
          ) : isDual ? (
            <FusionDualStage
              orient={layout === "stack" ? "stack" : "side"}
              primary={toPane(liveEntries[0])}
              secondary={toPane(liveEntries[1])}
            />
          ) : singleEntry ? (
            <FusionPane active {...toPane(singleEntry)} />
          ) : null}
        </div>
      )}
    </div>
  );
}
