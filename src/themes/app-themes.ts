/**
 * App theme registry — single source of truth for UI color & material tokens.
 * Every theme defines the exact same 50 typed keys (no split CSS defaults).
 * Apply via applyAppTheme(); components read CSS variables, not theme objects directly.
 */

import { APP_DEFAULTS } from "../lib/appDefaults";

export type ThemeTokenKey =
  // Surfaces (7)
  | "--bg"
  | "--surface"
  | "--surface-raised"
  | "--surface-sunken"
  | "--bezel"
  | "--bezel-text"
  | "--bezel-muted"
  // Borders & Depth (8)
  | "--border"
  | "--border-subtle"
  | "--border-strong"
  | "--edge-hi"
  | "--edge-lo"
  | "--shadow-bezel"
  | "--shadow-well"
  | "--recess-tint"
  // Typography Ink (2)
  | "--text"
  | "--text-muted"
  // Accents & Solid CTA (8)
  | "--accent"
  | "--accent-bright"
  | "--accent-glow"
  | "--solid-bg"
  | "--solid-text"
  | "--solid-ink"
  | "--secondary"
  | "--secondary-text"
  // Display Glass (11)
  | "--glass-bg"
  | "--glass-dotted-bg"
  | "--glass-text"
  | "--glass-muted"
  | "--glass-border"
  | "--glass-track"
  | "--glass-glow"
  | "--glass-wash"
  | "--glass-dot"
  | "--glass-dot-size"
  | "--glass-dot-blend"
  // Status & Telemetry (9)
  | "--warn"
  | "--on-warn"
  | "--danger"
  | "--on-danger"
  | "--info"
  | "--tel-ram"
  | "--tel-cpu"
  | "--ctx-learned"
  | "--role-worker"
  // Spec & Bezel Material (5)
  | "--spec-mtp"
  | "--spec-dflash"
  | "--bezel-sheen"
  | "--bezel-tex-sandblast"
  | "--bezel-tex-brush";

export type ThemeTokens = Record<ThemeTokenKey, string>;

export interface AppTheme {
  id: string;
  name: string;
  description: string;
  /** Native window chrome preference (title bar / caption buttons). */
  native?: "light" | "dark";
  /** Windows 11 caption colors. Omit to keep the native light/dark chrome. */
  nativeCaption?: {
    background: string;
    foreground: string;
  };
  tokens: ThemeTokens;
}

const DARK_BEZEL_SHEEN =
  "linear-gradient(166deg, rgba(255, 252, 244, 0.032) 0%, rgba(255, 252, 244, 0.008) 36%, rgba(0, 0, 0, 0.08) 72%, rgba(255, 252, 244, 0.018) 100%)";

const DARK_TEX_SANDBLAST =
  "linear-gradient(180deg, color-mix(in srgb, var(--edge-hi) 32%, transparent) 0%, transparent 16%, transparent 84%, var(--edge-lo) 100%), url(\"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='120' height='120'%3E%3Cfilter id='n'%3E%3CfeTurbulence type='fractalNoise' baseFrequency='0.82' numOctaves='3' stitchTiles='stitch'/%3E%3C/filter%3E%3Crect width='120' height='120' filter='url(%23n)' opacity='0.062'/%3E%3C/svg%3E\")";

const DARK_TEX_BRUSH =
  "linear-gradient(90deg, transparent 0%, color-mix(in srgb, var(--edge-hi) 26%, transparent) 28%, transparent 54%, color-mix(in srgb, var(--edge-hi) 20%, transparent) 80%, transparent 100%), linear-gradient(180deg, color-mix(in srgb, var(--edge-hi) 28%, transparent) 0%, transparent 14%, transparent 86%, var(--edge-lo) 100%), url(\"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='2400' height='96'%3E%3Cfilter id='b'%3E%3CfeTurbulence type='fractalNoise' baseFrequency='0.0012 0.85' numOctaves='3' stitchTiles='stitch'/%3E%3CfeColorMatrix type='saturate' values='0'/%3E%3C/filter%3E%3Crect width='2400' height='96' filter='url(%23b)' opacity='0.065'/%3E%3C/svg%3E\")";

