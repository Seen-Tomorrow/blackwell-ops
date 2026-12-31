import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ClipboardEvent,
  type KeyboardEvent,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { useSoftwareUpdates } from "../../context/SoftwareUpdatesContext";
import { useDownloadTasks } from "../../hooks/useDownloadTasks";
import { useTauriListen } from "../../hooks/useTauriListen";
import { loadCatalogEndpoints, type EndpointSet } from "../../lib/catalogQuickAccess";
import { EVENTS } from "../../lib/events";
import { deriveHarnessSeats } from "../../lib/harnessBinding";
import { setHarnessWorkspaceSessionOpen } from "../../lib/harnessRunningStore";
import {
  formatRelativeAge,
  openWorkspaceFolderDialog,
  type HarnessThreadState,
  type HarnessTokenUsage,
} from "../../lib/harnessTypes";
import {
  applyNativeAgentEvent,
  buildEntriesFromMessages,
  extractLatestPlanFromMessages,
  hydrateSubagentsFromTranscripts,
  isAudioAttachment,
  nativeHarnessCheckpointRevertFile,
  nativeHarnessCheckpointRevertTurn,
  nativeHarnessCheckpointsList,
  nativeHarnessExportMetrics,
  nativeHarnessListCommands,
  nativeHarnessListFiles,
  nativeHarnessListSeats,
  nativeHarnessPickMediaFiles,
  nativeHarnessReadClipboardFiles,
  nativeHarnessRespondApproval,
  nativeHarnessRespondPlanApproval,
  nativeHarnessRespondQuestion,
  nativeHarnessScheduleDelete,
  nativeHarnessSchedulesList,
  nativeHarnessScheduleToggle,
  nativeHarnessSessionCompact,
  nativeHarnessSessionCreate,
  nativeHarnessSessionDelete,
  nativeHarnessSessionFork,
  nativeHarnessSessionList,
  nativeHarnessSessionLoad,
  nativeHarnessSetElevated,
  nativeHarnessSetPolicy,
  nativeHarnessSetSwarmMode,
  nativeHarnessStageClipboardBytes,
  nativeHarnessStageMediaPaths,
  nativeHarnessStatus,
  nativeHarnessSubagentCancel,
  nativeHarnessTaskKill,
  nativeHarnessTasksList,
  nativeHarnessTurnCancel,
  nativeHarnessTurnStart,
  nativeHarnessTurnSteer,
  nativeHarnessVerifyAudit,
  toHarnessThreadStates,
  type NativeApprovalPrompt,
  type NativeCustomCommandSpec,
  type NativeEventEnvelope,
  type NativeHarnessStatus,
  type NativeMediaAttachment,
  type NativePlanApprovalPrompt,
  type NativePolicyMode,
  type NativeQuestionAnswer,
  type NativeQuestionPrompt,
  type NativeScheduleEntry,
  type NativeSeatTarget,
  type NativeSessionMeta,
  type NativeSessionView,
  type NativeStagedMediaItem,
  type NativeSwarmMode,
  type NativeTaskSnapshot,
  type NativeTimelineEntry,
  type NativeToolPackPolicy,
  type NativeTurnCheckpoint,
} from "../../lib/nativeHarnessClient";
import {
  KEYS,
  readJsonStorage,
  readStorage,
  subscribeStorage,
  writeJsonStorage,
  writeStorage,
} from "../../lib/storage";
import type { StackEntry } from "../../lib/types";
import HarnessFusionStrip from "../HarnessFusionStrip";
import HarnessCtxGauge from "../harness/HarnessCtxGauge";
import HarnessMarkdown from "../harness/HarnessMarkdown";
import HarnessSidebar, {
  DEFAULT_SIDEBAR_VIEW,
  normalizeProjectKey,
  shortProjectName,
  type SidebarViewPrefs,
} from "./HarnessSidebar";
import {
  ApprovalBanner,
  MediaAttachmentTile,
  NativeToolCard,
  PlanReviewCard,
  QuestionPromptCard,
} from "./HarnessTimelineCards";
import NativeDiffDrawer from "./NativeDiffDrawer";
import NativeSettingsPopover from "./NativeSettingsPopover";
import styles from "./NativeHarnessWorkspace.module.css";

type Props = {
  stack: StackEntry[];
  visible?: boolean;
};

type SlashCommand = {
  cmd: string;
  desc: string;
  customBody?: string;
};

const UNDO_DELETE_MS = 8000;

type PendingDelete = {
  id: string;
  meta: NativeSessionMeta;
  wasActive: boolean;
  wasPinned: boolean;
  checkpoints: NativeTurnCheckpoint[];
  timerId: number;
};

const SLASH_COMMANDS: SlashCommand[] = [
  { cmd: "/diag", desc: "1-turn Win32 events, hw, disk, services, ports & NIC triage (win_diag_batch)" },
  { cmd: "/gpu-triage", desc: "Triage GPU TDRs, driver crashes, WHEA errors & BSODs" },
  { cmd: "/storage-triage", desc: "Triage NVMe/SATA/USB health, SMART wear & storage errors" },
  { cmd: "/net-triage", desc: "Triage NIC link state, DNS/TCP latency, ports & firewall rules" },
  { cmd: "/fork", desc: "Fork the active session into a new branch" },
  { cmd: "/plan", desc: "Plan step-by-step with update_plan before editing" },
  { cmd: "/flux", desc: "Fan out parallel subtasks across subagent slots" },
  { cmd: "/admin", desc: "Toggle Administrator elevation (gsudo UAC) for Win32/exec tools" },
  { cmd: "/compact", desc: "Run KV-aware context compaction on the active session" },
  { cmd: "/diff", desc: "Toggle zero-git Checkpoints & Diffs drawer" },
  { cmd: "/undo", desc: "Revert the latest file-editing turn checkpoint" },
  { cmd: "/bench", desc: "Compute session benchmark & verify SHA-256 audit chain" },
  { cmd: "/new", desc: "Start a fresh session in the current workspace" },
];

const WIN_DIAG_PROMPT =
  "Run a single win_diag_batch covering events (System, Critical/Error/Warning), hw_tree (problems_only: true), disk_health, services, ports, and net_adapters, then summarize Windows host health and any anomalies concisely.";

const GPU_TRIAGE_PROMPT =
  "Run win_diag_batch with events (System, last 24h, levels Critical/Error/Warning for nvlddmkm, Display, WHEA-Logger, BugCheck, Kernel-Power) and hw_tree (filter: Display + problems_only: true). If a driver or DLL is implicated, inspect it with pe_inspect. Summarize root cause and concrete remediation steps.";

const STORAGE_TRIAGE_PROMPT =
  "Run win_diag_batch with disk_health, events (System for disk, stornvme, ntfs, USBXHCI), and hw_tree (problems_only: true). If a file is locked, run who_locks. Summarize storage health, wear, and anomalies.";

const NET_TRIAGE_PROMPT =
  "Run win_diag_batch with net_adapters, net_diag (host: 1.1.1.1), ports, firewall_rules, and events (System for NIC/Tcpip/DNS errors). Summarize link state, latency, and any blocks.";

function formatScheduleSummary(entry: NativeScheduleEntry): string {
  if (entry.kind === "cron") {
    return entry.cronExpression ? `CRON · ${entry.cronExpression}` : "CRON";
  }
  const secs = entry.durationSeconds ?? 0;
  if (secs >= 3600) return `TIMER · ${(secs / 3600).toFixed(secs % 3600 === 0 ? 0 : 1)}h`;
  if (secs >= 60) return `TIMER · ${Math.round(secs / 60)}m`;
  return `TIMER · ${secs}s`;
}

function formatElapsedMs(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  const rem = s % 60;
  return `${m}m${rem > 0 ? ` ${rem}s` : ""}`;
}

function shortPath(p: string): string {
  const clean = p.replace(/[\\/]+$/, "");
  const parts = clean.split(/[\\/]/);
  return parts[parts.length - 1] || clean || "Workspace";
}

function formatSeatOptionLabel(s: NativeSeatTarget): string {
  if (s.seatId.startsWith("cloud:")) {
    const shortAlias = s.alias.replace(/\s+ADVISER$/i, "");
    return s.modelName ? `${shortAlias} · ${s.modelName}` : shortAlias;
  }
  const ctxLabel = `${Math.round(s.slotCtx / 1024)}k`;
  return `${s.alias} · ${ctxLabel}`;
}

const MAX_MEDIA_ATTACHMENTS = 8;

function seatCapsLabel(s: NativeSeatTarget): string {
  const flags: string[] = [];
  if (s.vision && s.video) flags.push("VIS+VID");
  else if (s.vision) flags.push("VIS");
  if (s.audio) flags.push("AUD");
  return flags.length > 0 ? ` · ${flags.join("+")}` : "";
}

async function fileToBase64Payload(blob: Blob): Promise<string> {
  const dataUrl = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result ?? ""));
    reader.onerror = () => reject(new Error("Failed to read clipboard media"));
    reader.readAsDataURL(blob);
  });
  const comma = dataUrl.indexOf(",");
  return comma >= 0 ? dataUrl.slice(comma + 1) : dataUrl;
}

