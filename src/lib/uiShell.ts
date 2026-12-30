/** Floor for layout shell / window — panels can collapse, but stay usable. */
export const APP_SHELL_MIN_PX = 960;

/**
 * Comfortable max for normal 16:9 / 16:10 desktops.
 * - Fills 1080p / 1440p / common 2560-class windows edge-to-edge.
 * - Caps native 4K (3840) so the cockpit does not stretch into a billboard
 *   (old 1680 was too narrow / fat gutters; full 3840 felt ridiculous).
 */
const APP_SHELL_STANDARD_MAX_PX = 2560;

/**
 * Ultrawide (21:9+) soft max — slightly tighter than standard so a center
 * column stays readable on super-wide glass.
 */
const APP_SHELL_ULTRAWIDE_MAX_PX = 2400;
const APP_SHELL_VW_RATIO = 0.9;

/**
 * Aspect ≥ this ⇒ ultrawide column layout.
 * 16:9 ≈ 1.78, 16:10 ≈ 1.6, 21:9 ≈ 2.33, 32:9 ≈ 3.5.
 */
const APP_SHELL_ULTRAWIDE_ASPECT = 2.05;

/**
 * Fluid shell width in CSS pixels.
 *
 * - Below the aspect max: fill the window (1080p / 1440p / ≤2560).
 * - Above: center a capped column (4K 16:9 → 2560; ultrawide → 2400).
 */
export function resolveAppShellWidthPx(
  viewportWidth: number,
  viewportHeight = 1080,
): number {
  const aspect = viewportWidth / Math.max(1, viewportHeight);
  const isUltrawide = aspect >= APP_SHELL_ULTRAWIDE_ASPECT;
  const maxPx = isUltrawide ? APP_SHELL_ULTRAWIDE_MAX_PX : APP_SHELL_STANDARD_MAX_PX;

  if (viewportWidth <= maxPx) {
    return Math.max(APP_SHELL_MIN_PX, Math.round(viewportWidth));
  }

  // Soft ease toward the cap so mid-size windows are not a hard cliff.
  const eased = Math.min(viewportWidth * APP_SHELL_VW_RATIO, maxPx);
  return Math.max(APP_SHELL_MIN_PX, Math.round(eased));
}

/**
 * Chrome density used to have a separate --chrome-scale factor; it now collapses
 * into --text-scale so one scale drives header/footer and body typography alike.
 * App zoom (--app-zoom-fallback) only scales `.app-main-frame` when native zoom is off.
 */
