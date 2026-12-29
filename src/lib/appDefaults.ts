/**
 * Single source of truth for first-run / fresh-install UI & workflow defaults.
 *
 * Intentionally tracked in git (never auto-exported from live DEV state) so DEV
 * experiments (120% zoom, fake updater, test layouts) never leak to new users.
 * `DEV → SETUP USER` or `DEV → CLR` resets localStorage back to these values.
 */

export const APP_DEFAULTS = {
  // Appearance
  theme: "arctic" as const,
  displayTexture: "clean" as const,
  centerSurface: "sandblast" as const,
  sideSurface: "sandblast" as const,
  sideRecess: true,

  // Scale
  textScale: 1.0,
  zoom: 1.0,

  // Workspace layout
  catalogCollapsed: false,
  rightRailCollapsed: true,
  launchDockPosition: "bottom" as const,
  hwMonitorOpen: false,
  hwMonitorDock: "below" as const,
  hwMonitorDensity: "compact" as const,
  enginesInRail: false,
  ctxCockpitDock: "above" as const,
  gpuPerRow: 2 as const,
  enginesPerRow: 2 as const,

  // Engine & workflow
  defaultRuntimeMode: "blackwell" as const,
  cockpitMode: "autopilot" as "autopilot" | "assisted",
  configView: "essentials" as "essentials" | "full",
  endpointsExpanded: false,
  kvUnified: true,
} as const;
