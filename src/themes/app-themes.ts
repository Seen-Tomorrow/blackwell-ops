/**
 * App theme registry — single source of truth for UI color tokens.
 * Apply via applyAppTheme(); components read CSS variables, not theme objects directly.
 *
 * Pattern mirrors scenario factory: themes define tokens, renderers stay dumb.
 */

import { APP_DEFAULTS } from "../lib/appDefaults";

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
  tokens: Record<string, string>;
}

/** ARCTIC + DOTTED frame drop shadow (fed to --theme-bezel-cast-shadow). Soft — heavy drop reads as “bottom smear” on short panels. */
const DISPLAY_PROFILE_BEZEL_CAST =
  "0 3px 10px rgba(40, 60, 80, 0.14), 0 1px 3px rgba(40, 60, 80, 0.1)";

const MATRIX: AppTheme = {
  id: "matrix",
  name: "MATRIX",
  description: "P31 Phosphor — muted emerald e-ink on deep obsidian",
  nativeCaption: {
    background: "#1d2620",
    foreground: "#c4d4c9",
  },
  tokens: {
    "--theme-bg": "#050806",
    "--theme-text": "#c4d4c9",
    "--theme-panel": "#0b120e",
    "--theme-panel-accent": "#070c09",
    "--theme-border": "#1a2b21",
    "--theme-frame-border": "rgba(100, 196, 136, 0.13)",
    "--theme-frame-border-strong": "rgba(100, 196, 136, 0.24)",
    "--theme-accent": "#3d9e64",
    "--theme-accent-bright": "#64c488",
    "--theme-accent-dim": "#3d614b",
    "--theme-accent-glow": "rgba(100, 196, 136, 0.20)",
    "--theme-accent-soft": "rgba(61, 158, 100, 0.07)",
    "--theme-chip-border": "rgba(100, 196, 136, 0.24)",
    "--theme-chip-text": "#58856a",
    "--theme-chip-hover-border": "rgba(100, 196, 136, 0.45)",
    "--theme-chip-hover-text": "#9ee3b5",
    "--theme-chip-active-bg": "rgba(61, 158, 100, 0.14)",
    "--theme-chip-active-border": "rgba(100, 196, 136, 0.55)",
    "--theme-chip-active-text": "#8ad4a5",
    "--theme-chip-solid-bg": "#52b076",
    "--theme-chip-solid-text": "#06100a",
    /* Pair seat B (WORKER) — muted sage-jade */
    "--theme-pair-secondary-bg": "#489678",
    "--theme-pair-secondary-text": "#06100a",
    /* Display glass — deep obsidian-pine + calm P31 phosphor */
    "--display-face-bg": "#050a07",
    "--display-face-bg-dark": "#040806",
    "--display-face-glow": "rgba(100, 196, 136, 0.03)",
    "--display-face-text": "#68c28a",
    "--display-face-text-muted": "#3b694d",
    "--display-face-bar-bg": "rgba(100, 196, 136, 0.07)",
    "--display-face-border": "rgba(100, 196, 136, 0.11)",
    /* Green e-ink paneling — darker, neutral pine-charcoal */
    "--theme-industrial-bg": "#0f1813",
    "--theme-industrial-text": "#7ec99b",
    "--theme-industrial-muted": "#4b755c",
    "--theme-industrial-bar-track": "rgba(100, 196, 136, 0.03)",
    "--theme-industrial-gpu-card-bg": "rgba(100, 196, 136, 0.035)",
    "--theme-industrial-gpu-border": "rgba(100, 196, 136, 0.14)",
    "--theme-industrial-gpu-selected": "rgba(100, 196, 136, 0.62)",
    "--theme-gpu-topo-selected-border": "rgba(100, 196, 136, 0.55)",
    "--theme-gpu-topo-selected-shadow": "0 0 10px rgba(100, 196, 136, 0.18)",
    "--theme-bezel-edge-hi": "rgba(130, 210, 160, 0.08)",
    "--theme-bezel-grain": "rgba(130, 210, 160, 0.022)",
    "--theme-bezel-inset-hi": "rgba(130, 210, 160, 0.07)",
    "--theme-card-selected-bg": "#0f1a14",
    "--theme-card-selected-accent": "#52b076",
    "--theme-scrollbar-track": "rgba(6, 10, 8, 0.55)",
    "--theme-scrollbar-thumb": "rgba(82, 176, 118, 0.28)",
    "--theme-secondary-bright": "#84bfa0",
    "--theme-selection-bg": "#3d9e64",
    "--theme-selection-text": "#050a07",
    "--theme-eject-header-bg": "#070c09",
    "--theme-eject-header-text": "#68c28a",
    "--theme-eject-card-bg": "rgba(61, 158, 100, 0.035)",
    "--theme-eject-card-hover-bg": "rgba(61, 158, 100, 0.07)",
    "--theme-eject-card-text": "#c4d4c9",
    "--theme-eject-card-muted": "#587864",
    "--theme-eject-badge-bg": "#070c09",
    "--theme-eject-card-hover-border": "rgba(100, 196, 136, 0.26)",
    "--theme-eject-card-selected-bg": "rgba(61, 158, 100, 0.14)",
    "--theme-eject-card-selected-border": "rgba(100, 196, 136, 0.48)",
    /* Monochrome phosphor provider pills (replaced clashing bright orange) */
    "--theme-provider-label": "rgba(116, 196, 148, 0.78)",
    "--theme-provider-pill-bg": "#0b150f",
    "--theme-provider-pill-border": "#2d6343",
    "--theme-provider-pill-text": "#68b586",
    "--theme-provider-pill-hover-border": "#52b076",
    "--theme-provider-pill-hover-text": "#8ad4a5",
    "--theme-provider-pill-active-bg": "#52b076",
    "--theme-provider-pill-active-text": "#050d08",
    "--theme-header-title": "#c8dbd0",
    "--theme-header-subtitle": "rgba(196, 212, 201, 0.28)",
    "--theme-nav-hover-text": "#c8dbd0",
    "--theme-nav-hover-bg": "rgba(100, 196, 136, 0.05)",
    "--theme-nav-active-bg": "rgba(61, 158, 100, 0.13)",
    "--theme-nav-active-border": "rgba(100, 196, 136, 0.45)",
    "--theme-nav-active-text": "#7ed49e",
    "--theme-chrome-control-border": "#1a2b21",
    "--theme-chrome-control-text": "#4b6b57",
    "--theme-footer-bg": "#050806",
    "--theme-footer-border": "#2a543b",
    "--theme-footer-text": "rgba(196, 212, 201, 0.42)",
    "--theme-launch-bg": "color-mix(in srgb, var(--theme-chip-solid-bg) 72%, var(--theme-industrial-bg) 28%)",
    "--theme-launch-border": "color-mix(in srgb, var(--theme-chip-active-border) 82%, transparent)",
    "--theme-launch-text": "#050d08",
    "--theme-launch-shadow": "none",
    "--theme-launch-hover-bg": "color-mix(in srgb, var(--theme-chip-solid-bg) 84%, var(--theme-industrial-bg) 16%)",
    "--theme-launch-hover-border": "var(--theme-chip-active-border)",
    "--theme-launch-hover-text": "#050d08",
    "--theme-launch-active-bg": "color-mix(in srgb, var(--theme-chip-solid-bg) 62%, var(--theme-industrial-bg) 38%)",
    "--theme-launch-active-border": "var(--theme-chip-solid-bg)",
    "--theme-launch-active-text": "#050d08",
    /* Telemetry — calm phosphor green + muted chartreuse-amber for power */
    "--theme-tel-amber": "#9eb058",
    "--theme-tel-amber-deep": "#5e6b2e",
    "--theme-tel-amber-ink": "#b8c974",
    "--theme-tel-cpu": "#52b076",
    /* CTX learned marks — muted phosphor cyan distinct from emerald track without neon glare */
    "--theme-ctx-learned": "#5fb8c9",
    "--theme-on-warn": "#070c09",
    "--theme-on-danger": "#f0f5f2",
    "--theme-launch-hover-shadow": "none",
    "--theme-launch-active-shadow": "none",
  },
};

