import { useEffect, useRef, useState } from "react";
import type { HarnessTimelineItem } from "../../lib/harnessClient";
import HarnessMarkdown from "./HarnessMarkdown";

function ReasoningAccordion({ text, isRunning }: { text: string; isRunning: boolean }) {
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
}

function ToolCard({ item }: { item: HarnessTimelineItem }) {
  const isDone = item.status === "completed" || item.status === "failed";
  const isInProgress = !isDone;
  const [open, setOpen] = useState(() => !isDone);
  const userToggledRef = useRef(false);
  const badge = item.type === "fileChange" ? "EDIT" : "SHELL";
  const preview = item.command || item.filePath || item.text || badge;
  const statusLabel =
    item.status === "inProgress"
      ? "IN PROGRESS"
      : (item.status ?? "running").toUpperCase();

  useEffect(() => {
    if (isDone && !userToggledRef.current) {
      setOpen(false);
    }
  }, [isDone]);

  return (
    <div
      className={`harness-tool-card ${
        item.status === "failed"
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
          {item.command && <pre className="harness-tool-card__cmd type-tiny">$ {item.command}</pre>}
          {item.diff && <pre className="harness-tool-card__out type-tiny">{item.diff}</pre>}
          {item.output && <pre className="harness-tool-card__out type-tiny">{item.output}</pre>}
          {!item.command && !item.diff && !item.output && item.text && (
            <pre className="harness-tool-card__out type-tiny">{item.text}</pre>
          )}
        </div>
      )}
    </div>
  );
}

export default function HarnessTimeline({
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
}
