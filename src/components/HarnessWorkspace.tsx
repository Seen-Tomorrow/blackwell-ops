import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { isDevBuild } from "../lib/build";
import { loadCatalogEndpoints, type EndpointSet } from "../lib/catalogQuickAccess";
import { EVENTS } from "../lib/events";
import { deriveHarnessSeats } from "../lib/harnessBinding";
import { setHarnessRunning } from "../lib/harnessRunningStore";
import {
  applyHarnessRpcEvent,
  formatRelativeAge,
  harnessInstall,
  harnessListSeats,
  harnessRespondApproval,
  harnessStartServer,
  harnessStatus,
  harnessStopServer,
  harnessSetMcpConfig,
  harnessSetDeleteGuard,
  harnessSetSwarmMode,
  harnessDevRestartMcp,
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
  type HarnessSwarmMode,
  type HarnessThreadState,
} from "../lib/harnessClient";
import {
  KEYS,
  readJsonStorage,
  readStorage,
  subscribeStorage,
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

function FolderIcon({ size = 13 }: { size?: number }) {
  return (
    <svg
      className="harness-folder-icon"
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z" />
    </svg>
  );
}

type SlashCommandDef = {
  id: string;
  label: string;
  desc: string;
  kind: "action" | "prompt";
  promptPrefix?: string;
};

const SLASH_COMMANDS: SlashCommandDef[] = [
  { id: "compact", label: "/compact", desc: "Compact conversation history to free up context window", kind: "action" },
  { id: "new", label: "/new", desc: "Start a fresh conversation in the current workspace", kind: "action" },
  { id: "fork", label: "/fork", desc: "Fork the current conversation into a new thread", kind: "action" },
  { id: "admin", label: "/admin", desc: "Toggle Administrator elevation (gsudo UAC)", kind: "action" },
  { id: "plan", label: "/plan", desc: "Plan step-by-step before executing changes", kind: "prompt", promptPrefix: "Create a concise step-by-step plan before making any edits: " },
  { id: "swarm", label: "/swarm", desc: "Fan out work in parallel across WORKER slots", kind: "prompt", promptPrefix: "Fan out this task in parallel using spawn_agent (agent_type: worker, fork_turns: none): " },
  { id: "triage", label: "/triage", desc: "Run Windows PC/Server health triage (events, hw, disks, ports)", kind: "prompt", promptPrefix: "Run a Windows health triage using win_events, win_hw_tree (problems_only: true), win_disk_health, and win_services_ports, and summarize any issues." },
  { id: "gpu-triage", label: "/gpu-triage", desc: "Triage GPU TDRs, driver crashes, WHEA errors, and BSODs", kind: "prompt", promptPrefix: "Run the win-gpu-bsod-triage playbook: check win_events (System, Critical/Error/Warning for nvlddmkm, Display, WHEA-Logger, BugCheck) and win_hw_tree (Display + problems_only). " },
  { id: "storage-triage", label: "/storage-triage", desc: "Triage NVMe/SATA/USB disk health, SMART wear, and storage errors", kind: "prompt", promptPrefix: "Run the win-storage-usb-triage playbook: check win_disk_health, win_events (disk/stornvme/ntfs/USBXHCI), and win_hw_tree (problems_only: true). " },
  { id: "net-triage", label: "/net-triage", desc: "Triage NIC link state, DNS/TCP latency, ports, and firewall rules", kind: "prompt", promptPrefix: "Run the win-network-triage playbook: check win_net_adapters, win_net_diag, win_services_ports, and win_firewall_rules. " },
];

function formatApprovalHuman(req: HarnessApprovalPrompt): {
  headline: string;
  badge: string;
  targets: string[];
  rawCmd: string | null;
  isRecycle: boolean;
} {
  const params = req.params ?? {};
  const guardReason = typeof params.guardReason === "string" ? params.guardReason : null;
  const meta = params._meta as Record<string, unknown> | undefined;
  const toolName = typeof meta?.tool_name === "string" ? meta.tool_name : "";
  const isRecycle = req.method === "mcpServer/elicitation/request" && toolName === "win_recycle";

  if (isRecycle) {
    const tp = meta?.tool_params as Record<string, unknown> | undefined;
    const targets: string[] = [];
    if (typeof tp?.path === "string" && tp.path.trim()) targets.push(tp.path.trim());
    if (Array.isArray(tp?.paths)) {
      for (const p of tp.paths) {
        if (typeof p === "string" && p.trim()) targets.push(p.trim());
      }
    }
    const count = targets.length || 1;
    return {
      headline:
        count === 1
          ? "Agent wants to move 1 item to the Recycle Bin (recoverable)"
          : `Agent wants to move ${count.toLocaleString()} items to the Recycle Bin (recoverable)`,
      badge: "RECYCLE BIN",
      targets,
      rawCmd: null,
      isRecycle: true,
    };
  }

  const raw = typeof params.command === "string" ? params.command : req.summary;
  // Strip outer pwsh/powershell -Command wrapper for readable inspection.
  let cleanCmd = raw
    .replace(/^"?[^"\s]*(?:pwsh|powershell)(?:\.exe)?"?\s+(?:-\w+\s+)*-Command\s+/i, "")
    .trim();
  if (
    (cleanCmd.startsWith("'") && cleanCmd.endsWith("'")) ||
    (cleanCmd.startsWith('"') && cleanCmd.endsWith('"'))
  ) {
    cleanCmd = cleanCmd.slice(1, -1);
  }
  cleanCmd = cleanCmd.replace(/;\s+/g, ";\n");

  // Extract unique Windows drive paths mentioned in the command for quick human context.
  const pathMatches = raw.match(/[A-Za-z]:\\[^\s'";|&)]+/g) ?? [];
  const targets = Array.from(
    new Set(
      pathMatches
        .map((p) => p.replace(/\\\\/g, "\\"))
        .filter((p) => !/\\powershell\\7\\pwsh\.exe$/i.test(p) && !/\\windowspowershell\\/i.test(p)),
    ),
  );

  const r = (guardReason ?? "").toLowerCase();
  let headline = "Agent wants to run a protected command";
  if (r.includes("file delete") || r.includes("rm/unlink") || r.includes("directory delete")) {
    headline = "Agent wants to permanently delete files (cannot be undone)";
  } else if (r.includes("registry")) {
    headline = "Agent wants to delete Windows Registry entries";
  } else if (r.includes("disk")) {
    headline = "Agent wants to modify disks or partitions";
  } else if (r.includes("service") || r.includes("boot")) {
    headline = "Agent wants to delete a Windows service or system entry";
  } else if (r.includes("firewall")) {
    headline = "Agent wants to delete a firewall or network rule";
  } else if (r.includes("git")) {
    headline = "Agent wants to run a destructive Git command";
  } else if (r.includes("file deletion patch")) {
    headline = "Agent wants to delete a workspace file";
  }

  return {
    headline,
    badge: guardReason ? `DELETE GUARD · ${guardReason}` : "APPROVAL REQUIRED",
    targets,
    rawCmd: cleanCmd || raw,
    isRecycle: false,
  };
}

function ApprovalCard({
  req,
  onRespond,
}: {
  req: HarnessApprovalPrompt;
  onRespond: (approved: boolean, applyToTurn?: boolean) => void;
}) {
  const [showRaw, setShowRaw] = useState(false);
  const info = formatApprovalHuman(req);

  return (
    <div className="harness-approval-bar">
      <div className="harness-approval-bar__info">
        <span className="harness-approval-bar__guard type-tiny">{info.badge}</span>
        <span className="harness-approval-bar__headline">{info.headline}</span>
        {info.targets.length > 0 && (
          <div className="harness-approval-bar__targets type-tiny">
            {info.targets.slice(0, 6).map((t, i) => (
              <span key={i} className="harness-approval-bar__target" title={t}>
                {t}
              </span>
            ))}
            {info.targets.length > 6 && (
              <span className="harness-approval-bar__more">
                +{info.targets.length - 6} more
              </span>
            )}
          </div>
        )}
        {info.rawCmd && (
          <div className="harness-approval-bar__raw-wrap">
            <button
              type="button"
              className="harness-approval-bar__raw-toggle type-tiny"
              onClick={() => setShowRaw((v) => !v)}
            >
              {showRaw ? "▾ Hide command" : "▸ Show command"}
            </button>
            {showRaw && (
              <pre className="harness-approval-bar__raw type-tiny">{info.rawCmd}</pre>
            )}
          </div>
        )}
      </div>
      <div className="harness-approval-bar__actions">
        <div className="harness-topbar__group">
          <button
            type="button"
            className="harness-btn harness-btn--primary"
            onClick={() => onRespond(true, false)}
          >
            Approve
          </button>
          <button
            type="button"
            className="harness-btn harness-btn--danger"
            onClick={() => onRespond(false, false)}
          >
            Decline
          </button>
        </div>
        {info.isRecycle && (
          <div className="harness-topbar__group">
            <button
              type="button"
              className="harness-ghost-btn type-tiny"
              title="Approve this and all remaining Recycle Bin calls in this turn"
              onClick={() => onRespond(true, true)}
            >
              Approve all
            </button>
            <button
              type="button"
              className="harness-ghost-btn type-tiny"
              title="Decline this and all remaining Recycle Bin calls in this turn"
              onClick={() => onRespond(false, true)}
            >
              Decline all
            </button>
          </div>
        )}
      </div>
    </div>
  );
}

export default function HarnessWorkspace({ stack, visible = true }: Props) {
  const [catalogEndpoints, setCatalogEndpoints] = useState<EndpointSet>(loadCatalogEndpoints);
  useEffect(() => {
    const sync = () => setCatalogEndpoints(loadCatalogEndpoints());
    window.addEventListener(EVENTS.catalogEndpointsChanged, sync);
    const unsubStorage = subscribeStorage(KEYS.catalogQuickAccess, sync);
    return () => {
      window.removeEventListener(EVENTS.catalogEndpointsChanged, sync);
      unsubStorage();
    };
  }, []);
  const seats = useMemo(
    () => deriveHarnessSeats(stack, catalogEndpoints),
    [stack, catalogEndpoints],
  );
  // Per-slot windows come from the backend probe (same value Codex gets in
  // models.json); the stack only knows the engine total.
  const seatSignature = seats
    .map((s) => `${s.seatId}:${s.port}:${s.status}:${s.nCtx ?? 0}:${s.parallel ?? 1}`)
    .join("|");
  const [slotCtxBySeat, setSlotCtxBySeat] = useState<Record<string, number>>({});
  const [status, setStatus] = useState<HarnessStatus | null>(null);
  useEffect(() => {
    if (status) setHarnessRunning(Boolean(status.running));
  }, [status?.running]);

  useEffect(() => {
    let cancelled = false;
    void harnessListSeats()
      .then((targets) => {
        if (cancelled) return;
        const next: Record<string, number> = {};
        for (const t of targets) {
          if (t.slotCtx && t.slotCtx > 0) next[t.seatId] = t.slotCtx;
        }
        setSlotCtxBySeat(next);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [seatSignature, status?.running]);
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  busyRef.current = busy;
  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);
  const userStoppedRef = useRef(false);
  const autoStartFailedRef = useRef(false);
  const autoStartingRef = useRef(false);
  const [prefsSynced, setPrefsSynced] = useState(false);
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
  const [deleteGuard, setDeleteGuard] = useState<"readonly" | "ask" | "block" | "allow">(() => {
    const saved = readStorage(KEYS.harnessDeleteGuard);
    return saved === "readonly" || saved === "block" || saved === "allow" ? saved : "ask";
  });
  const [swarmMode, setSwarmMode] = useState<HarnessSwarmMode>(() => {
    const saved = readStorage(KEYS.harnessSwarmMode);
    return saved === "tiered" || saved === "brain_first" ? saved : "worker_pool";
  });
  const swarmModeRef = useRef<HarnessSwarmMode>(swarmMode);
  swarmModeRef.current = swarmMode;
  const [swarmMenuOpen, setSwarmMenuOpen] = useState<boolean>(false);
  const [showThinking, setShowThinking] = useState<boolean>(
    () => readStorage(KEYS.harnessShowThinking) !== "0",
  );
  const [mcpFs, setMcpFs] = useState<boolean>(
    () => readStorage(KEYS.harnessMcpFs) !== "0",
  );
  const [mcpWin, setMcpWin] = useState<boolean>(
    () => readStorage(KEYS.harnessMcpWin) !== "0",
  );
  const [mcpNet, setMcpNet] = useState<boolean>(
    () => readStorage(KEYS.harnessMcpNet) !== "0",
  );
  const [mcpWeb, setMcpWeb] = useState<boolean>(
    () => readStorage(KEYS.harnessMcpWeb) !== "0",
  );
  const [braveApiKeyInput, setBraveApiKeyInput] = useState<string>("");
  const [toolsMenuOpen, setToolsMenuOpen] = useState<boolean>(false);
  const [sidebarWidth, setSidebarWidth] = useState<number>(() => {
    const saved = Number(readStorage(KEYS.harnessSidebarWidth));
    return Number.isFinite(saved) && saved >= 200 && saved <= 440 ? saved : 264;
  });
  const [chatFontSize, setChatFontSize] = useState<number>(() => {
    const saved = Number(readStorage(KEYS.harnessChatFontSize));
    return Number.isFinite(saved) && saved >= 11 && saved <= 20 ? saved : 14;
  });
  const updateChatFontSize = (next: number) => {
    const clamped = Math.max(11, Math.min(20, next));
    setChatFontSize(clamped);
    writeStorage(KEYS.harnessChatFontSize, String(clamped));
  };
  const [collapsedProjects, setCollapsedProjects] = useState<Record<string, boolean>>({});
  const [slashIndex, setSlashIndex] = useState<number>(0);
  const resizingRef = useRef<{ startX: number; startW: number } | null>(null);

  useEffect(() => {
    let rafId = 0;
    let pendingWidth: number | null = null;
    const onMove = (e: MouseEvent) => {
      if (!resizingRef.current) return;
      pendingWidth = Math.max(
        200,
        Math.min(440, resizingRef.current.startW + (e.clientX - resizingRef.current.startX)),
      );
      if (rafId) return;
      rafId = requestAnimationFrame(() => {
        rafId = 0;
        if (pendingWidth !== null) {
          const next = pendingWidth;
          pendingWidth = null;
          setSidebarWidth((prev) => (prev === next ? prev : next));
        }
      });
    };
    const onUp = () => {
      if (!resizingRef.current) return;
      resizingRef.current = null;
      if (rafId) {
        cancelAnimationFrame(rafId);
        rafId = 0;
      }
      const committed = pendingWidth;
      pendingWidth = null;
      document.body.style.userSelect = "";
      document.body.style.cursor = "";
      setSidebarWidth((w) => {
        const finalW = committed ?? w;
        writeStorage(KEYS.harnessSidebarWidth, String(finalW));
        return finalW;
      });
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
    return () => {
      if (rafId) cancelAnimationFrame(rafId);
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
  }, []);

  useEffect(() => {
    let active = true;
    void Promise.allSettled([
      harnessSetMcpConfig(mcpFs, mcpWin, mcpNet, mcpWeb),
      harnessSetDeleteGuard(deleteGuard),
      harnessSetSwarmMode(swarmMode),
    ]).finally(() => {
      if (active) setPrefsSynced(true);
    });
    return () => {
      active = false;
    };
  }, []); // sync initial persisted MCP toggles, Delete Guard & Swarm Mode on mount before autostart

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
  const brainSeat = useMemo(() => seats.find((s) => s.role === "brain") ?? null, [seats]);
  const workerSeat = useMemo(() => seats.find((s) => s.role === "worker") ?? null, [seats]);
  const brainParallel = Math.max(1, brainSeat?.parallel ?? 1);
  const brainSpecSlots = Math.max(0, brainParallel - 1);
  const workerParallel = workerSeat ? Math.max(1, workerSeat.parallel ?? 1) : 0;
  const swarmPoolSummary = useMemo(() => {
    if (brainSeat && workerSeat) {
      if (swarmMode === "worker_pool") {
        return `BRAIN ${brainParallel} (root) · WORKER ${workerParallel}`;
      }
      return brainSpecSlots > 0
        ? `BRAIN 1 root + ${brainSpecSlots} spec · WORKER ${workerParallel}`
        : `BRAIN 1 (root only) · WORKER ${workerParallel}`;
    }
    if (brainSeat) {
      return brainSpecSlots > 0
        ? `BRAIN 1 root + ${brainSpecSlots} spec · no WORKER`
        : "BRAIN 1 slot · no WORKER";
    }
    if (workerSeat) {
      return `WORKER ${workerParallel} slot${workerParallel === 1 ? "" : "s"}`;
    }
    return "No live engines";
  }, [brainSeat, workerSeat, brainParallel, brainSpecSlots, workerParallel, swarmMode]);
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

  useTauriListen<HarnessStatus>("harness-status-changed", (st) => {
    setStatus(st);
  });

  useTauriListen<{ running?: boolean }>("harness-running", (payload) => {
    if (payload?.running === false) {
      autoStartFailedRef.current = true;
      void refreshStatus();
    }
  });

  useEffect(() => {
    if (!visible) {
      autoStartFailedRef.current = false;
      return;
    }
    if (
      !prefsSynced ||
      !status?.installed ||
      status.running ||
      busyRef.current ||
      userStoppedRef.current ||
      autoStartFailedRef.current ||
      autoStartingRef.current
    ) {
      return;
    }
    autoStartingRef.current = true;
    setBusy(true);
    setError(null);
    void harnessStartServer(false, swarmModeRef.current)
      .then((st) => {
        if (mountedRef.current) setStatus(st);
      })
      .catch((e) => {
        autoStartFailedRef.current = true;
        if (mountedRef.current) setError(String(e));
      })
      .finally(() => {
        autoStartingRef.current = false;
        if (mountedRef.current) setBusy(false);
      });
  }, [visible, prefsSynced, status?.installed, status?.running]);

  useTauriListen<HarnessRpcEvent>("harness-rpc-event", (payload) => {
    if (payload.kind === "request" && payload.requestId) {
      setApprovals((prevApprovals) => {
        const next = applyHarnessRpcEvent({}, prevApprovals, payload);
        return next.approvals;
      });
      return;
    }
    setThreads((prev) => applyHarnessRpcEvent(prev, [], payload).threads);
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
    const wasElevated = Boolean(status?.elevated);
    autoStartFailedRef.current = false;
    setBusy(true);
    setError(null);
    try {
      let st = await harnessInstall();
      if (!wasElevated && !userStoppedRef.current) {
        st = await harnessStartServer(false, swarmModeRef.current);
      }
      setStatus(st);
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
    userStoppedRef.current = false;
    autoStartFailedRef.current = false;
    setBusy(true);
    setError(null);
    try {
      setStatus(await harnessStartServer(false, swarmMode));
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleStop = async () => {
    userStoppedRef.current = true;
    setBusy(true);
    setError(null);
    try {
      setStatus(await harnessStopServer());
      setApprovals([]);
      setThreads((prev) => {
        const next: Record<string, HarnessThreadState> = {};
        for (const [id, t] of Object.entries(prev)) {
          next[id] = { ...t, loaded: false, items: [] };
        }
        return next;
      });
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleRestartApply = async () => {
    userStoppedRef.current = false;
    autoStartFailedRef.current = false;
    setBusy(true);
    setError(null);
    try {
      const st = await harnessStartServer(Boolean(status?.elevated), swarmMode, true);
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

  const handleToggleElevated = async () => {
    if (!status?.installed || busy) return;
    userStoppedRef.current = false;
    autoStartFailedRef.current = false;
    const nextElevated = !status.elevated;
    setBusy(true);
    setError(null);
    try {
      const st = await harnessStartServer(nextElevated, swarmMode);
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

  const slashQuery = useMemo(() => {
    if (!prompt.startsWith("/") || prompt.includes("\n") || prompt.includes(" ")) return null;
    return prompt.slice(1).toLowerCase();
  }, [prompt]);

  const filteredSlashCommands = useMemo(() => {
    if (slashQuery === null) return [];
    return SLASH_COMMANDS.filter(
      (c) => c.id.includes(slashQuery) || c.desc.toLowerCase().includes(slashQuery),
    );
  }, [slashQuery]);

  useEffect(() => {
    setSlashIndex(0);
  }, [slashQuery]);

  const runSlashCommand = async (cmd: SlashCommandDef) => {
    if (cmd.kind === "prompt") {
      if (cmd.id === "swarm") {
        const prefix =
          swarmMode === "tiered"
            ? "Fan out this task using spawn_agent (agent_type: worker for parallel subtasks, agent_type: specialist for complex reasoning/review, fork_turns: none): "
            : swarmMode === "brain_first"
              ? "Fan out this task using spawn_agent (agent_type: specialist for coding/reasoning, agent_type: explorer for searches, fork_turns: none): "
              : cmd.promptPrefix ?? "";
        setPrompt(prefix);
        return;
      }
      setPrompt(cmd.promptPrefix ?? "");
      return;
    }
    setPrompt("");
    if (cmd.id === "new") {
      setActiveThreadId(null);
    } else if (cmd.id === "compact") {
      if (activeThreadId) void handleCompact();
    } else if (cmd.id === "admin") {
      void handleToggleElevated();
    } else if (cmd.id === "fork") {
      if (!activeThreadId) return;
      setBusy(true);
      setError(null);
      try {
        const res = await harnessThreadFork({ threadId: activeThreadId, cwd: cwd || undefined });
        const forkedId = String(
          (res.thread as Record<string, unknown> | undefined)?.id ?? res.threadId ?? "",
        );
        await handleRefreshThreads();
        if (forkedId) setActiveThreadId(forkedId);
      } catch (e) {
        setError(String(e));
      } finally {
        setBusy(false);
      }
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
        userStoppedRef.current = false;
        autoStartFailedRef.current = false;
        setBusy(true);
        const started = await harnessStartServer(false, swarmMode);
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
          approvalPolicy: "on-request",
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
    if (!activeThread) return;
    try {
      // Unblock any pending approval/elicitation prompts for this thread first,
      // otherwise Codex remains blocked waiting for the JSON-RPC response.
      const pendingForThread = approvals.filter(
        (a) => !a.threadId || a.threadId === activeThread.id,
      );
      if (pendingForThread.length > 0) {
        setApprovals((prev) =>
          prev.filter((a) => a.threadId && a.threadId !== activeThread.id),
        );
        for (const req of pendingForThread) {
          const decision =
            req.method === "mcpServer/elicitation/request"
              ? { action: "decline" }
              : { decision: "decline" };
          await harnessRespondApproval({ requestId: req.requestId, decision }).catch(() => {});
        }
      }
      if (activeThread.activeTurnId) {
        await harnessTurnInterrupt({
          threadId: activeThread.id,
          turnId: activeThread.activeTurnId,
        });
      }
    } catch (e) {
      setError(String(e));
    }
  };

  const handleApproval = async (
    req: HarnessApprovalPrompt,
    approved: boolean,
    applyToTurn = false,
  ) => {
    setApprovals((prev) => prev.filter((a) => a.requestId !== req.requestId));
    try {
      const decision =
        req.method === "mcpServer/elicitation/request"
          ? { action: approved ? "accept" : "decline" }
          : { decision: approved ? "accept" : "decline" };
      const turnId =
        typeof req.params?.turnId === "string" ? req.params.turnId : undefined;
      await harnessRespondApproval({
        requestId: req.requestId,
        decision,
        turnId,
        applyToTurn,
      });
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
      <HarnessFusionStrip
        stack={stack}
        endpoints={catalogEndpoints}
        selectedSeatId={selectedSeatId}
        visible={visible}
        threads={threads}
        activeThreadId={activeThreadId}
        onWatchThread={(t) => void handleOpenSplit(t)}
      />

      <div className="harness-topbar">
        <div className="harness-topbar__left">
          <button
            type="button"
            className="harness-icon-btn"
            title={sidebarOpen ? "Collapse sidebar" : "Expand sidebar"}
            onClick={() => setSidebarOpen((v) => !v)}
          >
            ◧
          </button>
          <div className="harness-sidebar__brand">
            <span className={`harness-dot ${status?.running ? "harness-dot--live" : ""}`} />
            <span className="harness-sidebar__title">Codex</span>
            {status?.elevated && <span className="harness-admin-badge">ADMIN</span>}
          </div>
          <span className="harness-topbar__sep" />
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
          {status?.installed &&
            status.pinnedVersion &&
            status.installedVersion !== status.pinnedVersion && (
              <button
                type="button"
                className="harness-ghost-btn harness-ghost-btn--warn"
                disabled={busy}
                title={`Update codex-app-server (${status.installedVersion ?? "unknown"} → ${status.pinnedVersion})`}
                onClick={handleInstall}
              >
                {busy ? "Updating..." : "Update"}
              </button>
            )}
          {status?.running && status.configStale && (
            <button
              type="button"
              className="harness-ghost-btn harness-ghost-btn--warn"
              disabled={busy}
              title="Restart Codex to apply updated seats/config"
              onClick={() => void handleRestartApply()}
            >
              ↻ Apply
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
        </div>

        <div className="harness-topbar__right">
          {cwd && (
            <span className="harness-topbar__cwd type-tiny" title={cwd}>
              <FolderIcon size={12} />
              <span>{cwd}</span>
            </span>
          )}
          <div className="harness-font-ctrl" title="Main chat text size (independent of app Alt+Scroll)">
            <button
              type="button"
              className="harness-icon-btn"
              disabled={chatFontSize <= 11}
              title="Smaller chat text"
              onClick={() => updateChatFontSize(chatFontSize - 1)}
            >
              A−
            </button>
            <button
              type="button"
              className="harness-font-ctrl__val type-tiny"
              title="Reset chat text size to 14px"
              onClick={() => updateChatFontSize(14)}
            >
              {chatFontSize}
            </button>
            <button
              type="button"
              className="harness-icon-btn"
              disabled={chatFontSize >= 20}
              title="Larger chat text"
              onClick={() => updateChatFontSize(chatFontSize + 1)}
            >
              A+
            </button>
          </div>
          {isDevBuild() && status?.installed && (
            <>
              <button
                type="button"
                className="harness-ghost-btn"
                title={
                  status?.devMcpRunning
                    ? `DEV: Rebuild & restart mcp_dev sidecar (${status.devMcpElevated ? "Admin" : "Standard"})`
                    : "DEV: Build & start hot-reload mcp_dev sidecar (:17777)"
                }
                disabled={busy}
                onClick={() => {
                  setBusy(true);
                  setError(null);
                  void harnessDevRestartMcp()
                    .then((st) => setStatus(st))
                    .catch((e) => setError(String(e)))
                    .finally(() => setBusy(false));
                }}
              >
                {status?.devMcpRunning ? "MCP● ↻" : "MCP ↻"}
              </button>
              <button
                type="button"
                className="harness-ghost-btn"
                title="DEV: Uninstall Codex binary"
                disabled={busy}
                onClick={handleUninstall}
              >
                Uninstall
              </button>
            </>
          )}
        </div>
      </div>

      <div className="harness-shell">
        {sidebarOpen && (
          <>
          <aside className="harness-sidebar" style={{ width: `${sidebarWidth}px` }}>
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
              className="harness-new-chat-btn"
              onClick={() => setActiveThreadId(null)}
            >
              <span className="harness-new-chat-btn__plus">+</span>
              <span>New Conversation</span>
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
                          <FolderIcon size={11} />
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
                {projectGroups.map((group) => {
                  const groupKey = normCwd(group.cwd);
                  const isCollapsed = Boolean(collapsedProjects[groupKey]);
                  const isActiveProject = normCwd(cwd) === groupKey;
                  return (
                  <div key={group.cwd} className="harness-project-group">
                    <div
                      className={`harness-project-head ${
                        isActiveProject ? "harness-project-head--active" : ""
                      }`}
                    >
                      <button
                        type="button"
                        className="harness-project-head__btn"
                        title={group.cwd}
                        onClick={() => {
                          selectWorkspace(group.cwd);
                          if (group.threads.length > 0) {
                            setCollapsedProjects((prev) => ({
                              ...prev,
                              [groupKey]: !prev[groupKey],
                            }));
                          }
                        }}
                      >
                        <span className="harness-project-head__chev">
                          {group.threads.length > 0 ? (isCollapsed ? "▸" : "▾") : "·"}
                        </span>
                        <FolderIcon size={13} />
                        <span className="harness-nav-label">{group.label}</span>
                        {group.threads.length > 0 && (
                          <span className="harness-project-head__count">{group.threads.length}</span>
                        )}
                      </button>
                      <button
                        type="button"
                        className="harness-icon-btn harness-project-head__new"
                        title={`New conversation in ${group.label}`}
                        onClick={(e) => {
                          e.stopPropagation();
                          selectWorkspace(group.cwd);
                          setActiveThreadId(null);
                        }}
                      >
                        +
                      </button>
                    </div>

                    {!isCollapsed && group.threads.length > 0 && (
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
                  );
                })}
              </div>
            </div>
          </aside>
          <div
            className="harness-resizer"
            role="separator"
            aria-orientation="vertical"
            title="Drag to resize sidebar"
            onMouseDown={(e) => {
              e.preventDefault();
              resizingRef.current = { startX: e.clientX, startW: sidebarWidth };
              document.body.style.userSelect = "none";
              document.body.style.cursor = "col-resize";
            }}
          />
          </>
        )}

        <section
          className="harness-canvas"
          style={{ ["--harness-chat-size" as string]: `${chatFontSize}px` }}
        >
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
            <ApprovalCard
              key={req.requestId}
              req={req}
              onRespond={(approved, applyToTurn) =>
                void handleApproval(req, approved, Boolean(applyToTurn))
              }
            />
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
                className={`harness-cap-pill${
                  deleteGuard === "readonly"
                    ? " harness-cap-pill--guard-readonly"
                    : deleteGuard === "block"
                      ? " harness-cap-pill--guard-block"
                      : deleteGuard === "allow"
                        ? " harness-cap-pill--guard-allow"
                        : ""
                }`}
                title={
                  deleteGuard === "readonly"
                    ? "Guard: READ-ONLY — read-only MCP tools (triage/search/read) run freely; all shell executions and file writes are hard-blocked. Click to cycle."
                    : deleteGuard === "ask"
                      ? `Guard: ASK — safe commands auto-run; destructive/delete commands ask before running (declining locks retries for the turn). Rules: ${status?.deleteGuardRulesPath ?? "config/harness-delete-guard.json"}. Click to cycle.`
                      : deleteGuard === "block"
                        ? "Guard: BLOCK — safe commands auto-run; destructive/delete commands are hard-blocked. Click to cycle."
                        : "Guard: ALLOW (YOLO) — all commands auto-run without confirmation (tamper protection stays active). Click to cycle."
                }
                onClick={() => {
                  const next: "readonly" | "ask" | "block" | "allow" =
                    deleteGuard === "readonly"
                      ? "ask"
                      : deleteGuard === "ask"
                        ? "block"
                        : deleteGuard === "block"
                          ? "allow"
                          : "readonly";
                  setDeleteGuard(next);
                  writeStorage(KEYS.harnessDeleteGuard, next);
                  void harnessSetDeleteGuard(next).then(setStatus).catch(() => {});
                }}
              >
                <span>
                  {deleteGuard === "readonly"
                    ? "Guard: Read-Only"
                    : deleteGuard === "ask"
                      ? "Guard: Ask"
                      : deleteGuard === "block"
                        ? "Guard: Block"
                        : "Guard: Allow"}
                </span>
              </button>

              <div className="harness-tools-wrap">
                <button
                  type="button"
                  className={`harness-cap-pill${swarmMenuOpen ? " harness-cap-pill--active" : ""}`}
                  title={`Swarm routing: ${
                    swarmMode === "worker_pool"
                      ? "Workers Only"
                      : swarmMode === "tiered"
                        ? "Tiered (Root + Specialist + Workers)"
                        : "Brain First"
                  } · ${swarmPoolSummary}`}
                  onClick={() => {
                    setSwarmMenuOpen((v) => !v);
                    setToolsMenuOpen(false);
                  }}
                >
                  <span>
                    {swarmMode === "worker_pool"
                      ? "Swarm: Workers"
                      : swarmMode === "tiered"
                        ? "Swarm: Tiered"
                        : "Swarm: Brain"}
                  </span>
                  <span className="harness-caret">▾</span>
                </button>
                {swarmMenuOpen && (
                  <div className="harness-tools-popover">
                    <div className="harness-tools-popover__title type-tiny">SWARM ROUTING MODE</div>
                    <div className="harness-swarm-pool-summary type-tiny">
                      Live pool: {swarmPoolSummary}
                    </div>
                    {(
                      [
                        {
                          id: "worker_pool" as const,
                          title: "Workers Only",
                          desc: "All subagents route to WORKER pool; BRAIN stays 100% dedicated to the root orchestrator.",
                        },
                        {
                          id: "tiered" as const,
                          title: "Tiered (Root + Spec + Workers)",
                          desc: "Default/worker/explorer → WORKER; explicit specialist → BRAIN (reserves 1 slot for root).",
                        },
                        {
                          id: "brain_first" as const,
                          title: "Brain First",
                          desc: "Default/specialist → BRAIN (reserves 1 slot for root); explorer/worker → WORKER if live.",
                        },
                      ] as const
                    ).map((opt) => (
                      <label key={opt.id} className="harness-tools-row">
                        <input
                          type="radio"
                          name="harness-swarm-mode"
                          checked={swarmMode === opt.id}
                          onChange={() => {
                            setSwarmMode(opt.id);
                            writeStorage(KEYS.harnessSwarmMode, opt.id);
                            void harnessSetSwarmMode(opt.id).then(setStatus).catch(() => {});
                            setSwarmMenuOpen(false);
                          }}
                        />
                        <span className="harness-tools-row__text">
                          <strong>{opt.title}</strong>
                          <span className="type-tiny">{opt.desc}</span>
                        </span>
                      </label>
                    ))}
                    {swarmMode === "tiered" && brainSeat && brainParallel <= 1 && (
                      <div className="harness-swarm-warn type-tiny">
                        BRAIN has 1 slot — specialists auto-route to WORKER until BRAIN runs with --parallel 2+ (reserves S1 for root).
                      </div>
                    )}
                    {swarmMode === "brain_first" && brainSeat && brainParallel <= 1 && (
                      <div className="harness-swarm-warn type-tiny">
                        BRAIN has 1 slot — subagents serialize on slot 0. Use --parallel 2–4 to keep slot 0 reserved for root.
                      </div>
                    )}
                    <div className="harness-tools-popover__hint type-tiny">
                      Active immediately in Seat Router; Codex reloads config automatically when idle.
                    </div>
                  </div>
                )}
              </div>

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

              <div className="harness-tools-wrap">
                <button
                  type="button"
                  className={`harness-cap-pill${toolsMenuOpen ? " harness-cap-pill--active" : ""}`}
                  title="Configure built-in MCP toolsets (Filesystem & Windows Servicing)"
                  onClick={() => {
                    setToolsMenuOpen((v) => !v);
                    setSwarmMenuOpen(false);
                  }}
                >
                  <span>⚙ Tools</span>
                </button>
                {toolsMenuOpen && (
                  <div className="harness-tools-popover">
                    <div className="harness-tools-popover__title type-tiny">HARNESS MCP TOOLS</div>
                    <label className="harness-tools-row">
                      <input
                        type="checkbox"
                        checked={mcpFs}
                        onChange={(e) => {
                          const next = e.target.checked;
                          setMcpFs(next);
                          writeStorage(KEYS.harnessMcpFs, next ? "1" : "0");
                          void harnessSetMcpConfig(next, mcpWin, mcpNet, mcpWeb).then(setStatus).catch(() => {});
                        }}
                      />
                      <span className="harness-tools-row__text">
                        <strong>Filesystem</strong>
                        <span className="type-tiny">read_file · grep_search · find_files · code_outline · fs_batch</span>
                      </span>
                    </label>
                    <label className="harness-tools-row">
                      <input
                        type="checkbox"
                        checked={mcpWin}
                        onChange={(e) => {
                          const next = e.target.checked;
                          setMcpWin(next);
                          writeStorage(KEYS.harnessMcpWin, next ? "1" : "0");
                          void harnessSetMcpConfig(mcpFs, next, mcpNet, mcpWeb).then(setStatus).catch(() => {});
                        }}
                      />
                      <span className="harness-tools-row__text">
                        <strong>Windows Servicing</strong>
                        <span className="type-tiny">win_run_batch · win_events · win_hw_tree · win_services_ports · win_who_locks · win_pe · win_reg · win_disk</span>
                      </span>
                    </label>
                    <label className="harness-tools-row">
                      <input
                        type="checkbox"
                        checked={mcpNet}
                        onChange={(e) => {
                          const next = e.target.checked;
                          setMcpNet(next);
                          writeStorage(KEYS.harnessMcpNet, next ? "1" : "0");
                          void harnessSetMcpConfig(mcpFs, mcpWin, next, mcpWeb).then(setStatus).catch(() => {});
                        }}
                      />
                      <span className="harness-tools-row__text">
                        <strong>Network Servicing</strong>
                        <span className="type-tiny">win_net_adapters · win_net_diag · win_firewall_rules</span>
                      </span>
                    </label>
                    <label className="harness-tools-row">
                      <input
                        type="checkbox"
                        checked={mcpWeb}
                        onChange={(e) => {
                          const next = e.target.checked;
                          setMcpWeb(next);
                          writeStorage(KEYS.harnessMcpWeb, next ? "1" : "0");
                          void harnessSetMcpConfig(mcpFs, mcpWin, mcpNet, next).then(setStatus).catch(() => {});
                        }}
                      />
                      <span className="harness-tools-row__text">
                        <strong>Web Search &amp; Fetch</strong>
                        <span className="type-tiny">web_search (+ fetch_top) · web_fetch (smart digest + RAM cache)</span>
                      </span>
                    </label>
                    {mcpWeb && (
                      <div className="harness-tools-key-row flex items-center gap-1">
                        <input
                          type="password"
                          className="harness-project-input"
                          placeholder={
                            status?.braveKeyConfigured
                              ? "Brave key saved in OS Credential Manager"
                              : "Brave Search API key (BSA...)"
                          }
                          value={braveApiKeyInput}
                          onChange={(e) => setBraveApiKeyInput(e.target.value)}
                        />
                        <button
                          type="button"
                          className="harness-mini-btn"
                          disabled={!braveApiKeyInput.trim()}
                          onClick={() => {
                            const val = braveApiKeyInput.trim();
                            if (!val) return;
                            void invoke("set_app_secret", { key: "brave_api_key", value: val })
                              .then(() => {
                                setBraveApiKeyInput("");
                                return harnessSetMcpConfig(mcpFs, mcpWin, mcpNet, mcpWeb);
                              })
                              .then(setStatus)
                              .catch(() => {});
                          }}
                        >
                          SAVE
                        </button>
                        {status?.braveKeyConfigured && (
                          <button
                            type="button"
                            className="harness-mini-btn"
                            onClick={() => {
                              void invoke("delete_app_secret", { key: "brave_api_key" })
                                .then(() => harnessSetMcpConfig(mcpFs, mcpWin, mcpNet, mcpWeb))
                                .then(setStatus)
                                .catch(() => {});
                            }}
                          >
                            CLEAR
                          </button>
                        )}
                      </div>
                    )}
                    <div className="harness-tools-popover__hint type-tiny">
                      Active immediately on /mcp; Codex refreshes its tool list automatically when idle.
                    </div>
                  </div>
                )}
              </div>

              <HarnessCtxGauge
                seats={seats}
                slotCtxBySeat={slotCtxBySeat}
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
              {filteredSlashCommands.length > 0 && (
                <div className="harness-slash-menu" role="listbox" aria-label="Slash commands">
                  {filteredSlashCommands.map((cmd, idx) => (
                    <button
                      key={cmd.id}
                      type="button"
                      role="option"
                      aria-selected={idx === slashIndex}
                      className={`harness-slash-item${idx === slashIndex ? " harness-slash-item--active" : ""}`}
                      onMouseEnter={() => setSlashIndex(idx)}
                      onMouseDown={(e) => {
                        e.preventDefault();
                        void runSlashCommand(cmd);
                      }}
                    >
                      <span className="harness-slash-item__cmd">{cmd.label}</span>
                      <span className="harness-slash-item__desc type-tiny">{cmd.desc}</span>
                    </button>
                  ))}
                </div>
              )}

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
                  if (filteredSlashCommands.length > 0) {
                    if (e.key === "ArrowDown") {
                      e.preventDefault();
                      setSlashIndex((i) => (i + 1) % filteredSlashCommands.length);
                      return;
                    }
                    if (e.key === "ArrowUp") {
                      e.preventDefault();
                      setSlashIndex((i) =>
                        (i - 1 + filteredSlashCommands.length) % filteredSlashCommands.length,
                      );
                      return;
                    }
                    if ((e.key === "Enter" && !e.shiftKey) || e.key === "Tab") {
                      e.preventDefault();
                      const chosen = filteredSlashCommands[slashIndex] ?? filteredSlashCommands[0];
                      if (chosen) void runSlashCommand(chosen);
                      return;
                    }
                    if (e.key === "Escape") {
                      e.preventDefault();
                      setPrompt("");
                      return;
                    }
                  }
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
