import { useState, useEffect, useCallback, useRef } from "react";
import { createPortal } from "react-dom";
import { invoke } from "@tauri-apps/api/core";
import { frontendPollEnabled } from "../lib/debugFlags";
import OutputConsoleHeader from "./OutputConsoleHeader";
import {
  formatConsoleTimestamp,
  type OutputConsoleCategory,
} from "../lib/outputConsole";
import {
  clearAllOutputConsoleBuffers,
  clearOutputConsoleCategory,
  copyOutputConsoleCategory,
  openOutputConsoleLogsFolder,
  saveOutputConsoleCategory,
} from "./outputConsoleActions";

interface OutputLine {
  timestamp: string;
  content: string;
  style: string;
}

interface BlackwellOutputConsoleProps {
  onClose?: () => void;
  isOpen?: boolean;
  compact?: boolean;
  isDetached: boolean;
  onDetachedChange: (detached: boolean) => void;
  activeCategory: OutputConsoleCategory;
  onCategoryChange: (category: OutputConsoleCategory) => void;
}

type Category = OutputConsoleCategory;

function lineStyleClass(style: string, activeCategory: Category): string {
  if (activeCategory === "error") return "boc-line--error";
  switch (style) {
    case "Error": return "boc-line--error";
    case "Warning": return "boc-line--warning";
    case "Success": return "boc-line--success";
    case "Command": return "boc-line--command";
    case "Highlight": return "boc-line--highlight";
    default: return "boc-line--normal";
  }
}

const DETACHED_DEFAULT_SIZE = { width: 780, height: 460 };
const DETACHED_MIN_SIZE = { width: 420, height: 140 };

