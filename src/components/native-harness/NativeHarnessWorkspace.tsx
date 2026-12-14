import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTauriListen } from "../../hooks/useTauriListen";
import { openWorkspaceFolderDialog, type HarnessThreadState } from "../../lib/harnessClient";
import {
  applyNativeAgentEvent,
  buildEntriesFromMessages,
  nativeHarnessListSeats,
  nativeHarnessRespondApproval,
  nativeHarnessSessionCreate,
  nativeHarnessSessionDelete,
  nativeHarnessSessionList,
  nativeHarnessSessionLoad,
  nativeHarnessSetPolicy,
  nativeHarnessSetSwarmMode,
  nativeHarnessStatus,
  nativeHarnessTurnCancel,
  nativeHarnessTurnStart,
  toHarnessThreadStates,
  type NativeApprovalPrompt,
  type NativeEventEnvelope,
  type NativeHarnessStatus,
  type NativePolicyMode,
  type NativeSeatTarget,
  type NativeSessionMeta,
  type NativeSessionView,
  type NativeSwarmMode,
  type NativeToolPackPolicy,
} from "../../lib/nativeHarnessClient";
import { KEYS, readStorage, writeStorage } from "../../lib/storage";
import type { StackEntry } from "../../lib/types";
import HarnessFusionStrip from "../HarnessFusionStrip";
import HarnessMarkdown from "../harness/HarnessMarkdown";
import "../../styles/harness-page.css";
import styles from "./NativeHarnessWorkspace.module.css";

type Props = {
  stack: StackEntry[];
  visible?: boolean;
};

const PACK_CHIPS: Array<{ key: keyof NativeToolPackPolicy; label: string }> = [
  { key: "fs", label: "FS" },
  { key: "edit", label: "EDIT" },
  { key: "exec", label: "EXEC" },
  { key: "winDiag", label: "WIN-DIAG" },
  { key: "winAdmin", label: "WIN-MAINT" },
  { key: "web", label: "WEB" },
  { key: "swarm", label: "SWARM" },
];

function shortPath(p: string): string {
  const clean = p.replace(/[\\/]+$/, "");
  const parts = clean.split(/[\\/]/);
  return parts[parts.length - 1] || clean || "Workspace";
}

