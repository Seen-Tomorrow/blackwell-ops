import { memo, useEffect, useMemo, useRef, useState } from "react";
import {
  isAudioAttachment,
  nativeHarnessMediaPreview,
  type NativeApprovalPrompt,
  type NativeMediaAttachment,
  type NativePlanApprovalPrompt,
  type NativeQuestionAnswer,
  type NativeQuestionPrompt,
  type NativeTimelineEntry,
} from "../../lib/nativeHarnessClient";
import { WinDiagBatchView } from "../harness/WinInstrumentWidget";
import styles from "./NativeHarnessWorkspace.module.css";

const PREVIEW_CACHE_MAX = 64;
const mediaPreviewCache = new Map<string, string | null>();

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(bytes < 10_240 ? 1 : 0)} KB`;
  if (bytes < 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024)).toFixed(bytes < 10 * 1024 * 1024 ? 1 : 0)} MB`;
  }
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

function fileExtLabel(name: string, mime: string): string {
  const dot = name.lastIndexOf(".");
  if (dot >= 0 && dot < name.length - 1) {
    return name.slice(dot + 1).toUpperCase().slice(0, 6);
  }
  const slash = mime.indexOf("/");
  if (slash >= 0 && slash < mime.length - 1) {
    return mime.slice(slash + 1).toUpperCase().replace("X-MATROSKA", "MKV").slice(0, 6);
  }
  return "BIN";
}

function setCachedPreview(source: string, url: string | null) {
  if (mediaPreviewCache.size >= PREVIEW_CACHE_MAX) {
    const firstKey = mediaPreviewCache.keys().next().value;
    if (firstKey !== undefined) mediaPreviewCache.delete(firstKey);
  }
  mediaPreviewCache.set(source, url);
}

export function renderInlineDiff(diff: string) {
  return diff.split("\n").map((line, i) => {
    if (line.startsWith("+") && !line.startsWith("+++")) {
      return (
        <span key={i} className={styles.diffLineAdd}>
          {line}
        </span>
      );
    }
    if (line.startsWith("-") && !line.startsWith("---")) {
      return (
        <span key={i} className={styles.diffLineDel}>
          {line}
        </span>
      );
    }
    if (line.startsWith("@@") || line.startsWith("---") || line.startsWith("+++")) {
      return (
        <span key={i} className={styles.diffLineMeta}>
          {line}
        </span>
      );
    }
    return (
      <span key={i}>
        {line}
        {"\n"}
      </span>
    );
  });
}

function formatToolVerb(toolName: string): string {
  if (toolName.startsWith("mcp__")) {
    const rest = toolName.slice(5);
    const sep = rest.indexOf("__");
    return sep >= 0 ? `MCP · ${rest.slice(sep + 2)}` : `MCP · ${rest}`;
  }
  switch (toolName) {
    case "read_file":
      return "Read";
    case "fs_batch":
      return "Inspect";
    case "grep_search":
      return "Search";
    case "edit_file":
      return "Edit";
    case "write_file":
      return "Write";
    case "exec_batch":
      return "Run";
    case "manage_task":
      return "Task";
    case "win_diag_batch":
      return "Win32 Triage";
    case "win_maint":
      return "Win32 Maint";
    case "web_search":
      return "Web Search";
    case "web_fetch":
      return "Fetch";
    case "spawn_agents":
      return "Spawn Agents";
    case "wait_agents":
      return "Wait Agents";
    case "send_message":
      return "Message Agent";
    case "control_agent":
      return "Control Agent";
    case "update_plan":
      return "Plan";
    case "exit_plan_mode":
      return "Exit Plan";
    case "request_plan_review":
      return "Plan Review";
    case "ask_question":
      return "Question";
    case "schedule":
      return "Schedule";
    case "browser_cdp":
      return "Browser";
    default:
      return toolName;
  }
}

