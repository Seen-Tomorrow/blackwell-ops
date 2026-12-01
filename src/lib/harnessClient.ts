import { invoke } from "@tauri-apps/api/core";

export type HarnessStatus = {
  installed: boolean;
  installedVersion: string | null;
  pinnedVersion: string;
  running: boolean;
  routerPort: number | null;
  pid: number | null;
  elevated: boolean;
  mcpFs?: boolean;
  mcpWin?: boolean;
  mcpNet?: boolean;
  mcpWeb?: boolean;
  devMcpRunning?: boolean;
  devMcpElevated?: boolean;
  deleteGuard?: "readonly" | "ask" | "block" | "allow";
  deleteGuardRulesPath?: string;
};

export type HarnessSeatTarget = {
  seatId: string;
  alias: string;
  port: number;
  upstreamModel: string;
  role: string;
  slotIdx: number;
};

export type HarnessRpcEvent = {
  kind: "notification" | "request";
  requestId?: string;
  method: string;
  params: Record<string, unknown>;
};

export type HarnessTimelineItem = {
  id: string;
  type:
    | "userMessage"
    | "agentMessage"
    | "reasoning"
    | "commandExecution"
    | "fileChange"
    | "subAgentActivity"
    | "other";
  text: string;
  images?: string[];
  command?: string;
  output?: string;
  status?: string;
  filePath?: string;
  diff?: string;
  agentThreadId?: string;
  agentPath?: string;
  agentModel?: string;
  guardFlag?: {
    action: "blocked" | "prompted";
    reason: string;
  };
};

export type HarnessInstallProgress = {
  stage: "downloading" | "extracting" | "done" | "error";
  downloadedBytes?: number;
  totalBytes?: number | null;
  percent?: number | null;
  message?: string;
};

export type HarnessThreadState = {
  id: string;
  title?: string;
  cwd: string;
  seatId: string;
  status: "idle" | "active";
  activeTurnId: string | null;
  items: HarnessTimelineItem[];
  totalTokens?: number;
  tokenUsage?: {
    lastInput: number;
    lastCached: number;
    lastOutput: number;
    lastReasoning: number;
    totalTokens: number;
  };
  parentThreadId?: string | null;
  agentNickname?: string | null;
  agentRole?: string | null;
  updatedAt?: number;
  loaded?: boolean;
  lastError?: string | null;
  compacting?: boolean;
  compactedAt?: number;
};

export type HarnessApprovalPrompt = {
  requestId: string;
  threadId: string;
  method: string;
  summary: string;
  params: Record<string, unknown>;
};

export const harnessStatus = () => invoke<HarnessStatus>("harness_status");
export const harnessInstall = () => invoke<HarnessStatus>("harness_install");
export const harnessUninstall = () => invoke<HarnessStatus>("harness_uninstall");
export const harnessStartServer = (elevated = false) =>
  invoke<HarnessStatus>("harness_start_server", { elevated });
export const harnessStopServer = () => invoke<HarnessStatus>("harness_stop_server");
export const harnessSetMcpConfig = (
  mcpFs: boolean,
  mcpWin: boolean,
  mcpNet = true,
  mcpWeb = true,
  braveApiKey?: string,
) =>
  invoke<HarnessStatus>("harness_set_mcp_config", {
    mcpFs,
    mcpWin,
    mcpNet,
    mcpWeb,
    braveApiKey: braveApiKey ?? "",
  });
export const harnessDevRestartMcp = () =>
  invoke<HarnessStatus>("harness_dev_restart_mcp");
export const harnessSetDeleteGuard = (mode: "readonly" | "ask" | "block" | "allow") =>
  invoke<HarnessStatus>("harness_set_delete_guard", { mode });
export const harnessListSeats = () => invoke<HarnessSeatTarget[]>("harness_list_seats");

export const openWorkspaceFolderDialog = () =>
  invoke<string | null>("open_folder_dialog", { title: "Select workspace folder" });

export const harnessThreadStart = (args: {
  cwd: string;
  seatId: string;
  sandbox?: string;
  approvalPolicy?: string;
}) => invoke<Record<string, unknown>>("harness_thread_start", args);

export const harnessThreadFork = (args: { threadId: string; cwd?: string }) =>
  invoke<Record<string, unknown>>("harness_thread_fork", args);

export const harnessThreadList = () => invoke<Record<string, unknown>>("harness_thread_list");