const DARK_SHADOW_BEZEL =
  "0 8px 24px rgba(0, 0, 0, 0.75), 0 3px 8px rgba(0, 0, 0, 0.55)";

const DARK_SHADOW_WELL =
  "inset 0 3px 8px rgba(0, 0, 0, 0.58), inset 0 1px 0 rgba(0, 0, 0, 0.44), inset 0 -1px 0 color-mix(in srgb, var(--edge-hi) 40%, transparent), 0 1px 0 color-mix(in srgb, var(--edge-hi) 24%, transparent)";

const MATRIX: AppTheme = {
  id: "matrix",
  name: "MATRIX",
  description: "P31 Phosphor — muted emerald e-ink on deep obsidian",
  nativeCaption: {
    background: "#1d2620",
    foreground: "#c4d4c9",
  },
  tokens: {
    // Surfaces
    "--bg": "#050806",
    "--surface": "#0b120e",
    "--surface-raised": "#0f1a14",
    "--surface-sunken": "#070c09",
    "--bezel": "#0f1813",
    "--bezel-text": "#7ec99b",
    "--bezel-muted": "#4b755c",
    // Borders & Depth
    "--border": "#1a2b21",
    "--border-subtle": "rgba(100, 196, 136, 0.13)",
    "--border-strong": "rgba(100, 196, 136, 0.24)",
    "--edge-hi": "rgba(130, 210, 160, 0.08)",
    "--edge-lo": "rgba(0, 0, 0, 0.38)",
    "--shadow-bezel": DARK_SHADOW_BEZEL,
    "--shadow-well": DARK_SHADOW_WELL,
    "--recess-tint": "rgba(0, 0, 0, 0.18)",
    // Typography Ink
    "--text": "#c4d4c9",
    "--text-muted": "#4b6b57",
    // Accents & Solid CTA
    "--accent": "#3d9e64",
    "--accent-bright": "#64c488",
    "--accent-glow": "rgba(100, 196, 136, 0.20)",
    "--solid-bg": "#52b076",
    "--solid-text": "#050d08",
    "--solid-ink": "#8ad4a5",
    "--secondary": "#489678",
    "--secondary-text": "#06100a",
    // Display Glass
    "--glass-bg": "#050a07",
    "--glass-dotted-bg": "#050a07",
    "--glass-text": "#68c28a",
    "--glass-muted": "#3b694d",
    "--glass-border": "rgba(100, 196, 136, 0.11)",
    "--glass-track": "rgba(100, 196, 136, 0.07)",
    "--glass-glow": "rgba(100, 196, 136, 0.03)",
    "--glass-wash": "rgba(104, 194, 138, 0.24)",
    "--glass-dot": "rgba(220, 216, 208, 0.022)",
    "--glass-dot-size": "2.5px",
    "--glass-dot-blend": "normal",
    // Status & Telemetry
    "--warn": "#9eb058",
    "--on-warn": "#070c09",
    "--danger": "#ef4444",
    "--on-danger": "#f0f5f2",
    "--info": "#7ba69e",
    "--tel-ram": "#6b93bd",
    "--tel-cpu": "#52b076",
    "--ctx-learned": "#5fb8c9",
    "--role-worker": "#489678",
    // Spec & Bezel Material
    "--spec-mtp": "#4ade80",
    "--spec-dflash": "#a78bfa",
    "--bezel-sheen": DARK_BEZEL_SHEEN,
    "--bezel-tex-sandblast": DARK_TEX_SANDBLAST,
    "--bezel-tex-brush": DARK_TEX_BRUSH,
  },
};

