import { invoke } from "@tauri-apps/api/core";
import type { HarnessThreadState, HarnessTimelineItem } from "./harnessTypes";

export type NativePolicyMode = "readonly" | "ask" | "block" | "allow";
export type NativeSwarmMode = "worker_pool" | "tiered" | "brain_first";

export type NativeToolPackPolicy = {
  fs: boolean;
  edit: boolean;
  exec: boolean;
  winDiag: boolean;
  winAdmin: boolean;
  web: boolean;
  mcp: boolean;
  browser: boolean;
  swarm: boolean;
};

export type NativeMediaKind = "image" | "video" | "audio";

export type NativeMediaAttachment = {
  kind: NativeMediaKind;
  mime: string;
  name: string;
  sizeBytes: number;
  source: string;
};

export type NativeStagedMediaItem = NativeMediaAttachment & {
  id: string;
  previewDataUrl?: string | null;
};

export type NativeStageMediaResult = {
  items: NativeStagedMediaItem[];
  rejected: string[];
};

export type NativeSeatTarget = {
  seatId: string;
  alias: string;
  port: number;
  modelName: string;
  role: string;
  slotIdx: number;
  vision: boolean;
  video: boolean;
  audio: boolean;
  parallel: number;
  slotCtx: number;
  reasoningLevels: string[];
};

export type NativeHarnessStatus = {
  policyMode: NativePolicyMode;
  swarmMode: NativeSwarmMode;
  packs: NativeToolPackPolicy;
  allowExternalReads: boolean;
  braveKeyConfigured: boolean;
  elevated: boolean;
  elevatedInherited?: boolean;
  guardRulesPath: string;
  auditLogPath: string;
  sessionsDir: string;
  activeTurns: number;
};

export type NativeSessionMeta = {
  id: string;
  title: string;
  cwd: string;
  seatId: string;
  createdAtMs: number;
  updatedAtMs: number;
  messageCount: number;
  lastPromptTokens: number;
  lastCachedTokens: number;
  slotCtx: number;
};

export type NativeTurnMetrics = {
  turnIndex: number;
  promptTokens: number;
  cachedTokens: number;
  completionTokens: number;
  reasoningTokens: number;
  cacheHitPct: number;
  promptTps?: number | null;
  decodeTps?: number | null;
  slotId?: number | null;
  slotCtx: number;
  recoveredRawToolCall: boolean;
  elapsedMs: number;
};

export type NativeCheckpointFileEntry = {
  path: string;
  relPath: string;
  existedBefore: boolean;
  reverted: boolean;
  additions: number;
  deletions: number;
  diff: string;
};

export type NativeTurnCheckpoint = {
  turnId: string;
  tsMs: number;
  files: NativeCheckpointFileEntry[];
};

export type NativeRevertReport = {
  turnId: string;
  restoredFiles: string[];
  removedNewFiles: string[];
  errors: string[];
};

export type NativeAuditVerifyResult = {
  verified: boolean;
  recordCount: number;
  error?: string | null;
};

export type NativeBenchmarkSummary = {
  sessionId: string;
  wallClockMs: number;
  rootSteps: number;
  totalLlmCalls: number;
  rootPromptTokens: number;
  rootCachedTokens: number;
  rootCompletionTokens: number;
  avgCacheHitPct: number;
  lastDecodeTps?: number | null;
  lastPromptTps?: number | null;
  subagentCount: number;
  subagentCompleted: number;
  subagentFailed: number;
  subagentCancelled: number;
  toolCallsTotal: number;
  toolCallsOk: number;
  toolCallsFailed: number;
  toolCallsBlocked: number;
  toolFirstTrySuccessPct: number;
  toolCountsByName: Record<string, number>;
  approvalsRequested: number;
  approvalsApproved: number;
  approvalsDenied: number;
  compactionsTier1: number;
  compactionsTier2: number;
  recoveredRawToolCalls: number;
  filesModified: string[];
  cancelled: boolean;
  errors: string[];
  auditChainVerified?: boolean | null;
  auditRecordCount?: number | null;
};

export type NativeChatMessage =
  | { role: "system"; content: string }
  | { role: "user"; content: string; attachments?: NativeMediaAttachment[] }
  | {
      role: "assistant";
      content?: string | null;
      reasoning_content?: string | null;
      tool_calls?: Array<{ id: string; name: string; arguments: string }>;
    }
  | {
      role: "tool";
      tool_call_id: string;
      name: string;
      content: string;
      attachments?: NativeMediaAttachment[];
    };

export type NativeSubagentTranscript = {
  id: string;
  title: string;
  messages: NativeChatMessage[];
  lastMetrics?: NativeTurnMetrics | null;
};

export type NativeSessionDetail = {
  meta: NativeSessionMeta;
  messages: NativeChatMessage[];
  lastMetrics?: NativeTurnMetrics | null;
  checkpoints?: NativeTurnCheckpoint[];
  subagents?: NativeSubagentTranscript[];
};

export type NativePlanPhase = "normal" | "planning" | "executing";

export type NativePlanApprovalPrompt = {
  requestId: string;
  turnId: string;
  plan: string;
  summary: string;
  targetSeatId: string;
  requiresApproval: boolean;
};

export type NativeTaskStatus = "running" | "exited" | "killed";

export type NativeTaskSnapshot = {
  taskId: string;
  cmd: string;
  cwd?: string;
  isDaemon: boolean;
  status: NativeTaskStatus;
  exitCode?: number | null;
  elapsedMs: number;
  outputTail?: string;
  truncated?: boolean;
};