export const harnessThreadResume = (threadId: string) =>
  invoke<Record<string, unknown>>("harness_thread_resume", { threadId });

export const harnessThreadArchive = (threadId: string) =>
  invoke<Record<string, unknown>>("harness_thread_archive", { threadId });

export const harnessThreadCompact = (threadId: string) =>
  invoke<Record<string, unknown>>("harness_thread_compact", { threadId });

export const harnessTurnStart = (args: {
  threadId: string;
  prompt: string;
  seatId?: string;
  effort?: string;
  images?: string[];
}) => invoke<Record<string, unknown>>("harness_turn_start", args);

export const harnessTurnSteer = (args: {
  threadId: string;
  turnId: string;
  prompt: string;
}) => invoke<Record<string, unknown>>("harness_turn_steer", args);

export const harnessTurnInterrupt = (args: { threadId: string; turnId: string }) =>
  invoke<Record<string, unknown>>("harness_turn_interrupt", args);

export const harnessRespondApproval = (args: {
  requestId: string;
  decision: Record<string, unknown>;
  turnId?: string;
  applyToTurn?: boolean;
}) => invoke<void>("harness_respond_approval", args);

function extractArrayText(val: unknown): string {
  if (!Array.isArray(val)) return "";
  return val
    .map((part) => {
      if (typeof part === "string") return part;
      if (part && typeof part === "object" && typeof (part as Record<string, unknown>).text === "string") {
        return (part as Record<string, unknown>).text as string;
      }
      return "";
    })
    .join("");
}

function extractItemText(item: Record<string, unknown>): string {
  if (typeof item.text === "string" && item.text) return item.text;
  for (const key of ["content", "raw_content", "rawContent", "summary", "summary_text"] as const) {
    const t = extractArrayText(item[key]);
    if (t) return t;
  }
  return "";
}

function extractItemImages(item: Record<string, unknown>): string[] | undefined {
  if (!Array.isArray(item.content)) return undefined;
  const urls = item.content
    .map((part) => {
      if (!part || typeof part !== "object") return null;
      const p = part as Record<string, unknown>;
      if (p.type === "image" && typeof p.url === "string" && p.url.trim()) {
        return p.url;
      }
      return null;
    })
    .filter((u): u is string => Boolean(u));
  return urls.length > 0 ? urls : undefined;
}

function extractMcpToolCall(item: Record<string, unknown>): {
  command: string;
  output?: string;
} {
  const server = typeof item.server === "string" && item.server ? item.server : "";
  const tool =
    typeof item.tool === "string" && item.tool
      ? item.tool
      : typeof item.name === "string" && item.name
        ? item.name
        : "mcp";
  const base = server ? `${server}.${tool}` : tool;
  let argHint = "";
  if (item.arguments && typeof item.arguments === "object") {
    const a = item.arguments as Record<string, unknown>;
    if (Array.isArray(a.paths) && a.paths.length > 0) {
      const first = typeof a.paths[0] === "string" ? a.paths[0] : "";
      argHint =
        a.paths.length === 1
          ? ` · ${first}`
          : ` · ${a.paths.length} items (${first}, ...)`;
    } else {
      const pick =
        a.path ?? a.query ?? a.url ?? a.host ?? a.pattern ?? a.key ?? a.log ?? a.filter;
      if (typeof pick === "string" && pick.trim()) {
        argHint = ` · ${pick.trim()}`;
      }
    }
  }
  const command = `${base}${argHint}`;

  let output: string | undefined;
  const result = item.result;
  if (typeof result === "string" && result) {
    output = result;
  } else if (result && typeof result === "object") {
    const r = result as Record<string, unknown>;
    const text = extractArrayText(r.content);
    if (text) {
      output = text;
    } else if (typeof r.text === "string" && r.text) {
      output = r.text;
    }
  }
  if (!output && item.error) {
    if (typeof item.error === "string") {
      output = item.error;
    } else if (typeof item.error === "object") {
      const errObj = item.error as Record<string, unknown>;
      output =
        typeof errObj.message === "string" ? errObj.message : JSON.stringify(item.error);
    }
  }
  return { command, output };
}

function upsertItem(
  items: HarnessTimelineItem[],
  next: HarnessTimelineItem,
): HarnessTimelineItem[] {
  const idx = items.findIndex((i) => i.id === next.id);
  if (idx === -1) return [...items, next];
  const copy = items.slice();
  copy[idx] = { ...copy[idx], ...next };
  return copy;
}