export function formatApprovalHuman(req: NativeApprovalPrompt): {
  badge: string;
  headline: string;
  targets: string[];
  rawCmd: string | null;
} {
  const args = (req.args && typeof req.args === "object"
    ? (req.args as Record<string, unknown>)
    : {}) as Record<string, unknown>;
  const isRecycle = req.toolName === "win_maint" && args.action === "recycle";

  if (isRecycle) {
    const targets: string[] = [];
    if (typeof args.path === "string" && args.path.trim()) targets.push(args.path.trim());
    if (Array.isArray(args.paths)) {
      for (const p of args.paths) {
        if (typeof p === "string" && p.trim()) targets.push(p.trim());
      }
    }
    const count = targets.length || 1;
    return {
      badge: "RECYCLE BIN",
      headline:
        count === 1
          ? "Move 1 item to the Recycle Bin (recoverable)"
          : `Move ${count.toLocaleString()} items to the Recycle Bin (recoverable)`,
      targets,
      rawCmd: null,
    };
  }

  let raw = req.summary;
  if (req.toolName === "exec_batch" && Array.isArray(args.cmds)) {
    raw = args.cmds
      .filter((c): c is string => typeof c === "string")
      .join("\n");
  } else if (typeof args.command === "string" && args.command.trim()) {
    raw = args.command;
  }

  const pathMatches = raw.match(/[A-Za-z]:\\[^\s'";|&)]+/g) ?? [];
  const targets = Array.from(
    new Set(
      pathMatches
        .map((p) => p.replace(/\\\\/g, "\\"))
        .filter((p) => !/\\powershell\\7\\pwsh\.exe$/i.test(p) && !/\\windowspowershell\\/i.test(p)),
    ),
  );

  const r = req.reason.toLowerCase();
  let headline = `Protected ${formatToolVerb(req.toolName)} action`;
  if (r.includes("file delete") || r.includes("rm/unlink") || r.includes("directory delete")) {
    headline = "Permanently delete files (cannot be undone)";
  } else if (r.includes("registry")) {
    headline = "Modify or snapshot Windows Registry entries";
  } else if (r.includes("disk")) {
    headline = "Modify disks or partitions";
  } else if (r.includes("service") || r.includes("boot")) {
    headline = "Modify a Windows service or system entry";
  } else if (r.includes("firewall")) {
    headline = "Modify a firewall or network rule";
  } else if (r.includes("git")) {
    headline = "Run a destructive Git command";
  }

  return {
    badge: `GUARD · ${req.reason || req.toolName}`,
    headline,
    targets,
    rawCmd: raw || null,
  };
}

export const ApprovalBanner = memo(function ApprovalBanner({
  req,
  onRespond,
}: {
  req: NativeApprovalPrompt;
  onRespond: (approved: boolean, applyToTurn: boolean) => void;
}) {
  const [showRaw, setShowRaw] = useState(false);
  const info = useMemo(() => formatApprovalHuman(req), [req]);

  return (
    <div
      className={`${styles.interactiveCard} ${styles.interactiveCardWarn}`}
      data-native-approval-banner=""
    >
      <div className={styles.interactiveCardHeader}>
        <span className={`${styles.interactiveCardBadge} ${styles.interactiveCardBadgeWarn}`}>
          {info.badge}
        </span>
        <span className={styles.interactiveCardTitle}>{info.headline}</span>
      </div>
      {(info.targets.length > 0 || info.rawCmd) && (
        <div className={styles.interactiveCardBody}>
          {info.targets.length > 0 && (
            <div className={styles.approvalTargets}>
              {info.targets.slice(0, 6).map((t, i) => (
                <span key={i} className={styles.approvalTarget} title={t}>
                  {t}
                </span>
              ))}
              {info.targets.length > 6 && (
                <span className={styles.approvalMore}>+{info.targets.length - 6} more</span>
              )}
            </div>
          )}
          {info.rawCmd && (
            <>
              <button
                type="button"
                className={styles.approvalRawToggle}
                onClick={() => setShowRaw((v) => !v)}
              >
                {showRaw ? "▾ Hide command" : "▸ Show command"}
              </button>
              {showRaw && <pre className={styles.approvalRaw}>{info.rawCmd}</pre>}
            </>
          )}
        </div>
      )}
      <div className={styles.interactiveCardActions}>
        <button
          type="button"
          className={`${styles.actionBtn} ${styles.dangerBtn}`}
          data-native-deny=""
          onClick={() => onRespond(false, false)}
        >
          DENY
        </button>
        <button
          type="button"
          className={styles.actionBtn}
          title={`Allow ${req.toolName} for the remainder of this turn`}
          onClick={() => onRespond(true, true)}
        >
          ALLOW FOR TURN
        </button>
        <button
          type="button"
          className={`${styles.actionBtn} ${styles.solidPrimaryBtn}`}
          data-native-approve=""
          onClick={() => onRespond(true, false)}
        >
          ALLOW ONCE
        </button>
      </div>
    </div>
  );
});

export const PlanReviewCard = memo(function PlanReviewCard({
  req,
  onRespond,
}: {
  req: NativePlanApprovalPrompt;
  onRespond: (action: "proceed" | "revise" | "cancel", feedback?: string) => void;
}) {
  const [feedback, setFeedback] = useState("");
  return (
    <div
      className={`${styles.interactiveCard} ${styles.interactiveCardInfo}`}
      data-native-plan-review=""
    >
      <div className={styles.interactiveCardHeader}>
        <span className={styles.interactiveCardBadge}>
          PLAN REVIEW · {req.targetSeatId}
        </span>
        <span className={styles.interactiveCardTitle}>
          {req.summary || "Plan ready for execution"}
        </span>
      </div>
      <div className={styles.interactiveCardBody}>
        {req.plan && <pre className={styles.reviewPlanBody}>{req.plan}</pre>}
        <input
          type="text"
          className={styles.reviewFeedbackInput}
          placeholder="Optional revision feedback for BRAIN…"
          value={feedback}
          onChange={(e) => setFeedback(e.target.value)}
        />
      </div>
      <div className={styles.interactiveCardActions}>
        <button
          type="button"
          className={`${styles.actionBtn} ${styles.dangerBtn}`}
          data-native-plan-cancel=""
          onClick={() => onRespond("cancel", feedback.trim() || undefined)}
        >
          CANCEL
        </button>
        <button
          type="button"
          className={styles.actionBtn}
          data-native-plan-revise=""
          onClick={() => onRespond("revise", feedback.trim() || undefined)}
        >
          REVISE
        </button>
        <button
          type="button"
          className={`${styles.actionBtn} ${styles.solidPrimaryBtn}`}
          data-native-plan-proceed=""
          onClick={() => onRespond("proceed")}
        >
          PROCEED
        </button>
      </div>
    </div>
  );
});

export const QuestionPromptCard = memo(function QuestionPromptCard({
  req,
  onSubmit,
  onCancel,
}: {
  req: NativeQuestionPrompt;
  onSubmit: (answers: NativeQuestionAnswer[]) => void;
  onCancel: () => void;
}) {
  const [selections, setSelections] = useState<Record<number, string[]>>({});
  const [others, setOthers] = useState<Record<number, string>>({});

  useEffect(() => {
    setSelections({});
    setOthers({});
  }, [req.requestId]);

  const toggleOption = (qIdx: number, opt: string, multi: boolean) => {
    setSelections((prev) => {
      const cur = prev[qIdx] ?? [];
      if (!multi) {
        return { ...prev, [qIdx]: [opt] };
      }
      return {
        ...prev,
        [qIdx]: cur.includes(opt) ? cur.filter((x) => x !== opt) : [...cur, opt],
      };
    });
  };

  const handleSendAnswers = () => {
    const answers: NativeQuestionAnswer[] = req.questions.map((q, qIdx) => {
      const selected = selections[qIdx] ?? [];
      const otherText = (others[qIdx] ?? "").trim();
      return {
        question: q.question,
        selected,
        otherText: otherText || undefined,
      };
    });
    onSubmit(answers);
  };

  return (
    <div
      className={`${styles.interactiveCard} ${styles.interactiveCardAccent}`}
      data-native-question-card=""
    >
      <div className={styles.interactiveCardHeader}>
        <span className={`${styles.interactiveCardBadge} ${styles.interactiveCardBadgeAccent}`}>
          QUESTION
        </span>
        <span className={styles.interactiveCardTitle}>
          {req.questions.length === 1
            ? "Clarification requested"
            : `${req.questions.length} clarifications requested`}
        </span>
      </div>
      <div className={styles.interactiveCardBody}>
        <div className={styles.questionList}>
          {req.questions.map((q, qIdx) => {
            const chosen = selections[qIdx] ?? [];
            const multi = Boolean(q.multiSelect);
            return (
              <div key={`${req.requestId}-${qIdx}`} className={styles.questionItem}>
                <span className={styles.questionText}>{q.question}</span>
                <div className={styles.questionOptions}>
                  {q.options.map((opt) => (
                    <label key={opt} className={styles.questionOption}>
                      <input
                        type={multi ? "checkbox" : "radio"}
                        name={`q-${req.requestId}-${qIdx}`}
                        checked={chosen.includes(opt)}
                        onChange={() => toggleOption(qIdx, opt, multi)}
                      />
                      <span>{opt}</span>
                    </label>
                  ))}
                </div>
                <input
                  type="text"
                  className={styles.reviewFeedbackInput}
                  placeholder="Other (optional)…"
                  value={others[qIdx] ?? ""}
                  onChange={(e) =>
                    setOthers((prev) => ({ ...prev, [qIdx]: e.target.value }))
                  }
                />
              </div>
            );
          })}
        </div>
      </div>
      <div className={styles.interactiveCardActions}>
        <button
          type="button"
          className={`${styles.actionBtn} ${styles.dangerBtn}`}
          data-native-question-cancel=""
          onClick={onCancel}
        >
          CANCEL
        </button>
        <button
          type="button"
          className={`${styles.actionBtn} ${styles.solidPrimaryBtn}`}
          data-native-question-submit=""
          onClick={handleSendAnswers}
        >
          SUBMIT
        </button>
      </div>
    </div>
  );
});

export const MediaAttachmentTile = memo(function MediaAttachmentTile({
  attachment,
  previewDataUrl,
  onRemove,
}: {
  attachment: NativeMediaAttachment;
  previewDataUrl?: string | null;
  onRemove?: () => void;
}) {
  const [lazyPreview, setLazyPreview] = useState<string | null>(() => {
    if (previewDataUrl) return previewDataUrl;
    if (attachment.source.startsWith("data:") && attachment.kind === "image") {
      return attachment.source;
    }
    return mediaPreviewCache.get(attachment.source) ?? null;
  });

  useEffect(() => {
    if (previewDataUrl) {
      setLazyPreview(previewDataUrl);
      return;
    }
    if (attachment.kind !== "image") return;
    if (attachment.source.startsWith("data:")) {
      setLazyPreview(attachment.source);
      return;
    }
    if (mediaPreviewCache.has(attachment.source)) {
      setLazyPreview(mediaPreviewCache.get(attachment.source) ?? null);
      return;
    }
    let cancelled = false;
    void nativeHarnessMediaPreview(attachment.source)
      .then((url) => {
        setCachedPreview(attachment.source, url);
        if (!cancelled) setLazyPreview(url);
      })
      .catch(() => {
        setCachedPreview(attachment.source, null);
      });
    return () => {
      cancelled = true;
    };
  }, [attachment.kind, attachment.source, previewDataUrl]);

  const title = `${attachment.name} (${attachment.mime} · ${formatBytes(attachment.sizeBytes)})`;
  if (attachment.kind === "image" && lazyPreview) {
    return (
      <span className={styles.thumbWrap} title={title}>
        <img src={lazyPreview} alt={attachment.name} className={styles.thumbImg} />
        {onRemove && (
          <button
            type="button"
            className={styles.thumbRemove}
            title="Remove attachment"
            onClick={onRemove}
          >
            ×
          </button>
        )}
      </span>
    );
  }

  const ext = fileExtLabel(attachment.name, attachment.mime);
  const isVideo = attachment.kind === "video";
  const isAudio = isAudioAttachment(attachment);
  const badgeClass = isVideo
    ? styles.mediaKindVideo
    : isAudio
      ? styles.mediaKindAudio
      : "";
  const kindLabel = isVideo ? "VID" : isAudio ? "AUD" : "IMG";
  return (
    <span className={styles.mediaChip} data-native-media-kind={attachment.kind} title={title}>
      <span className={`${styles.mediaKindBadge} ${badgeClass}`}>
        {kindLabel} · {ext}
      </span>
      <span className={styles.mediaChipMeta}>
        <span className={styles.mediaChipName}>{attachment.name}</span>
        <span className={styles.mediaChipSize}>{formatBytes(attachment.sizeBytes)}</span>
      </span>
      {onRemove && (
        <button
          type="button"
          className={styles.mediaChipRemove}
          title="Remove attachment"
          onClick={onRemove}
        >
          ×
        </button>
      )}
    </span>
  );
});

type NativeToolEntry = Extract<NativeTimelineEntry, { kind: "tool" }>;

export const NativeToolCard = memo(function NativeToolCard({ entry }: { entry: NativeToolEntry }) {
  const isWinDiag = entry.toolName === "win_diag_batch";
  const [open, setOpen] = useState(
    () => isWinDiag && entry.status === "ok" && Boolean(entry.output),
  );
  const userToggledRef = useRef(false);

  useEffect(() => {
    if (isWinDiag && entry.status === "ok" && entry.output && !userToggledRef.current) {
      setOpen(true);
    }
  }, [isWinDiag, entry.status, entry.output]);

  const toneClass =
    entry.status === "error"
      ? styles.toolCardError
      : entry.status === "blocked"
        ? styles.toolCardBlocked
        : "";
  const dotClass =
    entry.status === "running"
      ? styles.toolDotRunning
      : entry.status === "error"
        ? styles.toolDotError
        : entry.status === "blocked"
          ? styles.toolDotBlocked
          : styles.toolDotOk;

  const renderedDiff = useMemo(
    () => (open && entry.diff ? renderInlineDiff(entry.diff) : null),
    [open, entry.diff],
  );
  const verb = formatToolVerb(entry.toolName);
  const statusLabel =
    entry.status === "running"
      ? "Running…"
      : entry.durationMs !== undefined
        ? `${entry.durationMs}ms`
        : entry.status === "ok"
          ? ""
          : entry.status.toUpperCase();

  return (
    <details
      className={`${styles.toolCard} ${toneClass}`}
      open={open}
      onToggle={(e) => {
        const next = e.currentTarget.open;
        if (next !== open) {
          userToggledRef.current = true;
          setOpen(next);
        }
      }}
    >
      <summary className={styles.toolSummary}>
        <span className={`${styles.toolDot} ${dotClass}`} aria-hidden="true" />
        <span className={styles.toolName} title={entry.toolName}>
          {verb}
        </span>
        {entry.status === "blocked" && entry.guardReason && (
          <span className={styles.toolGuardPill} title={entry.guardReason}>
            GUARD BLOCKED
          </span>
        )}
        <span className={styles.toolArgs} title={entry.summary}>
          {entry.summary}
        </span>
        {statusLabel && <span className={styles.toolMeta}>{statusLabel}</span>}
        <span className={styles.toolChevron} aria-hidden="true">
          {open ? "▾" : "▸"}
        </span>
      </summary>
      {open &&
        (renderedDiff ? (
          <pre className={styles.toolBody}>{renderedDiff}</pre>
        ) : entry.output ? (
          isWinDiag ? (
            <div className={styles.toolBody}>
              <WinDiagBatchView output={entry.output} />
            </div>
          ) : (
            <pre className={styles.toolBody}>{entry.output}</pre>
          )
        ) : null)}
    </details>
  );
});
