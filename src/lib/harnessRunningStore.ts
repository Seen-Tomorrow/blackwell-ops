import { useSyncExternalStore } from "react";

let activeTurnsRunning = false;
let workspaceSessionOpen = false;
const subs = new Set<() => void>();

function notify() {
  subs.forEach((cb) => cb());
}

export function getHarnessRunning(): boolean {
  return activeTurnsRunning || workspaceSessionOpen;
}

export function setHarnessRunning(running: boolean): void {
  if (activeTurnsRunning === running) return;
  activeTurnsRunning = running;
  notify();
}

export function setHarnessWorkspaceSessionOpen(open: boolean): void {
  if (workspaceSessionOpen === open) return;
  workspaceSessionOpen = open;
  notify();
}

function subscribe(cb: () => void): () => void {
  subs.add(cb);
  return () => {
    subs.delete(cb);
  };
}

/** Reactive boolean tracking whether the native Rust harness has an active session or turn. */
export function useHarnessRunning(): boolean {
  return useSyncExternalStore(subscribe, getHarnessRunning, getHarnessRunning);
}