export function applyHarnessRpcEvent(
  threads: Record<string, HarnessThreadState>,
  approvals: HarnessApprovalPrompt[],
  event: HarnessRpcEvent,
): { threads: Record<string, HarnessThreadState>; approvals: HarnessApprovalPrompt[] } {
  const params = event.params ?? {};
  const threadId = typeof params.threadId === "string" ? params.threadId : "";

  if (event.kind === "request" && event.requestId) {
    let summary = "";
    if (typeof params.command === "string" && params.command.trim()) {
      summary = params.command;
    } else if (event.method === "mcpServer/elicitation/request") {
      const meta = params._meta as Record<string, unknown> | undefined;
      const toolName = typeof meta?.tool_name === "string" ? meta.tool_name : "MCP tool";
      const display = Array.isArray(meta?.tool_params_display)
        ? (meta.tool_params_display as Record<string, unknown>[])
            .map((p) => {
              const k = typeof p.display_name === "string" ? p.display_name : String(p.name ?? "");
              const v = typeof p.value === "string" ? p.value : JSON.stringify(p.value ?? "");
              return k ? `${k}: ${v}` : v;
            })
            .filter(Boolean)
            .join(" · ")
        : "";
      const fallbackMsg = typeof params.message === "string" ? params.message : "";
      summary = display ? `${toolName} — ${display}` : fallbackMsg || toolName;
    } else if (typeof params.message === "string" && params.message.trim()) {
      summary = params.message;
    } else if (typeof params.reason === "string" && params.reason.trim()) {
      summary = params.reason;
    } else {
      summary = event.method;
    }
    const alreadyQueued = approvals.some((a) => a.requestId === event.requestId);
    return {
      threads,
      approvals: alreadyQueued
        ? approvals
        : [
            ...approvals,
            {
              requestId: event.requestId,
              threadId,
              method: event.method,
              summary,
              params,
            },
          ],
    };
  }

  if (event.method === "thread/started") {
    const t = params.thread as Record<string, unknown> | undefined;
    const tid = typeof t?.id === "string" ? t.id : "";
    if (tid && !threads[tid]) {
      const parentThreadId =
        typeof t?.parentThreadId === "string" ? t.parentThreadId : null;
      const agentNickname =
        typeof t?.agentNickname === "string" ? t.agentNickname : null;
      const agentRole = typeof t?.agentRole === "string" ? t.agentRole : null;
      const tCwd = typeof t?.cwd === "string" && t.cwd.trim() ? t.cwd : ".";
      const tModel =
        typeof t?.model === "string" && t.model.trim()
          ? t.model
          : parentThreadId
            ? "seat:worker"
            : "default";
      const label = agentNickname || agentRole || undefined;
      return {
        threads: {
          ...threads,
          [tid]: {
            id: tid,
            title: label ? `${label} subagent` : undefined,
            cwd: tCwd,
            seatId: tModel,
            status: "active",
            activeTurnId: null,
            items: [],
            parentThreadId,
            agentNickname,
            agentRole,
            updatedAt: Math.floor(Date.now() / 1000),
            loaded: true,
          },
        },
        approvals,
      };
    }
    return { threads, approvals };
  }

  if (!threadId || !threads[threadId]) {
    return { threads, approvals };
  }

  const cur = threads[threadId];
  let updated: HarnessThreadState = cur;
  const nowSec = Math.floor(Date.now() / 1000);

  switch (event.method) {
    case "thread/status/changed": {
      const st = (params.status as Record<string, unknown> | undefined)?.type;
      updated = { ...cur, status: st === "active" ? "active" : "idle" };
      break;
    }
    case "turn/started": {
      const turn = params.turn as Record<string, unknown> | undefined;
      const turnId = typeof turn?.id === "string" ? turn.id : cur.activeTurnId;
      updated = {
        ...cur,
        status: "active",
        activeTurnId: turnId ?? null,
        updatedAt: nowSec,
        lastError: null,
        compactedAt: undefined,
      };
      break;
    }
    case "turn/completed": {
      const turn = params.turn as Record<string, unknown> | undefined;
      const errObj = turn?.error as Record<string, unknown> | undefined;
      const errMsg =
        typeof errObj?.message === "string"
          ? errObj.message
          : turn?.error
            ? String(turn.error)
            : cur.lastError;
      updated = {
        ...cur,
        status: "idle",
        activeTurnId: null,
        updatedAt: nowSec,
        lastError: errMsg ?? null,
      };
      break;
    }
    case "error": {
      const errObj = params.error as Record<string, unknown> | undefined;
      const errMsg =
        typeof errObj?.message === "string"
          ? errObj.message
          : typeof params.message === "string"
            ? params.message
            : "Harness error";
      const willRetry = params.willRetry === true;
      updated = {
        ...cur,
        lastError: errMsg,
        status: willRetry ? cur.status : "idle",
        activeTurnId: willRetry ? cur.activeTurnId : null,
      };
      break;
    }
    case "item/started":
    case "item/completed": {
      const item = params.item as Record<string, unknown> | undefined;
      if (!item || typeof item.id !== "string") break;
      const rawType = typeof item.type === "string" ? item.type : "other";
      if (rawType === "contextCompaction" || rawType === "compaction") {
        const isDone = event.method === "item/completed";
        updated = {
          ...cur,
          compacting: !isDone,
          compactedAt: isDone ? nowSec : cur.compactedAt,
          items: isDone
            ? upsertItem(cur.items, {
                id: item.id,
                type: "other",
                text: "Context compacted",
              })
            : cur.items,
        };
        break;
      }
      if (rawType === "subAgentActivity") {
        const agentThreadId =
          typeof item.agentThreadId === "string" ? item.agentThreadId : "";
        const agentPath = typeof item.agentPath === "string" ? item.agentPath : "";
        const agentModel = typeof item.model === "string" ? item.model : undefined;
        const kind = typeof item.kind === "string" ? item.kind : "started";
        const label = agentPath.split("/").filter(Boolean).pop() || "worker";
        const nextParent: HarnessThreadState = {
          ...cur,
          items: upsertItem(cur.items, {
            id: item.id,
            type: "subAgentActivity",
            text: label,
            status: kind === "completed" ? "completed" : "running",
            agentThreadId: agentThreadId || undefined,
            agentPath: agentPath || undefined,
            agentModel,
          }),
        };
        const nextThreads: Record<string, HarnessThreadState> = {
          ...threads,
          [threadId]: nextParent,
        };
        if (agentThreadId) {
          const existingChild = threads[agentThreadId];
          nextThreads[agentThreadId] = existingChild
            ? {
                ...existingChild,
                status: kind === "completed" ? "idle" : "active",
                updatedAt: nowSec,
              }
            : {
                id: agentThreadId,
                title: label,
                cwd: cur.cwd,
                seatId: agentModel || "seat:worker",
                status: kind === "completed" ? "idle" : "active",
                activeTurnId: null,
                items: [],
                parentThreadId: threadId,
                agentNickname: label,
                agentRole: "worker",
                updatedAt: nowSec,
                loaded: true,
              };
        }
        return { threads: nextThreads, approvals };
      }
      const isMcpCall = rawType === "mcpToolCall";
      const mappedType: HarnessTimelineItem["type"] =
        rawType === "userMessage" ||
        rawType === "agentMessage" ||
        rawType === "reasoning" ||
        rawType === "commandExecution" ||
        rawType === "fileChange"
          ? rawType
          : isMcpCall
            ? "commandExecution"
            : "other";
      const mcpInfo = isMcpCall ? extractMcpToolCall(item) : null;
      const extracted = extractItemText(item);
      const existing = cur.items.find((i) => i.id === item.id);
      const finalText = extracted || existing?.text || "";
      const nextTitle =
        !cur.title && mappedType === "userMessage" && finalText.trim()
          ? finalText.trim().slice(0, 48)
          : cur.title;
      updated = {
        ...cur,
        title: nextTitle,
        items: upsertItem(cur.items, {
          id: item.id,
          type: mappedType,
          text: finalText,
          images: extractItemImages(item),
          command:
            mcpInfo?.command ??
            (typeof item.command === "string" ? item.command : undefined),
          output:
            mcpInfo?.output ??
            (typeof item.aggregatedOutput === "string" ? item.aggregatedOutput : undefined),
          status: typeof item.status === "string" ? item.status : undefined,
          filePath: typeof item.path === "string" ? item.path : undefined,
          diff: typeof item.diff === "string" ? item.diff : undefined,
          guardFlag: existing?.guardFlag,
        }),
      };
      break;
    }
    case "blackwell/guardFlag": {
      const itemId =
        typeof params.itemId === "string" && params.itemId
          ? params.itemId
          : `guard-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`;
      const command = typeof params.command === "string" ? params.command : "";
      const reason = typeof params.reason === "string" ? params.reason : "Destructive command";
      const action = params.action === "blocked" ? "blocked" : "prompted";
      const existing = cur.items.find((i) => i.id === itemId);
      updated = {
        ...cur,
        items: upsertItem(cur.items, {
          id: itemId,
          type: "commandExecution",
          text: existing?.text ?? "",
          command: existing?.command ?? (command || undefined),
          output:
            existing?.output ??
            (action === "blocked"
              ? `Blocked by Harness Delete Guard (${reason}).`
              : undefined),
          status:
            existing?.status ?? (action === "blocked" ? "failed" : "inProgress"),
          guardFlag: { action, reason },
        }),
      };
      break;
    }
    case "item/agentMessage/delta":
    case "item/reasoning/delta":
    case "item/reasoning/textDelta":
    case "item/reasoning/summaryTextDelta": {
      const itemId = typeof params.itemId === "string" ? params.itemId : "";
      const delta = typeof params.delta === "string" ? params.delta : "";
      if (!itemId || !delta) break;
      const existing = cur.items.find((i) => i.id === itemId);
      const nextText = (existing?.text ?? "") + delta;
      updated = {
        ...cur,
        items: upsertItem(cur.items, {
          id: itemId,
          type: event.method.includes("reasoning") ? "reasoning" : "agentMessage",
          text: nextText,
        }),
      };
      break;
    }
    case "item/commandExecution/outputDelta": {
      const itemId = typeof params.itemId === "string" ? params.itemId : "";
      const delta = typeof params.delta === "string" ? params.delta : "";
      if (!itemId || !delta) break;
      const existing = cur.items.find((i) => i.id === itemId);
      updated = {
        ...cur,
        items: upsertItem(cur.items, {
          id: itemId,
          type: "commandExecution",
          text: existing?.text ?? "",
          command: existing?.command,
          output: (existing?.output ?? "") + delta,
        }),
      };
      break;
    }
    case "thread/tokenUsage/updated": {
      const usage = params.tokenUsage as Record<string, unknown> | undefined;
      const total = usage?.total as Record<string, unknown> | undefined;
      const last = usage?.last as Record<string, unknown> | undefined;
      const totalTokens = typeof total?.totalTokens === "number" ? total.totalTokens : 0;
      const lastInput = typeof last?.inputTokens === "number" ? last.inputTokens : 0;
      const lastCached = typeof last?.cachedInputTokens === "number" ? last.cachedInputTokens : 0;
      const lastOutput = typeof last?.outputTokens === "number" ? last.outputTokens : 0;
      const lastReasoning =
        typeof last?.reasoningOutputTokens === "number" ? last.reasoningOutputTokens : 0;
      if (lastInput === 0 && cur.tokenUsage && cur.tokenUsage.lastInput > 0) {
        break;
      }
      updated = {
        ...cur,
        compacting: lastInput > 0 ? false : cur.compacting,
        totalTokens: totalTokens || cur.totalTokens,
        tokenUsage: {
          lastInput,
          lastCached,
          lastOutput,
          lastReasoning,
          totalTokens,
        },
      };
      break;
    }
    default:
      break;
  }

  if (updated === cur) return { threads, approvals };
  return {
    threads: { ...threads, [threadId]: updated },
    approvals,
  };
}

