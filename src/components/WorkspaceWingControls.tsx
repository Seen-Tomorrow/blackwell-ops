import { useEffect, useRef, useState } from "react";
import type { WorkspaceLayoutState } from "../hooks/useWorkspaceLayout";
import styles from "./WorkspaceWingControls.module.css";

function LeftSidebarIcon({ open }: { open: boolean }) {
  return (
    <svg width="14" height="14" viewBox="0 0 16 16" fill="none" aria-hidden>
      <rect x="1.5" y="2.5" width="13" height="11" rx="1.5" stroke="currentColor" strokeWidth="1.25" />
      <line x1="6" y1="2.5" x2="6" y2="13.5" stroke="currentColor" strokeWidth="1.25" />
      {open ? <rect x="2.2" y="3.2" width="3.3" height="9.6" rx="0.6" fill="currentColor" opacity="0.65" /> : null}
    </svg>
  );
}

function RightSidebarIcon({ open }: { open: boolean }) {
  return (
    <svg width="14" height="14" viewBox="0 0 16 16" fill="none" aria-hidden>
      <rect x="1.5" y="2.5" width="13" height="11" rx="1.5" stroke="currentColor" strokeWidth="1.25" />
      <line x1="10" y1="2.5" x2="10" y2="13.5" stroke="currentColor" strokeWidth="1.25" />
      {open ? <rect x="10.5" y="3.2" width="3.3" height="9.6" rx="0.6" fill="currentColor" opacity="0.65" /> : null}
    </svg>
  );
}

function SearchIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 16 16" fill="none" aria-hidden>
      <circle cx="7" cy="7" r="4.5" stroke="currentColor" strokeWidth="1.35" />
      <line x1="10.4" y1="10.4" x2="14" y2="14" stroke="currentColor" strokeWidth="1.35" strokeLinecap="round" />
    </svg>
  );
}

function LayoutGridIcon() {
  return (
    <svg width="13" height="13" viewBox="0 0 16 16" fill="none" aria-hidden>
      <rect x="1.5" y="2" width="13" height="12" rx="1.5" stroke="currentColor" strokeWidth="1.25" />
      <line x1="6.5" y1="2" x2="6.5" y2="14" stroke="currentColor" strokeWidth="1.15" />
      <line x1="6.5" y1="8.5" x2="14.5" y2="8.5" stroke="currentColor" strokeWidth="1.15" />
    </svg>
  );
}

export function LeftWingControls({
  catalogCollapsed,
  onToggleCatalog,
  onOpenSearchPalette,
}: {
  catalogCollapsed: boolean;
  onToggleCatalog: () => void;
  onOpenSearchPalette: () => void;
}) {
  const open = !catalogCollapsed;
  return (
    <span className={styles.group}>
      <button
        type="button"
        className={styles.iconBtn}
        data-active={open ? "1" : undefined}
        aria-expanded={open}
        aria-label={open ? "Collapse model catalog" : "Expand model catalog"}
        title={open ? "Hide left catalog pane (Ctrl+B)" : "Show left catalog pane (Ctrl+B)"}
        onClick={onToggleCatalog}
      >
        <LeftSidebarIcon open={open} />
      </button>
      {catalogCollapsed ? (
        <button
          type="button"
          className={styles.iconBtn}
          aria-label="Quick search models"
          title="Search models (/ or Ctrl+K)"
          onClick={onOpenSearchPalette}
        >
          <SearchIcon />
        </button>
      ) : null}
    </span>
  );
}

