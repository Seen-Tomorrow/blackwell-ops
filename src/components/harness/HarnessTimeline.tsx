import { memo, useEffect, useMemo, useRef, useState } from "react";
import type { HarnessTimelineItem } from "../../lib/harnessClient";
import HarnessMarkdown from "./HarnessMarkdown";

const ReasoningAccordion = memo(function ReasoningAccordion({
  text,
  isRunning,
}: {
  text: string;
  isRunning: boolean;
}) {
  const [open, setOpen] = useState(false);
  if (!text.trim()) return null;

  return (
    <div className="harness-thinking">
      <button
        type="button"
        className="harness-thinking__toggle type-tiny"
        onClick={() => setOpen((v) => !v)}
      >
        <span>{open ? "▾" : "▸"}</span>
        <span>{isRunning ? "Thinking..." : "Thought process"}</span>
      </button>
      {open && <pre className="harness-thinking__body type-tiny">{text}</pre>}
    </div>
  );
});

type HwDeviceRow = {
  cls: string;
  name: string;
  meta: string;
  instanceId: string;
  tone: "ok" | "warn" | "err" | "neutral";
  chain: string[];
};

function parseHwTree(output: string): { header: string; devices: HwDeviceRow[] } | null {
  const rawLines = output.split(/\r?\n/).map((l) => l.trim()).filter(Boolean);
  if (rawLines.length === 0) return null;
  const header = rawLines[0];
  const devices: HwDeviceRow[] = [];
  for (let i = 1; i < rawLines.length; i++) {
    const line = rawLines[i];
    const m = line.match(/^-\s*\[([^\]]+)\]\s*(.+?)\s*\(([^)]*)\)\s*\|\s*(.+)$/);
    if (m) {
      const [, cls, name, meta, instanceId] = m;
      const lower = meta.toLowerCase();
      const tone: HwDeviceRow["tone"] =
        lower.includes("error") || lower.includes("cm_prob=")
          ? "err"
          : lower.includes("degraded") || lower.includes("unknown")
            ? "warn"
            : lower.includes("status=ok")
              ? "ok"
              : "neutral";
      devices.push({ cls, name, meta, instanceId, tone, chain: [] });
    } else if (line.startsWith("parent chain:") && devices.length > 0) {
      const rest = line.slice("parent chain:".length).trim();
      const hops = rest
        .split(/\s*(?:<-|←)\s*/)
        .map((h) => h.replace(/\s*\[[^\]]+\]\s*$/, "").trim())
        .filter(Boolean);
      devices[devices.length - 1].chain = hops;
    }
  }
  return devices.length > 0 ? { header, devices } : null;
}

