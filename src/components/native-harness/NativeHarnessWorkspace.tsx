import {
  memo,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ClipboardEvent,
  type KeyboardEvent,
} from "react";
import { useTauriListen } from "../../hooks/useTauriListen";
import { openWorkspaceFolderDialog, type HarnessThreadState } from "../../lib/harnessClient";
import {
  applyNativeAgentEvent,
  buildEntriesFromMessages,
  extractLatestPlanFromMessages,
  nativeHarnessCheckpointRevertFile,
  nativeHarnessCheckpointRevertTurn,
  nativeHarnessCheckpointsList,
  nativeHarnessExportMetrics,
  nativeHarnessListFiles,
  nativeHarnessListSeats,
  nativeHarnessRespondApproval,
  nativeHarnessSessionCompact,
  nativeHarnessSessionCreate,
  nativeHarnessSessionDelete,
  nativeHarnessSessionList,
  nativeHarnessSessionLoad,
  nativeHarnessSetPolicy,
  nativeHarnessSetSwarmMode,
  nativeHarnessStatus,
  nativeHarnessSubagentCancel,
  nativeHarnessTurnCancel,
  nativeHarnessTurnStart,
  nativeHarnessTurnSteer,
  nativeHarnessVerifyAudit,
  toHarnessThreadStates,
  type NativeApprovalPrompt,
  type NativeEventEnvelope,
  type NativeHarnessStatus,
  type NativePolicyMode,
  type NativeSeatTarget,
  type NativeSessionMeta,
  type NativeSessionView,
  type NativeSwarmMode,
  type NativeTimelineEntry,
  type NativeToolPackPolicy,
  type NativeTurnCheckpoint,
} from "../../lib/nativeHarnessClient";
import { KEYS, readStorage, writeStorage } from "../../lib/storage";
import type { StackEntry } from "../../lib/types";
import HarnessFusionStrip from "../HarnessFusionStrip";
import HarnessMarkdown from "../harness/HarnessMarkdown";
import NativeDiffDrawer from "./NativeDiffDrawer";
import NativeSettingsPopover from "./NativeSettingsPopover";
import "../../styles/harness-page.css";
import styles from "./NativeHarnessWorkspace.module.css";

type Props = {
  stack: StackEntry[];
  visible?: boolean;
};

type SlashCommand = {
  cmd: string;
  desc: string;
};

const SLASH_COMMANDS: SlashCommand[] = [
  { cmd: "/diag", desc: "1-turn Win32 hardware, OS, GPU & process triage (win_diag_batch)" },
  { cmd: "/compact", desc: "Run KV-aware context compaction on the active session" },
  { cmd: "/diff", desc: "Toggle zero-git Checkpoints & Diffs drawer" },
  { cmd: "/undo", desc: "Revert the latest file-editing turn checkpoint" },
  { cmd: "/bench", desc: "Compute session benchmark & verify SHA-256 audit chain" },
  { cmd: "/new", desc: "Start a fresh session in the current workspace" },
];

const WIN_DIAG_PROMPT =
  "Run a single win_diag_batch covering sys_info, processes (top 10 by memory), disk_space, and net_ports, then summarize Windows host health, GPU/memory pressure, and any anomalies concisely.";

function shortPath(p: string): string {
  const clean = p.replace(/[\\/]+$/, "");
  const parts = clean.split(/[\\/]/);
  return parts[parts.length - 1] || clean || "Workspace";
}

function renderInlineDiff(diff: string) {
  return diff.split("\n").map((line, i) => {
    if (line.startsWith("+") && !line.startsWith("+++")) {
      return (
        <span key={i} className={styles.diffLineAdd}>
          {line}
        </span>
      );
    }
    if (line.startsWith("-") && !line.startsWith("---")) {
      return (
        <span key={i} className={styles.diffLineDel}>
          {line}
        </span>
      );
    }
    if (line.startsWith("@@") || line.startsWith("---") || line.startsWith("+++")) {
      return (
        <span key={i} className={styles.diffLineMeta}>
          {line}
        </span>
      );
    }
    return (
      <span key={i}>
        {line}
        {"\n"}
      </span>
    );
  });
}

async function downscaleImageToDataUrl(file: Blob): Promise<string> {
  const rawUrl = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result ?? ""));
    reader.onerror = () => reject(new Error("Failed to read image"));
    reader.readAsDataURL(file);
  });
  return new Promise<string>((resolve) => {
    const img = new Image();
    img.onload = () => {
      const maxEdge = 2048;
      let { width, height } = img;
      if (width > maxEdge || height > maxEdge) {
        const scale = maxEdge / Math.max(width, height);
        width = Math.max(1, Math.round(width * scale));
        height = Math.max(1, Math.round(height * scale));
      }
      const canvas = document.createElement("canvas");
      canvas.width = width;
      canvas.height = height;
      const ctx = canvas.getContext("2d");
      if (!ctx) {
        resolve(rawUrl);
        return;
      }
      ctx.drawImage(img, 0, 0, width, height);
      const out = canvas.toDataURL("image/jpeg", 0.88);
      canvas.width = 0;
      canvas.height = 0;
      resolve(out);
    };
    img.onerror = () => resolve(rawUrl);
    img.src = rawUrl;
  });
}

type NativeToolEntry = Extract<NativeTimelineEntry, { kind: "tool" }>;

const NativeToolCard = memo(function NativeToolCard({ entry }: { entry: NativeToolEntry }) {
  const [open, setOpen] = useState(false);
  const toneClass =
    entry.status === "error"
      ? styles.toolCardError
      : entry.status === "blocked"
        ? styles.toolCardBlocked
        : "";
  const renderedDiff = useMemo(
    () => (open && entry.diff ? renderInlineDiff(entry.diff) : null),
    [open, entry.diff],
  );
  return (
    <details
      className={`${styles.toolCard} ${toneClass}`}
      onToggle={(e) => setOpen(e.currentTarget.open)}
    >
      <summary className={styles.toolSummary}>
        <span className={styles.toolName}>{entry.toolName}</span>
        <span className={styles.toolArgs}>{entry.summary}</span>
        <span>
          {entry.status === "running"
            ? "RUNNING…"
            : `${entry.status.toUpperCase()}${
                entry.durationMs !== undefined ? ` · ${entry.durationMs}ms` : ""
              }`}
        </span>
      </summary>
      {open &&
        (renderedDiff ? (
          <pre className={styles.toolBody}>{renderedDiff}</pre>
        ) : (
          entry.output && <pre className={styles.toolBody}>{entry.output}</pre>
        ))}
    </details>
  );
});

