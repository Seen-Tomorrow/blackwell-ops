import { memo, useEffect, useMemo, useRef, useState } from "react";
import type { HarnessTimelineItem } from "../../lib/harnessClient";
import HarnessMarkdown from "./HarnessMarkdown";
import styles from "./HarnessTimeline.module.css";

const TONE_CLASS: Record<"ok" | "warn" | "err" | "neutral", string> = {
  ok: styles.toneOk,
  warn: styles.toneWarn,
  err: styles.toneErr,
  neutral: "",
};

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
    <div className={styles.thinking}>
      <button
        type="button"
        className={styles.thinkingToggle}
        onClick={() => setOpen((v) => !v)}
      >
        <span>{open ? "▾" : "▸"}</span>
        <span>{isRunning ? "Thinking..." : "Thought process"}</span>
      </button>
      {open && <pre className={styles.thinkingBody}>{text}</pre>}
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
      <div className={styles.winWidget}>
        <div className={styles.winBar}>
          <span>RAW OUTPUT</span>
          <button
            type="button"
            className={styles.winToggle}
            onClick={() => setShowRaw(false)}
          >
            Card view
          </button>
        </div>
        <pre className={styles.toolOut}>{output}</pre>
      </div>
    );
  }

  return (
    <div className={styles.winWidget}>
      <div className={styles.winBar}>
        <span>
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
          className={styles.winToggle}
          onClick={() => setShowRaw(true)}
        >
          Raw
        </button>
      </div>
      {parsedHw ? (
        <div className={styles.winRows}>
          {parsedHw.devices.slice(0, 10).map((dev, i) => (
            <div
              key={i}
              className={`${styles.hwCard}${TONE_CLASS[dev.tone] ? ` ${TONE_CLASS[dev.tone]}` : ""}`}
              title={dev.instanceId}
            >
              <div className={styles.hwTop}>
                <span className={styles.hwCls}>{dev.cls}</span>
                <span className={styles.hwName}>{dev.name}</span>
                <span className={styles.hwMeta}>{dev.meta}</span>
              </div>
              {dev.chain.length > 0 && (
                <div className={styles.hwChain}>
                  {dev.chain.map((hop, j) => (
                    <span key={j} className={styles.hwHop}>
                      {j > 0 && <span className={styles.hwArrow}>←</span>}
                      <span>{hop}</span>
                    </span>
                  ))}
                </div>
              )}
            </div>
          ))}
          {parsedHw.devices.length > 10 && (
            <div className={styles.winMore}>
              +{parsedHw.devices.length - 10} more devices (click Raw)
            </div>
          )}
        </div>
      ) : (
        <div className={styles.winRows}>
          {lines.slice(0, 14).map((line, i) => {
            const lower = line.toLowerCase();
            const tone: "ok" | "warn" | "err" | "neutral" =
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
              <div key={i} className={`${styles.winRow}${TONE_CLASS[tone] ? ` ${TONE_CLASS[tone]}` : ""}`}>
                {line}
              </div>
            );
          })}
          {lines.length > 14 && (
            <div className={styles.winMore}>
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
      className={`${styles.toolCard}${
        item.guardFlag?.action === "blocked"
          ? ` ${styles.toolCardGuardBlocked}`
          : item.guardFlag?.action === "prompted"
            ? ` ${styles.toolCardGuardPrompted}`
            : item.status === "failed"
              ? ` ${styles.toolCardFailed}`
              : isInProgress
                ? ` ${styles.toolCardRunning}`
                : ""
      }`}
    >
      <button
        type="button"
        className={styles.toolHeader}
        onClick={() => {
          userToggledRef.current = true;
          setOpen((v) => !v);
        }}
      >
        <span className={styles.toolBadge}>{badge}</span>
        {item.guardFlag && (
          <span
            className={`${styles.toolGuardPill} ${
              item.guardFlag.action === "blocked"
                ? styles.toolGuardBlocked
                : styles.toolGuardPrompted
            }`}
            title={`Delete Guard: ${item.guardFlag.reason}`}
          >
            {item.guardFlag.action === "blocked" ? "GUARD BLOCKED" : "GUARD ASK"}
          </span>
        )}
        <span className={styles.toolPreview}>{preview}</span>
        <span
          className={`${styles.toolStatus}${
            isInProgress ? ` ${styles.toolStatusRunning}` : ""
          }`}
        >
          {isInProgress && <span className={styles.toolPulse} aria-hidden="true" />}
          {statusLabel} {open ? "▾" : "▸"}
        </span>
      </button>
      {open && (
        <div className={styles.toolBody}>
          {item.guardFlag && (
            <div className={styles.toolGuardNote}>
              DELETE GUARD · {item.guardFlag.reason} (
              {item.guardFlag.action === "blocked" ? "blocked" : "approval requested"})
            </div>
          )}
          {item.command && !isMcpCmd && (
            <pre className={styles.toolCmd}>$ {item.command}</pre>
          )}
          {item.diff && <pre className={styles.toolOut}>{item.diff}</pre>}
          {item.output &&
            (winKind ? (
              <WinInstrumentWidget kind={winKind} output={item.output} />
            ) : (
              <pre className={styles.toolOut}>{item.output}</pre>
            ))}
          {!item.command && !item.diff && !item.output && item.text && (
            <pre className={styles.toolOut}>{item.text}</pre>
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
    <div ref={scrollRef} className={styles.timeline} onScroll={handleScroll}>
      <div className={styles.threadCol}>
        {items.map((item) => {
          if (item.type === "userMessage") {
            return (
              <div key={item.id} className={styles.msgUser}>
                {item.images && item.images.length > 0 && (
                  <div className={styles.msgImages}>
                    {item.images.map((src, idx) => (
                      <img key={idx} src={src} alt="" className={styles.msgImage} />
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
              <div key={item.id} className={styles.msgAssistant}>
                <HarnessMarkdown content={item.text} />
              </div>
            );
          }
          if (!item.text.trim() && !item.filePath) {
            return null;
          }
          if (item.filePath) {
            return (
              <div key={item.id} className={styles.toolCard}>
                <div className={styles.toolHeader}>
                  <span className={styles.toolBadge}>VIEW</span>
                  <span className={styles.toolPreview}>{item.filePath}</span>
                </div>
              </div>
            );
          }
          return (
            <div key={item.id} className={styles.card}>
              <pre className={styles.cardPre}>{item.text}</pre>
            </div>
          );
        })}
      </div>
    </div>
  );
});

export default HarnessTimeline;