const SLATE: AppTheme = {
  id: "slate",
  name: "SLATE",
  description: "Neutral phosphor — grey terminal, low saturation",
  tokens: {
    // Surfaces
    "--bg": "#0e0e0e",
    "--surface": "#141414",
    "--surface-raised": "#171614",
    "--surface-sunken": "#0b0b0b",
    "--bezel": "#181818",
    "--bezel-text": "#b8b5ae",
    "--bezel-muted": "#78756f",
    // Borders & Depth
    "--border": "#222222",
    "--border-subtle": "rgba(255, 252, 245, 0.07)",
    "--border-strong": "rgba(255, 250, 238, 0.14)",
    "--edge-hi": "rgba(255, 250, 238, 0.075)",
    "--edge-lo": "rgba(0, 0, 0, 0.38)",
    "--shadow-bezel": DARK_SHADOW_BEZEL,
    "--shadow-well": DARK_SHADOW_WELL,
    "--recess-tint": "rgba(0, 0, 0, 0.18)",
    // Typography Ink
    "--text": "#bcbab5",
    "--text-muted": "#6a6863",
    // Accents & Solid CTA (dual-accent: honed basalt stone + sculpted gold)
    "--accent": "#85827c",
    "--accent-bright": "#b4b0a8",
    "--accent-glow": "rgba(200, 165, 92, 0.18)",
    "--solid-bg": "#c8a55c",
    "--solid-text": "#0f0c06",
    "--solid-ink": "#dfd5c0",
    "--secondary": "#85827c",
    "--secondary-text": "#0c0c0c",
    // Display Glass
    "--glass-bg": "#090909",
    "--glass-dotted-bg": "#090909",
    "--glass-text": "#b8b5ae",
    "--glass-muted": "#6b6964",
    "--glass-border": "rgba(255, 250, 240, 0.065)",
    "--glass-track": "rgba(255, 250, 240, 0.055)",
    "--glass-glow": "rgba(200, 165, 92, 0.035)",
    "--glass-wash": "rgba(184, 181, 174, 0.24)",
    "--glass-dot": "rgba(220, 216, 208, 0.022)",
    "--glass-dot-size": "2.5px",
    "--glass-dot-blend": "normal",
    // Status & Telemetry
    "--warn": "#c8a55c",
    "--on-warn": "#080808",
    "--danger": "#ef4444",
    "--on-danger": "#f0ece4",
    "--info": "#7ba69e",
    "--tel-ram": "#6b93bd",
    "--tel-cpu": "#c8a55c",
    "--ctx-learned": "#7ba69e",
    "--role-worker": "#85827c",
    // Spec & Bezel Material
    "--spec-mtp": "#4ade80",
    "--spec-dflash": "#a78bfa",
    "--bezel-sheen": DARK_BEZEL_SHEEN,
    "--bezel-tex-sandblast": DARK_TEX_SANDBLAST,
    "--bezel-tex-brush": DARK_TEX_BRUSH,
  },
};

/*
 * ARCTIC — “Nordic Pine & Brushed Aluminium”
 * Calm frosted mist workspace, deep mineral pine-teal accent, warm burnished ochre
 * signals (clearly distinct from red STOP actions), and satin silver aluminium.
 */