const WinInstrumentWidget = memo(function WinInstrumentWidget({
  kind,
  output,
}: {
  kind: "disk" | "events" | "hw" | "net";
  output: string;
}) {
  const [showRaw, setShowRaw] = useState(false);
  const lines = useMemo(
    () =>
      output
        .split(/\r?\n/)
        .map((l) => l.trim())
        .filter((l) => l.length > 0 && !l.startsWith("---")),
    [output],
  );
  const parsedHw = useMemo(
    () => (kind === "hw" ? parseHwTree(output) : null),
    [kind, output],
  );

  if (showRaw) {
    return (
      <div className="harness-win-widget">
        <div className="harness-win-widget__bar">
          <span className="type-tiny">RAW OUTPUT</span>
          <button
            type="button"
            className="harness-win-widget__toggle type-tiny"
            onClick={() => setShowRaw(false)}
          >
            Card view
          </button>
        </div>
        <pre className="harness-tool-card__out type-tiny">{output}</pre>
      </div>
    );
  }

  return (
    <div className="harness-win-widget">
      <div className="harness-win-widget__bar">
        <span className="type-tiny">
          {kind === "disk"
            ? "DISK HEALTH"
            : kind === "events"
              ? "EVENT LOGS"
              : kind === "net"
                ? "NETWORK STACK"
                : parsedHw
                  ? `HARDWARE TREE · ${parsedHw.header}`
                  : "HARDWARE TREE"}
        </span>
        <button
          type="button"
          className="harness-win-widget__toggle type-tiny"
          onClick={() => setShowRaw(true)}
        >
          Raw
        </button>
      </div>
      {parsedHw ? (
        <div className="harness-win-widget__rows">
          {parsedHw.devices.slice(0, 10).map((dev, i) => (
            <div
              key={i}
              className={`harness-hw-card harness-win-widget__row--${dev.tone}`}
              title={dev.instanceId}
            >
              <div className="harness-hw-card__top">
                <span className="harness-hw-card__cls type-tiny">{dev.cls}</span>
                <span className="harness-hw-card__name type-tiny">{dev.name}</span>
                <span className="harness-hw-card__meta type-tiny">{dev.meta}</span>
              </div>
              {dev.chain.length > 0 && (
                <div className="harness-hw-card__chain type-tiny">
                  {dev.chain.map((hop, j) => (
                    <span key={j} className="harness-hw-card__hop">
                      {j > 0 && <span className="harness-hw-card__arrow">←</span>}
                      <span>{hop}</span>
                    </span>
                  ))}
                </div>
              )}
            </div>
          ))}
          {parsedHw.devices.length > 10 && (
            <div className="harness-win-widget__more type-tiny">
              +{parsedHw.devices.length - 10} more devices (click Raw)
            </div>
          )}
        </div>
      ) : (
        <div className="harness-win-widget__rows">
          {lines.slice(0, 14).map((line, i) => {
            const lower = line.toLowerCase();
            const tone =
              lower.includes("critical") ||
              lower.includes("unhealthy") ||
              lower.includes("error") ||
              lower.includes("fail") ||
              lower.includes("disconnected") ||
              lower.includes("code=")
                ? "err"
                : lower.includes("warning") || lower.includes("degraded")
                  ? "warn"
                  : lower.includes("healthy") ||
                      lower.includes("[up,") ||
                      lower.includes("[up]") ||
                      lower.includes(" ok") ||
                      lower.startsWith("ok")
                    ? "ok"
                    : "neutral";
            return (
              <div key={i} className={`harness-win-widget__row harness-win-widget__row--${tone} type-tiny`}>
                {line}
              </div>
            );
          })}
          {lines.length > 14 && (
            <div className="harness-win-widget__more type-tiny">
              +{lines.length - 14} more lines (click Raw)
            </div>
          )}
        </div>
      )}
    </div>
  );
});

function detectWinInstrument(
  item: HarnessTimelineItem,
): "disk" | "events" | "hw" | "net" | null {
  if (!item.output) return null;
  const cmd = (item.command ?? "").toLowerCase();
  const out = item.output;
  if (cmd.includes("win_disk_health") || out.startsWith("Physical Disks (")) return "disk";
  if (cmd.includes("win_events") || out.startsWith("Event Log '")) return "events";
  if (
    cmd.includes("win_hw_tree") ||
    (out.startsWith("Matched ") && out.includes("PnP device(s):"))
  ) {
    return "hw";
  }
  if (
    cmd.includes("win_net_adapters") ||
    cmd.includes("win_net_diag") ||
    out.startsWith("Network Adapters (") ||
    out.startsWith("Net Diag:") ||
    out.startsWith("Network Diagnostics:")
  ) {
    return "net";
  }
  return null;
}