function mapRawItem(item: Record<string, unknown>): HarnessTimelineItem | null {
  if (typeof item.id !== "string") return null;
  const rawType = typeof item.type === "string" ? item.type : "other";
  const isMcpCall = rawType === "mcpToolCall";
  const mappedType: HarnessTimelineItem["type"] =
    rawType === "userMessage" ||
    rawType === "agentMessage" ||
    rawType === "reasoning" ||
    rawType === "commandExecution" ||
    rawType === "fileChange" ||
    rawType === "subAgentActivity"
      ? rawType
      : isMcpCall
        ? "commandExecution"
        : "other";
  const mcpInfo = isMcpCall ? extractMcpToolCall(item) : null;
  return {
    id: item.id,
    type: mappedType,
    text: extractItemText(item),
    images: extractItemImages(item),
    command:
      mcpInfo?.command ??
      (typeof item.command === "string" ? item.command : undefined),
    output:
      mcpInfo?.output ??
      (typeof item.aggregatedOutput === "string" ? item.aggregatedOutput : undefined),
    status:
      typeof item.status === "string"
        ? item.status
        : typeof item.kind === "string"
          ? item.kind
          : undefined,
    filePath: typeof item.path === "string" ? item.path : undefined,
    diff: typeof item.diff === "string" ? item.diff : undefined,
    agentThreadId: typeof item.agentThreadId === "string" ? item.agentThreadId : undefined,
    agentPath: typeof item.agentPath === "string" ? item.agentPath : undefined,
    agentModel: typeof item.model === "string" ? item.model : undefined,
  };
}