export type NativeScheduleKind = "one_shot" | "cron";
export type NativeSchedulePolicyMode = "readonly" | "block";

export type NativeScheduleEntry = {
  id: string;
  name: string;
  prompt: string;
  kind: NativeScheduleKind;
  durationSeconds?: number | null;
  cronExpression?: string | null;
  enabled: boolean;
  maxIterations?: number | null;
  iterationsRun: number;
  policyMode: NativeSchedulePolicyMode;
  createdAtMs: number;
  nextRunAtMs?: number | null;
  lastRunAtMs?: number | null;
  lastStatus?: string | null;
  lastError?: string | null;
};

export type NativeQuestionPrompt = {
  requestId: string;
  turnId: string;
  questions: NativeQuestionSpec[];
};

export type NativeStepLimitState = {
  turnId: string;
  steps: number;
  maxSteps: number;
};

export type NativeMcpTransport =
  | {
      type: "http";
      endpoint_url: string;
      bearer_token_secret_key?: string | null;
    }
  | {
      type: "stdio";
      command: string;
      args?: string[];
      env?: Record<string, string>;
    };

export type NativeMcpServerConfig = {
  id: string;
  enabled: boolean;
  requireApproval?: boolean;
  transport: NativeMcpTransport;
};

export type NativeMcpServerReloadStatus = {
  id: string;
  ok: boolean;
  toolCount: number;
  error?: string | null;
};

export type NativeMcpReloadReport = {
  removedTools: number;
  registeredTools: number;
  servers: NativeMcpServerReloadStatus[];
  errors: string[];
};

export type NativeSkillSummary = {
  name: string;
  description: string;
  path: string;
  scope: string;
};

export type NativeCustomCommandSpec = {
  name: string;
  description: string;
  body: string;
  path: string;
  scope: string;
};

export type NativePlanStepStatus = "pending" | "in_progress" | "completed" | "blocked";

export type NativePlanStep = {
  title: string;
  status: NativePlanStepStatus;
};

export type NativeQuestionSpec = {
  question: string;
  options: string[];
  multiSelect?: boolean;
};

export type NativeQuestionAnswer = {
  question: string;
  selected: string[];
  otherText?: string | null;
};

export type NativeAgentEvent =
  | { type: "sessionCreated"; cwd: string; seatId: string; title: string }
  | {
      type: "turnStarted";
      turnId: string;
      userText: string;
      seatId: string;
      slotId?: number | null;
      attachments?: NativeMediaAttachment[];
    }
  | { type: "textDelta"; turnId: string; delta: string }
  | { type: "reasoningDelta"; turnId: string; delta: string }
  | {
      type: "toolCallsProposed";
      turnId: string;
      stepIndex: number;
      calls: Array<{ id: string; name: string; arguments: unknown }>;
    }
  | { type: "toolExecutionStarted"; turnId: string; callId: string; toolName: string; summary: string }
  | {
      type: "toolExecutionFinished";
      turnId: string;
      callId: string;
      toolName: string;
      ok: boolean;
      durationMs: number;
      output: string;
      diff?: string | null;
      filePath?: string | null;
      guardAction?: string | null;
      guardReason?: string | null;
    }
  | {
      type: "approvalRequested";
      requestId: string;
      turnId: string;
      callId: string;
      toolName: string;
      reason: string;
      summary: string;
      args: unknown;
    }
  | { type: "approvalResolved"; requestId: string; approved: boolean; reason?: string | null }
  | { type: "turnMetrics"; turnId: string; metrics: NativeTurnMetrics }
  | {
      type: "contextCompacted";
      turnId: string;
      tier: number;
      beforeTokens: number;
      afterTokens: number;
      prunedEntries: number;
    }
  | { type: "steerInjected"; turnId: string; text: string }
  | { type: "fileCheckpointUpdated"; turnId: string; fileCount: number; relPath: string }
  | { type: "planUpdated"; turnId: string; explanation?: string | null; steps: NativePlanStep[] }
  | { type: "planPhaseChanged"; turnId: string; phase: string; seatId: string }
  | {
      type: "planReadyForExecution";
      turnId: string;
      requestId: string;
      plan: string;
      summary: string;
      targetSeatId: string;
      requiresApproval: boolean;
    }
  | {
      type: "planApprovalResolved";
      requestId: string;
      action: string;
      feedback?: string | null;
    }
  | {
      type: "backgroundTaskUpdated";
      taskId: string;
      cmd: string;
      status: string;
      isDaemon: boolean;
      exitCode?: number | null;
      elapsedMs: number;
    }
  | {
      type: "questionRequested";
      requestId: string;
      turnId: string;
      questions: NativeQuestionSpec[];
    }
  | {
      type: "questionResolved";
      requestId: string;
      answers: NativeQuestionAnswer[];
    }
  | {
      type: "stepLimitReached";
      turnId: string;
      steps: number;
      maxSteps: number;
    }
  | {
      type: "subagentSpawned";
      turnId: string;
      subagentId: string;
      name: string;
      role: string;
      seatId: string;
      seatAlias: string;
      slotId?: number | null;
      taskPreview: string;
    }
  | {
      type: "subagentQueued";
      turnId: string;
      subagentId: string;
      name: string;
      role: string;
      queuePosition: number;
    }
  | {
      type: "subagentStatusChanged";
      turnId: string;
      subagentId: string;
      status: string;
      seatId?: string | null;
      seatAlias?: string | null;
      slotId?: number | null;
    }
  | {
      type: "subagentCompleted";
      turnId: string;
      subagentId: string;
      name: string;
      role: string;
      status: string;
      summary: string;
      filesModified: string[];
      elapsedMs: number;
      promptTokens: number;
      cachedTokens: number;
      completionTokens: number;
    }
  | { type: "turnCompleted"; turnId: string; finalText: string; steps: number }
  | { type: "turnCancelled"; turnId: string; reason: string }
  | { type: "error"; turnId?: string | null; message: string };

