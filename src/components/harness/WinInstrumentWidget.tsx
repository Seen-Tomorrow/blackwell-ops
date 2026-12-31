import { memo, useMemo, useState } from "react";
import styles from "./WinInstrumentWidget.module.css";

export type WinInstrumentKind = "disk" | "events" | "hw" | "net" | "generic";

type HwDeviceRow = {
  cls: string;
  name: string;
  meta: string;
  instanceId: string;
  tone: "ok" | "warn" | "err" | "neutral";
  chain: string[];
};

const TONE_CLASS: Record<"ok" | "warn" | "err" | "neutral", string> = {
  ok: styles.toneOk,
  warn: styles.toneWarn,
  err: styles.toneErr,
  neutral: "",
};

const OP_LABEL: Record<string, string> = {
  disk_health: "DISK HEALTH",
  events: "EVENT LOGS",
  hw_tree: "HARDWARE TREE",
  net_adapters: "NETWORK ADAPTERS",
  net_diag: "NETWORK DIAG",
  firewall_rules: "FIREWALL RULES",
  services: "SERVICES",
  ports: "LISTENING PORTS",
  who_locks: "FILE LOCKS",
  pe_inspect: "PE INSPECT",
  autoruns: "AUTORUNS",
  reg_read: "REGISTRY READ",
};

function kindFromOp(op: string): WinInstrumentKind {
  if (op === "disk_health") return "disk";
  if (op === "events") return "events";
  if (op === "hw_tree") return "hw";
  if (op === "net_adapters" || op === "net_diag" || op === "firewall_rules") return "net";
  return "generic";
}

function classifyLineTone(line: string): "ok" | "warn" | "err" | "neutral" {
  const lower = line.toLowerCase();
  if (
    lower.includes("critical") ||
    lower.includes("unhealthy") ||
    lower.includes("error") ||
    lower.includes("fail") ||
    lower.includes("disconnected") ||
    lower.includes("code=") ||
    lower.includes("cm_prob=")
  ) {
    return "err";
  }
  if (lower.includes("warning") || lower.includes("degraded")) {
    return "warn";
  }
  if (
    lower.includes("healthy") ||
    lower.includes("[up,") ||
    lower.includes("[up]") ||
    lower.includes(" ok") ||
    lower.startsWith("ok")
  ) {
    return "ok";
  }
  return "neutral";
}

export function parseHwTree(output: string): { header: string; devices: HwDeviceRow[] } | null {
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

export function detectWinInstrument(output: string): WinInstrumentKind | null {
  if (!output) return null;
  if (output.startsWith("Physical Disks (")) return "disk";
  if (output.startsWith("Event Log '")) return "events";
  if (output.startsWith("Matched ") && output.includes("PnP device(s):")) return "hw";
  if (
    output.startsWith("Network Adapters (") ||
    output.startsWith("Net Diag:") ||
    output.startsWith("Network Diagnostics:")
  ) {
    return "net";
  }
  return null;
}

const WinInstrumentWidget = memo(function WinInstrumentWidget({
  kind,
  title,
  output,
}: {
  kind: WinInstrumentKind;
  title?: string;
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

  const label =
    title ??
    (kind === "disk"
      ? "DISK HEALTH"
      : kind === "events"
        ? "EVENT LOGS"
        : kind === "net"
          ? "NETWORK STACK"
          : kind === "hw"
            ? parsedHw
              ? `HARDWARE TREE · ${parsedHw.header}`
              : "HARDWARE TREE"
            : "WINDOWS DIAGNOSTICS");

  if (showRaw) {
    return (
      <div className={styles.winWidget}>
        <div className={styles.winBar}>
          <span>{label} · RAW</span>
          <button
            type="button"
            className={styles.winToggle}
            onClick={() => setShowRaw(false)}
          >
            Card view
          </button>
        </div>
        <pre className={styles.rawPre}>{output}</pre>
      </div>
    );
  }

  return (
    <div className={styles.winWidget}>
      <div className={styles.winBar}>
        <span className={styles.winBarTitle}>{label}</span>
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
            const tone = classifyLineTone(line);
            return (
              <div
                key={i}
                className={`${styles.winRow}${TONE_CLASS[tone] ? ` ${TONE_CLASS[tone]}` : ""}`}
              >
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

export type WinDiagSection = {
  op: string;
  elapsed: string;
  body: string;
};

export function parseWinDiagBatch(output: string): WinDiagSection[] {
  const headerRe = /^===\s*\[\d+\]\s*win_diag:([a-z0-9_]+)\s*\(([^)]*)\)\s*===$/gm;
  const matches: Array<{ op: string; elapsed: string; start: number; bodyStart: number }> = [];
  let m: RegExpExecArray | null;
  while ((m = headerRe.exec(output)) !== null) {
    matches.push({
      op: m[1],
      elapsed: m[2].trim(),
      start: m.index,
      bodyStart: m.index + m[0].length,
    });
  }
  if (matches.length === 0) return [];
  return matches.map((cur, idx) => {
    const end = idx + 1 < matches.length ? matches[idx + 1].start : output.length;
    return {
      op: cur.op,
      elapsed: cur.elapsed,
      body: output.slice(cur.bodyStart, end).trim(),
    };
  });
}

export const WinDiagBatchView = memo(function WinDiagBatchView({ output }: { output: string }) {
  const [showRawAll, setShowRawAll] = useState(false);
  const sections = useMemo(() => parseWinDiagBatch(output), [output]);
  const singleKind = useMemo(
    () => (sections.length === 0 ? detectWinInstrument(output) : null),
    [sections.length, output],
  );

  if (sections.length === 0) {
    if (singleKind) {
      return <WinInstrumentWidget kind={singleKind} output={output} />;
    }
    return <pre className={styles.rawPre}>{output}</pre>;
  }

  if (showRawAll) {
    return (
      <div className={styles.batchWrap}>
        <div className={styles.batchBar}>
          <span>WIN_DIAG_BATCH · {sections.length} OPS (RAW)</span>
          <button
            type="button"
            className={styles.winToggle}
            onClick={() => setShowRawAll(false)}
          >
            Cards
          </button>
        </div>
        <pre className={styles.rawPre}>{output}</pre>
      </div>
    );
  }

  return (
    <div className={styles.batchWrap}>
      <div className={styles.batchBar}>
        <span>WIN_DIAG_BATCH · {sections.length} {sections.length === 1 ? "OP" : "OPS"}</span>
        <button
          type="button"
          className={styles.winToggle}
          onClick={() => setShowRawAll(true)}
        >
          Raw
        </button>
      </div>
      {sections.map((sec, idx) => {
        const baseLabel = OP_LABEL[sec.op] ?? sec.op.toUpperCase();
        const title = sec.elapsed ? `${baseLabel} · ${sec.elapsed}` : baseLabel;
        return (
          <WinInstrumentWidget
            key={`${sec.op}-${idx}`}
            kind={kindFromOp(sec.op)}
            title={title}
            output={sec.body}
          />
        );
      })}
    </div>
  );
});

export default WinInstrumentWidget;