export function parseThreadListResponse(
  res: Record<string, unknown>,
  fallbackCwd: string,
  fallbackSeatId: string,
): HarnessThreadState[] {
  const list = Array.isArray(res.data) ? res.data : [];
  const out: HarnessThreadState[] = [];
  for (const raw of list) {
    if (!raw || typeof raw !== "object") continue;
    const t = raw as Record<string, unknown>;
    const id = typeof t.id === "string" ? t.id : "";
    if (!id) continue;
    const name = typeof t.name === "string" && t.name.trim() ? t.name.trim() : undefined;
    const preview =
      typeof t.preview === "string" && t.preview.trim() ? t.preview.trim().slice(0, 56) : undefined;
    const updatedAt =
      typeof t.updatedAt === "number"
        ? t.updatedAt
        : typeof t.recencyAt === "number"
          ? t.recencyAt
          : typeof t.createdAt === "number"
            ? t.createdAt
            : undefined;
    const statusType = (t.status as Record<string, unknown> | undefined)?.type;
    out.push({
      id,
      title: name ?? preview,
      cwd: typeof t.cwd === "string" && t.cwd.trim() ? t.cwd : fallbackCwd,
      seatId: typeof t.model === "string" && t.model.trim() ? t.model : fallbackSeatId,
      status: statusType === "active" ? "active" : "idle",
      activeTurnId: null,
      items: [],
      parentThreadId: typeof t.parentThreadId === "string" ? t.parentThreadId : null,
      agentNickname: typeof t.agentNickname === "string" ? t.agentNickname : null,
      agentRole: typeof t.agentRole === "string" ? t.agentRole : null,
      updatedAt,
      loaded: false,
    });
  }
  return out;
}

