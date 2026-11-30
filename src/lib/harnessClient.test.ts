import { describe, expect, it } from "vitest";
import {
  applyHarnessRpcEvent,
  formatRelativeAge,
  parseThreadListResponse,
  parseThreadResumeItems,
  type HarnessApprovalPrompt,
  type HarnessThreadState,
} from "./harnessClient";

describe("applyHarnessRpcEvent", () => {
  const baseThread: HarnessThreadState = {
    id: "t1",
    cwd: "C:\\repo",
    seatId: "seat:0",
    status: "idle",
    activeTurnId: null,
    items: [],
  };

  it("streams agentMessage deltas and completes turn", () => {
    let threads: Record<string, HarnessThreadState> = { t1: baseThread };
    let approvals: HarnessApprovalPrompt[] = [];

    ({ threads, approvals } = applyHarnessRpcEvent(threads, approvals, {
      kind: "notification",
      method: "turn/started",
      params: { threadId: "t1", turn: { id: "turn-1" } },
    }));
    expect(threads.t1.status).toBe("active");
    expect(threads.t1.activeTurnId).toBe("turn-1");

    ({ threads, approvals } = applyHarnessRpcEvent(threads, approvals, {
      kind: "notification",
      method: "item/agentMessage/delta",
      params: { threadId: "t1", itemId: "msg-1", delta: "Hello " },
    }));
    ({ threads, approvals } = applyHarnessRpcEvent(threads, approvals, {
      kind: "notification",
      method: "item/agentMessage/delta",
      params: { threadId: "t1", itemId: "msg-1", delta: "Blackwell" },
    }));
    expect(threads.t1.items[0].text).toBe("Hello Blackwell");

    ({ threads, approvals } = applyHarnessRpcEvent(threads, approvals, {
      kind: "notification",
      method: "turn/completed",
      params: { threadId: "t1" },
    }));
    expect(threads.t1.status).toBe("idle");
    expect(threads.t1.activeTurnId).toBeNull();
  });

  it("queues server approval requests", () => {
    const { approvals } = applyHarnessRpcEvent(
      { t1: baseThread },
      [],
      {
        kind: "request",
        requestId: "srv-1",
        method: "item/commandExecution/requestApproval",
        params: { threadId: "t1", command: "git status" },
      },
    );
    expect(approvals).toHaveLength(1);
    expect(approvals[0].summary).toBe("git status");
  });
});

describe("thread list, resume, and relative age", () => {
  it("parses thread/list preview and updatedAt", () => {
    const list = parseThreadListResponse(
      {
        data: [
          {
            id: "t-abc",
            preview: "Fix BOC footer spacing",
            cwd: "C:\\repo\\blackwell-ops",
            updatedAt: 1700000000,
            status: { type: "notLoaded" },
          },
        ],
      },
      "C:\\fallback",
      "seat:0",
    );
    expect(list).toHaveLength(1);
    expect(list[0].title).toBe("Fix BOC footer spacing");
    expect(list[0].cwd).toBe("C:\\repo\\blackwell-ops");
    expect(list[0].loaded).toBe(false);
  });

  it("flattens turns[].items[] from thread/resume", () => {
    const resumed = parseThreadResumeItems({
      thread: {
        preview: "Hello",
        turns: [
          {
            items: [
              { id: "u1", type: "userMessage", content: [{ type: "text", text: "Hi" }] },
              { id: "a1", type: "agentMessage", text: "Hello!" },
            ],
          },
        ],
      },
    });
    expect(resumed.items).toHaveLength(2);
    expect(resumed.items[0].text).toBe("Hi");
    expect(resumed.items[1].text).toBe("Hello!");
  });

  it("formats relative age concisely", () => {
    const now = 1_700_000_000_000;
    expect(formatRelativeAge(1_700_000_000 - 20, now)).toBe("now");
    expect(formatRelativeAge(1_700_000_000 - 300, now)).toBe("5m");
    expect(formatRelativeAge(1_700_000_000 - 7200, now)).toBe("2h");
    expect(formatRelativeAge(1_700_000_000 - 86400 * 3, now)).toBe("3d");
  });
});
