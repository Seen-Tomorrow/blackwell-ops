import { useCallback, useEffect, useMemo, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { FusionUpdate, StackEntry } from "../lib/types";
import { resetAllBenchPortStates, resetBenchPortState } from "../lib/benchPortStore";
import {
  applyFusionUpdate,
  clearAllFusionSlots,
  clearFusionSlot,
  getFusionSlot,
  setFusionLiveSlots,
} from "../lib/fusionSlotStore";
import { useTauriListen } from "../hooks/useTauriListen";
import { nativeHarnessStatus } from "../lib/nativeHarnessClient";
import { setHarnessRunning } from "../lib/harnessRunningStore";

function isRunningEntry(s: StackEntry): boolean {
  return s.status === "RUNNING" || s.status === "LOADING";
}

/** App-wide fusion telemetry — external store + per-slot subscriptions (no 25ms React map clone). */
export function FusionProvider({
  children,
  stack,
}: {
  children: React.ReactNode;
  stack: StackEntry[];
}) {
  const stackRef = useRef(stack);
  stackRef.current = stack;

  const liveSlotKey = useMemo(
    () => stack.filter(isRunningEntry).map((s) => s.idx).join(","),
    [stack],
  );

  useEffect(() => {
    setFusionLiveSlots(stack.filter(isRunningEntry).map((s) => s.idx));
  }, [liveSlotKey, stack]);

  const hydrateFromBackend = useCallback(async () => {
    try {
      const snapshots = await invoke<FusionUpdate[]>("get_fusion_snapshots");
      const runningSlots = new Set(
        stackRef.current.filter(isRunningEntry).map((s) => s.idx),
      );
      if (snapshots.length === 0 || runningSlots.size === 0) return;

      for (const snap of snapshots) {
        if (!runningSlots.has(snap.slotIdx)) continue;
        applyFusionUpdate(snap);
      }
    } catch {
      // Backend may be older build during dev — live events still work
    }
  }, []);

  useEffect(() => {
    void hydrateFromBackend();
  }, [hydrateFromBackend]);

  useEffect(() => {
    void nativeHarnessStatus()
      .then((st) => setHarnessRunning((st?.activeTurns ?? 0) > 0))
      .catch(() => {});
  }, []);

  useEffect(() => {
    const missing = stack.some(
      (s) => isRunningEntry(s) && s.supportsFusion !== false && !getFusionSlot(s.idx),
    );
    if (missing) void hydrateFromBackend();
  }, [stack, hydrateFromBackend]);

  useTauriListen<FusionUpdate>("fusion-update", (payload) => {
    applyFusionUpdate(payload);
  });

  useTauriListen<{ active: boolean }>("native-harness-active", (payload) => {
    setHarnessRunning(Boolean(payload?.active));
  });

  useTauriListen<{ slot: number }>("slot-cleared", (payload) => {
    if (payload?.slot === undefined) return;
    const clearedPort =
      getFusionSlot(payload.slot)?.port
      ?? stackRef.current.find((s) => s.idx === payload.slot)?.port;
    if (clearedPort && clearedPort > 0) {
      resetBenchPortState(clearedPort);
    }
    clearFusionSlot(payload.slot);
  });

  useTauriListen<{ slots: number[] }>("engines-all-stopped", () => {
    resetAllBenchPortStates();
    clearAllFusionSlots();
  });

  return <>{children}</>;
}