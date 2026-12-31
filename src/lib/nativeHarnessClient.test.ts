import { describe, expect, it } from "vitest";
import {
  applyNativeAgentEvent,
  buildEntriesFromMessages,
  extractLatestPlanFromMessages,
  toHarnessThreadStates,
  type NativeEventEnvelope,
  type NativeSessionView,
} from "./nativeHarnessClient";

function baseSession(): NativeSessionView {
  return {
    id: "nat-1",
    title: "New Session",
    cwd: "C:\\repo",
    seatId: "seat:0",
    status: "idle",
    activeTurnId: null,
    entries: [],
    subagents: {},
    plan: [],
    planExplanation: null,
    lastMetrics: null,
    slotCtx: 65536,
    updatedAtMs: 1000,
  };
}

function wrap(event: NativeEventEnvelope["event"], agentId = "root"): NativeEventEnvelope {
  return {
    schemaVersion: 1,
    tsMs: 2000,
    sessionId: "nat-1",
    agentId,
    event,
  };
}

describe("nativeHarnessClient reducer & adapters", () => {
  it("streams reasoning, text, tools, metrics, and completes cleanly", () => {
    let s = baseSession();
    s = applyNativeAgentEvent(
      s,
      wrap({
        type: "turnStarted",
        turnId: "t1",
        userText: "Fix unit test",
        seatId: "seat:0",
        slotId: 0,
      }),
    );
    expect(s.status).toBe("active");
    expect(s.title).toBe("Fix unit test");

    s = applyNativeAgentEvent(s, wrap({ type: "reasoningDelta", turnId: "t1", delta: "Check " }));
    s = applyNativeAgentEvent(s, wrap({ type: "reasoningDelta", turnId: "t1", delta: "file." }));
    s = applyNativeAgentEvent(
      s,
      wrap({
        type: "toolExecutionStarted",
        turnId: "t1",
        callId: "c1",
        toolName: "edit_file",
        summary: "src/lib.rs (1 edit)",
      }),
    );
    s = applyNativeAgentEvent(
      s,
      wrap({
        type: "toolExecutionFinished",
        turnId: "t1",
        callId: "c1",
        toolName: "edit_file",
        ok: true,
        durationMs: 7,
        output: "Applied 1 edit",
        diff: "--- a/src/lib.rs\n+++ b/src/lib.rs\n-a\n+b",
        filePath: "src/lib.rs",
      }),
    );
    s = applyNativeAgentEvent(s, wrap({ type: "textDelta", turnId: "t1", delta: "Done." }));
    s = applyNativeAgentEvent(
      s,
      wrap({
        type: "turnMetrics",
        turnId: "t1",
        metrics: {
          turnIndex: 1,
          promptTokens: 2000,
          cachedTokens: 1900,
          completionTokens: 25,
          reasoningTokens: 10,
          cacheHitPct: 95,
          promptTps: 2400,
          decodeTps: 130,
          slotId: 0,
          slotCtx: 65536,
          recoveredRawToolCall: false,
          elapsedMs: 250,
        },
      }),
    );
    s = applyNativeAgentEvent(
      s,
      wrap({ type: "turnCompleted", turnId: "t1", finalText: "Done.", steps: 2 }),
    );

    expect(s.status).toBe("idle");
    expect(s.lastMetrics?.cacheHitPct).toBe(95);
    const threads = toHarnessThreadStates({ [s.id]: s });
    expect(threads["nat-1"].tokenUsage?.lastCached).toBe(1900);
  });

  it("tracks subagent lifecycle and adapts subagents into HarnessSwarmStrip threads", () => {
    let s = baseSession();
    s = applyNativeAgentEvent(
      s,
      wrap(
        {
          type: "subagentSpawned",
          turnId: "t1",
          subagentId: "sub-1-worker",
          name: "parser-fix",
          role: "worker",
          seatId: "seat:1",
          seatAlias: "WORKER",
          slotId: 0,
          taskPreview: "Fix parser",
        },
        "sub-1-worker",
      ),
    );
    s = applyNativeAgentEvent(
      s,
      wrap(
        {
          type: "toolExecutionStarted",
          turnId: "t1-sub",
          callId: "c-sub",
          toolName: "exec_batch",
          summary: "cargo test",
        },
        "sub-1-worker",
      ),
    );

    const threads = toHarnessThreadStates({ [s.id]: s });
    expect(threads["sub-1-worker"].parentThreadId).toBe("nat-1");
    expect(threads["sub-1-worker"].agentNickname).toBe("parser-fix");
    expect(threads["sub-1-worker"].status).toBe("active");
    expect(threads["sub-1-worker"].items[0]?.command).toBe("exec_batch");

    s = applyNativeAgentEvent(
      s,
      wrap(
        {
          type: "subagentCompleted",
          turnId: "t1",
          subagentId: "sub-1-worker",
          name: "parser-fix",
          role: "worker",
          status: "completed",
          summary: "Fixed parser",
          filesModified: ["src/parser.rs"],
          elapsedMs: 420,
          promptTokens: 800,
          cachedTokens: 600,
          completionTokens: 40,
        },
        "sub-1-worker",
      ),
    );
    expect(s.subagents["sub-1-worker"].status).toBe("completed");
    expect(s.subagents["sub-1-worker"].filesModified).toEqual(["src/parser.rs"]);
  });

  it("reconstructs timeline entries from persisted JSONL messages", () => {
    const entries = buildEntriesFromMessages([
      { role: "system", content: "sys" },
      { role: "user", content: "hello" },
      {
        role: "assistant",
        content: null,
        tool_calls: [{ id: "c1", name: "read_file", arguments: "{\"path\":\"a.rs\"}" }],
      },
      { role: "tool", tool_call_id: "c1", name: "read_file", content: "1: fn main() {}" },
      { role: "assistant", content: "Read a.rs.", reasoning_content: "Looks good." },
    ]);
    expect(entries).toHaveLength(3);
    expect(entries[0].kind).toBe("user");
    expect(entries[1].kind).toBe("tool");
    expect(entries[2].kind).toBe("assistant");
  });

  it("handles mid-turn steer injection and multimodal user messages", () => {
    const liveImg = {
      kind: "image" as const,
      mime: "image/png",
      name: "ui.png",
      sizeBytes: 2048,
      source: "C:\\tmp\\ui.png",
    };
    const liveVid = {
      kind: "video" as const,
      mime: "video/mp4",
      name: "clip.mp4",
      sizeBytes: 54_000_000,
      source: "C:\\tmp\\clip.mp4",
    };

    let s = baseSession();
    s = applyNativeAgentEvent(
      s,
      wrap({
        type: "turnStarted",
        turnId: "t2",
        userText: "Refactor parser",
        seatId: "seat:0",
        slotId: 0,
        attachments: [liveImg, liveVid],
      }),
    );
    s = applyNativeAgentEvent(
      s,
      wrap({
        type: "steerInjected",
        turnId: "t2",
        text: "Keep public function signatures unchanged",
      }),
    );
    s = applyNativeAgentEvent(
      s,
      wrap({
        type: "fileCheckpointUpdated",
        turnId: "t2",
        fileCount: 2,
        relPath: "src/parser.rs",
      }),
    );

    expect(s.entries).toHaveLength(2);
    if (s.entries[0].kind === "user") {
      expect(s.entries[0].attachments).toEqual([liveImg, liveVid]);
    }
    expect(s.entries[1].kind).toBe("user");
    if (s.entries[1].kind === "user") {
      expect(s.entries[1].isSteer).toBe(true);
      expect(s.entries[1].text).toContain("Keep public function signatures");
    }

    const rebuilt = buildEntriesFromMessages([
      { role: "user", content: "Inspect UI", attachments: [liveImg, liveVid] },
      { role: "user", content: "[USER STEER] Use dark theme" },
    ]);
    expect(rebuilt).toHaveLength(2);
    if (rebuilt[0].kind === "user") {
      expect(rebuilt[0].attachments).toEqual([liveImg, liveVid]);
      expect(rebuilt[0].isSteer).toBe(false);
    }
    if (rebuilt[1].kind === "user") {
      expect(rebuilt[1].isSteer).toBe(true);
      expect(rebuilt[1].text).toBe("Use dark theme");
    }
  });

  it("updates live plan steps from planUpdated events and reloads from message history", () => {
    let s = baseSession();
    s = applyNativeAgentEvent(
      s,
      wrap({
        type: "planUpdated",
        turnId: "t3",
        explanation: "Step 1 complete",
        steps: [
          { title: "Inspect repo", status: "completed" },
          { title: "Patch module", status: "in_progress" },
          { title: "Run tests", status: "pending" },
        ],
      }),
    );
    expect(s.plan).toHaveLength(3);
    expect(s.plan[0].status).toBe("completed");
    expect(s.planExplanation).toBe("Step 1 complete");

    const extracted = extractLatestPlanFromMessages([
      {
        role: "assistant",
        content: null,
        tool_calls: [
          {
            id: "c1",
            name: "update_plan",
            arguments: JSON.stringify({
              explanation: "Done",
              steps: [{ title: "Ship feature", status: "completed" }],
            }),
          },
        ],
      },
    ]);
    expect(extracted.steps).toEqual([{ title: "Ship feature", status: "completed" }]);
    expect(extracted.explanation).toBe("Done");
  });
});
