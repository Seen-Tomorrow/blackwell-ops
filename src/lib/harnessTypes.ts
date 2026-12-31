import { invoke } from "@tauri-apps/api/core";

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

export type HarnessTokenUsage = {
  lastInput: number;
  lastCached: number;
  lastOutput: number;
  lastReasoning: number;
  totalTokens: number;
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
  tokenUsage?: HarnessTokenUsage;
  parentThreadId?: string | null;
  agentNickname?: string | null;
  agentRole?: string | null;
  slotId?: number | null;
  seatAlias?: string | null;
  subagentStatus?: "running" | "queued" | "completed" | "failed" | "cancelled";
  updatedAt?: number;
  loaded?: boolean;
  lastError?: string | null;
  compacting?: boolean;
  compactedAt?: number;
};

export const openWorkspaceFolderDialog = () =>
  invoke<string | null>("open_folder_dialog", { title: "Select workspace folder" });

export function formatRelativeAge(tsMs?: number, nowMs = Date.now()): string {
  if (!tsMs || tsMs <= 0) return "";
  const diffSec = Math.max(0, Math.floor((nowMs - tsMs) / 1000));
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