export default function NativeHarnessWorkspace({ stack, visible = true }: Props) {
  const [status, setStatus] = useState<NativeHarnessStatus | null>(null);
  const [seats, setSeats] = useState<NativeSeatTarget[]>([]);
  const [selectedSeatId, setSelectedSeatId] = useState<string>("");
  const [reasoningEffort, setReasoningEffort] = useState<string>("");
  const [thinkingBudget, setThinkingBudget] = useState<number | null>(null);
  const [workspaceCwd, setWorkspaceCwd] = useState<string>(
    () => readStorage(KEYS.nativeHarnessLastWorkspace) ?? "",
  );
  const [sessionMetas, setSessionMetas] = useState<NativeSessionMeta[]>([]);
  const [sessions, setSessions] = useState<Record<string, NativeSessionView>>({});
  const [activeSessionId, setActiveSessionId] = useState<string | null>(null);
  const [watchedAgentId, setWatchedAgentId] = useState<string>("root");
  const [pendingApprovals, setPendingApprovals] = useState<NativeApprovalPrompt[]>([]);
  const [checkpoints, setCheckpoints] = useState<NativeTurnCheckpoint[]>([]);
  const [diffOpen, setDiffOpen] = useState(false);

  const [draft, setDraft] = useState("");
  const [attachedImages, setAttachedImages] = useState<string[]>([]);
  const [atFiles, setAtFiles] = useState<string[]>([]);
  const [popupIndex, setPopupIndex] = useState(0);

  const [errorBanner, setErrorBanner] = useState<string | null>(null);
  const [infoBanner, setInfoBanner] = useState<string | null>(null);

  const timelineScrollRef = useRef<HTMLDivElement | null>(null);
  const timelineEndRef = useRef<HTMLDivElement | null>(null);
  const stickToBottomRef = useRef<boolean>(true);
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  const stackKey = useMemo(
    () => stack.map((e) => `${e.idx}:${e.status}:${e.port}:${e.parallel ?? 1}`).join("|"),
    [stack],
  );

  const refreshMetadata = useCallback(async () => {
    try {
      const [st, liveSeats, metas] = await Promise.all([
        nativeHarnessStatus(),
        nativeHarnessListSeats(),
        nativeHarnessSessionList(),
      ]);
      setStatus(st);
      setSeats(liveSeats);
      setSessionMetas(metas);
      setSelectedSeatId((prev) => {
        if (prev && liveSeats.some((s) => s.seatId === prev)) return prev;
        return liveSeats[0]?.seatId ?? "";
      });
    } catch (err) {
      setErrorBanner(String(err));
    }
  }, []);

  const refreshCheckpoints = useCallback(async (sessionId: string | null) => {
    if (!sessionId) {
      setCheckpoints([]);
      return;
    }
    try {
      const list = await nativeHarnessCheckpointsList(sessionId);
      setCheckpoints(list);
    } catch {
      // ignore transient checkpoint load errors
    }
  }, []);

  useEffect(() => {
    void refreshMetadata();
  }, [refreshMetadata, stackKey]);

  const activeSeat = useMemo(
    () => seats.find((s) => s.seatId === selectedSeatId) ?? seats[0] ?? null,
    [seats, selectedSeatId],
  );

  useEffect(() => {
    if (!activeSeat || activeSeat.reasoningLevels.length === 0) {
      setReasoningEffort("");
      return;
    }
    setReasoningEffort((prev) =>
      activeSeat.reasoningLevels.includes(prev) ? prev : activeSeat.reasoningLevels[0] ?? "",
    );
  }, [activeSeat]);

  useTauriListen<NativeEventEnvelope>("native-harness-event", (env) => {
    if (!env || !env.sessionId) return;

    if (env.event.type === "approvalRequested") {
      const req = env.event;
      setPendingApprovals((prev) => [
        ...prev.filter((p) => p.requestId !== req.requestId),
        {
          requestId: req.requestId,
          sessionId: env.sessionId,
          turnId: req.turnId,
          callId: req.callId,
          toolName: req.toolName,
          reason: req.reason,
          summary: req.summary,
        },
      ]);
    } else if (env.event.type === "approvalResolved") {
      const res = env.event;
      setPendingApprovals((prev) => prev.filter((p) => p.requestId !== res.requestId));
    } else if (env.event.type === "fileCheckpointUpdated") {
      if (env.sessionId === activeSessionId) {
        void refreshCheckpoints(env.sessionId);
      }
    }

    setSessions((prev) => {
      const existing = prev[env.sessionId];
      if (!existing) return prev;
      return {
        ...prev,
        [env.sessionId]: applyNativeAgentEvent(existing, env),
      };
    });

    if (
      env.agentId === "root" &&
      (env.event.type === "turnCompleted" ||
        env.event.type === "turnCancelled" ||
        env.event.type === "error")
    ) {
      setPendingApprovals((prev) =>
        prev.some((p) => p.sessionId === env.sessionId)
          ? prev.filter((p) => p.sessionId !== env.sessionId)
          : prev,
      );
      void nativeHarnessSessionList().then(setSessionMetas).catch(() => {});
      if (env.sessionId === activeSessionId) {
        void refreshCheckpoints(env.sessionId);
      }
    }
  });

  const activeSession = activeSessionId ? sessions[activeSessionId] ?? null : null;
  const subagentList = useMemo(
    () =>
      activeSession
        ? Object.values(activeSession.subagents).sort((a, b) => a.agentId.localeCompare(b.agentId))
        : [],
    [activeSession],
  );
  const watchedSubagent =
    activeSession && watchedAgentId !== "root"
      ? activeSession.subagents[watchedAgentId] ?? null
      : null;
  const visibleEntries = watchedSubagent
    ? watchedSubagent.entries
    : activeSession?.entries ?? [];

  const lastEntryLen = useMemo(() => {
    const last = visibleEntries[visibleEntries.length - 1];
    if (!last) return 0;
    if (last.kind === "assistant") return last.text.length + last.reasoning.length;
    if (last.kind === "tool") return (last.output?.length ?? 0) + (last.diff?.length ?? 0);
    return last.text.length;
  }, [visibleEntries]);

  useEffect(() => {
    stickToBottomRef.current = true;
  }, [activeSessionId, watchedAgentId]);

  useEffect(() => {
    if (!visible || !stickToBottomRef.current) return;
    let rafId = requestAnimationFrame(() => {
      rafId = 0;
      const el = timelineScrollRef.current;
      if (el) {
        el.scrollTop = el.scrollHeight;
      } else {
        timelineEndRef.current?.scrollIntoView({ behavior: "auto" });
      }
    });
    return () => {
      if (rafId) cancelAnimationFrame(rafId);
    };
  }, [visible, activeSessionId, watchedAgentId, visibleEntries.length, lastEntryLen]);

  const effectiveCwd = activeSession?.cwd || workspaceCwd;

  // Slash palette matching
  const slashMatches = useMemo(() => {
    if (!draft.startsWith("/") || /\s/.test(draft)) return [];
    const q = draft.toLowerCase();
    return SLASH_COMMANDS.filter((c) => c.cmd.startsWith(q));
  }, [draft]);

  // @file mention matching
  const atToken = useMemo(() => {
    const match = draft.match(/(?:^|\s)@([^\s@]*)$/);
    return match ? match[1] : null;
  }, [draft]);

  useEffect(() => {
    if (atToken === null || !effectiveCwd) {
      setAtFiles([]);
      return;
    }
    const timer = window.setTimeout(() => {
      void nativeHarnessListFiles({ cwd: effectiveCwd, query: atToken, limit: 10 })
        .then((files) => {
          setAtFiles(files);
          setPopupIndex(0);
        })
        .catch(() => setAtFiles([]));
    }, 100);
    return () => window.clearTimeout(timer);
  }, [atToken, effectiveCwd]);

  useEffect(() => {
    setPopupIndex(0);
  }, [slashMatches.length]);

  const activeCheckpointFileCount = useMemo(
    () =>
      checkpoints.reduce(
        (acc, turn) => acc + turn.files.filter((f) => !f.reverted).length,
        0,
      ),
    [checkpoints],
  );

  const handlePickWorkspace = async () => {
    try {
      const picked = await openWorkspaceFolderDialog();
      if (picked) {
        setWorkspaceCwd(picked);
        writeStorage(KEYS.nativeHarnessLastWorkspace, picked);
      }
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const createSessionInWorkspace = useCallback(async (): Promise<string | null> => {
    let cwd = workspaceCwd.trim();
    if (!cwd) {
      const picked = await openWorkspaceFolderDialog();
      if (!picked) return null;
      cwd = picked;
      setWorkspaceCwd(picked);
      writeStorage(KEYS.nativeHarnessLastWorkspace, picked);
    }
    const detail = await nativeHarnessSessionCreate({
      cwd,
      seatId: activeSeat?.seatId ?? "seat:0",
    });
    const view: NativeSessionView = {
      id: detail.meta.id,
      title: detail.meta.title,
      cwd: detail.meta.cwd,
      seatId: detail.meta.seatId,
      status: "idle",
      activeTurnId: null,
      entries: buildEntriesFromMessages(detail.messages),
      subagents: {},
      plan: [],
      planExplanation: null,
      lastMetrics: detail.lastMetrics ?? null,
      slotCtx: detail.meta.slotCtx,
      updatedAtMs: detail.meta.updatedAtMs,
    };
    setSessions((prev) => ({ ...prev, [view.id]: view }));
    setActiveSessionId(view.id);
    setWatchedAgentId("root");
    setCheckpoints(detail.checkpoints ?? []);
    const metas = await nativeHarnessSessionList();
    setSessionMetas(metas);
    return view.id;
  }, [activeSeat?.seatId, workspaceCwd]);

  const handleCreateSession = async () => {
    setErrorBanner(null);
    setInfoBanner(null);
    try {
      await createSessionInWorkspace();
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handleSelectSession = async (sessionId: string) => {
    setErrorBanner(null);
    setInfoBanner(null);
    setActiveSessionId(sessionId);
    setWatchedAgentId("root");
    void refreshCheckpoints(sessionId);
    if (sessions[sessionId]) return;
    try {
      const detail = await nativeHarnessSessionLoad(sessionId);
      const restoredPlan = extractLatestPlanFromMessages(detail.messages);
      const view: NativeSessionView = {
        id: detail.meta.id,
        title: detail.meta.title,
        cwd: detail.meta.cwd,
        seatId: detail.meta.seatId,
        status: "idle",
        activeTurnId: null,
        entries: buildEntriesFromMessages(detail.messages),
        subagents: {},
        plan: restoredPlan.steps,
        planExplanation: restoredPlan.explanation,
        lastMetrics: detail.lastMetrics ?? null,
        slotCtx: detail.meta.slotCtx,
        updatedAtMs: detail.meta.updatedAtMs,
      };
      setSessions((prev) => ({ ...prev, [view.id]: view }));
      setWorkspaceCwd(detail.meta.cwd);
      setCheckpoints(detail.checkpoints ?? []);
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handleDeleteSession = async (sessionId: string) => {
    try {
      await nativeHarnessSessionDelete(sessionId);
      setSessions((prev) => {
        const next = { ...prev };
        delete next[sessionId];
        return next;
      });
      setSessionMetas((prev) => prev.filter((m) => m.id !== sessionId));
      setPendingApprovals((prev) =>
        prev.some((p) => p.sessionId === sessionId)
          ? prev.filter((p) => p.sessionId !== sessionId)
          : prev,
      );
      if (activeSessionId === sessionId) {
        setActiveSessionId(null);
        setWatchedAgentId("root");
        setCheckpoints([]);
      }
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handleCompactNow = async () => {
    if (!activeSessionId) return;
    setErrorBanner(null);
    try {
      const didCompact = await nativeHarnessSessionCompact({
        sessionId: activeSessionId,
        seatId: activeSeat?.seatId,
      });
      setInfoBanner(
        didCompact
          ? "Compacted session context cleanly."
          : "Context already compact — nothing pruned.",
      );
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handleVerifyAudit = async () => {
    setErrorBanner(null);
    try {
      const res = await nativeHarnessVerifyAudit();
      if (res.verified) {
        setInfoBanner(`Audit log SHA-256 chain VERIFIED (${res.recordCount} records).`);
      } else {
        setErrorBanner(
          `Audit chain verification FAILED (${res.recordCount} records): ${res.error ?? "hash mismatch"}`,
        );
      }
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handleShowBenchmark = async () => {
    if (!activeSessionId) return;
    setErrorBanner(null);
    try {
      const b = await nativeHarnessExportMetrics({
        sessionId: activeSessionId,
        verifyAudit: true,
      });
      setInfoBanner(
        `BENCH · steps=${b.rootSteps} · KV=${b.avgCacheHitPct.toFixed(1)}% · tools=${b.toolCallsOk}/${b.toolCallsTotal} (${b.toolFirstTrySuccessPct.toFixed(0)}%) · subagents=${b.subagentCompleted}/${b.subagentCount} · files=${b.filesModified.length} · audit=${b.auditChainVerified ? "OK" : "ERR"}`,
      );
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handleRevertTurn = async (turnId: string) => {
    if (!activeSessionId) return;
    setErrorBanner(null);
    try {
      const rep = await nativeHarnessCheckpointRevertTurn({
        sessionId: activeSessionId,
        turnId,
      });
      await refreshCheckpoints(activeSessionId);
      setInfoBanner(
        `Reverted turn ${turnId.slice(0, 12)}: ${rep.restoredFiles.length} restored, ${rep.removedNewFiles.length} removed.`,
      );
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handleRevertFile = async (turnId: string, relPath: string) => {
    if (!activeSessionId) return;
    setErrorBanner(null);
    try {
      await nativeHarnessCheckpointRevertFile({
        sessionId: activeSessionId,
        turnId,
        path: relPath,
      });
      await refreshCheckpoints(activeSessionId);
      setInfoBanner(`Reverted ${relPath}.`);
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const startTurnWithText = async (prompt: string, images: string[]) => {
    setErrorBanner(null);
    setInfoBanner(null);
    setWatchedAgentId("root");

    let targetId = activeSessionId;
    if (!targetId) {
      try {
        targetId = await createSessionInWorkspace();
        if (!targetId) return;
      } catch (err) {
        setErrorBanner(String(err));
        return;
      }
    }

    try {
      await nativeHarnessTurnStart({
        sessionId: targetId,
        userText: prompt,
        seatId: activeSeat?.seatId,
        reasoningEffort: reasoningEffort || null,
        reasoningBudgetTokens: thinkingBudget,
        enableThinking: thinkingBudget === 0 ? false : null,
        images: images.length > 0 ? images : undefined,
      });
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const executeSlashCommand = async (cmd: string): Promise<boolean> => {
    const clean = cmd.trim().toLowerCase();
    if (clean === "/diag") {
      setDraft("");
      await startTurnWithText(WIN_DIAG_PROMPT, []);
      return true;
    }
    if (clean === "/compact") {
      setDraft("");
      await handleCompactNow();
      return true;
    }
    if (clean === "/diff") {
      setDraft("");
      setDiffOpen((v) => !v);
      return true;
    }
    if (clean === "/undo") {
      setDraft("");
      const latest = checkpoints.find((t) => t.files.some((f) => !f.reverted));
      if (!latest) {
        setInfoBanner("No active file checkpoints to undo.");
      } else {
        await handleRevertTurn(latest.turnId);
      }
      return true;
    }
    if (clean === "/bench") {
      setDraft("");
      await handleShowBenchmark();
      return true;
    }
    if (clean === "/new") {
      setDraft("");
      await handleCreateSession();
      return true;
    }
    return false;
  };

  const handleSteer = async () => {
    const text = draft.trim();
    if (!text || !activeSessionId) return;
    setErrorBanner(null);
    setDraft("");
    try {
      const injected = await nativeHarnessTurnSteer({ sessionId: activeSessionId, text });
      if (!injected) {
        setInfoBanner("Turn already completed; send normally instead.");
      }
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handleSend = async () => {
    const prompt = draft.trim();
    if (!prompt && attachedImages.length === 0) return;

    if (activeSession?.status === "active") {
      await handleSteer();
      return;
    }

    if (prompt.startsWith("/") && attachedImages.length === 0) {
      const handled = await executeSlashCommand(prompt);
      if (handled) return;
    }

    const imagesToSend = [...attachedImages];
    setDraft("");
    setAttachedImages([]);
    await startTurnWithText(prompt || "Inspect the attached image(s).", imagesToSend);
  };

  const handleHardCancel = async () => {
    if (!activeSessionId) return;
    try {
      await nativeHarnessTurnCancel(activeSessionId);
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handleStopSubagent = async (agentId?: string) => {
    if (!activeSessionId) return;
    try {
      const n = await nativeHarnessSubagentCancel({
        sessionId: activeSessionId,
        agentId: agentId ?? null,
      });
      if (n > 0) {
        setInfoBanner(
          agentId
            ? `Stopped subagent ${agentId} (slot released).`
            : `Stopped ${n} active/queued subagent(s).`,
        );
      }
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handlePolicyChange = async (mode: NativePolicyMode) => {
    try {
      const updated = await nativeHarnessSetPolicy({ mode });
      setStatus(updated);
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handleSwarmModeChange = async (mode: NativeSwarmMode) => {
    try {
      const updated = await nativeHarnessSetSwarmMode(mode);
      setStatus(updated);
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handleTogglePack = async (key: keyof NativeToolPackPolicy) => {
    if (!status) return;
    try {
      const nextPacks: NativeToolPackPolicy = {
        ...status.packs,
        [key]: !status.packs[key],
      };
      const updated = await nativeHarnessSetPolicy({ packs: nextPacks });
      setStatus(updated);
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handleToggleExternalReads = async () => {
    if (!status) return;
    try {
      const updated = await nativeHarnessSetPolicy({
        allowExternalReads: !status.allowExternalReads,
      });
      setStatus(updated);
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handleApproval = async (req: NativeApprovalPrompt, approved: boolean) => {
    try {
      await nativeHarnessRespondApproval({
        requestId: req.requestId,
        approved,
        reason: approved ? undefined : "Declined by operator",
      });
      setPendingApprovals((prev) => prev.filter((p) => p.requestId !== req.requestId));
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handlePaste = async (e: ClipboardEvent<HTMLTextAreaElement>) => {
    if (!activeSeat?.vision) return;
    const items = Array.from(e.clipboardData.items).filter((i) => i.type.startsWith("image/"));
    if (items.length === 0) return;
    e.preventDefault();
    const urls: string[] = [];
    for (const item of items) {
      const blob = item.getAsFile();
      if (blob) {
        urls.push(await downscaleImageToDataUrl(blob));
      }
    }
    if (urls.length > 0) {
      setAttachedImages((prev) => [...prev, ...urls].slice(0, 4));
    }
  };

  const handleAttachImageFiles = async (files: FileList | null) => {
    if (!files || files.length === 0) return;
    const urls: string[] = [];
    for (const file of Array.from(files)) {
      if (file.type.startsWith("image/")) {
        urls.push(await downscaleImageToDataUrl(file));
      }
    }
    if (urls.length > 0) {
      setAttachedImages((prev) => [...prev, ...urls].slice(0, 4));
    }
  };

  const insertAtFile = (relPath: string) => {
    setDraft((prev) => prev.replace(/(^|\s)@([^\s@]*)$/, `$1${relPath} `));
    setAtFiles([]);
  };

  const handleComposerKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (slashMatches.length > 0) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setPopupIndex((i) => (i + 1) % slashMatches.length);
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        setPopupIndex((i) => (i - 1 + slashMatches.length) % slashMatches.length);
        return;
      }
      if (e.key === "Tab") {
        e.preventDefault();
        const picked = slashMatches[popupIndex] ?? slashMatches[0];
        if (picked) setDraft(picked.cmd);
        return;
      }
      if (e.key === "Enter" && !e.shiftKey) {
        e.preventDefault();
        const picked = slashMatches[popupIndex] ?? slashMatches[0];
        if (picked) void executeSlashCommand(picked.cmd);
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        setDraft("");
        return;
      }
    }

    if (atFiles.length > 0) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setPopupIndex((i) => (i + 1) % atFiles.length);
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        setPopupIndex((i) => (i - 1 + atFiles.length) % atFiles.length);
        return;
      }
      if (e.key === "Tab" || (e.key === "Enter" && !e.shiftKey)) {
        e.preventDefault();
        const picked = atFiles[popupIndex] ?? atFiles[0];
        if (picked) insertAtFile(picked);
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        setAtFiles([]);
        return;
      }
    }

    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      void handleSend();
    }
  };

  const handleWatchThread = useCallback((thread: HarnessThreadState) => {
    if (thread.parentThreadId) {
      setActiveSessionId(thread.parentThreadId);
      setWatchedAgentId(thread.id);
    } else {
      setActiveSessionId(thread.id);
      setWatchedAgentId("root");
    }
  }, []);

  const fusionThreads = useMemo(() => toHarnessThreadStates(sessions), [sessions]);
  const activeMetrics = watchedSubagent?.lastMetrics ?? activeSession?.lastMetrics ?? null;
  const activeApproval = pendingApprovals.find((a) => a.sessionId === activeSessionId) ?? null;
  const isRunning = activeSession?.status === "active";

  const policyMode = status?.policyMode ?? "ask";
  const policyBadgeClass =
    policyMode === "readonly"
      ? styles.policyRo
      : policyMode === "block"
        ? styles.policyBlock
        : policyMode === "allow"
          ? styles.policyAllow
          : styles.policyAsk;
  const policyShortLabel =
    policyMode === "readonly"
      ? "RO"
      : policyMode === "block"
        ? "BLOCK"
        : policyMode === "allow"
          ? "ALLOW"
          : "ASK";

  return (
    <div
      className={styles.root}
      data-native-workspace=""
      data-native-session-id={activeSessionId ?? ""}
      data-native-status={activeSession?.status ?? "idle"}
      data-native-subagent-count={subagentList.length}
      data-native-checkpoint-files={activeCheckpointFileCount}
    >
      <HarnessFusionStrip
        stack={stack}
        selectedSeatId={activeSeat?.seatId}
        visible={visible}
        threads={fusionThreads}
        activeThreadId={watchedSubagent ? watchedSubagent.agentId : activeSessionId}
        onWatchThread={handleWatchThread}
      />

      <div className={styles.headerBar}>
        <div className={styles.headerCluster}>
          <span className={styles.brandBadge}>BW NATIVE</span>
          <button
            type="button"
            className={styles.actionBtn}
            onClick={handlePickWorkspace}
            title={workspaceCwd || "Choose workspace root"}
          >
            {workspaceCwd ? `DIR: ${shortPath(workspaceCwd)}` : "SELECT WORKSPACE"}
          </button>

          <select
            className={styles.controlSelect}
            aria-label="Target Engine Seat"
            data-native-seat=""
            value={selectedSeatId}
            onChange={(e) => setSelectedSeatId(e.target.value)}
          >
            {seats.length === 0 ? (
              <option value="">No RUNNING engine</option>
            ) : (
              seats.map((s) => (
                <option key={s.seatId} value={s.seatId}>
                  ROOT: {s.alias} ({s.role.toUpperCase()} · P={s.parallel} · {Math.round(s.slotCtx / 1024)}k)
                </option>
              ))
            )}
          </select>

          {activeSeat && activeSeat.reasoningLevels.length > 0 && (
            <select
              className={styles.controlSelect}
              aria-label="Reasoning Effort"
              value={reasoningEffort}
              onChange={(e) => setReasoningEffort(e.target.value)}
            >
              {activeSeat.reasoningLevels.map((lvl) => (
                <option key={lvl} value={lvl}>
                  REASON: {lvl.toUpperCase()}
                </option>
              ))}
            </select>
          )}

          <span
            className={`${styles.policyBadge} ${policyBadgeClass}`}
            data-native-policy-badge={policyMode}
            title={`Security Policy: ${policyMode.toUpperCase()} (change in SETTINGS)`}
          >
            {policyShortLabel}
          </span>
        </div>

        <div className={styles.headerCluster}>
          {activeMetrics && (
            <span className={styles.metricsPill} data-native-metrics="">
              KV {activeMetrics.cacheHitPct.toFixed(0)}% ·{" "}
              {(activeMetrics.promptTokens / 1000).toFixed(1)}k/
              {Math.round(activeMetrics.slotCtx / 1024)}k
              {activeMetrics.decodeTps ? ` · ${activeMetrics.decodeTps.toFixed(0)} t/s` : ""}
              {activeMetrics.slotId !== null && activeMetrics.slotId !== undefined
                ? ` · S${activeMetrics.slotId}`
                : ""}
            </span>
          )}

          <button
            type="button"
            className={`${styles.actionBtn} ${
              diffOpen || activeCheckpointFileCount > 0 ? styles.diffBtnActive : ""
            }`}
            data-native-diff-toggle=""
            onClick={() => setDiffOpen((v) => !v)}
            title="Toggle zero-git Checkpoints & Diffs drawer (/diff)"
          >
            Δ {activeCheckpointFileCount} {activeCheckpointFileCount === 1 ? "FILE" : "FILES"}
          </button>

          <NativeSettingsPopover
            status={status}
            thinkingBudget={thinkingBudget}
            onThinkingBudgetChange={setThinkingBudget}
            onPolicyChange={(m) => void handlePolicyChange(m)}
            onSwarmModeChange={(m) => void handleSwarmModeChange(m)}
            onTogglePack={(k) => void handleTogglePack(k)}
            onToggleExternalReads={() => void handleToggleExternalReads()}
            onCompactNow={() => void handleCompactNow()}
            onVerifyAudit={() => void handleVerifyAudit()}
            onShowBenchmark={() => void handleShowBenchmark()}
            hasActiveSession={Boolean(activeSessionId)}
            isRunning={isRunning}
          />

          <button
            type="button"
            className={`${styles.actionBtn} ${styles.primaryBtn}`}
            data-native-new-session=""
            onClick={() => void handleCreateSession()}
          >
            + NEW
          </button>
        </div>
      </div>

      {errorBanner && (
        <div className={`${styles.noticeCard} ${styles.noticeError}`}>
          <span>{errorBanner}</span>
          <button
            type="button"
            className={styles.miniBtn}
            onClick={() => setErrorBanner(null)}
          >
            ✕
          </button>
        </div>
      )}

      {infoBanner && (
        <div className={styles.noticeCard} data-native-info-banner="">
          <span>{infoBanner}</span>
          <button
            type="button"
            className={styles.miniBtn}
            onClick={() => setInfoBanner(null)}
          >
            ✕
          </button>
        </div>
      )}

      <div
        className={`${styles.workspaceBody} ${diffOpen ? styles.workspaceBodyWithDiff : ""}`}
      >
        <aside className={styles.sidebar}>
          <div className={styles.sidebarHeader}>
            <span className={styles.sidebarTitle}>SESSIONS ({sessionMetas.length})</span>
            <button
              type="button"
              className={styles.miniBtn}
              onClick={() => void refreshMetadata()}
            >
              SYNC
            </button>
          </div>
          <div className={styles.sessionList}>
            {sessionMetas.map((meta) => {
              const isActive = meta.id === activeSessionId;
              return (
                <div
                  key={meta.id}
                  className={`${styles.sessionItem} ${isActive ? styles.sessionItemActive : ""}`}
                  onClick={() => void handleSelectSession(meta.id)}
                  role="button"
                  tabIndex={0}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      void handleSelectSession(meta.id);
                    }
                  }}
                >
                  <span className={styles.sessionTitle}>{meta.title || meta.id}</span>
                  <div className={styles.sessionMeta}>
                    <span>{shortPath(meta.cwd)}</span>
                    <button
                      type="button"
                      className={styles.miniBtn}
                      onClick={(e) => {
                        e.stopPropagation();
                        void handleDeleteSession(meta.id);
                      }}
                    >
                      DEL
                    </button>
                  </div>
                </div>
              );
            })}
          </div>

          {activeSession && subagentList.length > 0 && (
            <div className={styles.swarmSection}>
              <div className={styles.sidebarHeader}>
                <span className={styles.sidebarTitle}>
                  SWARM AGENTS ({subagentList.length})
                </span>
                {subagentList.some((s) => s.status === "running" || s.status === "queued") && (
                  <button
                    type="button"
                    className={styles.miniBtn}
                    data-native-stop-all-subagents=""
                    title="Stop all running and queued subagents (keeps root turn alive)"
                    onClick={() => void handleStopSubagent()}
                  >
                    STOP ALL
                  </button>
                )}
              </div>
              <button
                type="button"
                className={`${styles.agentRow} ${
                  watchedAgentId === "root" ? styles.agentRowActive : ""
                }`}
                onClick={() => setWatchedAgentId("root")}
              >
                <span className={styles.agentName}>ROOT (BRAIN)</span>
                <span className={styles.agentBadge}>S0</span>
              </button>
              {subagentList.map((sub) => {
                const badgeTone =
                  sub.status === "running"
                    ? styles.agentBadgeRunning
                    : sub.status === "queued"
                      ? styles.agentBadgeQueued
                      : "";
                const canStop = sub.status === "running" || sub.status === "queued";
                return (
                  <div
                    key={sub.agentId}
                    className={`${styles.agentRow} ${
                      watchedAgentId === sub.agentId ? styles.agentRowActive : ""
                    }`}
                    role="button"
                    tabIndex={0}
                    onClick={() => setWatchedAgentId(sub.agentId)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" || e.key === " ") {
                        e.preventDefault();
                        setWatchedAgentId(sub.agentId);
                      }
                    }}
                  >
                    <span className={styles.agentName}>
                      {sub.name} ({sub.role})
                    </span>
                    <span className={`${styles.agentBadge} ${badgeTone}`}>
                      {sub.slotId !== null
                        ? `${sub.seatAlias ? sub.seatAlias[0] : "S"}${sub.slotId}`
                        : sub.status === "queued" && sub.queuePosition
                          ? `Q#${sub.queuePosition}`
                          : sub.status.toUpperCase()}
                    </span>
                    {canStop && (
                      <button
                        type="button"
                        className={styles.stopAgentBtn}
                        data-native-stop-subagent={sub.agentId}
                        title={`Stop ${sub.name} and release its slot`}
                        onClick={(e) => {
                          e.stopPropagation();
                          void handleStopSubagent(sub.agentId);
                        }}
                      >
                        ■
                      </button>
                    )}
                  </div>
                );
              })}
            </div>
          )}
        </aside>

        <section className={styles.mainPane}>
          {watchedSubagent && (
            <div className={styles.watchBanner}>
              <span>
                WATCHING SUBAGENT <strong>{watchedSubagent.name}</strong> ({watchedSubagent.role}
                {watchedSubagent.seatAlias ? ` · ${watchedSubagent.seatAlias}` : ""}
                {watchedSubagent.slotId !== null ? ` S${watchedSubagent.slotId}` : ""} ·{" "}
                {watchedSubagent.status.toUpperCase()})
              </span>
              <div className={styles.headerCluster}>
                {(watchedSubagent.status === "running" || watchedSubagent.status === "queued") && (
                  <button
                    type="button"
                    className={`${styles.actionBtn} ${styles.dangerBtn}`}
                    onClick={() => void handleStopSubagent(watchedSubagent.agentId)}
                  >
                    STOP AGENT
                  </button>
                )}
                <button
                  type="button"
                  className={styles.actionBtn}
                  onClick={() => setWatchedAgentId("root")}
                >
                  ← BACK TO ROOT
                </button>
              </div>
            </div>
          )}

          {!watchedSubagent && activeSession && activeSession.plan.length > 0 && (
            <details className={styles.planStrip} data-native-plan="" open>
              <summary className={styles.planSummary}>
                <span>
                  PLAN ·{" "}
                  {activeSession.plan.filter((s) => s.status === "completed").length}/
                  {activeSession.plan.length} DONE
                </span>
                {activeSession.planExplanation && (
                  <span className={styles.planNote}>{activeSession.planExplanation}</span>
                )}
              </summary>
              <div className={styles.planList}>
                {activeSession.plan.map((step, idx) => {
                  const icon =
                    step.status === "completed"
                      ? "✓"
                      : step.status === "in_progress"
                        ? "▶"
                        : step.status === "blocked"
                          ? "!"
                          : "○";
                  const tone =
                    step.status === "completed"
                      ? styles.planDone
                      : step.status === "in_progress"
                        ? styles.planActive
                        : step.status === "blocked"
                          ? styles.planBlocked
                          : styles.planPending;
                  return (
                    <div key={`${idx}-${step.title}`} className={`${styles.planRow} ${tone}`}>
                      <span className={styles.planIcon}>{icon}</span>
                      <span>{step.title}</span>
                    </div>
                  );
                })}
              </div>
            </details>
          )}

          <div
            ref={timelineScrollRef}
            className={styles.timeline}
            onScroll={(e) => {
              const el = e.currentTarget;
              stickToBottomRef.current = el.scrollHeight - el.scrollTop - el.clientHeight < 64;
            }}
          >
            {!activeSession || visibleEntries.length === 0 ? (
              <div className={styles.emptyState}>
                <strong>BW Native Rust Runtime · Windows-First</strong>
                <span>
                  Direct llama-server /v1/chat/completions with sticky S0/W0..Wn physical slot
                  pinning, zero-git per-turn undo checkpoints, mid-turn steering, and native Win32
                  tooling.
                </span>
                <div className={styles.quickRow}>
                  <button
                    type="button"
                    className={styles.actionBtn}
                    disabled={seats.length === 0}
                    onClick={() => void executeSlashCommand("/diag")}
                  >
                    /diag · Win32 Triage
                  </button>
                  <button
                    type="button"
                    className={styles.actionBtn}
                    onClick={() => setDiffOpen(true)}
                  >
                    /diff · Checkpoints
                  </button>
                  <button
                    type="button"
                    className={styles.actionBtn}
                    onClick={() => void handleVerifyAudit()}
                  >
                    Verify Audit Chain
                  </button>
                </div>
              </div>
            ) : (
              visibleEntries.map((entry) => {
                if (entry.kind === "user") {
                  return (
                    <div
                      key={entry.id}
                      className={`${styles.userCard} ${entry.isSteer ? styles.steerCard : ""}`}
                    >
                      {entry.isSteer && <span className={styles.steerTag}>MID-TURN STEER</span>}
                      <span>{entry.text}</span>
                      {entry.images && entry.images.length > 0 && (
                        <div className={styles.imageStrip}>
                          {entry.images.map((src, idx) => (
                            <span key={idx} className={styles.thumbWrap}>
                              <img src={src} alt={`attachment ${idx + 1}`} className={styles.thumbImg} />
                            </span>
                          ))}
                        </div>
                      )}
                    </div>
                  );
                }
                if (entry.kind === "assistant") {
                  return (
                    <div key={entry.id} className={styles.assistantCard}>
                      {entry.reasoning && (
                        <details open={entry.streaming}>
                          <summary className={styles.sidebarTitle}>REASONING</summary>
                          <div className={styles.reasoningBox}>{entry.reasoning}</div>
                        </details>
                      )}
                      {entry.text && <HarnessMarkdown content={entry.text} />}
                    </div>
                  );
                }
                if (entry.kind === "tool") {
                  return <NativeToolCard key={entry.id} entry={entry} />;
                }
                const noticeTone =
                  entry.tone === "error"
                    ? styles.noticeError
                    : entry.tone === "warn"
                      ? styles.noticeWarn
                      : "";
                return (
                  <div key={entry.id} className={`${styles.noticeCard} ${noticeTone}`}>
                    <span>{entry.text}</span>
                  </div>
                );
              })
            )}
            <div ref={timelineEndRef} />
          </div>

          {activeApproval && (
            <div className={styles.approvalBanner} data-native-approval-banner="">
              <div>
                <strong>APPROVAL REQUIRED ({activeApproval.toolName}):</strong>{" "}
                {activeApproval.reason} — <code>{activeApproval.summary}</code>
              </div>
              <div className={styles.headerCluster}>
                <button
                  type="button"
                  className={`${styles.actionBtn} ${styles.primaryBtn}`}
                  data-native-approve=""
                  onClick={() => void handleApproval(activeApproval, true)}
                >
                  ALLOW ONCE
                </button>
                <button
                  type="button"
                  className={`${styles.actionBtn} ${styles.dangerBtn}`}
                  data-native-deny=""
                  onClick={() => void handleApproval(activeApproval, false)}
                >
                  DENY
                </button>
              </div>
            </div>
          )}

          <div className={styles.composerWrap}>
            {slashMatches.length > 0 && (
              <div className={styles.popupMenu} data-native-slash-menu="">
                {slashMatches.map((item, idx) => (
                  <button
                    key={item.cmd}
                    type="button"
                    className={`${styles.popupItem} ${
                      idx === popupIndex ? styles.popupItemActive : ""
                    }`}
                    onMouseDown={(e) => {
                      e.preventDefault();
                      void executeSlashCommand(item.cmd);
                    }}
                  >
                    <strong>{item.cmd}</strong>
                    <span className={styles.popupDesc}>{item.desc}</span>
                  </button>
                ))}
              </div>
            )}

            {slashMatches.length === 0 && atFiles.length > 0 && (
              <div className={styles.popupMenu} data-native-file-menu="">
                {atFiles.map((relPath, idx) => (
                  <button
                    key={relPath}
                    type="button"
                    className={`${styles.popupItem} ${
                      idx === popupIndex ? styles.popupItemActive : ""
                    }`}
                    onMouseDown={(e) => {
                      e.preventDefault();
                      insertAtFile(relPath);
                    }}
                  >
                    <span>@{relPath}</span>
                  </button>
                ))}
              </div>
            )}

            {attachedImages.length > 0 && (
              <div className={styles.imageStrip}>
                {attachedImages.map((src, idx) => (
                  <span key={idx} className={styles.thumbWrap}>
                    <img src={src} alt={`attached ${idx + 1}`} className={styles.thumbImg} />
                    <button
                      type="button"
                      className={styles.thumbRemove}
                      onClick={() =>
                        setAttachedImages((prev) => prev.filter((_, i) => i !== idx))
                      }
                    >
                      ✕
                    </button>
                  </span>
                ))}
              </div>
            )}

            <div className={styles.composer}>
              <textarea
                className={styles.composerInput}
                data-native-prompt=""
                placeholder={
                  seats.length === 0
                    ? "Launch a llama-server engine first…"
                    : isRunning
                      ? "Steer mid-turn (injected at next tool boundary)… Enter to steer"
                      : "Send a task… (/diag /compact /diff /undo /bench, @file, paste image if vision)"
                }
                value={draft}
                onChange={(e) => setDraft(e.target.value)}
                onKeyDown={handleComposerKeyDown}
                onPaste={(e) => void handlePaste(e)}
              />

              <input
                ref={fileInputRef}
                type="file"
                accept="image/*"
                multiple
                hidden
                onChange={(e) => {
                  void handleAttachImageFiles(e.target.files);
                  e.target.value = "";
                }}
              />

              <div className={styles.composerActions}>
                {activeSeat?.vision && !isRunning && (
                  <button
                    type="button"
                    className={styles.actionBtn}
                    onClick={() => fileInputRef.current?.click()}
                    title="Attach image for vision seat"
                  >
                    + IMG
                  </button>
                )}

                {isRunning ? (
                  <>
                    <button
                      type="button"
                      className={`${styles.actionBtn} ${styles.steerBtn}`}
                      data-native-steer=""
                      disabled={!draft.trim()}
                      onClick={() => void handleSteer()}
                    >
                      STEER
                    </button>
                    <button
                      type="button"
                      className={`${styles.actionBtn} ${styles.dangerBtn}`}
                      data-native-cancel=""
                      onClick={() => void handleHardCancel()}
                    >
                      CANCEL
                    </button>
                  </>
                ) : (
                  <button
                    type="button"
                    className={`${styles.actionBtn} ${styles.primaryBtn}`}
                    data-native-send=""
                    disabled={(!draft.trim() && attachedImages.length === 0) || seats.length === 0}
                    onClick={() => void handleSend()}
                  >
                    SEND
                  </button>
                )}
              </div>
            </div>

            <div className={styles.composerHint}>
              <span>/ commands · @ file mention · Shift+Enter newline</span>
              <span>
                {thinkingBudget !== null
                  ? thinkingBudget === 0
                    ? "THINKING: OFF"
                    : `BUDGET: ${thinkingBudget} TOK`
                  : "BUDGET: AUTO"}
                {status ? ` · SWARM: ${status.swarmMode.toUpperCase()}` : ""}
              </span>
            </div>
          </div>
        </section>

        {diffOpen && (
          <NativeDiffDrawer
            checkpoints={checkpoints}
            onRevertTurn={(turnId) => void handleRevertTurn(turnId)}
            onRevertFile={(turnId, relPath) => void handleRevertFile(turnId, relPath)}
            onClose={() => setDiffOpen(false)}
          />
        )}
      </div>
    </div>
  );
}