export type NativeEventEnvelope = {
  schemaVersion: number;
  tsMs: number;
  sessionId: string;
  agentId: string;
  event: NativeAgentEvent;
};

export type NativeTimelineEntry =
  | {
      id: string;
      kind: "user";
      text: string;
      attachments?: NativeMediaAttachment[];
      isSteer?: boolean;
    }
  | { id: string; kind: "assistant"; text: string; reasoning: string; streaming?: boolean }
  | {
      id: string;
      kind: "tool";
      callId: string;
      toolName: string;
      summary: string;
      status: "running" | "ok" | "error" | "blocked";
      durationMs?: number;
      output?: string;
      diff?: string | null;
      filePath?: string | null;
      guardReason?: string | null;
    }
  | { id: string; kind: "notice"; text: string; tone: "info" | "warn" | "error" };

export type NativeSubagentView = {
  agentId: string;
  name: string;
  role: string;
  seatId: string;
  seatAlias: string;
  slotId: number | null;
  status: "queued" | "running" | "completed" | "failed" | "cancelled";
  queuePosition?: number;
  taskPreview: string;
  entries: NativeTimelineEntry[];
  summary?: string;
  filesModified: string[];
  elapsedMs?: number;
  lastMetrics: NativeTurnMetrics | null;
  updatedAtMs: number;
};

export type NativeApprovalPrompt = {
  requestId: string;
  sessionId: string;
  turnId: string;
  callId: string;
  toolName: string;
  reason: string;
  summary: string;
  args?: unknown;
};

export type NativeSessionView = {
  id: string;
  title: string;
  cwd: string;
  seatId: string;
  status: "idle" | "active";
  activeTurnId: string | null;
  entries: NativeTimelineEntry[];
  subagents: Record<string, NativeSubagentView>;
  plan: NativePlanStep[];
  planExplanation?: string | null;
  planPhase?: NativePlanPhase;
  activeSeatId?: string | null;
  pendingPlanApproval?: NativePlanApprovalPrompt | null;
  pendingQuestion?: NativeQuestionPrompt | null;
  stepLimitReached?: NativeStepLimitState | null;
  tasks?: Record<string, NativeTaskSnapshot>;
  lastMetrics: NativeTurnMetrics | null;
  slotCtx: number;
  updatedAtMs: number;
};

export const nativeHarnessStatus = () =>
  invoke<NativeHarnessStatus>("native_harness_status");

export const nativeHarnessListSeats = () =>
  invoke<NativeSeatTarget[]>("native_harness_list_seats");

export const nativeHarnessSetPolicy = (args: {
  mode?: NativePolicyMode;
  packs?: NativeToolPackPolicy;
  allowExternalReads?: boolean;
}) => invoke<NativeHarnessStatus>("native_harness_set_policy", args);

export const nativeHarnessSetSwarmMode = (mode: NativeSwarmMode) =>
  invoke<NativeHarnessStatus>("native_harness_set_swarm_mode", { mode });

export const nativeHarnessSetElevated = (elevated: boolean) =>
  invoke<NativeHarnessStatus>("native_harness_set_elevated", { elevated });

export const nativeHarnessSessionList = () =>
  invoke<NativeSessionMeta[]>("native_harness_session_list");

export const nativeHarnessSessionCreate = (args: { cwd: string; seatId: string }) =>
  invoke<NativeSessionDetail>("native_harness_session_create", args);

export const nativeHarnessSessionLoad = (sessionId: string) =>
  invoke<NativeSessionDetail>("native_harness_session_load", { sessionId });

export const nativeHarnessSessionFork = (sessionId: string) =>
  invoke<NativeSessionDetail>("native_harness_session_fork", { sessionId });

export const nativeHarnessSessionDelete = (sessionId: string) =>
  invoke<void>("native_harness_session_delete", { sessionId });

export const nativeHarnessTurnStart = (args: {
  sessionId: string;
  userText: string;
  seatId?: string;
  reasoningEffort?: string | null;
  reasoningBudgetTokens?: number | null;
  enableThinking?: boolean | null;
  attachments?: NativeMediaAttachment[];
  planMode?: boolean;
  autoApprovePlan?: boolean;
  workerSeatId?: string | null;
  maxSteps?: number | null;
}) => invoke<string>("native_harness_turn_start", args);

export const nativeHarnessRespondPlanApproval = (args: {
  requestId: string;
  action: "proceed" | "revise" | "cancel";
  feedback?: string | null;
}) => invoke<boolean>("native_harness_respond_plan_approval", args);

export const nativeHarnessRespondQuestion = (args: {
  requestId: string;
  answers: NativeQuestionAnswer[];
  cancelled?: boolean;
}) => invoke<boolean>("native_harness_respond_question", args);

export const nativeHarnessTasksList = (sessionId: string) =>
  invoke<NativeTaskSnapshot[]>("native_harness_tasks_list", { sessionId });

export const nativeHarnessTaskKill = (args: { sessionId: string; taskId: string }) =>
  invoke<NativeTaskSnapshot>("native_harness_task_kill", args);

export const nativeHarnessSchedulesList = () =>
  invoke<NativeScheduleEntry[]>("native_harness_schedules_list");