const SLATE: AppTheme = {
  id: "slate",
  name: "SLATE",
  description: "Neutral phosphor — grey terminal, low saturation",
  tokens: {
    /* SLATE is the CSS base (tokens-base.css). Only tokens without a CSS default stay here. */
    "--theme-on-danger": "#f0ece4",
    "--theme-pair-secondary-bg": "#85827c",
    "--theme-pair-secondary-text": "#0c0c0c",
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
    /* ── Workspace ── calm frosted mist, never glaring pure white */
    "--theme-bg": "#dfe5ea",
    "--theme-text": "#232d36",
    "--theme-panel": "#edf0f3",
    "--theme-panel-accent": "#d6dce2",
    "--theme-border": "#adb8c2",
    /* Crisp architectural hairlines without harsh black boxes */
    "--theme-frame-border": "rgba(30, 42, 52, 0.16)",
    "--theme-frame-border-strong": "rgba(25, 38, 48, 0.30)",

    /* ── Accent — deep mineral pine-teal (fresh, calm, zero neon sky-blue) ── */
    "--theme-accent": "#1f6c61",
    "--theme-accent-bright": "#155048",
    "--theme-accent-dim": "#5f6e78",
    /* Distribution/App-update mineral teal */
    "--theme-dist-cyan": "#256d66",
    "--theme-accent-glow": "rgba(31, 108, 97, 0.16)",
    "--theme-accent-soft": "rgba(31, 108, 97, 0.08)",

    /* ── Chips — soft mineral pine glass ── */
    "--theme-chip-border": "rgba(31, 108, 97, 0.28)",
    "--theme-chip-text": "#1d4f48",
    "--theme-chip-hover-border": "rgba(31, 108, 97, 0.58)",
    "--theme-chip-hover-text": "#155048",
    "--theme-chip-active-bg": "rgba(31, 108, 97, 0.15)",
    "--theme-chip-active-border": "rgba(21, 80, 72, 0.65)",
    "--theme-chip-active-text": "#154942",
    "--theme-chip-solid-bg": "#1f6c61",
    "--theme-chip-solid-text": "#f2f6f5",
    "--theme-pair-secondary-bg": "#3d5a80",
    "--theme-pair-secondary-text": "#f2f5f8",
    /* Harness BRAIN/WORKER identity — mineral pine vs burnished ochre */
    "--theme-harness-brain-raw": "#1f6c61",
    "--theme-harness-worker-raw": "#9a6c1a",
    "--theme-harness-brain-text": "#155048",
    "--theme-harness-worker-text": "#7c5410",

    /* ── CLEAN phosphor face ── calm frosted glass */
    "--display-face-bg": "#eff2f4",
    "--display-face-dotted-bg": "#f5f7f8",
    "--display-face-grain-dot": "rgba(0, 0, 0, 0.024)",
    "--display-face-grain-band": "rgba(0, 0, 0, 0.012)",
    "--display-face-grain-cell": "3px",
    "--display-face-grain-scan": "6px",
    "--display-face-grain-blend": "multiply",
    "--display-face-glow": "rgba(255, 255, 255, 0.65)",
    "--display-face-text": "#1e2a30",
    "--display-face-text-muted": "#5c6a73",
    "--display-face-bar-bg": "rgba(31, 108, 97, 0.08)",
    "--display-face-border": "rgba(30, 42, 52, 0.14)",
    /* Bench RUN / active chips on light face */
    "--display-face-control-text": "#194f47",
    "--display-face-control-muted": "#52606a",
    "--display-face-control-border": "rgba(31, 108, 97, 0.32)",
    "--display-face-control-active-bg": "#1f6c61",
    "--display-face-control-active-border": "#155048",
    "--display-face-control-active-text": "#eef5f4",
    /* SOURCE wash on light face */
    "--display-face-source-wash-mid": "color-mix(in srgb, #142224 12%, transparent)",
    "--display-face-source-wash-end": "color-mix(in srgb, #101c1e 48%, transparent)",
    "--display-face-source-lab": "color-mix(in srgb, #e2e8ea 78%, #94a3a8)",
    "--display-face-source-kind-bg": "color-mix(in srgb, #0c1718 72%, transparent)",
    "--display-face-source-kind-border": "color-mix(in srgb, #94a3a8 32%, transparent)",
    "--display-face-plate-wash-start": "color-mix(in srgb, #101c1e 48%, transparent)",
    "--display-face-plate-wash-mid": "color-mix(in srgb, #142224 32%, transparent)",
    "--display-face-plate-wash-end": "transparent",
    "--display-face-gpu-trough-wash-start": "color-mix(in srgb, var(--display-face-text-muted) 12%, transparent)",
    "--display-face-gpu-trough-wash-mid": "color-mix(in srgb, var(--display-face-text-muted) 4%, transparent)",
    "--display-face-bar-inset-shadow": "none",
    /* SOURCE hover recap */
    "--display-face-recap-bg": "#eef1f4",
    "--display-face-recap-text": "#232d36",
    "--display-face-recap-text-muted": "#5c6a73",

    /* Fused VRAM/RAM label chips — deep pine + slate-indigo wells */
    "--display-face-fc-label-bg": "#1f6c61",
    "--display-face-fc-label-border": "#155048",
    "--display-face-fc-label-ram-bg": "#3d5a80",
    "--display-face-fc-label-ram-fg": "#eef3f8",
    "--display-face-fc-label-ram-border": "#2f4868",
    /* GPU card readout — theme accent, no glow */
    "--display-face-gpu-readout": "var(--theme-accent)",

    /* HW monitor + OVERCLOCKING — pine VRAM, slate-indigo RAM, burnished ochre power/OC */
    "--theme-tel-ram": "#3d5a80",
    "--theme-tel-amber": "#9a6c1a",
    "--theme-tel-amber-deep": "#6e4b0e",
    "--theme-tel-amber-ink": "#734e10",
    "--theme-tel-cyan": "#256d66",
    "--theme-tel-cpu": "#1f6c61",
    "--theme-tel-hot": "#c81e32",
    "--theme-tel-cell-bg": "rgba(238, 241, 244, 0.58)",

    /* Model catalog — quiet frosted mist cards (toned down so center pane leads) */
    "--theme-catalog-card-bg": "rgba(232, 237, 240, 0.55)",
    "--theme-catalog-card-bg-image": "none",
    "--theme-catalog-card-border": "rgba(35, 45, 54, 0.12)",
    "--theme-catalog-card-shadow": "none",
    "--theme-catalog-card-hover-bg": "rgba(240, 243, 245, 0.85)",
    "--theme-catalog-card-hover-border": "rgba(31, 108, 97, 0.36)",
    "--theme-catalog-card-hover-shadow": "0 1px 6px rgba(20, 35, 40, 0.08)",
    "--theme-catalog-card-selected-bg": "#f3f5f7",
    "--theme-catalog-card-selected-bg-image":
      "linear-gradient(150deg, #f6f8f9 0%, rgba(31, 108, 97, 0.08) 100%)",
    "--theme-catalog-card-selected-border": "rgba(31, 108, 97, 0.52)",
    "--theme-catalog-card-selected-shadow":
      "inset 0 1px 0 rgba(255, 255, 255, 0.9), 0 2px 10px rgba(31, 108, 97, 0.12)",
    "--theme-catalog-card-rail": "#1f6c61",
    "--theme-catalog-fit-fg": "rgba(76, 88, 98, 0.58)",
    "--theme-catalog-fit-border": "rgba(120, 134, 146, 0.32)",
    "--theme-catalog-fit-bg": "rgba(120, 134, 146, 0.06)",
    "--theme-catalog-fit-opacity": "0.45",

    /* ── Industrial metal — neutralized satin brushed aluminium ── */
    "--theme-industrial-bg": "#c7cfd6",
    "--theme-industrial-text": "#1d2c32",
    "--theme-catalog-label-shadow": "0 1px 0 rgba(255, 255, 255, 0.65), 0 -1px 0 rgba(20, 32, 38, 0.10)",
    /* DFlash / DSPARK spec strip — soft violet surface */
    "--theme-dflash-strip-bg": "#e4def8",
    "--theme-dflash-strip-border": "#a78bfa",
    "--theme-dflash-strip-text-soft": "color-mix(in srgb, #5b21b6 80%, transparent)",
    "--theme-dflash-strip-btn-border": "#a78bfa",
    "--theme-dflash-strip-btn-bg": "#cfc2fa",
    "--theme-dflash-strip-btn-hover-bg": "#a78bfa",
    "--theme-dflash-strip-btn-ghost-text": "#5b21b6",
    "--theme-dflash-strip-btn-ghost-border": "#a78bfa",
    "--theme-dflash-strip-shadow": "none",
    /* MTP spec strip — soft sage-emerald surface */
    "--theme-dflash-mtp-bg": "#d5f0e5",
    "--theme-dflash-mtp-border": "#5ab896",
    "--theme-dflash-mtp-text-soft": "color-mix(in srgb, #146348 80%, transparent)",
    "--theme-dflash-mtp-btn-text": "#146348",
    "--theme-dflash-mtp-btn-border": "#5ab896",
    "--theme-dflash-mtp-btn-bg": "#b0e4cf",
    "--theme-dflash-mtp-btn-hover-bg": "#7ad0b0",
    "--theme-dflash-mtp-btn-hover-border": "#3fa580",
    "--theme-dflash-mtp-shadow": "none",
    /* SPEC/SWAPS slider MTP — calmer pine when idle on light glass, crisp emerald when selected */
    "--theme-cockpit-mtp": "#28a972",
    "--theme-cockpit-mtp-idle": "#2b7059",
    "--theme-cockpit-mtp-dim": "transparent",
    "--theme-cockpit-dflash-idle": "#6f53b8",
    "--theme-cockpit-dflash-dim": "transparent",
    "--theme-industrial-muted": "#56636e",
    "--theme-industrial-bar-track": "rgba(31, 108, 97, 0.10)",
    "--theme-industrial-gpu-card-bg": "rgba(31, 108, 97, 0.07)",
    "--theme-industrial-gpu-border": "rgba(30, 42, 52, 0.22)",
    "--theme-industrial-gpu-selected": "rgba(31, 108, 97, 0.68)",
    "--theme-gpu-topo-selected-border": "rgba(31, 108, 97, 0.58)",
    "--theme-gpu-topo-selected-shadow":
      "0 4px 12px rgba(31, 108, 97, 0.16), 0 1px 4px rgba(20, 35, 42, 0.10)",
    "--theme-bezel-edge-hi": "rgba(255, 255, 255, 0.68)",
    "--theme-bezel-edge-lo": "rgba(70, 84, 96, 0.18)",
    "--theme-bezel-grain": "rgba(60, 74, 86, 0.07)",
    "--theme-bezel-bottom-shade": "color-mix(in srgb, #52606d 7%, transparent)",
    "--theme-bezel-dot-shade": "color-mix(in srgb, #52606d 8%, transparent)",
    /* Stronger grain opacity on light aluminium so SANDBLAST & BRUSH read clearly. */
    "--theme-industrial-texture-sandblast":
      "linear-gradient(180deg, rgba(255, 255, 255, 0.28) 0%, transparent 16%, transparent 84%, rgba(82, 96, 109, 0.08) 100%), url(\"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='120' height='120'%3E%3Cfilter id='n'%3E%3CfeTurbulence type='fractalNoise' baseFrequency='0.82' numOctaves='3' stitchTiles='stitch'/%3E%3CfeColorMatrix type='saturate' values='0'/%3E%3C/filter%3E%3Crect width='120' height='120' filter='url(%23n)' opacity='0.34'/%3E%3C/svg%3E\")",
    "--theme-industrial-texture-brush":
      "linear-gradient(90deg, transparent 0%, rgba(255, 255, 255, 0.22) 28%, transparent 54%, rgba(255, 255, 255, 0.16) 80%, transparent 100%), linear-gradient(180deg, rgba(255, 255, 255, 0.24) 0%, transparent 14%, transparent 86%, rgba(82, 96, 109, 0.07) 100%), url(\"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='2400' height='96'%3E%3Cfilter id='b'%3E%3CfeTurbulence type='fractalNoise' baseFrequency='0.0012 0.85' numOctaves='3' stitchTiles='stitch'/%3E%3CfeColorMatrix type='saturate' values='0'/%3E%3C/filter%3E%3Crect width='2400' height='96' filter='url(%23b)' opacity='0.18'/%3E%3C/svg%3E\")",
    "--theme-bezel-inset-hi": "rgba(255, 255, 255, 0.52)",
    "--theme-bezel-inset-lo": "transparent",
    "--display-face-inset-top": "rgba(20, 34, 42, 0.16)",
    "--display-face-inset-bottom": "rgba(20, 34, 42, 0.09)",
    "--theme-eject-cast-shadow":
      "0 10px 28px rgba(20, 34, 42, 0.24), 0 4px 10px rgba(20, 34, 42, 0.14)",
    "--theme-bench-inset-shadow": "rgba(20, 34, 42, 0.08)",
    "--theme-card-selected-bg": "#f3f5f7",
    "--theme-card-selected-accent": "#1f6c61",
    "--theme-scrollbar-track": "rgba(214, 220, 226, 0.85)",
    "--theme-scrollbar-thumb": "rgba(31, 108, 97, 0.34)",

    /* ── Secondary — warm burnished ochre (distinct from red STOP actions) ── */
    "--theme-secondary-bright": "#9a6c1a",
    "--theme-selection-bg": "#1f6c61",
    "--theme-selection-text": "#f2f6f5",

    /* ── Cards / eject ── soft frosted glass */
    "--theme-eject-header-bg": "#d5dce2",
    "--theme-eject-header-text": "#7c5410",
    "--theme-eject-card-bg": "rgba(238, 241, 244, 0.78)",
    "--theme-eject-card-hover-bg": "rgba(246, 248, 250, 0.94)",
    "--theme-eject-card-text": "#232d36",
    "--theme-eject-card-muted": "#56636e",
    "--theme-eject-badge-bg": "rgba(240, 243, 246, 0.92)",
    "--theme-eject-card-selected-bg": "#f4f6f8",
    "--theme-eject-card-selected-border": "rgba(31, 108, 97, 0.52)",

    /* ── Provider pills — mineral pine active, neutral frosted grey/white idle ── */
    "--theme-provider-label": "#4a5a68",
    "--theme-provider-pill-bg": "#eef1f4",
    "--theme-provider-pill-border": "#b4c0ca",
    "--theme-provider-pill-text": "#3f4f5c",
    "--theme-provider-pill-hover-border": "#7a8c9b",
    "--theme-provider-pill-hover-text": "#1e2832",
    "--theme-provider-pill-active-bg": "#1f6c61",
    "--theme-provider-pill-active-text": "#f2f6f5",

    /* ── Header / nav — calm frosted chrome ── */
    "--theme-header-title": "#1e2832",
    "--theme-header-subtitle": "rgba(30, 40, 50, 0.48)",
    "--theme-nav-hover-text": "#1e2832",
    "--theme-nav-hover-bg": "rgba(31, 108, 97, 0.08)",
    "--theme-nav-active-bg": "rgba(31, 108, 97, 0.13)",
    "--theme-nav-active-border": "rgba(31, 108, 97, 0.52)",
    "--theme-nav-active-text": "#155048",
    "--theme-chrome-control-border": "#bcc6cf",
    "--theme-chrome-control-text": "#56636e",

    /* ── Footer — cool mist band, burnished ochre console signal ── */
    "--theme-footer-bg": "#cfd7de",
    "--theme-footer-border": "#8f651a",
    "--theme-footer-text": "rgba(30, 40, 50, 0.58)",

    /* ── Launch CTA — solid deep mineral pine ── */
    "--theme-launch-bg": "#1f6c61",
    "--theme-launch-border": "#155048",
    "--theme-launch-text": "#f2f6f5",
    "--theme-launch-shadow": "0 2px 10px rgba(31, 108, 97, 0.28)",
    "--theme-launch-hover-bg": "#278275",
    "--theme-launch-hover-border": "#1f6c61",
    "--theme-launch-hover-text": "#f6f9f8",
    "--theme-launch-hover-shadow": "0 3px 14px rgba(31, 108, 97, 0.36)",
    "--theme-launch-active-bg": "#155048",
    "--theme-launch-active-border": "#0f3d37",
    "--theme-launch-active-text": "#f2f6f5",
    "--theme-launch-active-shadow": "0 1px 6px rgba(21, 80, 72, 0.34)",

    /* Neutral satin aluminium face under clean/brush/leather */
    "--theme-industrial-face-gradient":
      "linear-gradient(168deg, #d5dce2 0%, #c6cfd7 22%, #b7c1ca 48%, #c3ccd4 72%, #d8dfe5 100%)",
    "--theme-cockpit-well-shadow":
      "inset 0 2px 5px color-mix(in srgb, #1a2630 20%, transparent), inset 0 1px 0 color-mix(in srgb, #1a2630 10%, transparent), inset 0 -1px 0 color-mix(in srgb, #ffffff 50%, transparent)",
    "--theme-cockpit-header-shadow":
      "inset 0 1px 0 color-mix(in srgb, #ffffff 70%, transparent), inset 0 -1px 0 color-mix(in srgb, #8a98a4 10%, transparent)",
    /* Semantic alert set — ochre warn / crimson danger / mineral-teal info */
    "--theme-warn": "var(--theme-tel-amber)",
    "--theme-on-warn": "#f8fafc",
    "--theme-danger": "var(--theme-tel-hot)",
    "--theme-on-danger": "#f8fafc",
    "--theme-info": "var(--theme-tel-cyan)",
    /* CTX learned marks — vivid cerulean contrasts with both light mist and pine track */
    "--theme-ctx-learned": "#0277bd",
    /* CTX prune buttons — solid mineral pine-teal pill with crisp light text */
    "--theme-ctx-prune-bg": "#1f6c61",
    "--theme-ctx-prune-hover-bg": "#278275",
    "--theme-ctx-prune-fg": "#f2f6f5",
    "--theme-ctx-prune-hover-fg": "#f6f9f8",
    "--theme-ctx-prune-border": "#155048",
    "--theme-ctx-prune-hover-border": "#1f6c61",
    /* Recessed side-wing depth on light aluminium — equalized step + floor tint */
    "--theme-recess-cliff-0": "rgba(18, 28, 36, 0.08)",
    "--theme-recess-cliff-mid": "rgba(18, 28, 36, 0.035)",
    "--theme-recess-cliff-far": "rgba(18, 28, 36, 0.01)",
    "--theme-recess-tint": "rgba(18, 28, 36, 0.06)",
  },
};

export const APP_THEMES: AppTheme[] = [MATRIX, SLATE, ARCTIC];

/** Canonical first-run default theme (from APP_DEFAULTS). */
export const DEFAULT_THEME_ID: string = APP_DEFAULTS.theme;

export function getThemeById(id: string): AppTheme {
  return APP_THEMES.find(t => t.id === id) ?? SLATE;
}

/** Keys last applied — cleared when missing from the next theme (avoids ARCTIC-only tokens sticking). */
let appliedThemeTokenKeys: string[] = [];

export function applyAppTheme(theme: AppTheme): void {
  const root = document.documentElement;
  root.setAttribute("data-theme", theme.id);
  const nextKeys = Object.keys(theme.tokens);
  for (const key of appliedThemeTokenKeys) {
    if (!(key in theme.tokens)) {
      root.style.removeProperty(key);
    }
  }
  for (const [key, value] of Object.entries(theme.tokens)) {
    root.style.setProperty(key, value);
  }
  appliedThemeTokenKeys = nextKeys;
}