const ToolCard = memo(function ToolCard({ item }: { item: HarnessTimelineItem }) {
  const isDone = item.status === "completed" || item.status === "failed";
  const isInProgress = !isDone;
  const winKind = detectWinInstrument(item);
  const [open, setOpen] = useState(() => !isDone || winKind !== null);
  const userToggledRef = useRef(false);
  const isMcpCmd =
    typeof item.command === "string" &&
    (item.command.startsWith("blackwell.") ||
      item.command.startsWith("win_") ||
      item.command.startsWith("web_") ||
      item.command === "read_file" ||
      item.command === "grep_search" ||
      item.command === "find_files" ||
      item.command === "code_outline" ||
      item.command === "fs_batch");
  const badge = item.type === "fileChange" ? "EDIT" : isMcpCmd ? "MCP" : "SHELL";
  const preview = item.command || item.filePath || item.text || badge;
  const statusLabel =
    item.status === "inProgress"
      ? "IN PROGRESS"
      : (item.status ?? "running").toUpperCase();

  useEffect(() => {
    if (isDone && !userToggledRef.current) {
      setOpen(winKind !== null);
    }
  }, [isDone, winKind]);

  return (
    <div
      className={`harness-tool-card ${
        item.guardFlag?.action === "blocked"
          ? "harness-tool-card--guard-blocked"
          : item.guardFlag?.action === "prompted"
            ? "harness-tool-card--guard-prompted"
            : item.status === "failed"
              ? "harness-tool-card--failed"
              : isInProgress
                ? "harness-tool-card--running"
                : ""
      }`}
    >
      <button
        type="button"
        className="harness-tool-card__header"
        onClick={() => {
          userToggledRef.current = true;
          setOpen((v) => !v);
        }}
      >
        <span className="harness-tool-card__badge type-tiny">{badge}</span>
        {item.guardFlag && (
          <span
            className={`harness-tool-card__guard-pill type-tiny ${
              item.guardFlag.action === "blocked"
                ? "harness-tool-card__guard-pill--blocked"
                : "harness-tool-card__guard-pill--prompted"
            }`}
            title={`Delete Guard: ${item.guardFlag.reason}`}
          >
            {item.guardFlag.action === "blocked" ? "GUARD BLOCKED" : "GUARD ASK"}
          </span>
        )}
        <span className="harness-tool-card__preview type-tiny">{preview}</span>
        <span
          className={`harness-tool-card__status type-tiny${
            isInProgress ? " harness-tool-card__status--running" : ""
          }`}
        >
          {isInProgress && <span className="harness-tool-card__pulse" aria-hidden="true" />}
          {statusLabel} {open ? "▾" : "▸"}
        </span>
      </button>
      {open && (
        <div className="harness-tool-card__body">
          {item.guardFlag && (
            <div className="harness-tool-card__guard-note type-tiny">
              DELETE GUARD · {item.guardFlag.reason} (
              {item.guardFlag.action === "blocked" ? "blocked" : "approval requested"})
            </div>
          )}
          {item.command && !isMcpCmd && (
            <pre className="harness-tool-card__cmd type-tiny">$ {item.command}</pre>
          )}
          {item.diff && <pre className="harness-tool-card__out type-tiny">{item.diff}</pre>}
          {item.output &&
            (winKind ? (
              <WinInstrumentWidget kind={winKind} output={item.output} />
            ) : (
              <pre className="harness-tool-card__out type-tiny">{item.output}</pre>
            ))}
          {!item.command && !item.diff && !item.output && item.text && (
            <pre className="harness-tool-card__out type-tiny">{item.text}</pre>
          )}
        </div>
      )}
    </div>
  );
});

const HarnessTimeline = memo(function HarnessTimeline({
  items,
  isRunning,
  showThinking = true,
}: {
  items: HarnessTimelineItem[];
  isRunning: boolean;
  showThinking?: boolean;
  onWatchThread?: (threadId: string) => void;
}) {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const stickToBottomRef = useRef(true);

  const handleScroll = () => {
    const el = scrollRef.current;
    if (!el) return;
    stickToBottomRef.current = el.scrollHeight - el.scrollTop - el.clientHeight < 64;
  };

  useEffect(() => {
    const el = scrollRef.current;
    if (el && stickToBottomRef.current) {
      el.scrollTop = el.scrollHeight;
    }
  }, [items]);

  return (
    <div ref={scrollRef} className="harness-timeline" onScroll={handleScroll}>
      <div className="harness-thread-col">
        {items.map((item) => {
          if (item.type === "userMessage") {
            return (
              <div key={item.id} className="harness-msg-user type-body">
                {item.images && item.images.length > 0 && (
                  <div className="harness-msg-images">
                    {item.images.map((src, idx) => (
                      <img key={idx} src={src} alt="" className="harness-msg-image" />
                    ))}
                  </div>
                )}
                {item.text}
              </div>
            );
          }
          if (item.type === "reasoning") {
            return showThinking ? (
              <ReasoningAccordion key={item.id} text={item.text} isRunning={isRunning} />
            ) : null;
          }
          if (item.type === "commandExecution" || item.type === "fileChange") {
            return <ToolCard key={item.id} item={item} />;
          }
          if (item.type === "subAgentActivity") {
            return null;
          }
          if (item.type === "agentMessage") {
            if (!item.text.trim()) return null;
            return (
              <div key={item.id} className="harness-msg-assistant">
                <HarnessMarkdown content={item.text} />
              </div>
            );
          }
          if (!item.text.trim() && !item.filePath) {
            return null;
          }
          if (item.filePath) {
            return (
              <div key={item.id} className="harness-tool-card">
                <div className="harness-tool-card__header">
                  <span className="harness-tool-card__badge type-tiny">VIEW</span>
                  <span className="harness-tool-card__preview type-tiny">{item.filePath}</span>
                </div>
              </div>
            );
          }
          return (
            <div key={item.id} className="harness-card">
              <pre className="harness-card__pre type-body">{item.text}</pre>
            </div>
          );
        })}
      </div>
    </div>
  );
});

export default HarnessTimeline;