export const nativeHarnessScheduleToggle = (args: { id: string; enabled: boolean }) =>
  invoke<NativeScheduleEntry>("native_harness_schedule_toggle", args);

export const nativeHarnessScheduleDelete = (id: string) =>
  invoke<boolean>("native_harness_schedule_delete", { id });

export const nativeHarnessMcpList = () =>
  invoke<NativeMcpServerConfig[]>("native_harness_mcp_list");

export const nativeHarnessMcpSave = (configs: NativeMcpServerConfig[]) =>
  invoke<void>("native_harness_mcp_save", { configs });

export type NativeCloudProviderId = "openai" | "anthropic" | "gemini";

export type NativeRemoteModelInfo = {
  id: string;
  displayName?: string | null;
  contextWindow?: number | null;
  vision: boolean;
  audio: boolean;
};

export type NativeCloudModelsListResult = {
  provider: NativeCloudProviderId;
  selectedModel?: string | null;
  models: NativeRemoteModelInfo[];
};

export const nativeHarnessMcpReload = () =>
  invoke<NativeMcpReloadReport>("native_harness_mcp_reload");

export const nativeHarnessCloudModelsList = (
  provider: NativeCloudProviderId,
  forceRefresh = false,
) =>
  invoke<NativeCloudModelsListResult>("native_harness_cloud_models_list", {
    provider,
    forceRefresh,
  });

export const nativeHarnessCloudModelSet = (args: {
  provider: NativeCloudProviderId;
  model: string;
  contextWindow?: number | null;
}) =>
  invoke<void>("native_harness_cloud_model_set", {
    provider: args.provider,
    model: args.model,
    contextWindow: args.contextWindow ?? null,
  });

export const nativeHarnessListSkills = (cwd?: string | null) =>
  invoke<NativeSkillSummary[]>("native_harness_list_skills", { cwd: cwd ?? null });

export const nativeHarnessListCommands = (cwd?: string | null) =>
  invoke<NativeCustomCommandSpec[]>("native_harness_list_commands", { cwd: cwd ?? null });

export const nativeHarnessWorkspaceRootsSet = (roots: string[]) =>
  invoke<string[]>("native_harness_workspace_roots_set", { roots });

export const nativeHarnessTurnSteer = (args: { sessionId: string; text: string }) =>
  invoke<boolean>("native_harness_turn_steer", args);

export const nativeHarnessTurnCancel = (sessionId: string) =>
  invoke<boolean>("native_harness_turn_cancel", { sessionId });

export const nativeHarnessSubagentCancel = (args: {
  sessionId: string;
  agentId?: string | null;
}) => invoke<number>("native_harness_subagent_cancel", args);

export const nativeHarnessRespondApproval = (args: {
  requestId: string;
  approved: boolean;
  reason?: string;
  applyToTurn?: boolean;
}) => invoke<boolean>("native_harness_respond_approval", args);

export const nativeHarnessExportMetrics = (args: {
  sessionId: string;
  verifyAudit?: boolean;
}) => invoke<NativeBenchmarkSummary>("native_harness_export_metrics", args);

export const nativeHarnessVerifyAudit = () =>
  invoke<NativeAuditVerifyResult>("native_harness_verify_audit");

export const nativeHarnessCheckpointsList = (sessionId: string) =>
  invoke<NativeTurnCheckpoint[]>("native_harness_checkpoints_list", { sessionId });

export const nativeHarnessCheckpointRevertTurn = (args: {
  sessionId: string;
  turnId: string;
}) => invoke<NativeRevertReport>("native_harness_checkpoint_revert_turn", args);

export const nativeHarnessCheckpointRevertFile = (args: {
  sessionId: string;
  turnId: string;
  path: string;
}) => invoke<string>("native_harness_checkpoint_revert_file", args);

export const nativeHarnessSessionCompact = (args: {
  sessionId: string;
  seatId?: string;
}) => invoke<boolean>("native_harness_session_compact", args);

export const nativeHarnessListFiles = (args: {
  cwd: string;
  query?: string;
  limit?: number;
}) => invoke<string[]>("native_harness_list_files", args);

export const nativeHarnessStageMediaPaths = (paths: string[]) =>
  invoke<NativeStageMediaResult>("native_harness_stage_media_paths", { paths });

export const nativeHarnessPickMediaFiles = () =>
  invoke<NativeStageMediaResult>("native_harness_pick_media_files");

export const nativeHarnessStageClipboardBytes = (args: {
  mime: string;
  name?: string | null;
  dataBase64: string;
}) => invoke<NativeStagedMediaItem>("native_harness_stage_clipboard_bytes", args);

export const nativeHarnessReadClipboardFiles = () =>
  invoke<NativeStageMediaResult>("native_harness_read_clipboard_files");

export const nativeHarnessMediaPreview = (source: string) =>
  invoke<string | null>("native_harness_media_preview", { source });

