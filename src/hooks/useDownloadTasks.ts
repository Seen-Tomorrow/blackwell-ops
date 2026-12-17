import { useCallback, useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { DownloadTask } from "@/lib/types";
import { frontendPollEnabled } from "@/lib/debugFlags";

export type DownloadTaskKind = "hf" | "toolchain" | "app" | "provider";

function taskKindOf(task: DownloadTask): DownloadTaskKind {
  if (task.taskKind === "toolchain") return "toolchain";
  if (task.taskKind === "app") return "app";
  if (task.taskKind === "provider") return "provider";
  return "hf";
}

function isActiveTask(t: DownloadTask): boolean {
  return t.status === "queued" || t.status === "downloading" || t.status === "scanning";
}

function taskListsEqual(a: DownloadTask[], b: DownloadTask[]): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i += 1) {
    const x = a[i];
    const y = b[i];
    if (
      x.id !== y.id
      || x.status !== y.status
      || x.downloadedBytes !== y.downloadedBytes
      || x.totalBytes !== y.totalBytes
      || x.speedBps !== y.speedBps
      || x.etaSeconds !== y.etaSeconds
      || x.error !== y.error
      || x.statusMessage !== y.statusMessage
      || x.retryCount !== y.retryCount
      || x.priority !== y.priority
      || x.taskKind !== y.taskKind
    ) {
      return false;
    }
  }
  return true;
}

const ALL_KEY = "__all__";
const EMPTY_LIST: DownloadTask[] = [];

type Listener = () => void;

const listeners = new Set<Listener>();
let allTasks: DownloadTask[] = EMPTY_LIST;
const byKindCache = new Map<string, DownloadTask[]>([[ALL_KEY, EMPTY_LIST]]);

let pollTimer: number | null = null;
let inFlight = false;
let pendingPoll = false;
let eventWired = false;
let unlistenDownload: UnlistenFn | null = null;
let visibilityHandler: (() => void) | null = null;

function stopPolling() {
  if (pollTimer !== null) {
    window.clearInterval(pollTimer);
    pollTimer = null;
  }
}

function rebuildSlices(nextAll: DownloadTask[]): boolean {
  let anyChanged = false;
  if (!taskListsEqual(allTasks, nextAll)) {
    allTasks = nextAll;
    byKindCache.set(ALL_KEY, nextAll);
    anyChanged = true;
  }
  const kinds: DownloadTaskKind[] = ["hf", "toolchain", "app", "provider"];
  for (const kind of kinds) {
    const filtered = nextAll.filter((t) => taskKindOf(t) === kind);
    const prev = byKindCache.get(kind) ?? EMPTY_LIST;
    if (!taskListsEqual(prev, filtered)) {
      byKindCache.set(kind, filtered.length === 0 ? EMPTY_LIST : filtered);
      anyChanged = true;
    }
  }
  return anyChanged;
}

function notifyAll() {
  for (const cb of listeners) cb();
}

async function pollOnce() {
  if (listeners.size === 0) {
    stopPolling();
    return;
  }
  if (inFlight) {
    pendingPoll = true;
    return;
  }
  inFlight = true;
  try {
    const tasks = await invoke<DownloadTask[]>("get_download_tasks");
    // Unmount race guard: if every subscriber unmounted while the invoke was in flight,
    // never re-arm the background interval.
    if (listeners.size === 0) {
      stopPolling();
      return;
    }
    const changed = rebuildSlices(tasks);
    const active = tasks.some(isActiveTask);
    if (active && frontendPollEnabled() && !document.hidden && pollTimer === null) {
      pollTimer = window.setInterval(() => {
        if (!document.hidden) void pollOnce();
      }, 500);
    } else if (!active || document.hidden) {
      stopPolling();
    }
    if (changed) notifyAll();
  } catch {
    // Keep last known snapshot on transient IPC errors.
  } finally {
    inFlight = false;
    if (pendingPoll && listeners.size > 0) {
      pendingPoll = false;
      void pollOnce();
    }
  }
}

function ensureWired() {
  if (eventWired) return;
  eventWired = true;
  void listen<{ type?: string }>("download-event", () => {
    if (listeners.size > 0) void pollOnce();
  })
    .then((fn) => {
      if (!eventWired) {
        fn();
      } else {
        unlistenDownload = fn;
      }
    })
    .catch(() => {});

  visibilityHandler = () => {
    if (document.hidden) {
      stopPolling();
    } else if (listeners.size > 0) {
      void pollOnce();
    }
  };
  document.addEventListener("visibilitychange", visibilityHandler);
}

function subscribeDownloadStore(cb: Listener): () => void {
  ensureWired();
  const wasEmpty = listeners.size === 0;
  listeners.add(cb);
  if (wasEmpty) {
    void pollOnce();
  }
  return () => {
    listeners.delete(cb);
    if (listeners.size === 0) {
      stopPolling();
      pendingPoll = false;
    }
  };
}

function getSlice(kind?: DownloadTaskKind): DownloadTask[] {
  return byKindCache.get(kind ?? ALL_KEY) ?? EMPTY_LIST;
}

if (import.meta.hot) {
  import.meta.hot.dispose(() => {
    stopPolling();
    eventWired = false;
    unlistenDownload?.();
    unlistenDownload = null;
    if (visibilityHandler) {
      document.removeEventListener("visibilitychange", visibilityHandler);
      visibilityHandler = null;
    }
  });
}

/**
 * Shared download-task view backed by ONE store, ONE Tauri listener, and ONE guarded
 * 500 ms poller — no matter how many components subscribe concurrently.
 */
export function useDownloadTasks(kind?: DownloadTaskKind): DownloadTask[] {
  const getSnapshot = useCallback(() => getSlice(kind), [kind]);
  return useSyncExternalStore(subscribeDownloadStore, getSnapshot, getSnapshot);
}
