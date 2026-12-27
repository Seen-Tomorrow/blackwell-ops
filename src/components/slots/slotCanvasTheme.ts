import { useEffect, useState } from "react";

/**
 * Resolved runtime colors from the active CSS theme & display-face tokens.
 * Canvas 2D contexts cannot evaluate `var(--token)` directly, so we read the
 * computed token values from the live DOM element and refresh automatically
 * whenever `<html data-theme / data-display-face / data-display-texture>` changes.
 */
export interface SlotCanvasPalette {
  text: string;
  textMuted: string;
  border: string;
  barBg: string;
  accent: string;
  accentBright: string;
  warn: string;
  info: string;
  monoFont: string;
}

function resolveColorVar(probe: HTMLElement, cssExpr: string): string {
  probe.style.color = "";
  probe.style.color = cssExpr;
  return getComputedStyle(probe).color || "transparent";
}

function readPalette(anchor: HTMLElement): SlotCanvasPalette {
  const probe = document.createElement("span");
  probe.style.position = "absolute";
  probe.style.visibility = "hidden";
  probe.style.pointerEvents = "none";
  anchor.appendChild(probe);

  try {
    const style = getComputedStyle(anchor);
    const monoFont = style.getPropertyValue("--font-mono").trim() || "monospace";
    return {
      text: resolveColorVar(probe, "var(--display-face-text)"),
      textMuted: resolveColorVar(probe, "var(--display-face-text-muted)"),
      border: resolveColorVar(probe, "var(--display-face-border)"),
      barBg: resolveColorVar(probe, "var(--display-face-bar-bg)"),
      accent: resolveColorVar(probe, "var(--theme-accent)"),
      accentBright: resolveColorVar(probe, "var(--theme-accent-bright)"),
      warn: resolveColorVar(probe, "var(--theme-warn)"),
      info: resolveColorVar(probe, "var(--theme-info)"),
      monoFont,
    };
  } finally {
    probe.remove();
  }
}

/**
 * Applies an alpha multiplier (0..1) to any resolved `rgb(...)` / `rgba(...)` string
 * returned by `getComputedStyle`.
 */
export function withAlpha(color: string, alpha: number): string {
  const a = Math.max(0, Math.min(1, alpha));
  const m = color.match(/rgba?\(\s*([\d.]+)\s*[,\s]\s*([\d.]+)\s*[,\s]\s*([\d.]+)/);
  if (!m) return color;
  return `rgba(${m[1]}, ${m[2]}, ${m[3]}, ${a})`;
}

/** Hook returning the live resolved canvas palette; auto-refreshes on theme/face switch. */
export function useSlotCanvasPalette(
  anchorRef: React.RefObject<HTMLElement | null>,
): SlotCanvasPalette | null {
  const [palette, setPalette] = useState<SlotCanvasPalette | null>(null);

  useEffect(() => {
    const el = anchorRef.current;
    if (!el) return;

    const refresh = () => {
      if (anchorRef.current) {
        setPalette(readPalette(anchorRef.current));
      }
    };
    refresh();

    const observer = new MutationObserver(refresh);
    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["data-theme", "data-display-face", "data-display-texture", "style", "class"],
    });
    return () => observer.disconnect();
  }, [anchorRef]);

  return palette;
}