export function extractLatestPlanFromMessages(
  messages: NativeChatMessage[],
): { steps: NativePlanStep[]; explanation: string | null } {
  let steps: NativePlanStep[] = [];
  let explanation: string | null = null;
  for (const msg of messages) {
    if (msg.role !== "assistant" || !msg.tool_calls) continue;
    for (const tc of msg.tool_calls) {
      if (tc.name !== "update_plan") continue;
      try {
        const parsed = JSON.parse(tc.arguments) as {
          explanation?: string;
          steps?: Array<{ title?: string; step?: string; status?: string }>;
        };
        if (Array.isArray(parsed.steps) && parsed.steps.length > 0) {
          steps = parsed.steps
            .map((s) => {
              const title = (s.title ?? s.step ?? "").trim();
              const raw = (s.status ?? "pending").trim().toLowerCase();
              const status: NativePlanStepStatus =
                raw === "completed" || raw === "done" || raw === "complete"
                  ? "completed"
                  : raw === "in_progress" || raw === "in-progress" || raw === "active"
                    ? "in_progress"
                    : raw === "blocked" || raw === "failed" || raw === "skipped"
                      ? "blocked"
                      : "pending";
              return { title, status };
            })
            .filter((s) => s.title.length > 0);
          explanation = typeof parsed.explanation === "string" ? parsed.explanation : null;
        }
      } catch {
        // ignore malformed args
      }
    }
  }
  return { steps, explanation };
}

export function isAudioAttachment(
  att: Pick<NativeMediaAttachment, "kind" | "mime">,
): boolean {
  return att.kind === "audio" || att.mime.toLowerCase().startsWith("audio/");
}

function normalizePlanPhase(raw: string): NativePlanPhase {
  const low = raw.trim().toLowerCase();
  if (low === "planning") return "planning";
  if (low === "executing") return "executing";
  return "normal";
}

function normalizeTaskStatus(raw: string): NativeTaskStatus {
  const low = raw.trim().toLowerCase();
  if (low === "exited") return "exited";
  if (low === "killed") return "killed";
  return "running";
}

export function hydrateSubagentsFromTranscripts(
  transcripts: NativeSubagentTranscript[] | undefined,
  updatedAtMs = Date.now(),
): Record<string, NativeSubagentView> {
  const out: Record<string, NativeSubagentView> = {};
  if (!transcripts || transcripts.length === 0) return out;
  for (const sub of transcripts) {
    const agentId = sub.id.includes("__") ? sub.id.split("__").slice(1).join("__") : sub.id;
    out[agentId] = {
      agentId,
      name: sub.title || agentId,
      role: "worker",
      seatId: "",
      seatAlias: "",
      slotId: null,
      status: "completed",
      taskPreview: "",
      entries: buildEntriesFromMessages(sub.messages),
      filesModified: [],
      lastMetrics: sub.lastMetrics ?? null,
      updatedAtMs,
    };
  }
  return out;
}

export function buildEntriesFromMessages(messages: NativeChatMessage[]): NativeTimelineEntry[] {
  const entries: NativeTimelineEntry[] = [];
  const toolIndexByCallId = new Map<string, number>();

  messages.forEach((msg, idx) => {
    if (msg.role === "system") return;
    if (msg.role === "user") {
      const isSteer = msg.content.startsWith("[USER STEER] ");
      entries.push({
        id: `hist-u-${idx}`,
        kind: "user",
        text: isSteer ? msg.content.slice("[USER STEER] ".length) : msg.content,
        attachments: msg.attachments,
        isSteer,
      });
      return;
    }
    if (msg.role === "assistant") {
      const text = msg.content ?? "";
      const reasoning = msg.reasoning_content ?? "";
      if (text || reasoning) {
        entries.push({
          id: `hist-a-${idx}`,
          kind: "assistant",
          text,
          reasoning,
          streaming: false,
        });
      }
      if (msg.tool_calls && msg.tool_calls.length > 0) {
        for (const tc of msg.tool_calls) {
          const entryIdx = entries.length;
          toolIndexByCallId.set(tc.id, entryIdx);
          entries.push({
            id: `hist-t-${tc.id}`,
            kind: "tool",
            callId: tc.id,
            toolName: tc.name,
            summary: tc.arguments.slice(0, 120),
            status: "ok",
          });
        }
      }
      return;
    }
    if (msg.role === "tool") {
      const existingIdx = toolIndexByCallId.get(msg.tool_call_id);
      const isBlocked = msg.content.startsWith("[blocked") || msg.content.startsWith("[declined");
      if (existingIdx !== undefined) {
        const prev = entries[existingIdx];
        if (prev && prev.kind === "tool") {
          entries[existingIdx] = {
            ...prev,
            output: msg.content,
            status: isBlocked ? "blocked" : "ok",
          };
        }
      } else {
        entries.push({
          id: `hist-tr-${idx}`,
          kind: "tool",
          callId: msg.tool_call_id,
          toolName: msg.name,
          summary: msg.name,
          status: isBlocked ? "blocked" : "ok",
          output: msg.content,
        });
      }
    }
  });

  return entries;
}

