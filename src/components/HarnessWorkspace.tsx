import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { isDevBuild } from "../lib/build";
import { deriveHarnessSeats } from "../lib/harnessBinding";
import {
  applyHarnessRpcEvent,
  formatRelativeAge,
  harnessInstall,
  harnessRespondApproval,
  harnessStartServer,
  harnessStatus,
  harnessStopServer,
  harnessThreadArchive,
  harnessThreadCompact,
  harnessThreadFork,
  harnessThreadList,
  harnessThreadResume,
  harnessThreadStart,
  harnessTurnInterrupt,
  harnessTurnStart,
  harnessTurnSteer,
  harnessUninstall,
  openWorkspaceFolderDialog,
  parseThreadListResponse,
  parseThreadResumeItems,
  type HarnessApprovalPrompt,
  type HarnessInstallProgress,
  type HarnessRpcEvent,
  type HarnessStatus,
  type HarnessThreadState,
} from "../lib/harnessClient";
import {
  KEYS,
  readJsonStorage,
  readStorage,
  writeJsonStorage,
  writeStorage,
} from "../lib/storage";
import type { StackEntry } from "../lib/types";
import { useTauriListen } from "../hooks/useTauriListen";
import { useEngineReasoning } from "../hooks/useEngineReasoning";
import HarnessFusionStrip from "./HarnessFusionStrip";
import HarnessCtxGauge from "./harness/HarnessCtxGauge";
import HarnessTimeline from "./harness/HarnessTimeline";
import "../styles/harness-page.css";

type Props = {
  stack: StackEntry[];
  visible?: boolean;
};

function pathBaseName(p: string): string {
  const clean = p.replace(/[\\/]+$/, "");
  const parts = clean.split(/[\\/]/);
  return parts[parts.length - 1] || clean || "Workspace";
}

function normCwd(p: string): string {
  return p.replace(/[\\/]+$/, "").toLowerCase();
}

async function downscaleImageFile(file: File, maxEdge = 2048): Promise<string> {
  const rawUrl = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () =>
      typeof reader.result === "string" ? resolve(reader.result) : reject(new Error("Read failed"));
    reader.onerror = () => reject(reader.error ?? new Error("Read failed"));
    reader.readAsDataURL(file);
  });

  const img = await new Promise<HTMLImageElement>((resolve, reject) => {
    const el = new Image();
    el.onload = () => resolve(el);
    el.onerror = () => reject(new Error("Image decode failed"));
    el.src = rawUrl;
  });

  const longest = Math.max(img.naturalWidth, img.naturalHeight);
  if (longest <= maxEdge || longest === 0) {
    return rawUrl;
  }

  const scale = maxEdge / longest;
  const w = Math.max(1, Math.round(img.naturalWidth * scale));
  const h = Math.max(1, Math.round(img.naturalHeight * scale));
  const canvas = document.createElement("canvas");
  canvas.width = w;
  canvas.height = h;
  const ctx = canvas.getContext("2d");
  if (!ctx) return rawUrl;
  ctx.drawImage(img, 0, 0, w, h);
  return canvas.toDataURL("image/jpeg", 0.92);
}