export function parseThreadResumeItems(res: Record<string, unknown>): {
  items: HarnessTimelineItem[];
  title?: string;
  updatedAt?: number;
  cwd?: string;
} {
  const thread = (res.thread as Record<string, unknown> | undefined) ?? {};
  const turns = Array.isArray(thread.turns) ? thread.turns : [];
  const items: HarnessTimelineItem[] = [];
  for (const turn of turns) {
    if (!turn || typeof turn !== "object") continue;
    const turnItems = Array.isArray((turn as Record<string, unknown>).items)
      ? ((turn as Record<string, unknown>).items as unknown[])
      : [];
    for (const rawItem of turnItems) {
      if (!rawItem || typeof rawItem !== "object") continue;
      const mapped = mapRawItem(rawItem as Record<string, unknown>);
      if (mapped) items.push(mapped);
    }
  }
  const name = typeof thread.name === "string" && thread.name.trim() ? thread.name.trim() : undefined;
  const preview =
    typeof thread.preview === "string" && thread.preview.trim()
      ? thread.preview.trim().slice(0, 56)
      : undefined;
  const updatedAt =
    typeof thread.updatedAt === "number"
      ? thread.updatedAt
      : typeof thread.recencyAt === "number"
        ? thread.recencyAt
        : undefined;
  const cwd = typeof thread.cwd === "string" && thread.cwd.trim() ? thread.cwd : undefined;
  return { items, title: name ?? preview, updatedAt, cwd };
}

export function formatRelativeAge(epochSec?: number, nowMs = Date.now()): string {
  if (!epochSec || epochSec <= 0) return "";
  const diffSec = Math.max(0, Math.floor(nowMs / 1000) - Math.floor(epochSec));
  if (diffSec < 60) return "now";
  const mins = Math.floor(diffSec / 60);
  if (mins < 60) return `${mins}m`;
  const hrs = Math.floor(mins / 60);
  if (hrs < 24) return `${hrs}h`;
  const days = Math.floor(hrs / 24);
  if (days < 14) return `${days}d`;
  const weeks = Math.floor(days / 7);
  return `${weeks}w`;
}