function applyEventToEntries(
  entries: NativeTimelineEntry[],
  ev: NativeAgentEvent,
  tsMs: number,
): NativeTimelineEntry[] {
  switch (ev.type) {
    case "turnStarted":
      return [
        ...entries,
        {
          id: `u-${ev.turnId}`,
          kind: "user",
          text: ev.userText,
          attachments: ev.attachments,
        },
      ];
    case "steerInjected":
      return [
        ...entries,
        { id: `steer-${ev.turnId}-${tsMs}`, kind: "user", text: ev.text, isSteer: true },
      ];
    case "textDelta": {
      const next = [...entries];
      const last = next[next.length - 1];
      if (last && last.kind === "assistant" && last.streaming) {
        next[next.length - 1] = { ...last, text: last.text + ev.delta };
      } else {
        next.push({
          id: `a-${ev.turnId}-${next.length}`,
          kind: "assistant",
          text: ev.delta,
          reasoning: "",
          streaming: true,
        });
      }
      return next;
    }
    case "reasoningDelta": {
      const next = [...entries];
      const last = next[next.length - 1];
      if (last && last.kind === "assistant" && last.streaming) {
        next[next.length - 1] = { ...last, reasoning: last.reasoning + ev.delta };
      } else {
        next.push({
          id: `a-${ev.turnId}-${next.length}`,
          kind: "assistant",
          text: "",
          reasoning: ev.delta,
          streaming: true,
        });
      }
      return next;
    }
    case "toolCallsProposed":
      return entries.map((e) =>
        e.kind === "assistant" && e.streaming ? { ...e, streaming: false } : e,
      );
    case "toolExecutionStarted": {
      const next = entries.map((e) =>
        e.kind === "assistant" && e.streaming ? { ...e, streaming: false } : e,
      );
      next.push({
        id: `tool-${ev.callId}`,
        kind: "tool",
        callId: ev.callId,
        toolName: ev.toolName,
        summary: ev.summary,
        status: "running",
      });
      return next;
    }
    case "toolExecutionFinished": {
      const next = [...entries];
      const idx = next.findIndex((e) => e.kind === "tool" && e.callId === ev.callId);
      const status: "ok" | "error" | "blocked" =
        ev.guardAction === "blocked" ? "blocked" : ev.ok ? "ok" : "error";
      const nextCard: NativeTimelineEntry = {
        id: `tool-${ev.callId}`,
        kind: "tool",
        callId: ev.callId,
        toolName: ev.toolName,
        summary:
          idx >= 0 && next[idx].kind === "tool" ? next[idx].summary : ev.filePath || ev.toolName,
        status,
        durationMs: ev.durationMs,
        output: ev.output,
        diff: ev.diff,
        filePath: ev.filePath,
        guardReason: ev.guardReason,
      };
      if (idx >= 0) {
        next[idx] = nextCard;
      } else {
        next.push(nextCard);
      }
      return next;
    }
    case "contextCompacted":
      return [
        ...entries,
        {
          id: `compact-${tsMs}`,
          kind: "notice",
          tone: "info",
          text: `KV-aware Tier ${ev.tier} compaction: ${ev.prunedEntries} entries (${ev.beforeTokens.toLocaleString()} → ~${ev.afterTokens.toLocaleString()} tok).`,
        },
      ];
    case "planPhaseChanged": {
      const phase = normalizePlanPhase(ev.phase);
      const label =
        phase === "planning"
          ? `Plan mode active on ${ev.seatId} (read-only).`
          : phase === "executing"
            ? `Executing approved plan on ${ev.seatId}.`
            : `Returned to normal mode (${ev.seatId}).`;
      return [
        ...entries,
        {
          id: `plan-phase-${ev.turnId}-${tsMs}-${entries.length}`,
          kind: "notice",
          tone: "info",
          text: label,
        },
      ];
    }
    case "planReadyForExecution":
      return [
        ...entries,
        {
          id: `plan-ready-${ev.requestId}`,
          kind: "notice",
          tone: "info",
          text: ev.requiresApproval
            ? `Plan ready for review (${ev.targetSeatId}): ${ev.summary}`
            : `Plan auto-approved for execution on ${ev.targetSeatId}: ${ev.summary}`,
        },
      ];
    case "planApprovalResolved":
      return [
        ...entries,
        {
          id: `plan-resolved-${ev.requestId}-${tsMs}`,
          kind: "notice",
          tone: ev.action === "cancel" ? "warn" : "info",
          text: ev.feedback
            ? `Plan ${ev.action.toUpperCase()}: ${ev.feedback}`
            : `Plan ${ev.action.toUpperCase()}.`,
        },
      ];
    case "backgroundTaskUpdated": {
      const st = normalizeTaskStatus(ev.status);
      if (st === "running") return entries;
      const code = ev.exitCode !== null && ev.exitCode !== undefined ? ` (exit ${ev.exitCode})` : "";
      return [
        ...entries,
        {
          id: `task-${ev.taskId}-${st}-${tsMs}`,
          kind: "notice",
          tone: st === "killed" ? "warn" : "info",
          text: `Background task ${st.toUpperCase()}${code}: ${ev.cmd}`,
        },
      ];
    }
    case "questionRequested":
      return [
        ...entries,
        {
          id: `q-req-${ev.requestId}`,
          kind: "notice",
          tone: "info",
          text: `Awaiting answer (${ev.questions.length} question${ev.questions.length === 1 ? "" : "s"}).`,
        },
      ];
    case "questionResolved":
      return [
        ...entries,
        {
          id: `q-res-${ev.requestId}-${tsMs}`,
          kind: "notice",
          tone: ev.answers.length === 0 ? "warn" : "info",
          text:
            ev.answers.length === 0
              ? "Question cancelled."
              : `Answered ${ev.answers.length} question${ev.answers.length === 1 ? "" : "s"}.`,
        },
      ];
    case "stepLimitReached":
      return [
        ...entries.map((e) =>
          e.kind === "assistant" && e.streaming ? { ...e, streaming: false } : e,
        ),
        {
          id: `step-limit-${ev.turnId}-${tsMs}`,
          kind: "notice",
          tone: "warn",
          text: `Reached step limit (${ev.steps}/${ev.maxSteps}). Click CONTINUE to resume.`,
        },
      ];
    case "turnCompleted":
      return entries.map((e) =>
        e.kind === "assistant" && e.streaming ? { ...e, streaming: false } : e,
      );
    case "turnCancelled":
      return [
        ...entries.map((e) =>
          e.kind === "assistant" && e.streaming ? { ...e, streaming: false } : e,
        ),
        {
          id: `cancel-${ev.turnId}-${tsMs}`,
          kind: "notice",
          tone: "warn",
          text: `Turn cancelled (${ev.reason}). Slot released.`,
        },
      ];
    case "error":
      return [
        ...entries.map((e) =>
          e.kind === "assistant" && e.streaming ? { ...e, streaming: false } : e,
        ),
        {
          id: `err-${tsMs}`,
          kind: "notice",
          tone: "error",
          text: ev.message,
        },
      ];
    default:
      return entries;
  }
}

