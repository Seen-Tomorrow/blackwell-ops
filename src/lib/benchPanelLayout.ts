/**
 * Fixed Fusion phosphor glass heights and share-capture constants.
 *
 * The docked benchmark command bar & slide-over drawer overlay inside the glass,
 * so live Fusion height is constant across idle, config, running, and results
 * (zero layout shifts). Only the NVRAM Memory Log extends the glass.
 */

/** Single-pane Fusion phosphor height (header + full-height SLOTS/TG/PP + 30px command dock). */
const FUSION_PHOSPHOR_FIXED_PX = 256;

/** Dual-stack Fusion pane height (two full-height panes + divider, zero layout shifts). */
const FUSION_DUAL_STACK_PANE_PX = 224;

/** Glass height when the NVRAM Memory Log replaces the live Fusion view. */
const FUSION_MEMORY_LOG_MIN_PX = 296;

/** Share capture logo lockup in bottom-right bezel corner. */
export const FUSION_SHARE_BRAND_LOGO_PX = 30;

/** Fusion overlay phosphor height — constant across bench drawer/run states. */
export function computeFusionPhosphorHeightForTray(memoryLogOpen: boolean): number {
  return memoryLogOpen ? FUSION_MEMORY_LOG_MIN_PX : FUSION_PHOSPHOR_FIXED_PX;
}

/** Dual stack phosphor height — two constant-height panes + 2px stack divider. */
export function computeDualStackPhosphorHeightForTray(memoryLogOpen: boolean): number {
  if (memoryLogOpen) return FUSION_MEMORY_LOG_MIN_PX * 2 + 2;
  return FUSION_DUAL_STACK_PANE_PX * 2 + 2;
}
