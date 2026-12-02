import { useEffect, useRef, useState } from "react";
import SegmentSwitch from "./SegmentSwitch";
import { useTheme } from "../context/ThemeContext";
import { useDisplayTexture } from "../context/DisplayTextureContext";
import { useIndustrialBezelTexture } from "../context/IndustrialBezelTextureContext";
import { APP_THEMES } from "../themes/app-themes";
import {
  DISPLAY_TEXTURE_ORDER,
  DISPLAY_TEXTURE_SHORT_LABELS,
  type DisplayTexture,
} from "../lib/displayTexture";
import {
  INDUSTRIAL_BEZEL_TEXTURE_ORDER,
  INDUSTRIAL_BEZEL_TEXTURE_SHORT_LABELS,
} from "../lib/industrialBezelTexture";
import styles from "./AppearanceControls.module.css";

type AppearanceMenuKey = "display" | "surface";

/**
 * Header Quick Settings — direct theme chips (MATRIX · SLATE · ARCTIC) plus
 * compact roll-down popovers for DISPLAY and SURFACE (2-col SIDES vs CENTER + recess).
 */
export default function AppearanceControls() {
  const { theme, setThemeId } = useTheme();
  const { texture: displayTexture, label: displayLabel, setTexture: setDisplayTexture } = useDisplayTexture();
  const {
    texture: frameTexture,
    label: frameLabel,
    setTexture: setFrameTexture,
    sideTexture,
    sideLabel,
    setSideTexture,
    sideRecess,
    toggleSideRecess,
  } = useIndustrialBezelTexture();

  const [openMenu, setOpenMenu] = useState<AppearanceMenuKey | null>(null);
  const rootRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!openMenu) return;
    const onPointerDown = (e: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) {
        setOpenMenu(null);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpenMenu(null);
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [openMenu]);

  const displayOpen = openMenu === "display";
  const surfaceOpen = openMenu === "surface";

  return (
    <div
      ref={rootRef}
      className="app-appearance-panel app-appearance-panel--embedded"
      role="group"
      aria-label="Appearance"
    >
      <div className="app-appearance-section app-appearance-section--inline app-quick-settings__appearance flex items-center gap-1 min-w-0">
        <div className="app-appearance-inline-group flex items-center gap-0.5 min-w-0">
          <SegmentSwitch
            ariaLabel="Theme"
            title={`Theme: ${theme.name}`}
            size="compact"
            tone="accent"
            className="app-quick-settings__seg"
            options={APP_THEMES.map((t) => ({
              id: t.id,
              label: t.name,
              title: t.description,
            }))}
            selectedId={theme.id}
            onSelect={setThemeId}
          />
        </div>

        <div className="app-appearance-menu">
          <button
            type="button"
            className="app-appearance-trigger font-mono"
            data-open={displayOpen ? "1" : undefined}
            aria-expanded={displayOpen}
            aria-haspopup="listbox"
            title={`Display glass: ${displayLabel}`}
            onClick={() => setOpenMenu((cur) => (cur === "display" ? null : "display"))}
          >
            <span>DISPLAY</span>
            <span className="app-appearance-trigger__caret" aria-hidden>▾</span>
          </button>
          {displayOpen ? (
            <div className="app-appearance-popover" role="listbox" aria-label="DISPLAY">
              {DISPLAY_TEXTURE_ORDER.map((t) => {
                const active = t === displayTexture;
                return (
                  <button
                    key={t}
                    type="button"
                    role="option"
                    aria-selected={active}
                    className="app-appearance-option font-mono"
                    data-active={active ? "1" : undefined}
                    onClick={() => setDisplayTexture(t as DisplayTexture)}
                  >
                    {DISPLAY_TEXTURE_SHORT_LABELS[t]}
                  </button>
                );
              })}
            </div>
          ) : null}
        </div>

        <div className="app-appearance-menu">
          <button
            type="button"
            className="app-appearance-trigger font-mono"
            data-open={surfaceOpen ? "1" : undefined}
            aria-expanded={surfaceOpen}
            aria-haspopup="dialog"
            title={`Sides: ${sideLabel} · Center: ${frameLabel} · Recess: ${sideRecess ? "ON" : "OFF"}`}
            onClick={() => setOpenMenu((cur) => (cur === "surface" ? null : "surface"))}
          >
            <span>SURFACE</span>
            <span className="app-appearance-trigger__caret" aria-hidden>▾</span>
          </button>
          {surfaceOpen ? (
            <div className={styles.surfacePopover} role="dialog" aria-label="Panel surfaces">
              <div className={styles.columns}>
                <div className={styles.column} role="listbox" aria-label="Side panels surface">
                  <span className={`${styles.columnHead} font-mono`} title="Left catalog + right rail">
                    SIDES
                  </span>
                  {INDUSTRIAL_BEZEL_TEXTURE_ORDER.map((t) => {
                    const active = t === sideTexture;
                    return (
                      <button
                        key={t}
                        type="button"
                        role="option"
                        aria-selected={active}
                        className="app-appearance-option font-mono"
                        data-active={active ? "1" : undefined}
                        onClick={() => setSideTexture(t)}
                      >
                        {INDUSTRIAL_BEZEL_TEXTURE_SHORT_LABELS[t]}
                      </button>
                    );
                  })}
                </div>
                <div className={styles.column} role="listbox" aria-label="Center panels surface">
                  <span className={`${styles.columnHead} font-mono`} title="Nav, VRAM badge, cockpit, launch block">
                    CENTER
                  </span>
                  {INDUSTRIAL_BEZEL_TEXTURE_ORDER.map((t) => {
                    const active = t === frameTexture;
                    return (
                      <button
                        key={t}
                        type="button"
                        role="option"
                        aria-selected={active}
                        className="app-appearance-option font-mono"
                        data-active={active ? "1" : undefined}
                        onClick={() => setFrameTexture(t)}
                      >
                        {INDUSTRIAL_BEZEL_TEXTURE_SHORT_LABELS[t]}
                      </button>
                    );
                  })}
                </div>
              </div>
              <div className={styles.footer}>
                <button
                  type="button"
                  className={`${styles.recessBtn} font-mono`}
                  data-active={sideRecess ? "1" : undefined}
                  aria-pressed={sideRecess}
                  title="Toggle recessed shadow depth on left and right side panels"
                  onClick={toggleSideRecess}
                >
                  <span>SIDE RECESS</span>
                  <span className={styles.recessBadge}>{sideRecess ? "ON" : "OFF"}</span>
                </button>
              </div>
            </div>
          ) : null}
        </div>
      </div>
    </div>
  );
}