function ensureSubagent(
  prev: NativeSessionView,
  agentId: string,
  tsMs: number,
): NativeSubagentView {
  return (
    prev.subagents[agentId] ?? {
      agentId,
      name: agentId,
      role: "worker",
      seatId: "",
      seatAlias: "",
      slotId: null,
      status: "queued",
      taskPreview: "",
      entries: [],
      filesModified: [],
      lastMetrics: null,
      updatedAtMs: tsMs,
    }
  );
}

export function applyNativeAgentEvent(
  prev: NativeSessionView,
  env: NativeEventEnvelope,
): NativeSessionView {
  const ev = env.event;
  const updatedAtMs = env.tsMs || Date.now();

  if (ev.type === "subagentQueued") {
    const cur = ensureSubagent(prev, ev.subagentId, updatedAtMs);
    return {
      ...prev,
      subagents: {
        ...prev.subagents,
        [ev.subagentId]: {
          ...cur,
          name: ev.name,
          role: ev.role,
          status: "queued",
          queuePosition: ev.queuePosition,
          updatedAtMs,
        },
      },
      updatedAtMs,
    };
  }
  if (ev.type === "subagentSpawned") {
    const cur = ensureSubagent(prev, ev.subagentId, updatedAtMs);
    return {
      ...prev,
      subagents: {
        ...prev.subagents,
        [ev.subagentId]: {
          ...cur,
          name: ev.name,
          role: ev.role,
          seatId: ev.seatId,
          seatAlias: ev.seatAlias,
          slotId: ev.slotId ?? null,
          status: "running",
          queuePosition: undefined,
          taskPreview: ev.taskPreview,
          updatedAtMs,
        },
      },
      updatedAtMs,
    };
  }
  if (ev.type === "subagentStatusChanged") {
    const cur = ensureSubagent(prev, ev.subagentId, updatedAtMs);
    const st =
      ev.status === "running" ||
      ev.status === "completed" ||
      ev.status === "failed" ||
      ev.status === "cancelled"
        ? ev.status
        : "queued";
    return {
      ...prev,
      subagents: {
        ...prev.subagents,
        [ev.subagentId]: {
          ...cur,
          status: st,
          seatId: ev.seatId ?? cur.seatId,
          seatAlias: ev.seatAlias ?? cur.seatAlias,
          slotId: ev.slotId !== undefined ? ev.slotId : cur.slotId,
          updatedAtMs,
        },
      },
      updatedAtMs,
    };
  }
  if (ev.type === "subagentCompleted") {
    const cur = ensureSubagent(prev, ev.subagentId, updatedAtMs);
    const st =
      ev.status === "cancelled" ? "cancelled" : ev.status === "failed" ? "failed" : "completed";
    return {
      ...prev,
      subagents: {
        ...prev.subagents,
        [ev.subagentId]: {
          ...cur,
          name: ev.name,
          role: ev.role,
          status: st,
          summary: ev.summary,
          filesModified: ev.filesModified,
          elapsedMs: ev.elapsedMs,
          updatedAtMs,
        },
      },
      updatedAtMs,
    };
  }

  if (env.agentId && env.agentId !== "root") {
    const cur = ensureSubagent(prev, env.agentId, updatedAtMs);
    const nextEntries = applyEventToEntries(cur.entries, ev, updatedAtMs);
    const nextMetrics = ev.type === "turnMetrics" ? ev.metrics : cur.lastMetrics;
    return {
      ...prev,
      subagents: {
        ...prev.subagents,
        [env.agentId]: {
          ...cur,
          entries: nextEntries,
          lastMetrics: nextMetrics,
          updatedAtMs,
        },
      },
      updatedAtMs,
    };
  }

  const nextEntries = applyEventToEntries(prev.entries, ev, updatedAtMs);
  if (ev.type === "turnStarted") {
    const title =
      prev.title === "New Session" || !prev.title
        ? ev.userText.split("\n")[0].trim().slice(0, 64) || prev.title
        : prev.title;
    return {
      ...prev,
      title,
      seatId: ev.seatId || prev.seatId,
      status: "active",
      activeTurnId: ev.turnId,
      planPhase: "normal",
      activeSeatId: ev.seatId || prev.seatId,
      pendingPlanApproval: null,
      pendingQuestion: null,
      stepLimitReached: null,
      entries: nextEntries,
      updatedAtMs,
    };
  }
  if (ev.type === "planUpdated") {
    return {
      ...prev,
      plan: ev.steps,
      planExplanation: ev.explanation ?? null,
      updatedAtMs,
    };
  }
  if (ev.type === "planPhaseChanged") {
    return {
      ...prev,
      planPhase: normalizePlanPhase(ev.phase),
      activeSeatId: ev.seatId || prev.activeSeatId || prev.seatId,
      entries: nextEntries,
      updatedAtMs,
    };
  }
  if (ev.type === "planReadyForExecution") {
    return {
      ...prev,
      pendingPlanApproval: ev.requiresApproval
        ? {
            requestId: ev.requestId,
            turnId: ev.turnId,
            plan: ev.plan,
            summary: ev.summary,
            targetSeatId: ev.targetSeatId,
            requiresApproval: ev.requiresApproval,
          }
        : null,
      entries: nextEntries,
      updatedAtMs,
    };
  }
  if (ev.type === "planApprovalResolved") {
    const keep =
      prev.pendingPlanApproval && prev.pendingPlanApproval.requestId !== ev.requestId
        ? prev.pendingPlanApproval
        : null;
    return {
      ...prev,
      pendingPlanApproval: keep,
      entries: nextEntries,
      updatedAtMs,
    };
  }
  if (ev.type === "backgroundTaskUpdated") {
    const prevTasks = prev.tasks ?? {};
    const existing = prevTasks[ev.taskId];
    return {
      ...prev,
      tasks: {
        ...prevTasks,
        [ev.taskId]: {
          taskId: ev.taskId,
          cmd: ev.cmd,
          cwd: existing?.cwd,
          isDaemon: ev.isDaemon,
          status: normalizeTaskStatus(ev.status),
          exitCode: ev.exitCode ?? null,
          elapsedMs: ev.elapsedMs,
          outputTail: existing?.outputTail,
          truncated: existing?.truncated,
        },
      },
      entries: nextEntries,
      updatedAtMs,
    };
  }
  if (ev.type === "questionRequested") {
    return {
      ...prev,
      pendingQuestion: {
        requestId: ev.requestId,
        turnId: ev.turnId,
        questions: ev.questions,
      },
      entries: nextEntries,
      updatedAtMs,
    };
  }
  if (ev.type === "questionResolved") {
    const keep =
      prev.pendingQuestion && prev.pendingQuestion.requestId !== ev.requestId
        ? prev.pendingQuestion
        : null;
    return {
      ...prev,
      pendingQuestion: keep,
      entries: nextEntries,
      updatedAtMs,
    };
  }
  if (ev.type === "stepLimitReached") {
    return {
      ...prev,
      status: "idle",
      activeTurnId: null,
      pendingPlanApproval: null,
      pendingQuestion: null,
      planPhase: "normal",
      stepLimitReached: {
        turnId: ev.turnId,
        steps: ev.steps,
        maxSteps: ev.maxSteps,
      },
      entries: nextEntries,
      updatedAtMs,
    };
  }
  if (ev.type === "turnMetrics") {
    return {
      ...prev,
      lastMetrics: ev.metrics,
      slotCtx: ev.metrics.slotCtx || prev.slotCtx,
      updatedAtMs,
    };
  }
  if (ev.type === "turnCompleted" || ev.type === "turnCancelled" || ev.type === "error") {
    return {
      ...prev,
      status: "idle",
      activeTurnId: null,
      pendingPlanApproval: null,
      pendingQuestion: null,
      planPhase: "normal",
      activeSeatId: null,
      entries: nextEntries,
      updatedAtMs,
    };
  }

  return { ...prev, entries: nextEntries, updatedAtMs };
}