export default function HarnessWorkspace({ stack, visible = true }: Props) {
  const seats = useMemo(() => deriveHarnessSeats(stack), [stack]);
  const [status, setStatus] = useState<HarnessStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [installProgress, setInstallProgress] = useState<HarnessInstallProgress | null>(null);
  const [loadingThreadId, setLoadingThreadId] = useState<string | null>(null);
  const [compacting, setCompacting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const [sidebarOpen, setSidebarOpen] = useState(true);
  const [cwd, setCwd] = useState<string>(() => readStorage(KEYS.harnessLastWorkspace) || "");
  const [projects, setProjects] = useState<string[]>(() => {
    const saved = readJsonStorage<string[]>(KEYS.harnessProjects);
    return Array.isArray(saved) ? saved : [];
  });
  const [pinnedIds, setPinnedIds] = useState<string[]>(() => {
    const saved = readJsonStorage<string[]>(KEYS.harnessPinnedThreads);
    return Array.isArray(saved) ? saved : [];
  });

  const [selectedSeatId, setSelectedSeatId] = useState<string>("");
  const [visionSeatId, setVisionSeatId] = useState<string>("");
  const [effort, setEffort] = useState<string>("");
  const [approvalPolicy, setApprovalPolicy] = useState<"never" | "on-request">("never");
  const [showThinking, setShowThinking] = useState<boolean>(
    () => readStorage(KEYS.harnessShowThinking) !== "0",
  );

  const [threads, setThreads] = useState<Record<string, HarnessThreadState>>({});
  const [activeThreadId, setActiveThreadId] = useState<string | null>(null);
  const [splitThreadId, setSplitThreadId] = useState<string | null>(null);
  const [approvals, setApprovals] = useState<HarnessApprovalPrompt[]>([]);
  const [prompt, setPrompt] = useState("");
  const [attachedImages, setAttachedImages] = useState<
    { id: string; dataUrl: string; name: string }[]
  >([]);
  const autoSyncedRef = useRef(false);

  const selectedSeat = useMemo(
    () => seats.find((s) => s.seatId === selectedSeatId) ?? seats[0] ?? null,
    [seats, selectedSeatId],
  );
  const visionSeats = useMemo(() => seats.filter((s) => s.vision), [seats]);

  useEffect(() => {
    if (visionSeats.length === 0) {
      if (visionSeatId) setVisionSeatId("");
      return;
    }
    if (!visionSeats.some((s) => s.seatId === visionSeatId)) {
      const preferSelected = visionSeats.find((s) => s.seatId === selectedSeatId);
      setVisionSeatId(preferSelected ? preferSelected.seatId : visionSeats[0].seatId);
    }
  }, [visionSeats, visionSeatId, selectedSeatId]);
  const reasoningCaps = useEngineReasoning(
    selectedSeat?.port,
    selectedSeat?.status === "RUNNING",
    selectedSeat?.seatId,
  );

  useEffect(() => {
    if (effort && (!reasoningCaps?.supported || !reasoningCaps.levels.includes(effort))) {
      setEffort("");
    }
  }, [effort, reasoningCaps]);

  useEffect(() => {
    if (!selectedSeatId && seats.length > 0) {
      setSelectedSeatId(seats[0].seatId);
    }
  }, [seats, selectedSeatId]);

  const selectWorkspace = useCallback((dir: string) => {
    const trimmed = dir.trim();
    if (!trimmed) return;
    setCwd(trimmed);
    writeStorage(KEYS.harnessLastWorkspace, trimmed);
    setProjects((prev) => {
      if (prev.some((p) => normCwd(p) === normCwd(trimmed))) return prev;
      const next = [trimmed, ...prev].slice(0, 12);
      writeJsonStorage(KEYS.harnessProjects, next);
      return next;
    });
  }, []);

  const togglePin = useCallback((threadId: string) => {
    setPinnedIds((prev) => {
      const next = prev.includes(threadId)
        ? prev.filter((id) => id !== threadId)
        : [threadId, ...prev];
      writeJsonStorage(KEYS.harnessPinnedThreads, next);
      return next;
    });
  }, []);

  const refreshStatus = useCallback(async () => {
    try {
      setStatus(await harnessStatus());
    } catch (e) {
      setError(String(e));
    }
  }, []);

  useEffect(() => {
    void refreshStatus();
  }, [refreshStatus]);

  useTauriListen<HarnessRpcEvent>("harness-rpc-event", (payload) => {
    setThreads((prev) => {
      const next = applyHarnessRpcEvent(prev, approvals, payload);
      if (next.approvals !== approvals) {
        setApprovals(next.approvals);
      }
      return next.threads;
    });
  });

  useTauriListen<HarnessInstallProgress>("harness-install-progress", (payload) => {
    if (payload.stage === "done" || payload.stage === "error") {
      setInstallProgress(null);
    } else {
      setInstallProgress(payload);
    }
  });

  const handleRefreshThreads = useCallback(async () => {
    setError(null);
    try {
      const res = await harnessThreadList();
      const parsed = parseThreadListResponse(
        res,
        cwd || ".",
        selectedSeatId || seats[0]?.seatId || "default",
      );
      setThreads((prev) => {
        const next = { ...prev };
        for (const item of parsed) {
          const existing = next[item.id];
          next[item.id] = existing
            ? {
                ...existing,
                title: existing.title ?? item.title,
                updatedAt: item.updatedAt ?? existing.updatedAt,
                cwd: item.cwd || existing.cwd,
              }
            : item;
        }
        return next;
      });
    } catch (e) {
      setError(String(e));
    }
  }, [cwd, seats, selectedSeatId]);

  useEffect(() => {
    if (status?.running && !autoSyncedRef.current) {
      autoSyncedRef.current = true;
      void handleRefreshThreads();
    } else if (!status?.running) {
      autoSyncedRef.current = false;
    }
  }, [status?.running, handleRefreshThreads]);

  const handleSelectThread = useCallback(
    async (thread: HarnessThreadState) => {
      setActiveThreadId(thread.id);
      if (thread.cwd && thread.cwd !== ".") {
        selectWorkspace(thread.cwd);
      }
      if (thread.loaded) return;

      setLoadingThreadId(thread.id);
      try {
        const res = await harnessThreadResume(thread.id);
        const resumed = parseThreadResumeItems(res);
        setThreads((prev) => {
          const cur = prev[thread.id];
          if (!cur) return prev;
          return {
            ...prev,
            [thread.id]: {
              ...cur,
              title: resumed.title ?? cur.title,
              updatedAt: resumed.updatedAt ?? cur.updatedAt,
              cwd: resumed.cwd ?? cur.cwd,
              items: resumed.items,
              loaded: true,
            },
          };
        });
      } catch (e) {
        setError(String(e));
      } finally {
        setLoadingThreadId((cur) => (cur === thread.id ? null : cur));
      }
    },
    [selectWorkspace],
  );

  const handlePickFolder = async () => {
    try {
      const picked = await openWorkspaceFolderDialog();
      if (picked && picked.trim()) {
        selectWorkspace(picked);
      }
    } catch (e) {
      setError(String(e));
    }
  };

  const handleInstall = async () => {
    setBusy(true);
    setError(null);
    try {
      setStatus(await harnessInstall());
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
      setInstallProgress(null);
    }
  };

  const handleUninstall = async () => {
    setBusy(true);
    setError(null);
    try {
      setStatus(await harnessUninstall());
      setThreads({});
      setActiveThreadId(null);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleStart = async () => {
    setBusy(true);
    setError(null);
    try {
      setStatus(await harnessStartServer());
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleStop = async () => {
    setBusy(true);
    setError(null);
    try {
      setStatus(await harnessStopServer());
      setThreads((prev) => {
        const next: Record<string, HarnessThreadState> = {};
        for (const [id, t] of Object.entries(prev)) {
          next[id] = { ...t, loaded: false };
        }
        return next;
      });
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleToggleElevated = async () => {
    if (!status?.installed || busy) return;
    const nextElevated = !status.elevated;
    setBusy(true);
    setError(null);
    try {
      const st = await harnessStartServer(nextElevated);
      setStatus(st);
      await handleRefreshThreads();
    } catch (e) {
      setError(String(e));
      try {
        setStatus(await harnessStatus());
      } catch {
        // ignore status refresh failure
      }
    } finally {
      setBusy(false);
    }
  };

  const handleFork = async (threadId: string) => {
    setError(null);
    try {
      const res = await harnessThreadFork({ threadId });
      const t = (res.thread as Record<string, unknown> | undefined) ?? {};
      const id = typeof t.id === "string" ? t.id : "";
      if (id) {
        const src = threads[threadId];
        setThreads((prev) => ({
          ...prev,
          [id]: {
            id,
            title: src?.title ? `${src.title} (fork)` : undefined,
            cwd: src?.cwd ?? cwd,
            seatId: src?.seatId ?? selectedSeatId,
            status: "idle",
            activeTurnId: null,
            items: src ? src.items.slice() : [],
            updatedAt: Math.floor(Date.now() / 1000),
            loaded: true,
          },
        }));
        setActiveThreadId(id);
      }
    } catch (e) {
      setError(String(e));
    }
  };

  const handleArchive = async (threadId: string) => {
    setError(null);
    try {
      await harnessThreadArchive(threadId);
      setThreads((prev) => {
        const copy = { ...prev };
        delete copy[threadId];
        return copy;
      });
      setPinnedIds((prev) => {
        if (!prev.includes(threadId)) return prev;
        const next = prev.filter((id) => id !== threadId);
        writeJsonStorage(KEYS.harnessPinnedThreads, next);
        return next;
      });
      if (activeThreadId === threadId) {
        setActiveThreadId(null);
      }
      if (splitThreadId === threadId) {
        setSplitThreadId(null);
      }
    } catch (e) {
      setError(String(e));
    }
  };

  const handleOpenSplit = useCallback(
    async (thread: HarnessThreadState) => {
      setSplitThreadId((cur) => (cur === thread.id ? null : thread.id));
      if (thread.loaded) return;
      try {
        const res = await harnessThreadResume(thread.id);
        const resumed = parseThreadResumeItems(res);
        setThreads((prev) => {
          const cur = prev[thread.id];
          if (!cur) return prev;
          return {
            ...prev,
            [thread.id]: {
              ...cur,
              title: resumed.title ?? cur.title,
              updatedAt: resumed.updatedAt ?? cur.updatedAt,
              cwd: resumed.cwd ?? cur.cwd,
              items: resumed.items,
              loaded: true,
            },
          };
        });
      } catch (e) {
        setError(String(e));
      }
    },
    [],
  );

  const handleCompact = useCallback(async () => {
    if (!activeThreadId) return;
    setError(null);
    setCompacting(true);
    try {
      await harnessThreadCompact(activeThreadId);
    } catch (e) {
      setError(String(e));
    } finally {
      setCompacting(false);
    }
  }, [activeThreadId]);

  const activeThread = activeThreadId ? threads[activeThreadId] ?? null : null;
  const activeApprovals = approvals.filter((a) => !activeThreadId || a.threadId === activeThreadId);

  const handlePaste = (e: React.ClipboardEvent<HTMLTextAreaElement>) => {
    const items = e.clipboardData?.items;
    if (!items) return;
    for (const item of Array.from(items)) {
      if (!item.type.startsWith("image/")) continue;
      const file = item.getAsFile();
      if (!file) continue;
      e.preventDefault();
      void downscaleImageFile(file, 2048)
        .then((dataUrl) => {
          setAttachedImages((prev) => [
            ...prev,
            {
              id: `${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
              dataUrl,
              name: file.name || "pasted-image.png",
            },
          ]);
        })
        .catch((err) => setError(String(err)));
    }
  };

  const handleSend = async () => {
    const text = prompt.trim();
    if (!text && attachedImages.length === 0) return;
    if (attachedImages.length > 0 && visionSeats.length === 0) {
      setError("VISION is disabled on running engines — enable VISION (mmproj) on a seat in OPS.");
      return;
    }

    if (!status?.installed) {
      setError("Install Codex first before sending a prompt.");
      return;
    }

    const baseSeatId = selectedSeatId || seats[0]?.seatId || "default";
    const seatId = attachedImages.length > 0 ? visionSeatId || baseSeatId : baseSeatId;
    const imageUrls = attachedImages.map((img) => img.dataUrl);
    const chosenEffort = effort || undefined;
    setPrompt("");
    setAttachedImages([]);
    setError(null);

    try {
      if (!status.running) {
        setBusy(true);
        const started = await harnessStartServer();
        setStatus(started);
        setBusy(false);
      }

      if (!activeThread) {
        const targetCwd = cwd.trim() || ".";
        if (cwd.trim()) selectWorkspace(cwd.trim());
        const res = await harnessThreadStart({
          cwd: targetCwd,
          seatId,
          sandbox: "danger-full-access",
          approvalPolicy,
        });
        const threadObj = (res.thread as Record<string, unknown> | undefined) ?? {};
        const newId = typeof threadObj.id === "string" ? threadObj.id : "";
        if (!newId) {
          setError("Failed to create thread.");
          return;
        }
        setThreads((prev) => ({
          ...prev,
          [newId]: {
            id: newId,
            title: text.slice(0, 48),
            cwd: targetCwd,
            seatId,
            status: "active",
            activeTurnId: null,
            items: [],
            updatedAt: Math.floor(Date.now() / 1000),
            loaded: true,
          },
        }));
        setActiveThreadId(newId);
        await harnessTurnStart({
          threadId: newId,
          prompt: text,
          seatId,
          effort: chosenEffort,
          images: imageUrls.length > 0 ? imageUrls : undefined,
        });
        return;
      }

      if (activeThread.status === "active" && activeThread.activeTurnId) {
        await harnessTurnSteer({
          threadId: activeThread.id,
          turnId: activeThread.activeTurnId,
          prompt: text,
        });
      } else {
        await harnessTurnStart({
          threadId: activeThread.id,
          prompt: text,
          seatId,
          effort: chosenEffort,
          images: imageUrls.length > 0 ? imageUrls : undefined,
        });
      }
    } catch (e) {
      setBusy(false);
      setPrompt(text);
      setError(String(e));
    }
  };

  const handleInterrupt = async () => {
    if (!activeThread?.activeTurnId) return;
    try {
      await harnessTurnInterrupt({
        threadId: activeThread.id,
        turnId: activeThread.activeTurnId,
      });
    } catch (e) {
      setError(String(e));
    }
  };

  const handleApproval = async (req: HarnessApprovalPrompt, approved: boolean) => {
    try {
      await harnessRespondApproval({
        requestId: req.requestId,
        decision: { decision: approved ? "accept" : "decline" },
      });
      setApprovals((prev) => prev.filter((a) => a.requestId !== req.requestId));
    } catch (e) {
      setError(String(e));
    }
  };

  const allThreads = useMemo(
    () => Object.values(threads).sort((a, b) => (b.updatedAt ?? 0) - (a.updatedAt ?? 0)),
    [threads],
  );
  const workerTokenUsage = useMemo(() => {
    const subagentUsage = allThreads.find(
      (t) =>
        t.tokenUsage &&
        (t.parentThreadId != null || t.seatId.toLowerCase().includes("worker")),
    )?.tokenUsage;
    if (subagentUsage) return subagentUsage;
    if (selectedSeat?.role === "worker") return activeThread?.tokenUsage;
    return undefined;
  }, [allThreads, selectedSeat?.role, activeThread?.tokenUsage]);
  const brainTokenUsage = useMemo(() => {
    const brainThread = allThreads.find(
      (t) =>
        t.tokenUsage &&
        t.parentThreadId == null &&
        !t.seatId.toLowerCase().includes("worker"),
    );
    return brainThread?.tokenUsage ?? (selectedSeat?.role !== "worker" ? activeThread?.tokenUsage : undefined);
  }, [allThreads, selectedSeat?.role, activeThread?.tokenUsage]);

  const pinnedSet = useMemo(() => new Set(pinnedIds), [pinnedIds]);
  const childrenByParent = useMemo(() => {
    const map = new Map<string, HarnessThreadState[]>();
    for (const t of allThreads) {
      if (!t.parentThreadId) continue;
      const list = map.get(t.parentThreadId) ?? [];
      list.push(t);
      map.set(t.parentThreadId, list);
    }
    return map;
  }, [allThreads]);
  const activeChildren = useMemo(
    () => (activeThread ? childrenByParent.get(activeThread.id) ?? [] : []),
    [activeThread, childrenByParent],
  );
  const runningChildren = useMemo(
    () => activeChildren.filter((c) => c.status === "active"),
    [activeChildren],
  );
  const pinnedThreads = useMemo(
    () => allThreads.filter((t) => pinnedSet.has(t.id) && !t.parentThreadId),
    [allThreads, pinnedSet],
  );

  const projectGroups = useMemo(() => {
    const groups = new Map<string, { cwd: string; label: string; threads: HarnessThreadState[] }>();
    for (const p of projects) {
      groups.set(normCwd(p), { cwd: p, label: pathBaseName(p), threads: [] });
    }
    for (const t of allThreads) {
      if (pinnedSet.has(t.id) || t.parentThreadId) continue;
      const key = normCwd(t.cwd || ".");
      let g = groups.get(key);
      if (!g) {
        g = { cwd: t.cwd || ".", label: pathBaseName(t.cwd || "."), threads: [] };
        groups.set(key, g);
      }
      g.threads.push(t);
    }
    return Array.from(groups.values()).sort((a, b) => {
      const aMax = a.threads[0]?.updatedAt ?? 0;
      const bMax = b.threads[0]?.updatedAt ?? 0;
      return bMax - aMax;
    });
  }, [allThreads, pinnedSet, projects]);

  const progressText = useMemo(() => {
    if (!installProgress) return null;
    if (installProgress.stage === "extracting") return "Extracting codex-app-server...";
    const dlMb = ((installProgress.downloadedBytes ?? 0) / 1_048_576).toFixed(1);
    const totalMb = installProgress.totalBytes
      ? (installProgress.totalBytes / 1_048_576).toFixed(1)
      : null;
    const pct = installProgress.percent != null ? `${installProgress.percent}%` : "";
    return totalMb ? `Downloading ${dlMb} / ${totalMb} MB (${pct})` : `Downloading ${dlMb} MB`;
  }, [installProgress]);

  return (
    <div className="harness-page">
      <HarnessFusionStrip stack={stack} selectedSeatId={selectedSeatId} visible={visible} />

      <div className="harness-shell">
        {sidebarOpen && (
          <aside className="harness-sidebar">
            <div className="harness-sidebar__header">
              <div className="harness-sidebar__brand">
                <span className={`harness-dot ${status?.running ? "harness-dot--live" : ""}`} />
                <span className="harness-sidebar__title">Codex</span>
                {status?.elevated && <span className="harness-admin-badge">ADMIN</span>}
              </div>
              <div className="harness-sidebar__header-actions">
                {!status?.installed ? (
                  <button
                    type="button"
                    className="harness-ghost-btn"
                    disabled={busy}
                    onClick={handleInstall}
                  >
                    {busy ? "Installing..." : "Install"}
                  </button>
                ) : status.running ? (
                  <button
                    type="button"
                    className="harness-ghost-btn"
                    disabled={busy}
                    onClick={handleStop}
                  >
                    Stop
                  </button>
                ) : (
                  <button
                    type="button"
                    className="harness-ghost-btn"
                    disabled={busy}
                    onClick={handleStart}
                  >
                    Start
                  </button>
                )}
                {isDevBuild() && status?.installed && (
                  <button
                    type="button"
                    className="harness-ghost-btn"
                    title="DEV: Uninstall Codex binary"
                    disabled={busy}
                    onClick={handleUninstall}
                  >
                    Uninstall
                  </button>
                )}
                {status?.running && (
                  <button
                    type="button"
                    className="harness-icon-btn"
                    title="Sync threads"
                    onClick={handleRefreshThreads}
                  >
                    ↻
                  </button>
                )}
                <button
                  type="button"
                  className="harness-icon-btn"
                  title="Collapse sidebar"
                  onClick={() => setSidebarOpen(false)}
                >
                  ◧
                </button>
              </div>
            </div>

            {installProgress && (
              <div className="harness-install-progress">
                <div className="harness-install-progress__text">{progressText}</div>
                <div className="harness-install-progress__track">
                  <div
                    className="harness-install-progress__fill"
                    style={{ width: `${installProgress.percent ?? 15}%` }}
                  />
                </div>
              </div>
            )}

            <button
              type="button"
              className="harness-nav-row"
              onClick={() => setActiveThreadId(null)}
            >
              <span className="harness-nav-icon">✎</span>
              <span>New chat</span>
            </button>

            <div className="harness-sidebar__scroll">
              {pinnedThreads.length > 0 && (
                <>
                  <div className="harness-sidebar__section-label">Pinned Conversations</div>
                  <div className="harness-sidebar__group">
                    {pinnedThreads.map((t) => (
                      <div
                        key={t.id}
                        role="button"
                        tabIndex={0}
                        className={`harness-pinned-row ${
                          t.id === activeThreadId ? "harness-recent-row--active" : ""
                        }`}
                        onClick={() => void handleSelectThread(t)}
                        onKeyDown={(e) => {
                          if (e.key === "Enter") void handleSelectThread(t);
                        }}
                      >
                        <div className="harness-pinned-row__top">
                          <span className="harness-recent-row__title">
                            {t.title || "Untitled session"}
                          </span>
                          <div className="harness-recent-row__right">
                            <span className="harness-age">{formatRelativeAge(t.updatedAt)}</span>
                            <span className="harness-recent-row__actions">
                              <button
                                type="button"
                                className="harness-icon-btn"
                                title="Unpin"
                                onClick={(e) => {
                                  e.stopPropagation();
                                  togglePin(t.id);
                                }}
                              >
                                ★
                              </button>
                              <button
                                type="button"
                                className="harness-icon-btn"
                                title="Archive"
                                onClick={(e) => {
                                  e.stopPropagation();
                                  void handleArchive(t.id);
                                }}
                              >
                                ×
                              </button>
                            </span>
                          </div>
                        </div>
                        <div className="harness-pinned-row__sub">
                          <span>📁</span>
                          <span>{pathBaseName(t.cwd)}</span>
                        </div>
                      </div>
                    ))}
                  </div>
                </>
              )}

              <div className="harness-sidebar__section-head">
                <span className="harness-sidebar__section-label">Projects</span>
                <button
                  type="button"
                  className="harness-icon-btn"
                  title="Add project folder"
                  onClick={handlePickFolder}
                >
                  +
                </button>
              </div>

              <div className="harness-sidebar__group">
                {projectGroups.map((group) => (
                  <div key={group.cwd} className="harness-project-group">
                    <button
                      type="button"
                      className={`harness-nav-row ${
                        normCwd(cwd) === normCwd(group.cwd) ? "harness-nav-row--active" : ""
                      }`}
                      title={group.cwd}
                      onClick={() => selectWorkspace(group.cwd)}
                    >
                      <span className="harness-nav-icon">📁</span>
                      <span className="harness-nav-label">{group.label}</span>
                    </button>

                    {group.threads.length > 0 && (
                      <div className="harness-project-threads">
                        {group.threads.map((t) => {
                          const kids = childrenByParent.get(t.id) ?? [];
                          return (
                            <div key={t.id}>
                              <div
                                role="button"
                                tabIndex={0}
                                className={`harness-recent-row ${
                                  t.id === activeThreadId ? "harness-recent-row--active" : ""
                                }`}
                                onClick={() => void handleSelectThread(t)}
                                onKeyDown={(e) => {
                                  if (e.key === "Enter") void handleSelectThread(t);
                                }}
                              >
                                <span className="harness-recent-row__title">
                                  {t.title || "Untitled session"}
                                </span>
                                <div className="harness-recent-row__right">
                                  {t.status === "active" && (
                                    <span className="harness-dot harness-dot--live" />
                                  )}
                                  <span className="harness-age">
                                    {formatRelativeAge(t.updatedAt)}
                                  </span>
                                  <span className="harness-recent-row__actions">
                                    <button
                                      type="button"
                                      className="harness-icon-btn"
                                      title="Split watch"
                                      onClick={(e) => {
                                        e.stopPropagation();
                                        void handleOpenSplit(t);
                                      }}
                                    >
                                      ◫
                                    </button>
                                    <button
                                      type="button"
                                      className="harness-icon-btn"
                                      title="Pin"
                                      onClick={(e) => {
                                        e.stopPropagation();
                                        togglePin(t.id);
                                      }}
                                    >
                                      ☆
                                    </button>
                                    <button
                                      type="button"
                                      className="harness-icon-btn"
                                      title="Fork"
                                      onClick={(e) => {
                                        e.stopPropagation();
                                        void handleFork(t.id);
                                      }}
                                    >
                                      ⑂
                                    </button>
                                    <button
                                      type="button"
                                      className="harness-icon-btn"
                                      title="Archive"
                                      onClick={(e) => {
                                        e.stopPropagation();
                                        void handleArchive(t.id);
                                      }}
                                    >
                                      ×
                                    </button>
                                  </span>
                                </div>
                              </div>

                              {kids.length > 0 && (
                                <div className="harness-subagent-list">
                                  {kids.map((kid) => (
                                    <div
                                      key={kid.id}
                                      role="button"
                                      tabIndex={0}
                                      className={`harness-subagent-row ${
                                        kid.id === activeThreadId ? "harness-recent-row--active" : ""
                                      }`}
                                      onClick={() => void handleSelectThread(kid)}
                                      onKeyDown={(e) => {
                                        if (e.key === "Enter") void handleSelectThread(kid);
                                      }}
                                    >
                                      <span className="harness-subagent-branch">└</span>
                                      <span className="harness-subagent-role">
                                        {kid.agentRole || kid.agentNickname || "worker"}
                                      </span>
                                      <span className="harness-recent-row__title">
                                        {kid.title || kid.id.slice(0, 8)}
                                      </span>
                                      <div className="harness-recent-row__right">
                                        {kid.status === "active" && (
                                          <span className="harness-dot harness-dot--live" />
                                        )}
                                        <button
                                          type="button"
                                          className="harness-icon-btn"
                                          title="Split watch subagent"
                                          onClick={(e) => {
                                            e.stopPropagation();
                                            void handleOpenSplit(kid);
                                          }}
                                        >
                                          ◫
                                        </button>
                                      </div>
                                    </div>
                                  ))}
                                </div>
                              )}
                            </div>
                          );
                        })}
                      </div>
                    )}
                  </div>
                ))}
              </div>
            </div>
          </aside>
        )}

        <section className="harness-canvas">
          {!sidebarOpen && (
            <button
              type="button"
              className="harness-canvas__expand-btn harness-icon-btn"
              title="Show sidebar"
              onClick={() => setSidebarOpen(true)}
            >
              ◧
            </button>
          )}

          {(error || activeThread?.lastError) && (
            <div className="harness-error">{error ?? activeThread?.lastError}</div>
          )}

          {runningChildren.length > 0 && (
            <div className="harness-swarm-bar">
              <span className="harness-swarm-bar__label type-tiny">
                ⚡ SWARM ACTIVE · {runningChildren.length} worker
                {runningChildren.length > 1 ? "s" : ""}
              </span>
              <div className="harness-topbar__group">
                {runningChildren.map((child) => (
                  <button
                    key={child.id}
                    type="button"
                    className="harness-swarm-chip type-tiny"
                    onClick={() => void handleOpenSplit(child)}
                  >
                    ◫ {child.agentNickname || child.title || child.id.slice(0, 6)}
                  </button>
                ))}
              </div>
            </div>
          )}

          {!activeThread ? (
            <div className="harness-hero">
              <div className="harness-hero__emblem">⌘_</div>
              <div className="harness-hero__title">What should we build?</div>
            </div>
          ) : loadingThreadId === activeThread.id ? (
            <div className="harness-loading-thread">Loading session...</div>
          ) : splitThreadId && threads[splitThreadId] ? (
            <div className="harness-split-panes">
              <div className="harness-split-pane">
                <HarnessTimeline
                  items={activeThread.items}
                  isRunning={activeThread.status === "active"}
                  showThinking={showThinking}
                  onWatchThread={(tid) => {
                    const target = threads[tid];
                    if (target) void handleOpenSplit(target);
                  }}
                />
              </div>
              <div className="harness-split-pane">
                <div className="harness-split-pane__head">
                  <span className="harness-recent-row__title">
                    {threads[splitThreadId].agentRole || "SPLIT"} ·{" "}
                    {threads[splitThreadId].title || splitThreadId.slice(0, 8)}
                  </span>
                  <button
                    type="button"
                    className="harness-icon-btn"
                    title="Close split pane"
                    onClick={() => setSplitThreadId(null)}
                  >
                    ×
                  </button>
                </div>
                <HarnessTimeline
                  items={threads[splitThreadId].items}
                  isRunning={threads[splitThreadId].status === "active"}
                  showThinking={showThinking}
                />
              </div>
            </div>
          ) : (
            <HarnessTimeline
              items={activeThread.items}
              isRunning={activeThread.status === "active"}
              showThinking={showThinking}
              onWatchThread={(tid) => {
                const target = threads[tid];
                if (target) void handleOpenSplit(target);
              }}
            />
          )}

          {activeApprovals.map((req) => (
            <div key={req.requestId} className="harness-approval-bar">
              <span>{req.summary}</span>
              <div className="harness-topbar__group">
                <button
                  type="button"
                  className="harness-btn harness-btn--primary"
                  onClick={() => void handleApproval(req, true)}
                >
                  Approve
                </button>
                <button
                  type="button"
                  className="harness-btn harness-btn--danger"
                  onClick={() => void handleApproval(req, false)}
                >
                  Decline
                </button>
              </div>
            </div>
          ))}

          <div className="harness-composer-dock">
            <div className="harness-composer-cap">
              <button
                type="button"
                className="harness-cap-pill"
                title={cwd || "Select workspace folder"}
                onClick={handlePickFolder}
              >
                <span>📁</span>
                <span>{cwd ? pathBaseName(cwd) : "Select workspace"}</span>
                <span className="harness-caret">▾</span>
              </button>

              <button
                type="button"
                className="harness-cap-pill"
                onClick={() =>
                  setApprovalPolicy((p) => (p === "never" ? "on-request" : "never"))
                }
              >
                <span>
                  {approvalPolicy === "never" ? "Full access · Auto" : "Full access · Confirm"}
                </span>
              </button>

              <button
                type="button"
                className="harness-cap-pill"
                title="Toggle thinking accordion visibility in chat (does not change model effort)"
                onClick={() => {
                  const next = !showThinking;
                  setShowThinking(next);
                  writeStorage(KEYS.harnessShowThinking, next ? "1" : "0");
                }}
              >
                <span>{showThinking ? "Show thinking" : "Hide thinking"}</span>
              </button>

              <button
                type="button"
                className={`harness-cap-pill${status?.elevated ? " harness-cap-pill--elevated" : ""}`}
                disabled={busy || !status?.installed}
                title={
                  status?.elevated
                    ? "Codex is running as Administrator — click to drop back to standard privileges"
                    : "Elevate Codex session to Administrator via gsudo (UAC) for PC service tasks"
                }
                onClick={() => void handleToggleElevated()}
              >
                <svg
                  className={`harness-shield-icon ${status?.elevated ? "harness-shield-icon--admin" : "harness-shield-icon--standard"}`}
                  width="13"
                  height="13"
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="2"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                  aria-hidden="true"
                >
                  <path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z" />
                </svg>
                <span>{status?.elevated ? "Admin" : "Standard"}</span>
              </button>

              <HarnessCtxGauge
                seats={seats}
                activeSeat={selectedSeat}
                brainUsage={brainTokenUsage}
                workerUsage={workerTokenUsage}
                compacting={Boolean(activeThread?.compacting || compacting)}
                compactedAt={activeThread?.compactedAt}
                busy={busy}
                onCompact={activeThread ? () => void handleCompact() : undefined}
              />
            </div>

            <div className="harness-composer-card">
              {attachedImages.length > 0 && (
                <div className="harness-paste-strip">
                  {attachedImages.map((img) => (
                    <div key={img.id} className="harness-paste-thumb">
                      <img src={img.dataUrl} alt={img.name} className="harness-paste-thumb__img" />
                      <button
                        type="button"
                        className="harness-paste-thumb__remove"
                        title="Remove image"
                        onClick={() =>
                          setAttachedImages((prev) => prev.filter((x) => x.id !== img.id))
                        }
                      >
                        ×
                      </button>
                    </div>
                  ))}
                  {visionSeats.length > 0 && (
                    <div className="harness-paste-vision-pick">
                      <span className="type-tiny">👁 Vision:</span>
                      <select
                        className="harness-seat-select"
                        title="Seat for image processing"
                        value={visionSeatId}
                        onChange={(e) => setVisionSeatId(e.target.value)}
                      >
                        {visionSeats.map((s) => (
                          <option key={s.seatId} value={s.seatId}>
                            {s.alias} · :{s.port}
                          </option>
                        ))}
                      </select>
                    </div>
                  )}
                </div>
              )}

              {attachedImages.length > 0 && visionSeats.length === 0 && (
                <div className="harness-vision-warn type-tiny">
                  VISION is disabled on running engines — enable VISION (mmproj) on a seat in OPS to send images.
                </div>
              )}

              <textarea
                className="harness-composer__textarea"
                placeholder={visionSeats.length > 0 ? "Do anything... (Ctrl+V to paste images)" : "Do anything..."}
                value={prompt}
                onChange={(e) => setPrompt(e.target.value)}
                onPaste={handlePaste}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && !e.shiftKey) {
                    e.preventDefault();
                    void handleSend();
                  }
                }}
              />
              <div className="harness-composer__footer">
                <button
                  type="button"
                  className="harness-icon-btn"
                  title="New chat"
                  onClick={() => setActiveThreadId(null)}
                >
                  +
                </button>

                <div className="harness-composer__right">
                  {reasoningCaps?.supported && reasoningCaps.levels.length > 0 && (
                    <select
                      className="harness-seat-select"
                      title="Thinking effort"
                      value={effort}
                      onChange={(e) => setEffort(e.target.value)}
                    >
                      <option value="">Effort: Default</option>
                      {reasoningCaps.levels.map((lvl) => (
                        <option key={lvl} value={lvl}>
                          Effort: {lvl.toUpperCase()}
                        </option>
                      ))}
                    </select>
                  )}

                  <select
                    className="harness-seat-select"
                    value={selectedSeatId}
                    onChange={(e) => setSelectedSeatId(e.target.value)}
                  >
                    {seats.length === 0 ? (
                      <option value="">No live seats</option>
                    ) : (
                      seats.map((s) => (
                        <option key={s.seatId} value={s.seatId}>
                          {s.alias} · :{s.port}
                        </option>
                      ))
                    )}
                  </select>

                  {activeThread?.status === "active" ? (
                    <>
                      <button
                        type="button"
                        className="harness-send-btn"
                        title="Interject / steer active turn"
                        disabled={!prompt.trim() || busy}
                        onClick={handleSend}
                      >
                        ↑
                      </button>
                      <button
                        type="button"
                        className="harness-send-btn harness-send-btn--stop"
                        title="Stop turn"
                        onClick={handleInterrupt}
                      >
                        ■
                      </button>
                    </>
                  ) : (
                    <button
                      type="button"
                      className="harness-send-btn"
                      title="Send"
                      disabled={
                        (!prompt.trim() && attachedImages.length === 0) ||
                        (attachedImages.length > 0 && visionSeats.length === 0) ||
                        busy
                      }
                      onClick={handleSend}
                    >
                      ↑
                    </button>
                  )}
                </div>
              </div>
            </div>
          </div>
        </section>
      </div>
    </div>
  );
}