const ARCTIC: AppTheme = {
  id: "arctic",
  name: "ARCTIC",
  description: "Nordic Mist — frosted paper, mineral pine, burnished ochre",
  native: "light",
  tokens: {
    // Surfaces
    "--bg": "#dfe5ea",
    "--surface": "#edf0f3",
    "--surface-raised": "#f3f5f7",
    "--surface-sunken": "#d6dce2",
    "--bezel": "#c7cfd6",
    "--bezel-text": "#1d2c32",
    "--bezel-muted": "#56636e",
    // Borders & Depth
    "--border": "#adb8c2",
    "--border-subtle": "rgba(30, 42, 52, 0.16)",
    "--border-strong": "rgba(25, 38, 48, 0.30)",
    "--edge-hi": "rgba(255, 255, 255, 0.68)",
    "--edge-lo": "rgba(70, 84, 96, 0.18)",
    "--shadow-bezel":
      "0 6px 18px rgba(20, 34, 42, 0.20), 0 2px 6px rgba(20, 34, 42, 0.12)",
    "--shadow-well":
      "inset 0 2px 5px rgba(26, 38, 48, 0.20), inset 0 1px 0 rgba(26, 38, 48, 0.10), inset 0 -1px 0 rgba(255, 255, 255, 0.50)",
    "--recess-tint": "rgba(18, 28, 36, 0.08)",
    // Typography Ink
    "--text": "#232d36",
    "--text-muted": "#56636e",
    // Accents & Solid CTA
    "--accent": "#1f6c61",
    "--accent-bright": "#155048",
    "--accent-glow": "rgba(31, 108, 97, 0.16)",
    "--solid-bg": "#1f6c61",
    "--solid-text": "#f2f6f5",
    "--solid-ink": "#154942",
    "--secondary": "#3d5a80",
    "--secondary-text": "#f2f5f8",
    // Display Glass
    "--glass-bg": "#eff2f4",
    "--glass-dotted-bg": "#f5f7f8",
    "--glass-text": "#1e2a30",
    "--glass-muted": "#5c6a73",
    "--glass-border": "rgba(30, 42, 52, 0.14)",
    "--glass-track": "rgba(31, 108, 97, 0.08)",
    "--glass-glow": "rgba(255, 255, 255, 0.65)",
    "--glass-wash": "rgba(16, 28, 30, 0.48)",
    "--glass-dot": "rgba(0, 0, 0, 0.024)",
    "--glass-dot-size": "3px",
    "--glass-dot-blend": "multiply",
    // Status & Telemetry
    "--warn": "#9a6c1a",
    "--on-warn": "#f8fafc",
    "--danger": "#c81e32",
    "--on-danger": "#f8fafc",
    "--info": "#256d66",
    "--tel-ram": "#3d5a80",
    "--tel-cpu": "#1f6c61",
    "--ctx-learned": "#0277bd",
    "--role-worker": "#9a6c1a",
    // Spec & Bezel Material
    "--spec-mtp": "#28a972",
    "--spec-dflash": "#6f53b8",
    "--bezel-sheen":
      "linear-gradient(168deg, #d5dce2 0%, #c6cfd7 22%, #b7c1ca 48%, #c3ccd4 72%, #d8dfe5 100%)",
    "--bezel-tex-sandblast":
      "linear-gradient(180deg, rgba(255, 255, 255, 0.28) 0%, transparent 16%, transparent 84%, rgba(82, 96, 109, 0.08) 100%), url(\"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='120' height='120'%3E%3Cfilter id='n'%3E%3CfeTurbulence type='fractalNoise' baseFrequency='0.82' numOctaves='3' stitchTiles='stitch'/%3E%3CfeColorMatrix type='saturate' values='0'/%3E%3C/filter%3E%3Crect width='120' height='120' filter='url(%23n)' opacity='0.34'/%3E%3C/svg%3E\")",
    "--bezel-tex-brush":
      "linear-gradient(90deg, transparent 0%, rgba(255, 255, 255, 0.22) 28%, transparent 54%, rgba(255, 255, 255, 0.16) 80%, transparent 100%), linear-gradient(180deg, rgba(255, 255, 255, 0.24) 0%, transparent 14%, transparent 86%, rgba(82, 96, 109, 0.07) 100%), url(\"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='2400' height='96'%3E%3Cfilter id='b'%3E%3CfeTurbulence type='fractalNoise' baseFrequency='0.0012 0.85' numOctaves='3' stitchTiles='stitch'/%3E%3CfeColorMatrix type='saturate' values='0'/%3E%3C/filter%3E%3Crect width='2400' height='96' filter='url(%23b)' opacity='0.18'/%3E%3C/svg%3E\")",
  },
};

export const APP_THEMES: AppTheme[] = [MATRIX, SLATE, ARCTIC];

/** Canonical first-run default theme (from APP_DEFAULTS). */
export const DEFAULT_THEME_ID: string = APP_DEFAULTS.theme;

export function getThemeById(id: string): AppTheme {
  return APP_THEMES.find((t) => t.id === id) ?? SLATE;
}

export function applyAppTheme(theme: AppTheme): void {
  const root = document.documentElement;
  root.setAttribute("data-theme", theme.id);
  for (const [key, value] of Object.entries(theme.tokens)) {
    root.style.setProperty(key, value);
  }
}