function activeToolItem(entries: NativeTimelineEntry[]): HarnessTimelineItem[] {
  for (let i = entries.length - 1; i >= 0; i--) {
    const e = entries[i];
    if (e.kind === "tool" && e.status === "running") {
      return [
        {
          id: e.id,
          type: "commandExecution",
          text: e.summary,
          command: e.toolName,
          status: "inProgress",
        },
      ];
    }
  }
  return [];
}

export function toHarnessThreadStates(
  sessions: Record<string, NativeSessionView>,
): Record<string, HarnessThreadState> {
  const out: Record<string, HarnessThreadState> = {};
  for (const [id, s] of Object.entries(sessions)) {
    out[id] = {
      id,
      title: s.title,
      cwd: s.cwd,
      seatId: s.seatId,
      status: s.status,
      activeTurnId: s.activeTurnId,
      items: activeToolItem(s.entries),
      totalTokens: s.lastMetrics?.promptTokens,
      tokenUsage: s.lastMetrics
        ? {
            lastInput: s.lastMetrics.promptTokens,
            lastCached: s.lastMetrics.cachedTokens,
            lastOutput: s.lastMetrics.completionTokens,
            lastReasoning: s.lastMetrics.reasoningTokens,
            totalTokens: s.lastMetrics.promptTokens + s.lastMetrics.completionTokens,
          }
        : undefined,
      parentThreadId: null,
      agentRole: "root",
      updatedAt: s.updatedAtMs,
      loaded: true,
    };

    for (const sub of Object.values(s.subagents)) {
      out[sub.agentId] = {
        id: sub.agentId,
        title: sub.name,
        cwd: s.cwd,
        seatId: sub.seatId || s.seatId,
        status: sub.status === "running" ? "active" : "idle",
        activeTurnId: sub.status === "running" ? sub.agentId : null,
        items: activeToolItem(sub.entries),
        totalTokens: sub.lastMetrics?.promptTokens,
        tokenUsage: sub.lastMetrics
          ? {
              lastInput: sub.lastMetrics.promptTokens,
              lastCached: sub.lastMetrics.cachedTokens,
              lastOutput: sub.lastMetrics.completionTokens,
              lastReasoning: sub.lastMetrics.reasoningTokens,
              totalTokens: sub.lastMetrics.promptTokens + sub.lastMetrics.completionTokens,
            }
          : undefined,
        parentThreadId: id,
        agentNickname: sub.name,
        agentRole: sub.role,
        slotId: sub.slotId,
        seatAlias: sub.seatAlias,
        subagentStatus: sub.status,
        updatedAt: sub.updatedAtMs,
        loaded: true,
      };
    }
  }
  return out;
}