export default function NativeHarnessWorkspace({ stack, visible = true }: Props) {
  const [status, setStatus] = useState<NativeHarnessStatus | null>(null);
  const [seats, setSeats] = useState<NativeSeatTarget[]>([]);
  const [selectedSeatId, setSelectedSeatId] = useState<string>("");
  const [reasoningEffort, setReasoningEffort] = useState<string>("");
  const [workspaceCwd, setWorkspaceCwd] = useState<string>(
    () => readStorage(KEYS.nativeHarnessLastWorkspace) ?? "",
  );
  const [sessionMetas, setSessionMetas] = useState<NativeSessionMeta[]>([]);
  const [sessions, setSessions] = useState<Record<string, NativeSessionView>>({});
  const [activeSessionId, setActiveSessionId] = useState<string | null>(null);
  const [watchedAgentId, setWatchedAgentId] = useState<string>("root");
  const [pendingApprovals, setPendingApprovals] = useState<NativeApprovalPrompt[]>([]);
  const [draft, setDraft] = useState("");
  const [errorBanner, setErrorBanner] = useState<string | null>(null);
  const timelineEndRef = useRef<HTMLDivElement | null>(null);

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
      void nativeHarnessSessionList().then(setSessionMetas).catch(() => {});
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

  useEffect(() => {
    timelineEndRef.current?.scrollIntoView({ behavior: "smooth" });
  }, [visibleEntries.length]);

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

  const handleCreateSession = async () => {
    setErrorBanner(null);
    let cwd = workspaceCwd.trim();
    if (!cwd) {
      const picked = await openWorkspaceFolderDialog();
      if (!picked) return;
      cwd = picked;
      setWorkspaceCwd(picked);
      writeStorage(KEYS.nativeHarnessLastWorkspace, picked);
    }
    try {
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
        lastMetrics: detail.lastMetrics ?? null,
        slotCtx: detail.meta.slotCtx,
        updatedAtMs: detail.meta.updatedAtMs,
      };
      setSessions((prev) => ({ ...prev, [view.id]: view }));
      setActiveSessionId(view.id);
      setWatchedAgentId("root");
      const metas = await nativeHarnessSessionList();
      setSessionMetas(metas);
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handleSelectSession = async (sessionId: string) => {
    setErrorBanner(null);
    setActiveSessionId(sessionId);
    setWatchedAgentId("root");
    if (sessions[sessionId]) return;
    try {
      const detail = await nativeHarnessSessionLoad(sessionId);
      const view: NativeSessionView = {
        id: detail.meta.id,
        title: detail.meta.title,
        cwd: detail.meta.cwd,
        seatId: detail.meta.seatId,
        status: "idle",
        activeTurnId: null,
        entries: buildEntriesFromMessages(detail.messages),
        subagents: {},
        lastMetrics: detail.lastMetrics ?? null,
        slotCtx: detail.meta.slotCtx,
        updatedAtMs: detail.meta.updatedAtMs,
      };
      setSessions((prev) => ({ ...prev, [view.id]: view }));
      setWorkspaceCwd(detail.meta.cwd);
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
      if (activeSessionId === sessionId) {
        setActiveSessionId(null);
        setWatchedAgentId("root");
      }
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handleSend = async () => {
    const prompt = draft.trim();
    if (!prompt) return;
    setErrorBanner(null);
    setWatchedAgentId("root");

    let targetId = activeSessionId;
    if (!targetId) {
      let cwd = workspaceCwd.trim();
      if (!cwd) {
        const picked = await openWorkspaceFolderDialog();
        if (!picked) return;
        cwd = picked;
        setWorkspaceCwd(picked);
        writeStorage(KEYS.nativeHarnessLastWorkspace, picked);
      }
      try {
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
          lastMetrics: detail.lastMetrics ?? null,
          slotCtx: detail.meta.slotCtx,
          updatedAtMs: detail.meta.updatedAtMs,
        };
        setSessions((prev) => ({ ...prev, [view.id]: view }));
        setActiveSessionId(view.id);
        targetId = view.id;
      } catch (err) {
        setErrorBanner(String(err));
        return;
      }
    }

    setDraft("");
    try {
      await nativeHarnessTurnStart({
        sessionId: targetId,
        userText: prompt,
        seatId: activeSeat?.seatId,
        reasoningEffort: reasoningEffort || null,
      });
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handleHardCancel = async () => {
    if (!activeSessionId) return;
    try {
      await nativeHarnessTurnCancel(activeSessionId);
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

  return (
    <div
      className={styles.root}
      data-native-workspace=""
      data-native-session-id={activeSessionId ?? ""}
      data-native-status={activeSession?.status ?? "idle"}
      data-native-subagent-count={subagentList.length}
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
          <span className={styles.brandBadge}>BW NATIVE · DEV</span>
          <button type="button" className={styles.actionBtn} onClick={handlePickWorkspace}>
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
                  {s.alias} ({s.role.toUpperCase()} · P={s.parallel} · {Math.round(s.slotCtx / 1024)}k)
                </option>
              ))
            )}
          </select>

          <select
            className={styles.controlSelect}
            aria-label="Swarm Routing Mode"
            data-native-swarm-mode=""
            value={status?.swarmMode ?? "tiered"}
            onChange={(e) => void handleSwarmModeChange(e.target.value as NativeSwarmMode)}
          >
            <option value="worker_pool">SWARM: WORKER POOL</option>
            <option value="tiered">SWARM: TIERED</option>
            <option value="brain_first">SWARM: BRAIN FIRST</option>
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

          <select
            className={styles.controlSelect}
            aria-label="Security Policy Mode"
            data-native-policy=""
            value={status?.policyMode ?? "ask"}
            onChange={(e) => void handlePolicyChange(e.target.value as NativePolicyMode)}
          >
            <option value="readonly">POLICY: READ-ONLY</option>
            <option value="ask">POLICY: ASK</option>
            <option value="block">POLICY: BLOCK</option>
            <option value="allow">POLICY: ALLOW</option>
          </select>
        </div>

        <div className={styles.headerCluster}>
          {status && (
            <div className={styles.packBar}>
              {PACK_CHIPS.map(({ key, label }) => {
                const enabled = status.packs[key];
                return (
                  <button
                    key={key}
                    type="button"
                    className={`${styles.packChip} ${enabled ? styles.packChipOn : ""}`}
                    onClick={() => void handleTogglePack(key)}
                    title={`Toggle ${label} tool pack`}
                  >
                    {label}
                  </button>
                );
              })}
            </div>
          )}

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
            className={`${styles.actionBtn} ${styles.primaryBtn}`}
            data-native-new-session=""
            onClick={() => void handleCreateSession()}
          >
            + NEW SESSION
          </button>
        </div>
      </div>

      {errorBanner && (
        <div className={`${styles.noticeCard} ${styles.noticeError}`}>{errorBanner}</div>
      )}

      <div className={styles.workspaceBody}>
        <aside className={styles.sidebar}>
          <div className={styles.sidebarHeader}>
            <span className={styles.sidebarTitle}>SESSIONS ({sessionMetas.length})</span>
            <button
              type="button"
              className={styles.actionBtn}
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
                      className={styles.actionBtn}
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
              <span className={styles.sidebarTitle}>
                SWARM AGENTS ({subagentList.length})
              </span>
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
                return (
                  <button
                    key={sub.agentId}
                    type="button"
                    className={`${styles.agentRow} ${
                      watchedAgentId === sub.agentId ? styles.agentRowActive : ""
                    }`}
                    onClick={() => setWatchedAgentId(sub.agentId)}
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
                  </button>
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
              <button
                type="button"
                className={styles.actionBtn}
                onClick={() => setWatchedAgentId("root")}
              >
                ← BACK TO ROOT
              </button>
            </div>
          )}

          <div className={styles.timeline}>
            {!activeSession || visibleEntries.length === 0 ? (
              <div className={styles.emptyState}>
                <strong>BW Native Rust Runtime (Zero Emulation)</strong>
                <span>
                  Direct llama-server /v1/chat/completions with sticky S0/S1/W0..Wn physical slot
                  pinning, in-process fs_batch / edit_file / exec_batch / win_diag_batch / web
                  tools, and hash-chained audit.jsonl.
                </span>
              </div>
            ) : (
              visibleEntries.map((entry) => {
                if (entry.kind === "user") {
                  return (
                    <div key={entry.id} className={styles.userCard}>
                      {entry.text}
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
                  const toneClass =
                    entry.status === "error"
                      ? styles.toolCardError
                      : entry.status === "blocked"
                        ? styles.toolCardBlocked
                        : "";
                  return (
                    <details key={entry.id} className={`${styles.toolCard} ${toneClass}`}>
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
                      {(entry.diff || entry.output) && (
                        <pre className={styles.toolBody}>{entry.diff || entry.output}</pre>
                      )}
                    </details>
                  );
                }
                const noticeTone =
                  entry.tone === "error"
                    ? styles.noticeError
                    : entry.tone === "warn"
                      ? styles.noticeWarn
                      : "";
                return (
                  <div key={entry.id} className={`${styles.noticeCard} ${noticeTone}`}>
                    {entry.text}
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

          <div className={styles.composer}>
            <textarea
              className={styles.composerInput}
              data-native-prompt=""
              placeholder={
                seats.length === 0
                  ? "Launch a llama-server engine first…"
                  : "Send a task to BW Native (Enter to send, Shift+Enter for newline)…"
              }
              value={draft}
              onChange={(e) => setDraft(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.shiftKey) {
                  e.preventDefault();
                  void handleSend();
                }
              }}
              disabled={activeSession?.status === "active"}
            />
            <div className={styles.composerActions}>
              {activeSession?.status === "active" ? (
                <button
                  type="button"
                  className={`${styles.actionBtn} ${styles.dangerBtn}`}
                  data-native-cancel=""
                  onClick={() => void handleHardCancel()}
                >
                  HARD CANCEL
                </button>
              ) : (
                <button
                  type="button"
                  className={`${styles.actionBtn} ${styles.primaryBtn}`}
                  data-native-send=""
                  disabled={!draft.trim() || seats.length === 0}
                  onClick={() => void handleSend()}
                >
                  SEND
                </button>
              )}
            </div>
          </div>
        </section>
      </div>
    </div>
  );
}
