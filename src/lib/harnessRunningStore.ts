import { useSyncExternalStore } from "react";

let harnessRunning = false;
const subs = new Set<() => void>();

export function getHarnessRunning(): boolean {
  return harnessRunning;
}

export function setHarnessRunning(running: boolean): void {
  if (harnessRunning === running) return;
  harnessRunning = running;
  subs.forEach((cb) => cb());
}

function subscribe(cb: () => void): () => void {
  subs.add(cb);
  return () => {
    subs.delete(cb);
  };
}

/** Reactive boolean tracking whether the embedded Codex harness server is currently running. */
export function useHarnessRunning(): boolean {
  return useSyncExternalStore(subscribe, getHarnessRunning, getHarnessRunning);
}