export default function NativeHarnessWorkspace({ stack, visible = true }: Props) {
  const [status, setStatus] = useState<NativeHarnessStatus | null>(null);
  const [seats, setSeats] = useState<NativeSeatTarget[]>([]);
  const [selectedSeatId, setSelectedSeatId] = useState<string>("");
  const [reasoningEffort, setReasoningEffort] = useState<string>("");
  const [thinkingBudget, setThinkingBudget] = useState<number | null>(null);
  const [workspaceCwd, setWorkspaceCwd] = useState<string>(
    () => readStorage(KEYS.harnessLastWorkspace) ?? "",
  );
  const [catalogEndpoints, setCatalogEndpoints] = useState<EndpointSet>(() =>
    loadCatalogEndpoints(),
  );
  const [showThinking, setShowThinking] = useState<boolean>(
    () => readStorage(KEYS.harnessShowThinking) !== "0",
  );
  const [sidebarOpen, setSidebarOpen] = useState(true);
  const [sidebarWidth, setSidebarWidth] = useState<number>(() => {
    const saved = Number(readStorage(KEYS.harnessSidebarWidth));
    return Number.isFinite(saved) && saved >= 180 && saved <= 420 ? saved : 236;
  });
  const [chatFontSize, setChatFontSize] = useState<number>(() => {
    const saved = Number(readStorage(KEYS.harnessChatFontSize));
    return Number.isFinite(saved) && saved >= 11 && saved <= 20 ? saved : 14;
  });
  const [chatWidth, setChatWidth] = useState<"narrow" | "default" | "wide" | "fill">(() => {
    const saved = readStorage(KEYS.harnessChatWidth);
    return saved === "narrow" || saved === "wide" || saved === "fill" ? saved : "default";
  });
  const updateChatWidth = useCallback((mode: "narrow" | "default" | "wide" | "fill") => {
    setChatWidth(mode);
    writeStorage(KEYS.harnessChatWidth, mode);
  }, []);
  const chatMaxWidthCss =
    chatWidth === "narrow"
      ? "720px"
      : chatWidth === "wide"
        ? "1180px"
        : chatWidth === "fill"
          ? "100%"
          : "920px";
  const [pinnedIds, setPinnedIds] = useState<string[]>(() => {
    const saved = readJsonStorage<string[]>(KEYS.harnessPinnedThreads);
    return Array.isArray(saved) ? saved.filter((id) => typeof id === "string") : [];
  });
  const [sidebarView, setSidebarView] = useState<SidebarViewPrefs>(() => {
    const saved = readJsonStorage<Partial<SidebarViewPrefs>>(KEYS.harnessSidebarView);
    if (!saved || typeof saved !== "object") return DEFAULT_SIDEBAR_VIEW;
    const groupBy =
      saved.groupBy === "date" || saved.groupBy === "none" ? saved.groupBy : "project";
    const sortBy =
      saved.sortBy === "created" || saved.sortBy === "title" ? saved.sortBy : "updated";
    const collapsedProjects = Array.isArray(saved.collapsedProjects)
      ? saved.collapsedProjects.filter((x): x is string => typeof x === "string")
      : [];
    return {
      groupBy,
      sortBy,
      showSubtitle: Boolean(saved.showSubtitle),
      collapsedProjects,
    };
  });
  const [savedProjects, setSavedProjects] = useState<string[]>(() => {
    const saved = readJsonStorage<string[]>(KEYS.harnessProjects);
    return Array.isArray(saved)
      ? saved.filter((p): p is string => typeof p === "string" && p.trim().length > 0)
      : [];
  });
  const [projectMenuOpen, setProjectMenuOpen] = useState(false);
  const projectMenuRef = useRef<HTMLDivElement | null>(null);
  const resizingRef = useRef<{ startX: number; startW: number } | null>(null);
  const stopResizeRef = useRef<(() => void) | null>(null);
  const sidebarHandlersRef = useRef<{
    onCreateSession: () => void;
    onCreateSessionInProject: (cwd: string) => void;
    onSelectSession: (id: string) => void;
    onTogglePin: (id: string) => void;
    onForkSession: (id: string) => void;
    onDeleteSession: (id: string) => void;
    onAddProject: () => void;
    onSync: () => void;
  }>({
    onCreateSession: () => {},
    onCreateSessionInProject: () => {},
    onSelectSession: () => {},
    onTogglePin: () => {},
    onForkSession: () => {},
    onDeleteSession: () => {},
    onAddProject: () => {},
    onSync: () => {},
  });
  const stopSubagentRef = useRef<(id?: string) => void>(() => {});
  const initialPrefsSyncedRef = useRef(false);

  const [sessionMetas, setSessionMetas] = useState<NativeSessionMeta[]>([]);
  const [pendingDeletes, setPendingDeletes] = useState<PendingDelete[]>([]);
  const pendingDeletesRef = useRef<PendingDelete[]>([]);
  const [sessions, setSessions] = useState<Record<string, NativeSessionView>>({});
  const [activeSessionId, setActiveSessionId] = useState<string | null>(null);
  const [watchedAgentId, setWatchedAgentId] = useState<string>("root");
  const [pendingApprovals, setPendingApprovals] = useState<NativeApprovalPrompt[]>([]);
  const [checkpoints, setCheckpoints] = useState<NativeTurnCheckpoint[]>([]);
  const [diffOpen, setDiffOpen] = useState(false);
  const [planModeArmed, setPlanModeArmed] = useState(false);
  const [customCommands, setCustomCommands] = useState<NativeCustomCommandSpec[]>([]);
  const [agentsOpen, setAgentsOpen] = useState(false);
  const agentsRef = useRef<HTMLDivElement | null>(null);
  const [tasksOpen, setTasksOpen] = useState(false);
  const [liveTasks, setLiveTasks] = useState<NativeTaskSnapshot[]>([]);
  const tasksRef = useRef<HTMLDivElement | null>(null);
  const [schedulesOpen, setSchedulesOpen] = useState(false);
  const [schedules, setSchedules] = useState<NativeScheduleEntry[]>([]);
  const [schedulesError, setSchedulesError] = useState<string | null>(null);
  const schedulesRef = useRef<HTMLDivElement | null>(null);
  const [workspaceRoots, setWorkspaceRoots] = useState<string[]>([]);

  const [draft, setDraft] = useState("");
  const [attachedMedia, setAttachedMedia] = useState<NativeStagedMediaItem[]>([]);
  const [mediaSeatId, setMediaSeatId] = useState<string>("");
  const [dragActive, setDragActive] = useState<boolean>(false);
  const [atFiles, setAtFiles] = useState<string[]>([]);
  const [popupIndex, setPopupIndex] = useState(0);

  const [errorBanner, setErrorBanner] = useState<string | null>(null);
  const [infoBanner, setInfoBanner] = useState<string | null>(null);
  const [elevating, setElevating] = useState(false);
  const [startingFfmpeg, setStartingFfmpeg] = useState(false);

  const { toolchain } = useSoftwareUpdates();
  const toolchainTasks = useDownloadTasks("toolchain");
  const ffmpegReady = Boolean(toolchain?.ffmpeg_ready);
  const ffmpegTask = toolchainTasks.find(
    (t) =>
      t.quantType === "ffmpeg" &&
      ["queued", "downloading", "paused", "scanning"].includes(t.status),
  );
  const ffmpegPct =
    ffmpegTask && ffmpegTask.totalBytes > 0
      ? Math.min(100, Math.round((ffmpegTask.downloadedBytes / ffmpegTask.totalBytes) * 100))
      : null;

  const handleInstallFfmpeg = useCallback(async () => {
    setErrorBanner(null);
    setStartingFfmpeg(true);
    try {
      await invoke("start_toolchain_download", { pack: "ffmpeg" });
    } catch (err) {
      setErrorBanner(typeof err === "string" ? err : String(err));
    } finally {
      setStartingFfmpeg(false);
    }
  }, []);

  const timelineScrollRef = useRef<HTMLDivElement | null>(null);
  const timelineEndRef = useRef<HTMLDivElement | null>(null);
  const stickToBottomRef = useRef<boolean>(true);
  const visibleRef = useRef<boolean>(visible);
  visibleRef.current = visible;

  useEffect(() => {
    if (!visible) setDragActive(false);
  }, [visible]);

  useEffect(() => {
    if (!projectMenuOpen) return;
    const onDown = (e: MouseEvent) => {
      if (projectMenuRef.current && !projectMenuRef.current.contains(e.target as Node)) {
        setProjectMenuOpen(false);
      }
    };
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key === "Escape") setProjectMenuOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [projectMenuOpen]);

  const updateSidebarView = useCallback((next: SidebarViewPrefs) => {
    setSidebarView(next);
    writeJsonStorage(KEYS.harnessSidebarView, next);
  }, []);

  const persistSavedProject = useCallback((cwd: string) => {
    const trimmed = cwd.trim();
    if (!trimmed) return;
    const key = normalizeProjectKey(trimmed);
    setSavedProjects((prev) => {
      if (prev.some((p) => normalizeProjectKey(p) === key)) return prev;
      const next = [...prev, trimmed];
      writeJsonStorage(KEYS.harnessProjects, next);
      return next;
    });
  }, []);

  const handleRemoveSavedProject = useCallback((cwd: string) => {
    const key = normalizeProjectKey(cwd);
    setSavedProjects((prev) => {
      const next = prev.filter((p) => normalizeProjectKey(p) !== key);
      writeJsonStorage(KEYS.harnessProjects, next);
      return next;
    });
  }, []);

  const stackKey = useMemo(
    () => stack.map((e) => `${e.idx}:${e.status}:${e.port}:${e.parallel ?? 1}`).join("|"),
    [stack],
  );

  useEffect(() => {
    const reload = () => setCatalogEndpoints(loadCatalogEndpoints());
    const unsub = subscribeStorage(KEYS.catalogQuickAccess, reload);
    window.addEventListener(EVENTS.catalogEndpointsChanged, reload);
    return () => {
      unsub();
      window.removeEventListener(EVENTS.catalogEndpointsChanged, reload);
    };
  }, []);

  useEffect(() => {
    setHarnessWorkspaceSessionOpen(Boolean(activeSessionId));
    return () => {
      setHarnessWorkspaceSessionOpen(false);
    };
  }, [activeSessionId]);

  useEffect(() => {
    return () => {
      stopResizeRef.current?.();
    };
  }, []);

  const startSidebarResize = useCallback(
    (clientX: number) => {
      stopResizeRef.current?.();
      const startW = sidebarWidth;
      let latestW = startW;
      resizingRef.current = { startX: clientX, startW };
      document.body.style.userSelect = "none";
      document.body.style.cursor = "col-resize";

      const onMove = (e: MouseEvent) => {
        const r = resizingRef.current;
        if (!r) return;
        latestW = Math.min(420, Math.max(180, r.startW + (e.clientX - r.startX)));
        setSidebarWidth(latestW);
      };
      const cleanup = () => {
        window.removeEventListener("mousemove", onMove);
        window.removeEventListener("mouseup", onUp);
        if (stopResizeRef.current === cleanup) stopResizeRef.current = null;
        if (!resizingRef.current) return;
        resizingRef.current = null;
        document.body.style.userSelect = "";
        document.body.style.cursor = "";
      };
      const onUp = () => {
        cleanup();
        writeStorage(KEYS.harnessSidebarWidth, String(Math.round(latestW)));
      };

      stopResizeRef.current = cleanup;
      window.addEventListener("mousemove", onMove);
      window.addEventListener("mouseup", onUp);
    },
    [sidebarWidth],
  );

  const updateChatFontSize = (next: number) => {
    const clamped = Math.min(20, Math.max(11, Math.round(next)));
    setChatFontSize(clamped);
    writeStorage(KEYS.harnessChatFontSize, String(clamped));
  };

  const toggleShowThinking = () => {
    const next = !showThinking;
    setShowThinking(next);
    writeStorage(KEYS.harnessShowThinking, next ? "1" : "0");
  };

  const togglePin = (sessionId: string) => {
    setPinnedIds((prev) => {
      const next = prev.includes(sessionId)
        ? prev.filter((id) => id !== sessionId)
        : [sessionId, ...prev];
      writeJsonStorage(KEYS.harnessPinnedThreads, next);
      return next;
    });
  };

  const refreshMetadata = useCallback(async () => {
    try {
      if (!initialPrefsSyncedRef.current) {
        initialPrefsSyncedRef.current = true;
        const savedPolicy = readStorage(KEYS.harnessDeleteGuard);
        const savedSwarm = readStorage(KEYS.harnessSwarmMode);
        if (
          savedPolicy === "readonly" ||
          savedPolicy === "ask" ||
          savedPolicy === "block" ||
          savedPolicy === "allow"
        ) {
          await nativeHarnessSetPolicy({ mode: savedPolicy }).catch(() => {});
        }
        if (
          savedSwarm === "worker_pool" ||
          savedSwarm === "tiered" ||
          savedSwarm === "brain_first"
        ) {
          await nativeHarnessSetSwarmMode(savedSwarm).catch(() => {});
        }
      }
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
  const visionSeats = useMemo(() => seats.filter((s) => s.vision), [seats]);
  const videoSeats = useMemo(() => seats.filter((s) => s.video), [seats]);
  const hasAttachedVideo = useMemo(
    () => attachedMedia.some((m) => m.kind === "video"),
    [attachedMedia],
  );
  const hasAttachedImage = useMemo(
    () => attachedMedia.some((m) => m.kind === "image"),
    [attachedMedia],
  );
  const hasAttachedAudio = useMemo(
    () => attachedMedia.some((m) => isAudioAttachment(m)),
    [attachedMedia],
  );
  const capableMediaSeats = useMemo(
    () => (hasAttachedVideo ? videoSeats : hasAttachedImage ? visionSeats : seats),
    [hasAttachedVideo, hasAttachedImage, videoSeats, visionSeats, seats],
  );

  useEffect(() => {
    if (capableMediaSeats.length === 0) {
      if (mediaSeatId) setMediaSeatId("");
      return;
    }
    if (activeSeat && capableMediaSeats.some((s) => s.seatId === activeSeat.seatId)) {
      setMediaSeatId(activeSeat.seatId);
      return;
    }
    if (!capableMediaSeats.some((s) => s.seatId === mediaSeatId)) {
      setMediaSeatId(capableMediaSeats[0].seatId);
    }
  }, [activeSeat, capableMediaSeats, mediaSeatId]);

  const effectiveSendSeat = useMemo(() => {
    if (attachedMedia.length === 0) return activeSeat;
    return capableMediaSeats.find((s) => s.seatId === mediaSeatId) ?? capableMediaSeats[0] ?? null;
  }, [attachedMedia.length, activeSeat, capableMediaSeats, mediaSeatId]);

  const mergeStagedMedia = useCallback((items: NativeStagedMediaItem[], rejected: string[]) => {
    if (items.length > 0) {
      setAttachedMedia((prev) => {
        const seen = new Set(prev.map((m) => m.source.toLowerCase()));
        const next = [...prev];
        for (const item of items) {
          const key = item.source.toLowerCase();
          if (seen.has(key)) continue;
          seen.add(key);
          next.push(item);
          if (next.length >= MAX_MEDIA_ATTACHMENTS) break;
        }
        return next;
      });
    }
    if (rejected.length > 0) {
      setErrorBanner(`Skipped media: ${rejected.join(" · ")}`);
    }
  }, []);

  useTauriListen<{ paths?: string[] }>("tauri://drag-enter", (payload) => {
    if (!visibleRef.current) return;
    if (payload?.paths && payload.paths.length > 0) {
      setDragActive(true);
    }
  });

  useTauriListen("tauri://drag-leave", () => {
    setDragActive(false);
  });

  useTauriListen<{ paths?: string[] }>("tauri://drag-drop", (payload) => {
    setDragActive(false);
    if (!visibleRef.current) return;
    const paths = payload?.paths;
    if (!paths || paths.length === 0) return;
    setErrorBanner(null);
    void nativeHarnessStageMediaPaths(paths)
      .then((res) => mergeStagedMedia(res.items, res.rejected))
      .catch((err) => setErrorBanner(String(err)));
  });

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
          args: req.args,
        },
      ]);
    } else if (env.event.type === "approvalResolved") {
      const res = env.event;
      setPendingApprovals((prev) => prev.filter((p) => p.requestId !== res.requestId));
    } else if (env.event.type === "fileCheckpointUpdated") {
      if (env.sessionId === activeSessionId) {
        void refreshCheckpoints(env.sessionId);
      }
    } else if (env.event.type === "backgroundTaskUpdated") {
      if (env.sessionId === activeSessionId) {
        void nativeHarnessTasksList(env.sessionId)
          .then(setLiveTasks)
          .catch(() => {});
      }
    } else if (
      env.event.type === "toolExecutionFinished" &&
      env.sessionId === activeSessionId &&
      (env.event.toolName === "exec_batch" || env.event.toolName === "manage_task")
    ) {
      void nativeHarnessTasksList(env.sessionId)
        .then(setLiveTasks)
        .catch(() => {});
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
        env.event.type === "stepLimitReached" ||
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
        void refreshTasks(env.sessionId);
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

  const refreshTasks = useCallback(async (sessionId: string | null) => {
    if (!sessionId) {
      setLiveTasks([]);
      return;
    }
    try {
      const list = await nativeHarnessTasksList(sessionId);
      setLiveTasks(list);
    } catch {
      // ignore transient task poll failures
    }
  }, []);

  useEffect(() => {
    void refreshTasks(activeSessionId);
  }, [activeSessionId, refreshTasks]);

  useEffect(() => {
    if (!agentsOpen) return;
    const onDown = (e: MouseEvent) => {
      if (agentsRef.current && !agentsRef.current.contains(e.target as Node)) {
        setAgentsOpen(false);
      }
    };
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key === "Escape") setAgentsOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [agentsOpen]);

  useEffect(() => {
    if (!tasksOpen) return;
    void refreshTasks(activeSessionId);
    const onDown = (e: MouseEvent) => {
      if (tasksRef.current && !tasksRef.current.contains(e.target as Node)) {
        setTasksOpen(false);
      }
    };
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key === "Escape") setTasksOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [tasksOpen, activeSessionId, refreshTasks]);

  const refreshSchedules = useCallback(async () => {
    try {
      const list = await nativeHarnessSchedulesList();
      setSchedules(list);
      setSchedulesError(null);
    } catch (err) {
      setSchedulesError(String(err));
    }
  }, []);

  useEffect(() => {
    void refreshSchedules();
  }, [refreshSchedules]);

  useEffect(() => {
    if (!schedulesOpen) return;
    void refreshSchedules();
    const onDown = (e: MouseEvent) => {
      if (schedulesRef.current && !schedulesRef.current.contains(e.target as Node)) {
        setSchedulesOpen(false);
      }
    };
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key === "Escape") setSchedulesOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [schedulesOpen, refreshSchedules]);

  const handleToggleSchedule = useCallback(async (id: string, enabled: boolean) => {
    try {
      const updated = await nativeHarnessScheduleToggle({ id, enabled });
      setSchedules((prev) => prev.map((s) => (s.id === updated.id ? updated : s)));
      setSchedulesError(null);
    } catch (err) {
      setSchedulesError(String(err));
    }
  }, []);

  const handleDeleteSchedule = useCallback(async (id: string) => {
    try {
      const deleted = await nativeHarnessScheduleDelete(id);
      if (deleted) {
        setSchedules((prev) => prev.filter((s) => s.id !== id));
      } else {
        await refreshSchedules();
      }
      setSchedulesError(null);
    } catch (err) {
      setSchedulesError(String(err));
    }
  }, [refreshSchedules]);

  useEffect(() => {
    let cancelled = false;
    void nativeHarnessListCommands(effectiveCwd || null)
      .then((cmds) => {
        if (!cancelled) setCustomCommands(cmds);
      })
      .catch(() => {
        if (!cancelled) setCustomCommands([]);
      });
    return () => {
      cancelled = true;
    };
  }, [effectiveCwd, activeSessionId]);

  const allSlashCommands = useMemo<SlashCommand[]>(() => {
    const builtInSet = new Set(SLASH_COMMANDS.map((c) => c.cmd.toLowerCase()));
    const merged: SlashCommand[] = [...SLASH_COMMANDS];
    for (const spec of customCommands) {
      const cmd = spec.name.startsWith("/") ? spec.name : `/${spec.name}`;
      if (builtInSet.has(cmd.toLowerCase())) continue;
      merged.push({
        cmd,
        desc: spec.description || `Custom command (${spec.scope})`,
        customBody: spec.body,
      });
    }
    return merged;
  }, [customCommands]);

  // Slash palette matching
  const slashMatches = useMemo(() => {
    if (!draft.startsWith("/") || /\s/.test(draft)) return [];
    const q = draft.toLowerCase();
    return allSlashCommands.filter((c) => c.cmd.toLowerCase().startsWith(q));
  }, [draft, allSlashCommands]);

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

  const handleAddProject = useCallback(async () => {
    try {
      const picked = await openWorkspaceFolderDialog();
      if (!picked) return;
      persistSavedProject(picked);
      setWorkspaceCwd(picked);
      writeStorage(KEYS.harnessLastWorkspace, picked);
      const key = normalizeProjectKey(picked);
      setSidebarView((prev) => {
        if (!prev.collapsedProjects.includes(key)) return prev;
        const next = {
          ...prev,
          collapsedProjects: prev.collapsedProjects.filter((k) => k !== key),
        };
        writeJsonStorage(KEYS.harnessSidebarView, next);
        return next;
      });
      setProjectMenuOpen(false);
    } catch (err) {
      setErrorBanner(String(err));
    }
  }, [persistSavedProject]);

  const handleSelectProject = useCallback((cwd: string) => {
    setWorkspaceCwd(cwd);
    writeStorage(KEYS.harnessLastWorkspace, cwd);
    setProjectMenuOpen(false);
  }, []);

  const createSessionInWorkspace = useCallback(
    async (explicitCwd?: string): Promise<string | null> => {
      let cwd = (explicitCwd ?? workspaceCwd).trim();
      if (!cwd) {
        const picked = await openWorkspaceFolderDialog();
        if (!picked) return null;
        cwd = picked;
      }
      persistSavedProject(cwd);
      setWorkspaceCwd(cwd);
      writeStorage(KEYS.harnessLastWorkspace, cwd);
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
    },
    [activeSeat?.seatId, workspaceCwd, persistSavedProject],
  );

  const handleCreateSession = async () => {
    setErrorBanner(null);
    setInfoBanner(null);
    try {
      await createSessionInWorkspace();
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handleCreateSessionInProject = async (cwd: string) => {
    setErrorBanner(null);
    setInfoBanner(null);
    try {
      await createSessionInWorkspace(cwd);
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
        subagents: hydrateSubagentsFromTranscripts(detail.subagents, detail.meta.updatedAtMs),
        plan: restoredPlan.steps,
        planExplanation: restoredPlan.explanation,
        planPhase: "normal",
        activeSeatId: null,
        pendingPlanApproval: null,
        pendingQuestion: null,
        stepLimitReached: null,
        tasks: {},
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

  const handleForkSession = async (sessionId: string) => {
    setErrorBanner(null);
    setInfoBanner(null);
    try {
      const detail = await nativeHarnessSessionFork(sessionId);
      const restoredPlan = extractLatestPlanFromMessages(detail.messages);
      const view: NativeSessionView = {
        id: detail.meta.id,
        title: detail.meta.title,
        cwd: detail.meta.cwd,
        seatId: detail.meta.seatId,
        status: "idle",
        activeTurnId: null,
        entries: buildEntriesFromMessages(detail.messages),
        subagents: hydrateSubagentsFromTranscripts(detail.subagents, detail.meta.updatedAtMs),
        plan: restoredPlan.steps,
        planExplanation: restoredPlan.explanation,
        planPhase: "normal",
        activeSeatId: null,
        pendingPlanApproval: null,
        pendingQuestion: null,
        stepLimitReached: null,
        tasks: {},
        lastMetrics: detail.lastMetrics ?? null,
        slotCtx: detail.meta.slotCtx,
        updatedAtMs: detail.meta.updatedAtMs,
      };
      setSessions((prev) => ({ ...prev, [view.id]: view }));
      setActiveSessionId(view.id);
      setWatchedAgentId("root");
      setCheckpoints([]);
      const metas = await nativeHarnessSessionList();
      setSessionMetas(metas);
      setInfoBanner(`Forked session into "${detail.meta.title}".`);
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  useEffect(() => {
    return () => {
      const remaining = pendingDeletesRef.current;
      pendingDeletesRef.current = [];
      for (const entry of remaining) {
        window.clearTimeout(entry.timerId);
        void nativeHarnessSessionDelete(entry.id);
      }
    };
  }, []);

  const commitDeleteSession = useCallback(async (sessionId: string) => {
    const entry = pendingDeletesRef.current.find((d) => d.id === sessionId);
    if (!entry) return;
    window.clearTimeout(entry.timerId);
    pendingDeletesRef.current = pendingDeletesRef.current.filter((d) => d.id !== sessionId);
    setPendingDeletes(pendingDeletesRef.current);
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
      if (entry.wasPinned) {
        setPinnedIds((prev) => {
          if (!prev.includes(sessionId)) return prev;
          const next = prev.filter((id) => id !== sessionId);
          writeJsonStorage(KEYS.harnessPinnedThreads, next);
          return next;
        });
      }
    } catch (err) {
      setErrorBanner(String(err));
    }
  }, []);

  const commitAllPendingDeletes = useCallback(() => {
    const ids = pendingDeletesRef.current.map((d) => d.id);
    for (const id of ids) {
      void commitDeleteSession(id);
    }
  }, [commitDeleteSession]);

  const handleDeleteSession = (sessionId: string) => {
    if (pendingDeletesRef.current.some((d) => d.id === sessionId)) return;
    const now = Date.now();
    const meta: NativeSessionMeta = sessionMetas.find((m) => m.id === sessionId) ?? {
      id: sessionId,
      title: sessionId,
      cwd: workspaceCwd,
      seatId: activeSeat?.seatId ?? "",
      slotCtx: activeSeat?.slotCtx ?? 0,
      messageCount: 0,
      lastPromptTokens: 0,
      lastCachedTokens: 0,
      createdAtMs: now,
      updatedAtMs: now,
    };
    const wasActive = activeSessionId === sessionId;
    const wasPinned = pinnedIds.includes(sessionId);
    const savedCheckpoints = wasActive ? checkpoints : [];
    const timerId = window.setTimeout(() => {
      void commitDeleteSession(sessionId);
    }, UNDO_DELETE_MS);
    const entry: PendingDelete = {
      id: sessionId,
      meta,
      wasActive,
      wasPinned,
      checkpoints: savedCheckpoints,
      timerId,
    };
    pendingDeletesRef.current = [...pendingDeletesRef.current, entry];
    setPendingDeletes(pendingDeletesRef.current);
    if (wasActive) {
      setActiveSessionId(null);
      setWatchedAgentId("root");
      setCheckpoints([]);
    }
  };

  const handleUndoDelete = (sessionId?: string) => {
    const current = pendingDeletesRef.current;
    const entry = sessionId
      ? current.find((d) => d.id === sessionId)
      : current[current.length - 1];
    if (!entry) return;
    window.clearTimeout(entry.timerId);
    pendingDeletesRef.current = current.filter((d) => d.id !== entry.id);
    setPendingDeletes(pendingDeletesRef.current);
    if (entry.wasActive && !activeSessionId) {
      setActiveSessionId(entry.id);
      setCheckpoints(entry.checkpoints);
    }
  };

  const handleUndoAllDeletes = () => {
    const entries = pendingDeletesRef.current;
    if (entries.length === 0) return;
    for (const entry of entries) {
      window.clearTimeout(entry.timerId);
    }
    pendingDeletesRef.current = [];
    setPendingDeletes([]);
    if (!activeSessionId) {
      const lastActive = [...entries].reverse().find((d) => d.wasActive);
      if (lastActive) {
        setActiveSessionId(lastActive.id);
        setCheckpoints(lastActive.checkpoints);
      }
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

  const startTurnWithText = async (
    prompt: string,
    attachments: NativeMediaAttachment[],
    targetSeatId?: string,
    opts?: { planMode?: boolean; autoApprovePlan?: boolean; maxSteps?: number },
  ) => {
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

    const usePlanMode = Boolean(opts?.planMode);
    const workerSeat = seats.find((s) => s.role === "worker") ?? null;

    try {
      await nativeHarnessTurnStart({
        sessionId: targetId,
        userText: prompt,
        seatId: targetSeatId ?? activeSeat?.seatId,
        reasoningEffort: reasoningEffort || null,
        reasoningBudgetTokens: thinkingBudget,
        enableThinking: thinkingBudget === 0 ? false : null,
        attachments: attachments.length > 0 ? attachments : undefined,
        planMode: usePlanMode || undefined,
        autoApprovePlan: opts?.autoApprovePlan,
        workerSeatId: usePlanMode ? workerSeat?.seatId ?? null : undefined,
        maxSteps: opts?.maxSteps,
      });
      if (usePlanMode) setPlanModeArmed(false);
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handleToggleElevated = async () => {
    if (elevating) return;
    if (status?.elevatedInherited) {
      setInfoBanner(
        "Blackwell Ops itself is running as Administrator — restart normally to drop to Standard privileges.",
      );
      return;
    }
    const wantElevated = !status?.elevated;
    setErrorBanner(null);
    setInfoBanner(null);
    setElevating(true);
    try {
      const updated = await nativeHarnessSetElevated(wantElevated);
      setStatus(updated);
      setInfoBanner(
        updated.elevated
          ? "Admin mode enabled — win_diag_batch, win_maint, and exec_batch run elevated."
          : "Admin mode disabled — elevated worker stopped.",
      );
    } catch (err) {
      setErrorBanner(typeof err === "string" ? err : String(err));
    } finally {
      setElevating(false);
    }
  };

  const executeSlashCommand = async (cmd: string): Promise<boolean> => {
    const trimmed = cmd.trim();
    const firstSpace = trimmed.indexOf(" ");
    const token = (firstSpace >= 0 ? trimmed.slice(0, firstSpace) : trimmed).toLowerCase();
    const argText = firstSpace >= 0 ? trimmed.slice(firstSpace + 1).trim() : "";

    if (token === "/admin") {
      setDraft("");
      await handleToggleElevated();
      return true;
    }
    if (token === "/diag") {
      setDraft("");
      await startTurnWithText(WIN_DIAG_PROMPT, []);
      return true;
    }
    if (token === "/gpu-triage") {
      setDraft("");
      await startTurnWithText(GPU_TRIAGE_PROMPT, []);
      return true;
    }
    if (token === "/storage-triage") {
      setDraft("");
      await startTurnWithText(STORAGE_TRIAGE_PROMPT, []);
      return true;
    }
    if (token === "/net-triage") {
      setDraft("");
      await startTurnWithText(NET_TRIAGE_PROMPT, []);
      return true;
    }
    if (token === "/fork") {
      setDraft("");
      if (activeSessionId) {
        await handleForkSession(activeSessionId);
      } else {
        setInfoBanner("No active session to fork.");
      }
      return true;
    }
    if (token === "/plan") {
      if (argText) {
        setDraft("");
        await startTurnWithText(argText, [], undefined, { planMode: true });
      } else {
        setDraft("");
        setPlanModeArmed((v) => !v);
      }
      return true;
    }
    if (token === "/flux") {
      setDraft(
        "Fan out independent subtasks in parallel using spawn_agents (explorer for read-only recon, worker for scoped edits/tests), then call wait_agents: ",
      );
      return true;
    }
    if (token === "/compact") {
      setDraft("");
      await handleCompactNow();
      return true;
    }
    if (token === "/diff") {
      setDraft("");
      setDiffOpen((v) => !v);
      return true;
    }
    if (token === "/undo") {
      setDraft("");
      const latest = checkpoints.find((t) => t.files.some((f) => !f.reverted));
      if (!latest) {
        setInfoBanner("No active file checkpoints to undo.");
      } else {
        await handleRevertTurn(latest.turnId);
      }
      return true;
    }
    if (token === "/bench") {
      setDraft("");
      await handleShowBenchmark();
      return true;
    }
    if (token === "/new") {
      setDraft("");
      await handleCreateSession();
      return true;
    }
    const custom = allSlashCommands.find(
      (c) => c.customBody && c.cmd.toLowerCase() === token,
    );
    if (custom?.customBody) {
      setDraft("");
      const prompt = argText ? `${custom.customBody}\n\n${argText}` : custom.customBody;
      await startTurnWithText(prompt, []);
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
    if (!prompt && attachedMedia.length === 0) return;

    if (activeSession?.status === "active") {
      await handleSteer();
      return;
    }

    if (prompt.startsWith("/") && attachedMedia.length === 0) {
      const handled = await executeSlashCommand(prompt);
      if (handled) return;
    }

    if (attachedMedia.length > 0 && !effectiveSendSeat) {
      setErrorBanner(
        hasAttachedVideo && visionSeats.length > 0
          ? ffmpegReady
            ? "Portable FFmpeg is installed — restart the vision engine seat in OPS so llama-server enables video."
            : "Portable FFmpeg (35 MB) is required for llama-server NVDEC video ingest."
          : "VISION is disabled on running engines — enable VISION (mmproj) on a seat in OPS to send media.",
      );
      return;
    }

    const mediaToSend: NativeMediaAttachment[] = attachedMedia.map((m) => ({
      kind: m.kind,
      mime: m.mime,
      name: m.name,
      sizeBytes: m.sizeBytes,
      source: m.source,
    }));
    const targetSeatId = effectiveSendSeat?.seatId ?? activeSeat?.seatId;
    setDraft("");
    setAttachedMedia([]);
    await startTurnWithText(
      prompt || "Inspect the attached media.",
      mediaToSend,
      targetSeatId,
      planModeArmed ? { planMode: true } : undefined,
    );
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
    writeStorage(KEYS.harnessDeleteGuard, mode);
    try {
      const updated = await nativeHarnessSetPolicy({ mode });
      setStatus(updated);
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handleSwarmModeChange = async (mode: NativeSwarmMode) => {
    writeStorage(KEYS.harnessSwarmMode, mode);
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

  const handleApproval = async (
    req: NativeApprovalPrompt,
    approved: boolean,
    applyToTurn = false,
  ) => {
    try {
      await nativeHarnessRespondApproval({
        requestId: req.requestId,
        approved,
        reason: approved ? undefined : "Declined by operator",
        applyToTurn,
      });
      setPendingApprovals((prev) => prev.filter((p) => p.requestId !== req.requestId));
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handlePlanApproval = async (
    req: NativePlanApprovalPrompt,
    action: "proceed" | "revise" | "cancel",
    feedback?: string,
  ) => {
    try {
      await nativeHarnessRespondPlanApproval({
        requestId: req.requestId,
        action,
        feedback: feedback ?? null,
      });
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handleQuestionSubmit = async (
    req: NativeQuestionPrompt,
    answers: NativeQuestionAnswer[],
  ) => {
    try {
      await nativeHarnessRespondQuestion({
        requestId: req.requestId,
        answers,
        cancelled: false,
      });
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handleQuestionCancel = async (req: NativeQuestionPrompt) => {
    try {
      await nativeHarnessRespondQuestion({
        requestId: req.requestId,
        answers: [],
        cancelled: true,
      });
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handleTaskKill = async (taskId: string) => {
    if (!activeSessionId) return;
    try {
      await nativeHarnessTaskKill({ sessionId: activeSessionId, taskId });
      await refreshTasks(activeSessionId);
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handleContinueStepLimit = async () => {
    if (isRunning) return;
    await startTurnWithText("Continue from where you stopped and complete the task.", []);
  };

  const handlePaste = async (e: ClipboardEvent<HTMLTextAreaElement>) => {
    // Synchronously extract clipboard File objects before any await (WebView clears
    // DataTransferItemList once the paste handler yields).
    const directFiles: File[] = [];
    for (const item of Array.from(e.clipboardData.items ?? [])) {
      if (item.kind !== "file") continue;
      if (
        !item.type.startsWith("image/") &&
        !item.type.startsWith("video/") &&
        !item.type.startsWith("audio/")
      ) {
        continue;
      }
      const blob = item.getAsFile();
      if (blob) directFiles.push(blob);
    }
    if (directFiles.length === 0) {
      for (const file of Array.from(e.clipboardData.files ?? [])) {
        if (
          file.type.startsWith("image/") ||
          file.type.startsWith("video/") ||
          file.type.startsWith("audio/")
        ) {
          directFiles.push(file);
        }
      }
    }

    if (directFiles.length > 0) {
      e.preventDefault();
      setErrorBanner(null);
      const staged: NativeStagedMediaItem[] = [];
      const rejected: string[] = [];
      for (const file of directFiles.slice(0, MAX_MEDIA_ATTACHMENTS)) {
        try {
          const dataBase64 = await fileToBase64Payload(file);
          const item = await nativeHarnessStageClipboardBytes({
            mime: file.type,
            name: file.name || null,
            dataBase64,
          });
          staged.push(item);
        } catch (err) {
          rejected.push(`${file.name || "clipboard media"}: ${String(err)}`);
        }
      }
      mergeStagedMedia(staged, rejected);
      return;
    }

    // No raw image/video bytes in clipboard — check Win32 CF_HDROP for files copied in Explorer.
    const plainText = e.clipboardData.getData("text/plain");
    if (!plainText) {
      void nativeHarnessReadClipboardFiles()
        .then((res) => {
          if (res.items.length > 0 || res.rejected.length > 0) {
            mergeStagedMedia(res.items, res.rejected);
          }
        })
        .catch(() => {});
    }
  };

  const handlePickMedia = async () => {
    setErrorBanner(null);
    try {
      const res = await nativeHarnessPickMediaFiles();
      if (res.items.length > 0 || res.rejected.length > 0) {
        mergeStagedMedia(res.items, res.rejected);
      }
    } catch (err) {
      setErrorBanner(String(err));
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
  const harnessSeats = useMemo(
    () => deriveHarnessSeats(stack, catalogEndpoints),
    [stack, catalogEndpoints],
  );
  const slotCtxBySeat = useMemo(() => {
    const map: Record<string, number> = {};
    for (const s of seats) {
      if (s.slotCtx > 0) map[s.seatId] = s.slotCtx;
    }
    return map;
  }, [seats]);
  const activeHarnessSeat = useMemo(
    () => harnessSeats.find((s) => s.seatId === activeSeat?.seatId) ?? harnessSeats[0] ?? null,
    [harnessSeats, activeSeat?.seatId],
  );
  const brainUsage = useMemo<HarnessTokenUsage | undefined>(() => {
    const m = activeSession?.lastMetrics;
    if (!m) return undefined;
    return {
      lastInput: m.promptTokens,
      lastCached: m.cachedTokens,
      lastOutput: m.completionTokens,
      lastReasoning: m.reasoningTokens,
      totalTokens: m.promptTokens + m.completionTokens,
    };
  }, [activeSession?.lastMetrics]);
  const workerUsage = useMemo<HarnessTokenUsage | undefined>(() => {
    const withMetrics = subagentList
      .filter((s) => s.lastMetrics != null)
      .sort((a, b) => b.updatedAtMs - a.updatedAtMs);
    const m = withMetrics[0]?.lastMetrics;
    if (!m) return undefined;
    return {
      lastInput: m.promptTokens,
      lastCached: m.cachedTokens,
      lastOutput: m.completionTokens,
      lastReasoning: m.reasoningTokens,
      totalTokens: m.promptTokens + m.completionTokens,
    };
  }, [subagentList]);
  const visibleSessionMetas = useMemo(() => {
    if (pendingDeletes.length === 0) return sessionMetas;
    const hidden = new Set(pendingDeletes.map((d) => d.id));
    return sessionMetas.filter((m) => !hidden.has(m.id));
  }, [sessionMetas, pendingDeletes]);
  const allProjects = useMemo(() => {
    const map = new Map<string, string>();
    const add = (raw: string) => {
      const trimmed = raw.trim();
      if (!trimmed) return;
      const key = normalizeProjectKey(trimmed);
      if (!map.has(key)) map.set(key, trimmed);
    };
    for (const p of savedProjects) add(p);
    if (workspaceCwd) add(workspaceCwd);
    for (const m of visibleSessionMetas) add(m.cwd);
    return Array.from(map.values()).sort((a, b) =>
      shortProjectName(a).localeCompare(shortProjectName(b), undefined, { sensitivity: "base" }),
    );
  }, [savedProjects, workspaceCwd, visibleSessionMetas]);
  const activeMetrics = watchedSubagent?.lastMetrics ?? activeSession?.lastMetrics ?? null;
  const activeApproval = pendingApprovals.find((a) => a.sessionId === activeSessionId) ?? null;
  const activePlanApproval = activeSession?.pendingPlanApproval ?? null;
  const activeQuestion = activeSession?.pendingQuestion ?? null;
  const activeStepLimit = activeSession?.stepLimitReached ?? null;
  const planPhase = activeSession?.planPhase ?? "normal";
  const runningSubagentCount = useMemo(
    () => subagentList.filter((s) => s.status === "running" || s.status === "queued").length,
    [subagentList],
  );
  const runningTaskCount = useMemo(
    () => liveTasks.filter((t) => t.status === "running").length,
    [liveTasks],
  );
  const enabledScheduleCount = useMemo(
    () => schedules.filter((s) => s.enabled).length,
    [schedules],
  );
  const isRunning = activeSession?.status === "active";

  sidebarHandlersRef.current = {
    onCreateSession: () => void handleCreateSession(),
    onCreateSessionInProject: (cwd) => void handleCreateSessionInProject(cwd),
    onSelectSession: (id) => void handleSelectSession(id),
    onTogglePin: togglePin,
    onForkSession: (id) => void handleForkSession(id),
    onDeleteSession: (id) => void handleDeleteSession(id),
    onAddProject: () => void handleAddProject(),
    onSync: () => void refreshMetadata(),
  };
  stopSubagentRef.current = (id?: string) => void handleStopSubagent(id);

  const sidebarOnCreateSession = useCallback(
    () => sidebarHandlersRef.current.onCreateSession(),
    [],
  );
  const sidebarOnCreateSessionInProject = useCallback(
    (cwd: string) => sidebarHandlersRef.current.onCreateSessionInProject(cwd),
    [],
  );
  const sidebarOnSelectSession = useCallback(
    (id: string) => sidebarHandlersRef.current.onSelectSession(id),
    [],
  );
  const sidebarOnTogglePin = useCallback(
    (id: string) => sidebarHandlersRef.current.onTogglePin(id),
    [],
  );
  const sidebarOnForkSession = useCallback(
    (id: string) => sidebarHandlersRef.current.onForkSession(id),
    [],
  );
  const sidebarOnDeleteSession = useCallback(
    (id: string) => sidebarHandlersRef.current.onDeleteSession(id),
    [],
  );
  const sidebarOnAddProject = useCallback(() => sidebarHandlersRef.current.onAddProject(), []);
  const sidebarOnSync = useCallback(() => sidebarHandlersRef.current.onSync(), []);
  const handleStopSubagentCb = useCallback((id?: string) => stopSubagentRef.current(id), []);

  const policyMode = status?.policyMode ?? "ask";
  const policyBadgeClass =
    policyMode === "readonly"
      ? styles.policyRo
      : policyMode === "block"
        ? styles.policyBlock
        : policyMode === "allow"
          ? styles.policyAllow
          : styles.policyAsk;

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
        endpoints={catalogEndpoints}
        selectedSeatId={activeSeat?.seatId}
        visible={visible}
        threads={fusionThreads}
        activeThreadId={watchedSubagent ? watchedSubagent.agentId : activeSessionId}
        onWatchThread={handleWatchThread}
        onStopThread={handleStopSubagentCb}
      />

      <div
        className={`${styles.workspaceShell}${
          !sidebarOpen ? ` ${styles.workspaceShellNoSidebar}` : ""
        }${diffOpen ? ` ${styles.workspaceShellWithDiff}` : ""}`}
        style={{ ["--harness-sidebar-w" as string]: `${sidebarWidth}px` }}
      >
        {sidebarOpen && (
          <>
            <HarnessSidebar
              sessionMetas={visibleSessionMetas}
              activeSessionId={activeSessionId}
              pinnedIds={pinnedIds}
              savedProjects={savedProjects}
              viewPrefs={sidebarView}
              onChangeViewPrefs={updateSidebarView}
              onCreateSession={sidebarOnCreateSession}
              onCreateSessionInProject={sidebarOnCreateSessionInProject}
              onSelectSession={sidebarOnSelectSession}
              onTogglePin={sidebarOnTogglePin}
              onForkSession={sidebarOnForkSession}
              onDeleteSession={sidebarOnDeleteSession}
              onAddProject={sidebarOnAddProject}
              onRemoveProject={handleRemoveSavedProject}
              onSync={sidebarOnSync}
            />
            <div
              className={styles.sidebarResizer}
              role="separator"
              aria-orientation="vertical"
              title="Drag to resize sidebar"
              onMouseDown={(e) => {
                e.preventDefault();
                startSidebarResize(e.clientX);
              }}
            />
          </>
        )}

        <section
          className={styles.mainPane}
          style={{
            ["--harness-chat-size" as string]: `${chatFontSize}px`,
            ["--harness-chat-max-w" as string]: chatMaxWidthCss,
          }}
        >
          <header className={styles.topBar}>
            <div className={styles.topBarLeft}>
              <button
                type="button"
                className={styles.iconBtn}
                title={sidebarOpen ? "Collapse sidebar" : "Expand sidebar"}
                onClick={() => setSidebarOpen((v) => !v)}
              >
                ◧
              </button>
              <span className={styles.sessionHeading} title={activeSession?.title || "New conversation"}>
                {activeSession?.title || "New conversation"}
              </span>
              {planPhase !== "normal" && (
                <span
                  className={`${styles.phaseBadge} ${
                    planPhase === "planning" ? styles.phasePlanning : styles.phaseExecuting
                  }`}
                  data-native-plan-phase={planPhase}
                  title={
                    activeSession?.activeSeatId
                      ? `Active seat: ${activeSession.activeSeatId}`
                      : undefined
                  }
                >
                  {planPhase === "planning" ? "BRAIN · PLAN" : "WORKER · EXEC"}
                </span>
              )}
            </div>

            <div className={styles.topBarRight}>
              <div
                className={styles.policyGroup}
                title={`Security Policy: ${policyMode.toUpperCase()}`}
              >
                <span
                  className={`${styles.policyBadge} ${policyBadgeClass}`}
                  data-native-policy-badge={policyMode}
                  aria-hidden="true"
                />
                <select
                  className={styles.policySelect}
                  aria-label="Security Policy"
                  data-native-policy-select=""
                  value={policyMode}
                  onChange={(e) => void handlePolicyChange(e.target.value as NativePolicyMode)}
                >
                  <option value="readonly">Read-Only</option>
                  <option value="ask">Ask</option>
                  <option value="block">Block</option>
                  <option value="allow">Allow</option>
                </select>
              </div>

              <button
                type="button"
                className={`${styles.elevatedBtn} ${
                  status?.elevated ? styles.elevatedBtnActive : ""
                }`}
                data-native-elevated-toggle=""
                disabled={elevating || Boolean(status?.elevatedInherited)}
                title={
                  status?.elevatedInherited
                    ? "Blackwell Ops itself is running as Administrator"
                    : status?.elevated
                      ? "Admin worker active — click to drop back to Standard privileges"
                      : "Elevate win_diag_batch, win_maint, and exec_batch via gsudo (UAC)"
                }
                onClick={() => void handleToggleElevated()}
              >
                <svg
                  width="11"
                  height="11"
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="2.2"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                  aria-hidden="true"
                >
                  <path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z" />
                </svg>
                <span>{elevating ? "UAC…" : status?.elevated ? "ADMIN" : "STD"}</span>
              </button>

              {activeSession && subagentList.length > 0 && (
                <div ref={agentsRef} className={styles.popoverWrap}>
                  <button
                    type="button"
                    className={`${styles.topPillBtn} ${
                      runningSubagentCount > 0
                        ? styles.pillBtnActive
                        : watchedSubagent
                          ? styles.pillBtnAccent
                          : ""
                    }`}
                    data-native-agents-trigger=""
                    aria-expanded={agentsOpen}
                    title="View and switch between Root and session subagents"
                    onClick={() => setAgentsOpen((v) => !v)}
                  >
                    {runningSubagentCount > 0
                      ? `AGENTS ${runningSubagentCount}/${subagentList.length}`
                      : `AGENTS ${subagentList.length}`}
                  </button>
                  {agentsOpen && (
                    <div
                      className={styles.headerPopover}
                      data-native-agents-popover=""
                      role="dialog"
                      aria-label="Session agents"
                    >
                      <div className={styles.sidebarHeader}>
                        <span className={styles.sidebarTitle}>
                          AGENTS ({subagentList.length})
                        </span>
                        {runningSubagentCount > 0 && (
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
                      <div className={styles.popoverList}>
                        <button
                          type="button"
                          className={`${styles.agentRow} ${
                            watchedAgentId === "root" ? styles.agentRowActive : ""
                          }`}
                          onClick={() => {
                            setWatchedAgentId("root");
                            setAgentsOpen(false);
                          }}
                        >
                          <span
                            className={`${styles.agentDot} ${styles.agentDotOk}`}
                            aria-hidden="true"
                          />
                          <span className={styles.agentName}>Root (Brain)</span>
                          <span className={styles.agentBadge}>S0</span>
                        </button>
                        {subagentList.map((sub) => {
                          const dotTone =
                            sub.status === "running"
                              ? styles.agentDotRunning
                              : sub.status === "queued"
                                ? styles.agentDotQueued
                                : styles.agentDotDone;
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
                              onClick={() => {
                                setWatchedAgentId(sub.agentId);
                                setAgentsOpen(false);
                              }}
                              onKeyDown={(e) => {
                                if (e.key === "Enter" || e.key === " ") {
                                  e.preventDefault();
                                  setWatchedAgentId(sub.agentId);
                                  setAgentsOpen(false);
                                }
                              }}
                            >
                              <span
                                className={`${styles.agentDot} ${dotTone}`}
                                aria-hidden="true"
                              />
                              <span className={styles.agentName}>{sub.name}</span>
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
                    </div>
                  )}
                </div>
              )}

              {liveTasks.length > 0 && (
                <div ref={tasksRef} className={styles.popoverWrap}>
                  <button
                    type="button"
                    className={`${styles.topPillBtn} ${
                      runningTaskCount > 0 ? styles.pillBtnActive : ""
                    }`}
                    data-native-tasks-trigger=""
                    aria-expanded={tasksOpen}
                    onClick={() => setTasksOpen((v) => !v)}
                  >
                    TASKS {runningTaskCount}
                  </button>
                  {tasksOpen && (
                    <div
                      className={styles.headerPopover}
                      data-native-tasks-popover=""
                      role="dialog"
                      aria-label="Background tasks"
                    >
                      <div className={styles.sidebarHeader}>
                        <span className={styles.sidebarTitle}>
                          BACKGROUND TASKS ({liveTasks.length})
                        </span>
                        <button
                          type="button"
                          className={styles.miniBtn}
                          onClick={() => void refreshTasks(activeSessionId)}
                        >
                          REFRESH
                        </button>
                      </div>
                      <div className={styles.popoverList}>
                        {liveTasks.map((t) => (
                          <div key={t.taskId} className={styles.popoverRow}>
                            <div className={styles.popoverRowInfo}>
                              <span className={styles.popoverRowTitle} title={t.cmd}>
                                {t.cmd}
                              </span>
                              <span className={styles.popoverRowMeta}>
                                <span>{t.status.toUpperCase()}</span>
                                {t.isDaemon && <span className={styles.daemonTag}>DAEMON</span>}
                                <span>· {formatElapsedMs(t.elapsedMs)}</span>
                                {t.exitCode !== null && t.exitCode !== undefined && (
                                  <span>· exit {t.exitCode}</span>
                                )}
                              </span>
                            </div>
                            {t.status === "running" && (
                              <div className={styles.popoverRowActions}>
                                <button
                                  type="button"
                                  className={styles.stopAgentBtn}
                                  data-native-task-kill={t.taskId}
                                  onClick={() => void handleTaskKill(t.taskId)}
                                >
                                  KILL
                                </button>
                              </div>
                            )}
                          </div>
                        ))}
                      </div>
                    </div>
                  )}
                </div>
              )}

              <div ref={schedulesRef} className={styles.popoverWrap}>
                <button
                  type="button"
                  className={`${styles.topPillBtn} ${
                    enabledScheduleCount > 0 ? styles.pillBtnAccent : ""
                  }`}
                  data-native-schedules-trigger=""
                  aria-expanded={schedulesOpen}
                  onClick={() => setSchedulesOpen((v) => !v)}
                >
                  SCHED {enabledScheduleCount}
                </button>
                {schedulesOpen && (
                  <div
                    className={styles.headerPopover}
                    data-native-schedules-popover=""
                    role="dialog"
                    aria-label="Scheduled automations"
                  >
                    <div className={styles.sidebarHeader}>
                      <span className={styles.sidebarTitle}>
                        SCHEDULES ({enabledScheduleCount}/{schedules.length} ON)
                      </span>
                      <button
                        type="button"
                        className={styles.miniBtn}
                        onClick={() => void refreshSchedules()}
                      >
                        REFRESH
                      </button>
                    </div>
                    {schedulesError && (
                      <span className={styles.popoverError}>{schedulesError}</span>
                    )}
                    {schedules.length === 0 ? (
                      <div className={styles.popoverEmpty}>
                        No scheduled automations yet.
                      </div>
                    ) : (
                      <div className={styles.popoverList}>
                        {schedules.map((entry) => (
                          <div key={entry.id} className={styles.popoverRow}>
                            <div className={styles.popoverRowInfo}>
                              <span className={styles.popoverRowTitle} title={entry.prompt}>
                                {entry.name || entry.id}
                              </span>
                              <span className={styles.popoverRowMeta}>
                                <span>{formatScheduleSummary(entry)}</span>
                                <span>· {entry.policyMode.toUpperCase()}</span>
                                <span>
                                  · {entry.iterationsRun}
                                  {entry.maxIterations ? `/${entry.maxIterations}` : ""}
                                </span>
                              </span>
                              {entry.lastError && (
                                <span className={styles.popoverError}>{entry.lastError}</span>
                              )}
                            </div>
                            <div className={styles.popoverRowActions}>
                              <button
                                type="button"
                                className={`${styles.miniBtn} ${
                                  entry.enabled ? styles.toggleMiniActive : ""
                                }`}
                                data-native-schedule-toggle={entry.id}
                                onClick={() =>
                                  void handleToggleSchedule(entry.id, !entry.enabled)
                                }
                              >
                                {entry.enabled ? "ON" : "OFF"}
                              </button>
                              <button
                                type="button"
                                className={styles.stopAgentBtn}
                                data-native-schedule-delete={entry.id}
                                onClick={() => void handleDeleteSchedule(entry.id)}
                              >
                                DELETE
                              </button>
                            </div>
                          </div>
                        ))}
                      </div>
                    )}
                  </div>
                )}
              </div>

              <button
                type="button"
                className={`${styles.topPillBtn} ${
                  diffOpen || activeCheckpointFileCount > 0 ? styles.diffBtnActive : ""
                }`}
                data-native-diff-toggle=""
                onClick={() => setDiffOpen((v) => !v)}
                title="Toggle zero-git Checkpoints & Diffs inspector (/diff)"
              >
                Δ {activeCheckpointFileCount}
              </button>

              <NativeSettingsPopover
                status={status}
                thinkingBudget={thinkingBudget}
                onThinkingBudgetChange={setThinkingBudget}
                showThinking={showThinking}
                onToggleShowThinking={toggleShowThinking}
                chatFontSize={chatFontSize}
                onChatFontSizeChange={updateChatFontSize}
                onPolicyChange={(m) => void handlePolicyChange(m)}
                onSwarmModeChange={(m) => void handleSwarmModeChange(m)}
                onTogglePack={(k) => void handleTogglePack(k)}
                onToggleExternalReads={() => void handleToggleExternalReads()}
                onBraveKeyChanged={() => void refreshMetadata()}
                onCompactNow={() => void handleCompactNow()}
                onVerifyAudit={() => void handleVerifyAudit()}
                onShowBenchmark={() => void handleShowBenchmark()}
                hasActiveSession={Boolean(activeSessionId)}
                isRunning={isRunning}
                workspaceCwd={effectiveCwd}
                schedules={schedules}
                schedulesError={schedulesError}
                onRefreshSchedules={refreshSchedules}
                onToggleSchedule={(id, enabled) => void handleToggleSchedule(id, enabled)}
                onDeleteSchedule={(id) => void handleDeleteSchedule(id)}
                workspaceRoots={workspaceRoots}
                onWorkspaceRootsApplied={setWorkspaceRoots}
              />
            </div>
          </header>

          {dragActive && (
            <div className={styles.dropOverlay}>
              DROP IMAGES, VIDEOS, OR AUDIO TO ATTACH (RAW TO BLACKWELL ENGINE)
            </div>
          )}

          {errorBanner && (
            <div className={styles.bannerSlot}>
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
            </div>
          )}

          {infoBanner && (
            <div className={styles.bannerSlot}>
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
            </div>
          )}

          {pendingDeletes.length > 0 && (() => {
            const latest = pendingDeletes[pendingDeletes.length - 1];
            const extraCount = pendingDeletes.length - 1;
            return (
              <div className={styles.bannerSlot}>
                <div
                  className={styles.undoDeleteCard}
                  data-native-undo-delete=""
                  role="status"
                  aria-live="polite"
                >
                  <span className={styles.undoDeleteText}>
                    Deleted <strong>{latest.meta.title || latest.meta.id}</strong>
                    {extraCount > 0 ? ` (+${extraCount} more)` : ""}
                  </span>
                  <div className={styles.undoDeleteActions}>
                    <button
                      type="button"
                      className={styles.undoDeleteBtn}
                      data-native-undo-delete-btn=""
                      onClick={() => handleUndoDelete(latest.id)}
                    >
                      Undo
                    </button>
                    {extraCount > 0 && (
                      <button
                        type="button"
                        className={styles.miniBtn}
                        onClick={handleUndoAllDeletes}
                      >
                        Undo all
                      </button>
                    )}
                    <button
                      type="button"
                      className={styles.miniBtn}
                      title="Delete permanently now"
                      aria-label="Delete permanently now"
                      onClick={commitAllPendingDeletes}
                    >
                      ✕
                    </button>
                  </div>
                  <span
                    key={`${latest.id}-${pendingDeletes.length}`}
                    className={styles.undoDeleteBar}
                    aria-hidden="true"
                  />
                </div>
              </div>
            );
          })()}

          {watchedSubagent && (
            <div className={styles.watchBanner}>
              <span>
                Viewing subagent <strong>{watchedSubagent.name}</strong> ({watchedSubagent.role}
                {watchedSubagent.seatAlias ? ` · ${watchedSubagent.seatAlias}` : ""}
                {watchedSubagent.slotId !== null ? ` S${watchedSubagent.slotId}` : ""} ·{" "}
                {watchedSubagent.status.toUpperCase()})
              </span>
              <div className={styles.watchActions}>
                {(watchedSubagent.status === "running" ||
                  watchedSubagent.status === "queued") && (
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
                  ← Root
                </button>
              </div>
            </div>
          )}

          <div
            ref={timelineScrollRef}
            className={styles.timeline}
            onScroll={(e) => {
              const el = e.currentTarget;
              stickToBottomRef.current = el.scrollHeight - el.scrollTop - el.clientHeight < 64;
            }}
          >
            <div className={styles.timelineInner}>
              {!watchedSubagent && activeSession && activeSession.plan.length > 0 && (
                <details className={styles.planStrip} data-native-plan="" open>
                  <summary className={styles.planSummary}>
                    <span>
                      Plan ·{" "}
                      {activeSession.plan.filter((s) => s.status === "completed").length}/
                      {activeSession.plan.length} done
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

              {!activeSession || visibleEntries.length === 0 ? (
                <div className={styles.emptyState}>
                  <div className={styles.emptyEyebrow}>
                    <span>{workspaceCwd ? shortPath(workspaceCwd) : "BW Native"}</span>
                    {activeSeat && (
                      <span className={styles.emptySeatPill}>
                        {formatSeatOptionLabel(activeSeat)}
                      </span>
                    )}
                  </div>
                  <h2 className={styles.emptyTitle}>What should we build or inspect?</h2>
                  <p className={styles.emptySub}>
                    Local-first Rust runtime with sticky KV-cached slots, zero-git undo checkpoints,
                    and native Win32 tooling.
                  </p>
                  <div className={styles.starterGrid}>
                    <button
                      type="button"
                      className={styles.starterCard}
                      disabled={seats.length === 0}
                      onClick={() => void executeSlashCommand("/diag")}
                    >
                      <span className={styles.starterCmd}>/diag</span>
                      <span className={styles.starterTitle}>Win32 Host Triage</span>
                      <span className={styles.starterDesc}>Events, hardware, disks, services &amp; ports</span>
                    </button>
                    <button
                      type="button"
                      className={styles.starterCard}
                      onClick={() => setPlanModeArmed(true)}
                    >
                      <span className={styles.starterCmd}>/plan</span>
                      <span className={styles.starterTitle}>Plan Before Editing</span>
                      <span className={styles.starterDesc}>Read-only investigation with approval hand-off</span>
                    </button>
                    <button
                      type="button"
                      className={styles.starterCard}
                      disabled={seats.length === 0}
                      onClick={() => void executeSlashCommand("/gpu-triage")}
                    >
                      <span className={styles.starterCmd}>/gpu-triage</span>
                      <span className={styles.starterTitle}>GPU &amp; Driver Triage</span>
                      <span className={styles.starterDesc}>TDRs, WHEA errors, BSODs &amp; PE checks</span>
                    </button>
                    <button
                      type="button"
                      className={styles.starterCard}
                      onClick={() => setDiffOpen(true)}
                    >
                      <span className={styles.starterCmd}>/diff</span>
                      <span className={styles.starterTitle}>Checkpoints &amp; Diffs</span>
                      <span className={styles.starterDesc}>Inspect edits and undo turns without Git</span>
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
                        {entry.attachments && entry.attachments.length > 0 && (
                          <div className={styles.mediaStrip}>
                            {entry.attachments.map((att, idx) => (
                              <MediaAttachmentTile key={`${att.source}-${idx}`} attachment={att} />
                            ))}
                          </div>
                        )}
                      </div>
                    );
                  }
                  if (entry.kind === "assistant") {
                    if (!entry.text && (!showThinking || !entry.reasoning)) return null;
                    return (
                      <div key={entry.id} className={styles.assistantTurn}>
                        {showThinking && entry.reasoning && (
                          <details className={styles.thoughtDetails} open={entry.streaming}>
                            <summary className={styles.thoughtSummary}>
                              {entry.streaming ? "Thinking…" : "Thought process"}
                            </summary>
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
          </div>

          <div className={styles.composerOuter}>
            <div className={styles.composerInner}>
              {activeApproval && (
                <ApprovalBanner
                  req={activeApproval}
                  onRespond={(approved, applyToTurn) =>
                    void handleApproval(activeApproval, approved, applyToTurn)
                  }
                />
              )}

              {activePlanApproval && (
                <PlanReviewCard
                  req={activePlanApproval}
                  onRespond={(action, feedback) =>
                    void handlePlanApproval(activePlanApproval, action, feedback)
                  }
                />
              )}

              {activeQuestion && (
                <QuestionPromptCard
                  req={activeQuestion}
                  onSubmit={(answers) => void handleQuestionSubmit(activeQuestion, answers)}
                  onCancel={() => void handleQuestionCancel(activeQuestion)}
                />
              )}

              {!isRunning && activeStepLimit && (
                <div
                  className={`${styles.interactiveCard} ${styles.interactiveCardWarn} ${styles.interactiveCardInline}`}
                  data-native-step-limit=""
                >
                  <div className={styles.interactiveCardHeader}>
                    <span
                      className={`${styles.interactiveCardBadge} ${styles.interactiveCardBadgeWarn}`}
                    >
                      STEP LIMIT
                    </span>
                    <span className={styles.interactiveCardTitle}>
                      Reached {activeStepLimit.steps}/{activeStepLimit.maxSteps} steps.
                    </span>
                  </div>
                  <button
                    type="button"
                    className={`${styles.actionBtn} ${styles.solidPrimaryBtn}`}
                    data-native-continue=""
                    onClick={() => void handleContinueStepLimit()}
                  >
                    CONTINUE
                  </button>
                </div>
              )}

              <div className={styles.composerAnchor}>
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

                <div className={styles.composerShell}>
                  <div className={styles.composerContextBar}>
                    <div className={styles.composerContextLeft}>
                      <span className={styles.composerEnvTag}>
                        {status?.elevated ? "Admin" : "Local"}
                      </span>
                      <div ref={projectMenuRef} className={styles.popoverWrap}>
                        <button
                          type="button"
                          className={`${styles.composerProjectBtn} ${
                            projectMenuOpen ? styles.composerProjectBtnOpen : ""
                          }`}
                          aria-expanded={projectMenuOpen}
                          title={workspaceCwd || "Choose project folder"}
                          onClick={() => setProjectMenuOpen((v) => !v)}
                        >
                          <svg
                            width="12"
                            height="12"
                            viewBox="0 0 24 24"
                            fill="none"
                            stroke="currentColor"
                            strokeWidth="2"
                            strokeLinecap="round"
                            strokeLinejoin="round"
                            aria-hidden="true"
                          >
                            <path d="M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z" />
                          </svg>
                          <span className={styles.composerProjectName}>
                            {workspaceCwd ? shortPath(workspaceCwd) : "No Project"}
                          </span>
                          <span className={styles.composerProjectCaret} aria-hidden="true">
                            ▾
                          </span>
                        </button>
                        {projectMenuOpen && (
                          <div className={styles.projectMenu} role="menu" aria-label="Select project">
                            <div className={styles.projectMenuList}>
                              {allProjects.map((proj) => {
                                const isCurrent =
                                  workspaceCwd &&
                                  normalizeProjectKey(proj) === normalizeProjectKey(workspaceCwd);
                                return (
                                  <button
                                    key={proj}
                                    type="button"
                                    role="menuitem"
                                    className={`${styles.projectMenuItem} ${
                                      isCurrent ? styles.projectMenuItemActive : ""
                                    }`}
                                    title={proj}
                                    onClick={() => handleSelectProject(proj)}
                                  >
                                    <span className={styles.projectMenuName}>
                                      {shortProjectName(proj)}
                                    </span>
                                    {isCurrent && (
                                      <span className={styles.projectMenuCheck} aria-hidden="true">
                                        ✓
                                      </span>
                                    )}
                                  </button>
                                );
                              })}
                            </div>
                            <button
                              type="button"
                              className={styles.projectMenuAdd}
                              onClick={() => void handleAddProject()}
                            >
                              + Open folder…
                            </button>
                          </div>
                        )}
                      </div>
                    </div>
                    <div className={styles.widthSegGroup} role="group" aria-label="Conversation width">
                      {(
                        [
                          ["narrow", "Narrow"],
                          ["default", "Default"],
                          ["wide", "Wide"],
                          ["fill", "Fill"],
                        ] as const
                      ).map(([mode, label]) => (
                        <button
                          key={mode}
                          type="button"
                          className={`${styles.widthSegBtn} ${
                            chatWidth === mode ? styles.widthSegBtnActive : ""
                          }`}
                          onClick={() => updateChatWidth(mode)}
                        >
                          {label}
                        </button>
                      ))}
                    </div>
                    <span className={styles.composerContextMeta}>
                      {workspaceRoots.length > 1
                        ? `Local Workspace · +${workspaceRoots.length - 1} roots`
                        : "Local Workspace"}
                    </span>
                  </div>
                  <div className={styles.composerCard}>
                  {attachedMedia.length > 0 && (
                    <div className={styles.composerMediaTray}>
                      <div className={styles.mediaStrip}>
                        {attachedMedia.map((item) => (
                          <MediaAttachmentTile
                            key={item.id}
                            attachment={item}
                            previewDataUrl={item.previewDataUrl}
                            onRemove={() =>
                              setAttachedMedia((prev) => prev.filter((m) => m.id !== item.id))
                            }
                          />
                        ))}
                        {capableMediaSeats.length > 0 &&
                          !capableMediaSeats.some((s) => s.seatId === activeSeat?.seatId) && (
                            <span className={styles.mediaSeatPick}>
                              <span>{hasAttachedVideo ? "VIDEO SEAT:" : "VISION SEAT:"}</span>
                              <select
                                className={styles.composerSelect}
                                aria-label="Media seat"
                                value={mediaSeatId}
                                onChange={(e) => setMediaSeatId(e.target.value)}
                              >
                                {capableMediaSeats.map((s) => (
                                  <option key={s.seatId} value={s.seatId}>
                                    {s.alias} · :{s.port}
                                    {seatCapsLabel(s)}
                                  </option>
                                ))}
                              </select>
                            </span>
                          )}
                      </div>
                    </div>
                  )}

                  {attachedMedia.length > 0 && capableMediaSeats.length === 0 && (
                    <div className={styles.mediaWarn}>
                      <span>
                        {hasAttachedVideo && visionSeats.length > 0
                          ? ffmpegReady
                            ? "Portable FFmpeg is installed — restart the vision engine seat in OPS so llama-server enables video."
                            : "Portable FFmpeg (35 MB) is required for llama-server NVDEC video ingest."
                          : "VISION is disabled on running engines — enable VISION (mmproj) on a seat in OPS to send media."}
                      </span>
                      {hasAttachedVideo && visionSeats.length > 0 && !ffmpegReady && (
                        <button
                          type="button"
                          className={`${styles.actionBtn} ${styles.solidPrimaryBtn}`}
                          disabled={startingFfmpeg || Boolean(ffmpegTask)}
                          onClick={() => void handleInstallFfmpeg()}
                        >
                          {ffmpegTask
                            ? ffmpegTask.status === "scanning"
                              ? "EXTRACTING…"
                              : `DOWNLOADING…${ffmpegPct !== null ? ` ${ffmpegPct}%` : ""}`
                            : startingFfmpeg
                              ? "STARTING…"
                              : "INSTALL FFMPEG"}
                        </button>
                      )}
                    </div>
                  )}

                  {attachedMedia.length > 0 &&
                    hasAttachedAudio &&
                    effectiveSendSeat &&
                    !effectiveSendSeat.audio && (
                      <div className={styles.mediaWarn} data-native-audio-warn="">
                        <span>
                          Selected seat ({effectiveSendSeat.alias}) has audio input disabled — audio
                          will be sent as metadata only.
                        </span>
                      </div>
                    )}

                  <textarea
                    className={styles.composerInput}
                    data-native-prompt=""
                    placeholder={
                      seats.length === 0
                        ? "Launch a llama-server engine first…"
                        : isRunning
                          ? "Steer mid-turn (injected at next tool boundary)… Enter to steer"
                          : "Ask anything… / for commands, @ for files, paste or drop media"
                    }
                    value={draft}
                    onChange={(e) => setDraft(e.target.value)}
                    onKeyDown={handleComposerKeyDown}
                    onPaste={(e) => void handlePaste(e)}
                  />

                  <div className={styles.composerToolbar}>
                    <div className={styles.composerToolLeft}>
                      {!isRunning && (
                        <button
                          type="button"
                          className={styles.composerChipBtn}
                          onClick={() => void handlePickMedia()}
                          title="Attach raw images, videos, or audio"
                        >
                          +
                        </button>
                      )}

                      <button
                        type="button"
                        className={`${styles.composerChipBtn} ${
                          planModeArmed ? styles.composerPlanActive : ""
                        }`}
                        data-native-plan-armed={planModeArmed ? "" : undefined}
                        title={
                          planModeArmed
                            ? "Plan Mode armed — click to turn off"
                            : "Arm read-only Plan Mode for next turn (/plan)"
                        }
                        onClick={() => setPlanModeArmed((v) => !v)}
                      >
                        {planModeArmed ? "Plan ×" : "Plan"}
                      </button>

                      <select
                        className={styles.composerSelect}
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
                              {formatSeatOptionLabel(s)}
                            </option>
                          ))
                        )}
                      </select>

                      {activeSeat && activeSeat.reasoningLevels.length > 0 && (
                        <select
                          className={styles.composerSelect}
                          aria-label="Reasoning Effort"
                          value={reasoningEffort}
                          onChange={(e) => setReasoningEffort(e.target.value)}
                        >
                          {activeSeat.reasoningLevels.map((lvl) => (
                            <option key={lvl} value={lvl}>
                              {lvl}
                            </option>
                          ))}
                        </select>
                      )}

                      {activeSeat && (activeSeat.vision || activeSeat.video || activeSeat.audio) && (
                        <span
                          className={styles.capStrip}
                          title={`Active seat capabilities (${activeSeat.alias})`}
                        >
                          {activeSeat.vision && (
                            <span className={`${styles.capBadge} ${styles.capBadgeOn}`}>VIS</span>
                          )}
                          {activeSeat.video && (
                            <span className={`${styles.capBadge} ${styles.capBadgeVideoOn}`}>
                              VID
                            </span>
                          )}
                          {activeSeat.audio && (
                            <span className={`${styles.capBadge} ${styles.capBadgeAudioOn}`}>
                              AUD
                            </span>
                          )}
                        </span>
                      )}
                    </div>

                    <div className={styles.composerToolRight}>
                      {thinkingBudget !== null && (
                        <span className={styles.composerHintText}>
                          {thinkingBudget === 0 ? "Think off" : `${thinkingBudget} tok`}
                        </span>
                      )}

                      {activeMetrics &&
                        (activeMetrics.decodeTps || activeMetrics.slotId !== null) && (
                          <span
                            className={styles.metricsPill}
                            title="Last turn throughput and engine slot"
                          >
                            {activeMetrics.decodeTps
                              ? `${activeMetrics.decodeTps.toFixed(0)} t/s`
                              : ""}
                            {activeMetrics.decodeTps &&
                            activeMetrics.slotId !== null &&
                            activeMetrics.slotId !== undefined
                              ? " · "
                              : ""}
                            {activeMetrics.slotId !== null && activeMetrics.slotId !== undefined
                              ? `S${activeMetrics.slotId}`
                              : ""}
                          </span>
                        )}

                      <div data-native-metrics="">
                        <HarnessCtxGauge
                          seats={harnessSeats}
                          slotCtxBySeat={slotCtxBySeat}
                          activeSeat={activeHarnessSeat}
                          brainUsage={brainUsage}
                          workerUsage={workerUsage}
                          decodeTps={activeMetrics?.decodeTps}
                          promptTps={activeMetrics?.promptTps}
                          slotId={activeMetrics?.slotId}
                          elapsedMs={activeMetrics?.elapsedMs}
                          busy={isRunning}
                          onCompact={activeSessionId ? () => void handleCompactNow() : undefined}
                        />
                      </div>

                      {isRunning ? (
                        <>
                          <button
                            type="button"
                            className={`${styles.actionBtn} ${styles.steerBtn}`}
                            data-native-steer=""
                            disabled={!draft.trim()}
                            onClick={() => void handleSteer()}
                          >
                            Steer
                          </button>
                          <button
                            type="button"
                            className={`${styles.actionBtn} ${styles.dangerBtn}`}
                            data-native-cancel=""
                            onClick={() => void handleHardCancel()}
                          >
                            Stop
                          </button>
                        </>
                      ) : (
                        <button
                          type="button"
                          className={`${styles.actionBtn} ${styles.solidPrimaryBtn}`}
                          data-native-send=""
                          disabled={
                            (!draft.trim() && attachedMedia.length === 0) ||
                            (attachedMedia.length > 0 && capableMediaSeats.length === 0) ||
                            seats.length === 0
                          }
                          onClick={() => void handleSend()}
                        >
                          Send
                        </button>
                      )}
                    </div>
                  </div>
                  </div>
                </div>
              </div>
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
