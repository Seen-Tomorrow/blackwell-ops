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
  type IndustrialBezelTexture,
} from "../lib/industrialBezelTexture";

type AppearanceMenuKey = "display" | "surface";

interface AppearanceOption {
  id: string;
  label: string;
  title?: string;
}

/**
 * Header Quick Settings — direct theme chips (MATRIX · SLATE · ARCTIC) plus
 * compact roll-down popovers for DISPLAY and SURFACE.
 */
export default function AppearanceControls() {
  const { theme, setThemeId } = useTheme();
  const { texture: displayTexture, label: displayLabel, setTexture: setDisplayTexture } = useDisplayTexture();
  const { texture: frameTexture, label: frameLabel, setTexture: setFrameTexture } = useIndustrialBezelTexture();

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

  const menus: Array<{
    key: AppearanceMenuKey;
    label: string;
    title: string;
    selectedId: string;
    options: AppearanceOption[];
    onSelect: (id: string) => void;
  }> = [
    {
      key: "display",
      label: "DISPLAY",
      title: `Display glass: ${displayLabel}`,
      selectedId: displayTexture,
      options: DISPLAY_TEXTURE_ORDER.map((t) => ({
        id: t,
        label: DISPLAY_TEXTURE_SHORT_LABELS[t],
      })),
      onSelect: (id) => setDisplayTexture(id as DisplayTexture),
    },
    {
      key: "surface",
      label: "SURFACE",
      title: `Panel surface: ${frameLabel}`,
      selectedId: frameTexture,
      options: INDUSTRIAL_BEZEL_TEXTURE_ORDER.map((t) => ({
        id: t,
        label: INDUSTRIAL_BEZEL_TEXTURE_SHORT_LABELS[t],
      })),
      onSelect: (id) => setFrameTexture(id as IndustrialBezelTexture),
    },
  ];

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
        {menus.map((menu) => {
          const isOpen = openMenu === menu.key;
          return (
            <div key={menu.key} className="app-appearance-menu">
              <button
                type="button"
                className="app-appearance-trigger font-mono"
                data-open={isOpen ? "1" : undefined}
                aria-expanded={isOpen}
                aria-haspopup="listbox"
                title={menu.title}
                onClick={() => setOpenMenu((cur) => (cur === menu.key ? null : menu.key))}
              >
                <span>{menu.label}</span>
                <span className="app-appearance-trigger__caret" aria-hidden>▾</span>
              </button>
              {isOpen ? (
                <div className="app-appearance-popover" role="listbox" aria-label={menu.label}>
                  {menu.options.map((opt) => {
                    const active = opt.id === menu.selectedId;
                    return (
                      <button
                        key={opt.id}
                        type="button"
                        role="option"
                        aria-selected={active}
                        title={opt.title}
                        className="app-appearance-option font-mono"
                        data-active={active ? "1" : undefined}
                        onClick={() => menu.onSelect(opt.id)}
                      >
                        {opt.label}
                      </button>
                    );
                  })}
                </div>
              ) : null}
            </div>
          );
        })}
      </div>
    </div>
  );
}