export default function BlackwellOutputConsole({
  onClose,
  isOpen = false,
  compact = false,
  isDetached,
  onDetachedChange,
  activeCategory,
  onCategoryChange,
}: BlackwellOutputConsoleProps) {
  const [lines, setLines] = useState<OutputLine[]>([]);
  const [isLoading, setIsLoading] = useState(false);
  const [actionNote, setActionNote] = useState<string | null>(null);
  const actionNoteTimer = useRef<number | null>(null);
  const [position, setPosition] = useState({ x: 80, y: 80 });
  const [detachedSize, setDetachedSize] = useState(DETACHED_DEFAULT_SIZE);
  const [isDragging, setIsDragging] = useState(false);
  const [isResizing, setIsResizing] = useState(false);
  const dragRef = useRef({ startX: 0, startY: 0, initialX: 0, initialY: 0 });
  const resizeRef = useRef({ startX: 0, startY: 0, startW: 0, startH: 0 });

  const pollInterval = useRef<number | null>(null);
  const fetchInFlight = useRef(false);
  const fetchSeq = useRef(0);
  const activeCategoryRef = useRef<Category>(activeCategory);
  activeCategoryRef.current = activeCategory;

  const handleClose = useCallback(() => {
    onDetachedChange(false);
    onClose?.();
  }, [onClose, onDetachedChange]);

  const fetchBuffer = useCallback(async (category: Category, keepPrevious = false) => {
    if (keepPrevious && (fetchInFlight.current || document.hidden)) return;
    const seq = ++fetchSeq.current;
    fetchInFlight.current = true;
    if (!keepPrevious) setIsLoading(true);
    try {
      const data = await invoke<OutputLine[]>("get_blackwell_output_console_buffer_for_category", {
        category,
        limit: 900,
      });
      // Ignore stale responses if the user switched category or closed the console mid-flight.
      if (seq !== fetchSeq.current || activeCategoryRef.current !== category) return;
      const next = data || [];
      setLines((prev) => {
        if (prev.length === next.length) {
          if (prev.length === 0) return prev;
          const pFirst = prev[0];
          const nFirst = next[0];
          const pLast = prev[prev.length - 1];
          const nLast = next[next.length - 1];
          if (
            pFirst.timestamp === nFirst.timestamp
            && pFirst.content === nFirst.content
            && pLast.timestamp === nLast.timestamp
            && pLast.content === nLast.content
          ) {
            return prev;
          }
        }
        return next;
      });
    } catch (err) {
      console.error("[Blackwell] Fetch error:", err);
    } finally {
      fetchInFlight.current = false;
      if (seq === fetchSeq.current) setIsLoading(false);
    }
  }, []);

  const showActionNote = useCallback((message: string) => {
    setActionNote(message);
    if (actionNoteTimer.current) window.clearTimeout(actionNoteTimer.current);
    actionNoteTimer.current = window.setTimeout(() => {
      setActionNote(null);
      actionNoteTimer.current = null;
    }, 3500);
  }, []);

  useEffect(() => () => {
    if (actionNoteTimer.current) window.clearTimeout(actionNoteTimer.current);
  }, []);

  useEffect(() => {
    if (isOpen) {
      void fetchBuffer(activeCategory);
      if (frontendPollEnabled()) {
        pollInterval.current = window.setInterval(() => {
          void fetchBuffer(activeCategory, true);
        }, 250);
      }
    } else {
      if (pollInterval.current) {
        clearInterval(pollInterval.current);
        pollInterval.current = null;
      }
      // Release retained console lines while closed.
      setLines((prev) => (prev.length === 0 ? prev : []));
    }
    return () => {
      if (pollInterval.current) {
        clearInterval(pollInterval.current);
        pollInterval.current = null;
      }
    };
  }, [isOpen, activeCategory, fetchBuffer]);

  const clearCategory = async (cat: Category) => {
    await clearOutputConsoleCategory(cat);
    if (cat === activeCategory) setLines([]);
  };

  const clearAll = async () => {
    await clearAllOutputConsoleBuffers();
    setLines([]);
  };

  const copyCategory = async (cat: Category) => {
    try {
      const count = await copyOutputConsoleCategory(cat);
      showActionNote(`COPIED ${count} LINES`);
    } catch (err) {
      showActionNote(`COPY FAILED — ${typeof err === "string" ? err : "clipboard unavailable"}`);
    }
  };

  const saveCategory = async (cat: Category) => {
    try {
      const path = await saveOutputConsoleCategory(cat);
      if (!path) {
        showActionNote("SAVE CANCELLED");
        return;
      }
      const name = path.split(/[\\/]/).pop() || path;
      showActionNote(`SAVED ${name}`);
    } catch (err) {
      showActionNote(`SAVE FAILED — ${typeof err === "string" ? err : "could not write file"}`);
    }
  };

  const openLogsFolder = async () => {
    try {
      await openOutputConsoleLogsFolder();
      showActionNote("LOG FOLDER OPENED");
    } catch (err) {
      showActionNote(`FOLDER FAILED — ${typeof err === "string" ? err : "could not open"}`);
    }
  };

  const clampDetachedSize = useCallback((width: number, height: number, pos = position) => {
    const maxW = Math.max(DETACHED_MIN_SIZE.width, window.innerWidth - pos.x - 20);
    const maxH = Math.max(DETACHED_MIN_SIZE.height, window.innerHeight - pos.y - 20);
    return {
      width: Math.max(DETACHED_MIN_SIZE.width, Math.min(maxW, width)),
      height: Math.max(DETACHED_MIN_SIZE.height, Math.min(maxH, height)),
    };
  }, [position]);

  const startDrag = (e: React.MouseEvent) => {
    if (!isDetached || isResizing) return;
    e.preventDefault();
    setIsDragging(true);
    dragRef.current = {
      startX: e.clientX,
      startY: e.clientY,
      initialX: position.x,
      initialY: position.y,
    };
  };

  const startResize = (e: React.MouseEvent) => {
    if (!isDetached) return;
    e.preventDefault();
    e.stopPropagation();
    setIsResizing(true);
    resizeRef.current = {
      startX: e.clientX,
      startY: e.clientY,
      startW: detachedSize.width,
      startH: detachedSize.height,
    };
  };

  const dragRafRef = useRef<number | null>(null);
  const pendingDragRef = useRef<{ x: number; y: number } | null>(null);
  const resizeRafRef = useRef<number | null>(null);
  const pendingResizeRef = useRef<{ width: number; height: number } | null>(null);

  const doDrag = useCallback((e: MouseEvent) => {
    const dx = e.clientX - dragRef.current.startX;
    const dy = e.clientY - dragRef.current.startY;
    pendingDragRef.current = {
      x: Math.max(20, Math.min(window.innerWidth - detachedSize.width - 20, dragRef.current.initialX + dx)),
      y: Math.max(20, Math.min(window.innerHeight - detachedSize.height - 20, dragRef.current.initialY + dy)),
    };
    if (dragRafRef.current === null) {
      dragRafRef.current = window.requestAnimationFrame(() => {
        dragRafRef.current = null;
        const next = pendingDragRef.current;
        if (next) {
          setPosition((prev) => (prev.x === next.x && prev.y === next.y ? prev : next));
        }
      });
    }
  }, [detachedSize.width, detachedSize.height]);

  const doResize = useCallback((e: MouseEvent) => {
    const dw = e.clientX - resizeRef.current.startX;
    const dh = e.clientY - resizeRef.current.startY;
    pendingResizeRef.current = clampDetachedSize(
      resizeRef.current.startW + dw,
      resizeRef.current.startH + dh,
    );
    if (resizeRafRef.current === null) {
      resizeRafRef.current = window.requestAnimationFrame(() => {
        resizeRafRef.current = null;
        const next = pendingResizeRef.current;
        if (next) {
          setDetachedSize((prev) =>
            prev.width === next.width && prev.height === next.height ? prev : next,
          );
        }
      });
    }
  }, [clampDetachedSize]);

  const stopDrag = () => setIsDragging(false);
  const stopResize = () => setIsResizing(false);

  useEffect(() => {
    if (!isDragging) return;
    window.addEventListener("mousemove", doDrag);
    window.addEventListener("mouseup", stopDrag);
    return () => {
      window.removeEventListener("mousemove", doDrag);
      window.removeEventListener("mouseup", stopDrag);
      if (dragRafRef.current !== null) {
        window.cancelAnimationFrame(dragRafRef.current);
        dragRafRef.current = null;
      }
    };
  }, [isDragging, doDrag]);

  useEffect(() => {
    if (!isResizing) return;
    window.addEventListener("mousemove", doResize);
    window.addEventListener("mouseup", stopResize);
    return () => {
      window.removeEventListener("mousemove", doResize);
      window.removeEventListener("mouseup", stopResize);
      if (resizeRafRef.current !== null) {
        window.cancelAnimationFrame(resizeRafRef.current);
        resizeRafRef.current = null;
      }
    };
  }, [isResizing, doResize]);

  useEffect(() => {
    if (!isDetached) return;
    const onWindowResize = () => {
      setPosition((prev) => ({
        x: Math.max(20, Math.min(window.innerWidth - detachedSize.width - 20, prev.x)),
        y: Math.max(20, Math.min(window.innerHeight - detachedSize.height - 20, prev.y)),
      }));
      setDetachedSize((prev) => clampDetachedSize(prev.width, prev.height));
    };
    window.addEventListener("resize", onWindowResize);
    return () => window.removeEventListener("resize", onWindowResize);
  }, [isDetached, detachedSize.width, detachedSize.height, clampDetachedSize]);

  if (!isOpen) return null;

  const panelHeight = compact ? undefined : "44vh";
  const panelMinHeight = compact ? undefined : "280px";

  const panel = (
    <div
      className={`blackwell-output-console flex flex-col font-mono ${
        isDetached
          ? "blackwell-output-console--detached fixed z-[110] rounded overflow-hidden type-body"
          : `blackwell-output-console--docked flex-shrink-0 relative w-full z-20${compact ? " blackwell-output-console--compact" : " type-body"}`
      } ${isDetached && (isDragging || isResizing) ? "blackwell-output-console--interacting" : ""}`}
      style={{
        ...(isDetached
          ? {
              left: 0,
              top: 0,
              transform: `translate3d(${position.x}px, ${position.y}px, 0)`,
              width: `${detachedSize.width}px`,
              height: `${detachedSize.height}px`,
              userSelect: isDragging || isResizing ? "none" : undefined,
              WebkitUserSelect: isDragging || isResizing ? "none" : undefined,
            } as React.CSSProperties
          : compact
            ? {}
            : {
                bottom: "var(--app-footer-h)",
                height: panelHeight,
                minHeight: panelMinHeight,
              }),
      }}
      onDragStart={(e) => e.preventDefault()}
    >
      {(isDetached || isOpen) && (
        <OutputConsoleHeader
          activeCategory={activeCategory}
          onCategoryChange={onCategoryChange}
          onClearCategory={() => void clearCategory(activeCategory)}
          onCopyCategory={() => void copyCategory(activeCategory)}
          onSaveCategory={() => void saveCategory(activeCategory)}
          onOpenLogsFolder={() => void openLogsFolder()}
          onClearAll={() => void clearAll()}
          isDetached={isDetached}
          showTitle={!isDetached}
          onDetach={() => onDetachedChange(true)}
          onDock={() => onDetachedChange(false)}
          onClose={handleClose}
          onMouseDown={isDetached ? startDrag : undefined}
          className={compact ? "" : "px-4 tracking-[1.5px] type-label py-1"}
        />
      )}

      {actionNote && (
        <div className="boc-action-note" role="status" aria-live="polite">
          {actionNote}
        </div>
      )}

      <div className={`blackwell-output-console__body app-console-mono flex-1 overflow-auto custom-scrollbar min-h-0 ${isDetached ? "p-2 pb-4 type-label leading-[1.35]" : compact ? "p-1.5 pb-1" : "p-2 pb-1 type-label leading-[1.35]"}`}>
        {isLoading && <div className="boc-sync pl-1">SYNCING TELEMETRY...</div>}

        {!isLoading && lines.length === 0 && (
          <div className="boc-empty pl-1 italic">NO DATA IN CHANNEL</div>
        )}

        {lines.map((line, i) => (
          <div key={i} className={`boc-line py-[1px] whitespace-pre-wrap break-all ${lineStyleClass(line.style, activeCategory)}`}>
            <span className="boc-line__ts mr-1.5 select-none">[{formatConsoleTimestamp(line.timestamp)}]</span>
            {line.content}
          </div>
        ))}
      </div>

      {isDetached && (
        <div className={`blackwell-output-console__footer px-3 flex items-center justify-between type-micro ${compact ? "h-4" : "h-5"}`}>
          <span>{lines.length} LINES • {activeCategory.toUpperCase()}</span>
          <span className="boc-refresh cursor-pointer" onClick={() => fetchBuffer(activeCategory)}>REFRESH</span>
        </div>
      )}

      {isDetached && (
        <div
          className="boc-resize-handle"
          onMouseDown={startResize}
          title="Drag to resize"
          aria-label="Resize console"
        />
      )}
    </div>
  );

  // Docked: inside app-main-frame (layout reserve pushes launch dock above console).
  // Detached: portal to body for viewport-level drag/resize.
  if (isDetached) {
    return createPortal(panel, document.body);
  }
  return panel;
}