export function RightWingControls({ layout }: { layout: WorkspaceLayoutState }) {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  const hwMode: "off" | "rail" | "below" = !layout.hwMonitorOpen
    ? "off"
    : layout.hwMonitorDock === "rail"
      ? "rail"
      : "below";

  return (
    <div ref={rootRef} className={styles.group}>
      <div className={styles.menuWrap}>
        <button
          type="button"
          className={`${styles.layoutTrigger} font-mono`}
          data-open={open ? "1" : undefined}
          aria-expanded={open}
          aria-haspopup="dialog"
          title="Docking layout — HW Monitor, Launch, Engines, CTX bar"
          onClick={() => setOpen((v) => !v)}
        >
          <LayoutGridIcon />
          <span>LAYOUT</span>
          <span className={styles.caret} aria-hidden>▾</span>
        </button>
        {open ? (
          <div className={styles.popover} role="dialog" aria-label="Workspace layout">
            <div className={styles.row}>
              <span className={`${styles.rowLabel} font-mono`}>HW MON</span>
              <div className={styles.seg} role="group" aria-label="Hardware monitor placement">
                {(
                  [
                    { id: "off", label: "OFF" },
                    { id: "below", label: "BELOW" },
                    { id: "rail", label: "RAIL" },
                  ] as const
                ).map((opt) => (
                  <button
                    key={opt.id}
                    type="button"
                    className={`${styles.segBtn} font-mono`}
                    data-active={hwMode === opt.id ? "1" : undefined}
                    onClick={() => {
                      if (opt.id === "off") layout.applyHwPlacement(false, layout.hwMonitorDock);
                      else layout.applyHwPlacement(true, opt.id);
                    }}
                  >
                    {opt.label}
                  </button>
                ))}
              </div>
            </div>

            <div className={styles.row}>
              <span className={`${styles.rowLabel} font-mono`}>LAUNCH</span>
              <div className={styles.seg} role="group" aria-label="Launch dock placement">
                {(
                  [
                    { id: "bottom", label: "BOTTOM" },
                    { id: "right", label: "RAIL" },
                  ] as const
                ).map((opt) => (
                  <button
                    key={opt.id}
                    type="button"
                    className={`${styles.segBtn} font-mono`}
                    data-active={layout.launchDockPosition === opt.id ? "1" : undefined}
                    onClick={() => layout.setLaunchDockPosition(opt.id)}
                  >
                    {opt.label}
                  </button>
                ))}
              </div>
            </div>

            <div className={styles.row}>
              <span className={`${styles.rowLabel} font-mono`}>ENGINES</span>
              <div className={styles.seg} role="group" aria-label="Running engines placement">
                <button
                  type="button"
                  className={`${styles.segBtn} font-mono`}
                  data-active={!layout.enginesInRail ? "1" : undefined}
                  onClick={() => layout.setEnginesInRail(false)}
                >
                  DISPLAY
                </button>
                <button
                  type="button"
                  className={`${styles.segBtn} font-mono`}
                  data-active={layout.enginesInRail ? "1" : undefined}
                  onClick={() => layout.setEnginesInRail(true)}
                >
                  RAIL
                </button>
              </div>
            </div>

            <div className={styles.row}>
              <span className={`${styles.rowLabel} font-mono`}>CTX BAR</span>
              <div className={styles.seg} role="group" aria-label="CTX slider placement">
                <button
                  type="button"
                  className={`${styles.segBtn} font-mono`}
                  data-active={layout.ctxCockpitDock === "above" ? "1" : undefined}
                  onClick={() => layout.setCtxCockpitDock("above")}
                >
                  ABOVE
                </button>
                <button
                  type="button"
                  className={`${styles.segBtn} font-mono`}
                  data-active={layout.ctxCockpitDock === "cockpit" ? "1" : undefined}
                  onClick={() => layout.setCtxCockpitDock("cockpit")}
                >
                  COCKPIT
                </button>
              </div>
            </div>
          </div>
        ) : null}
      </div>

      <button
        type="button"
        className={styles.iconBtn}
        data-active={layout.showRightColumn ? "1" : undefined}
        aria-expanded={layout.showRightColumn}
        aria-label={layout.showRightColumn ? "Hide right rail" : "Show right rail"}
        title={
          layout.showRightColumn
            ? "Hide right rail (Ctrl+Shift+B) — Launch moves to bottom, rail HW monitor hides"
            : "Show right rail (Ctrl+Shift+B)"
        }
        onClick={layout.toggleRightRailCollapsed}
      >
        <RightSidebarIcon open={layout.showRightColumn} />
      </button>
    </div>
  );
}
