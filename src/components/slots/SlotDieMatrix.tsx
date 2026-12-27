import { memo, useCallback, useEffect, useRef, useState } from "react";
import { computeDieGrid, formatTokenCount, type SlotRenderItem } from "./slotModel";
import { useSlotCanvasPalette, withAlpha, type SlotCanvasPalette } from "./slotCanvasTheme";
import styles from "./SlotBank.module.css";

interface SlotDieMatrixProps {
  items: SlotRenderItem[];
  hoveredIdx: number | null;
  onHoverChange: (idx: number | null) => void;
}

function drawSoloDie(
  ctx: CanvasRenderingContext2D,
  w: number,
  h: number,
  slot: SlotRenderItem,
  pal: SlotCanvasPalette,
  hovered: boolean,
): void {
  const pad = 4;
  const innerW = Math.max(10, w - pad * 2);
  const innerH = Math.max(10, h - pad * 2);
  const isPp = slot.phase === "PP";
  const isTg = slot.phase === "TG" || (slot.isProcessing && !isPp);
  const active = isPp || isTg;
  const phaseColor = isPp ? pal.warn : isTg ? pal.accent : pal.textMuted;

  // Outer die substrate
  ctx.fillStyle = withAlpha(pal.barBg, 0.72);
  ctx.fillRect(pad, pad, innerW, innerH);
  if (active) {
    ctx.fillStyle = withAlpha(phaseColor, 0.08);
    ctx.fillRect(pad, pad, innerW, innerH);
  }
  ctx.strokeStyle = hovered
    ? pal.text
    : active
      ? withAlpha(phaseColor, 0.65)
      : withAlpha(pal.border, 0.7);
  ctx.lineWidth = 1;
  ctx.strokeRect(pad + 0.5, pad + 0.5, innerW - 1, innerH - 1);

  // Corner fiducials
  const fid = 5;
  ctx.fillStyle = withAlpha(active ? phaseColor : pal.textMuted, 0.7);
  ctx.fillRect(pad + 2, pad + 2, fid, 1);
  ctx.fillRect(pad + 2, pad + 2, 1, fid);
  ctx.fillRect(pad + innerW - 2 - fid, pad + 2, fid, 1);
  ctx.fillRect(pad + innerW - 3, pad + 2, 1, fid);

  // Top telemetry header inside die
  const topY = pad + 18;
  const roundedPct = Math.round(slot.pct);
  const used =
    slot.sessionDecoded > 0
      ? slot.sessionDecoded
      : Math.round((slot.pct / 100) * slot.capacity);

  ctx.textBaseline = "middle";
  ctx.textAlign = "left";
  ctx.font = `700 ${Math.min(20, Math.max(13, Math.floor(innerH * 0.16)))}px ${pal.monoFont}`;
  ctx.fillStyle = active ? pal.text : withAlpha(pal.text, 0.8);
  const pctStr = `${roundedPct}%`;
  ctx.fillText(pctStr, pad + 10, topY);
  const pctW = ctx.measureText(pctStr).width;

  ctx.font = `500 10px ${pal.monoFont}`;
  ctx.fillStyle = withAlpha(pal.textMuted, 0.9);
  ctx.fillText(
    `${formatTokenCount(used)} / ${formatTokenCount(slot.capacity)}`,
    pad + 18 + pctW,
    topY + 1,
  );

  const badge = isPp
    ? "PREFILL"
    : isTg
      ? slot.speculative
        ? "SPEC"
        : "LIVE"
      : slot.pct > 0
        ? "CACHED"
        : "IDLE";
  ctx.textAlign = "right";
  ctx.font = `700 9px ${pal.monoFont}`;
  ctx.fillStyle = active ? phaseColor : withAlpha(pal.textMuted, 0.8);
  ctx.fillText(badge, pad + innerW - 10, topY);

  // Segmented horizontal compute blocks
  const segCount = 16;
  const barX = pad + 10;
  const barW = Math.max(16, innerW - 20);
  const barTop = Math.round(pad + innerH * 0.34);
  const barH = Math.max(14, Math.round(innerH * 0.4));
  const gap = 2;
  const segW = (barW - gap * (segCount - 1)) / segCount;

  const filledExact = (slot.pct / 100) * segCount;
  const cachedFrac =
    isPp && slot.promptCache > 0 && slot.capacity > 0
      ? Math.min(slot.pct / 100, slot.promptCache / slot.capacity)
      : 0;
  const cachedSegs = cachedFrac * segCount;

  for (let i = 0; i < segCount; i++) {
    const sx = barX + i * (segW + gap);
    ctx.fillStyle = withAlpha(pal.barBg, 0.9);
    ctx.fillRect(sx, barTop, segW, barH);

    const segFill = Math.max(0, Math.min(1, filledExact - i));
    if (segFill > 0) {
      const fillW = Math.max(1.5, segW * segFill);
      const isCachedSeg = cachedSegs > i;
      ctx.fillStyle = isCachedSeg
        ? withAlpha(pal.accent, 0.5)
        : active
          ? phaseColor
          : withAlpha(pal.textMuted, 0.5);
      ctx.fillRect(sx, barTop, fillW, barH);
      if (active) {
        ctx.fillStyle = withAlpha(isPp ? pal.text : pal.accentBright, 0.75);
        ctx.fillRect(sx, barTop, fillW, 2);
      }
    } else if (active && i === 0) {
      ctx.fillStyle = withAlpha(phaseColor, 0.55);
      ctx.fillRect(sx, barTop, 2, barH);
    }

    ctx.strokeStyle = withAlpha(pal.border, active && segFill > 0 ? 0.65 : 0.4);
    ctx.strokeRect(sx + 0.5, barTop + 0.5, Math.max(1, segW - 1), barH - 1);
  }

  // Ruler scale
  const scaleY = pad + innerH - 10;
  ctx.font = `600 8px ${pal.monoFont}`;
  ctx.fillStyle = withAlpha(pal.textMuted, 0.72);
  ctx.textBaseline = "middle";
  ctx.textAlign = "left";
  ctx.fillText(slot.isRoot ? "S1·ROOT" : "S1", barX, scaleY);
  ctx.textAlign = "center";
  ctx.fillText("25%", barX + barW * 0.25, scaleY);
  ctx.fillText("50%", barX + barW * 0.5, scaleY);
  ctx.fillText("75%", barX + barW * 0.75, scaleY);
  ctx.textAlign = "right";
  ctx.fillText(formatTokenCount(slot.capacity), barX + barW, scaleY);
}

function drawDieWafer(
  ctx: CanvasRenderingContext2D,
  w: number,
  h: number,
  items: SlotRenderItem[],
  pal: SlotCanvasPalette,
  hoveredIdx: number | null,
): void {
  const n = items.length;
  const { cols, rows } = computeDieGrid(n);
  const gap = n <= 16 ? 3 : n <= 64 ? 2 : 1.5;
  const pad = 2;
  const availW = Math.max(1, w - pad * 2 - gap * (cols - 1));
  const availH = Math.max(1, h - pad * 2 - gap * (rows - 1));
  const cellW = availW / cols;
  const cellH = availH / rows;
  const showIndex = cellW >= 32 && cellH >= 24;
  const showPct = cellW >= 42 && cellH >= 32;

  for (let i = 0; i < n; i++) {
    const slot = items[i]!;
    const col = i % cols;
    const row = Math.floor(i / cols);
    const x = pad + col * (cellW + gap);
    const y = pad + row * (cellH + gap);

    const isPp = slot.phase === "PP";
    const isTg = slot.phase === "TG" || (slot.isProcessing && !isPp);
    const active = isPp || isTg;
    const isHover = hoveredIdx === i;
    const phaseColor = isPp ? pal.warn : isTg ? pal.accent : pal.textMuted;

    // Recessed core well
    ctx.fillStyle = withAlpha(pal.barBg, 0.76);
    ctx.fillRect(x, y, cellW, cellH);

    // Active substrate wash so firing cores read immediately even at 1% fill
    if (active) {
      ctx.fillStyle = withAlpha(phaseColor, 0.16);
      ctx.fillRect(x + 1, y + 1, Math.max(0, cellW - 2), Math.max(0, cellH - 2));
    }

    // Bottom-up KV occupancy fill
    const innerH = Math.max(0, cellH - 2);
    const innerW = Math.max(0, cellW - 2);
    if (slot.pct > 0 || active) {
      const rawFill = (slot.pct / 100) * innerH;
      const fillH = active ? Math.max(2, rawFill) : Math.max(1.5, rawFill);
      const clampedH = Math.min(innerH, fillH);
      const fy = y + cellH - 1 - clampedH;

      ctx.fillStyle = active
        ? withAlpha(phaseColor, 0.78)
        : withAlpha(pal.textMuted, 0.42);
      ctx.fillRect(x + 1, fy, innerW, clampedH);

      // Leading edge cap hairline
      if (active) {
        ctx.fillStyle = isPp ? pal.warn : pal.accentBright;
        ctx.fillRect(x + 1, fy, innerW, Math.min(1.5, clampedH));
      }

      // Prompt cache sub-slice at base during PP
      if (isPp && slot.promptCache > 0 && slot.sessionDecoded > 0) {
        const cacheRatio = Math.min(0.85, slot.promptCache / slot.sessionDecoded);
        const cacheH = clampedH * cacheRatio;
        if (cacheH >= 1) {
          ctx.fillStyle = withAlpha(pal.accent, 0.55);
          ctx.fillRect(x + 1, y + cellH - 1 - cacheH, innerW, cacheH);
        }
      }
    }

    // S1 ROOT corner wedge
    if (slot.isRoot) {
      const tri = Math.min(5, cellW * 0.28, cellH * 0.32);
      ctx.fillStyle = pal.accentBright;
      ctx.beginPath();
      ctx.moveTo(x + 1, y + 1);
      ctx.lineTo(x + 1 + tri, y + 1);
      ctx.lineTo(x + 1, y + 1 + tri);
      ctx.closePath();
      ctx.fill();
    }

    // Crisp etched core border
    ctx.strokeStyle = isHover
      ? pal.text
      : active
        ? withAlpha(phaseColor, 0.75)
        : slot.pct > 0
          ? withAlpha(pal.textMuted, 0.45)
          : withAlpha(pal.border, 0.52);
    ctx.lineWidth = isHover ? 1.5 : 1;
    ctx.strokeRect(
      x + (isHover ? 0.75 : 0.5),
      y + (isHover ? 0.75 : 0.5),
      Math.max(1, cellW - (isHover ? 1.5 : 1)),
      Math.max(1, cellH - (isHover ? 1.5 : 1)),
    );

    // Adaptive labels only when core tiles are large enough to breathe
    if (showIndex) {
      ctx.font = `700 ${cellH >= 48 ? 9 : 8}px ${pal.monoFont}`;
      ctx.textBaseline = "top";
      ctx.textAlign = "left";
      ctx.fillStyle = active
        ? withAlpha(pal.text, 0.92)
        : withAlpha(pal.textMuted, 0.68);
      ctx.fillText(slot.isRoot ? "R1" : String(i + 1), x + 3, y + 2);
    }
    if (showPct && slot.pct > 0) {
      ctx.font = `600 8px ${pal.monoFont}`;
      ctx.textBaseline = "bottom";
      ctx.textAlign = "right";
      ctx.fillStyle = active ? pal.text : withAlpha(pal.text, 0.78);
      ctx.fillText(`${Math.round(slot.pct)}%`, x + cellW - 3, y + cellH - 2);
    }
  }
}

/**
 * Template 1: DIE — Silicon core wafer matrix for 1–128 slots.
 * Pure event-driven HiDPI canvas (redraws only on slotCtx, hover, resize, or theme change).
 */
const SlotDieMatrix = memo(function SlotDieMatrix({
  items,
  hoveredIdx,
  onHoverChange,
}: SlotDieMatrixProps) {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const [size, setSize] = useState({ w: 0, h: 0 });
  const palette = useSlotCanvasPalette(hostRef);

  useEffect(() => {
    const el = hostRef.current;
    if (!el) return;
    const sync = () => {
      const rect = el.getBoundingClientRect();
      const w = Math.floor(rect.width);
      const h = Math.floor(rect.height);
      setSize((prev) => (prev.w === w && prev.h === h ? prev : { w, h }));
    };
    sync();
    const ro = new ResizeObserver(sync);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas || !palette || size.w <= 0 || size.h <= 0) return;
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const pw = Math.round(size.w * dpr);
    const ph = Math.round(size.h * dpr);
    if (canvas.width !== pw || canvas.height !== ph) {
      canvas.width = pw;
      canvas.height = ph;
    }
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, size.w, size.h);

    if (items.length === 1) {
      drawSoloDie(ctx, size.w, size.h, items[0]!, palette, hoveredIdx === 0);
    } else {
      drawDieWafer(ctx, size.w, size.h, items, palette, hoveredIdx);
    }
  }, [items, hoveredIdx, size, palette]);

  const handleMouseMove = useCallback(
    (e: React.MouseEvent<HTMLCanvasElement>) => {
      const canvas = canvasRef.current;
      if (!canvas || items.length === 0) return;
      if (items.length === 1) {
        onHoverChange(0);
        return;
      }
      const rect = canvas.getBoundingClientRect();
      const x = e.clientX - rect.left;
      const y = e.clientY - rect.top;
      const { cols, rows } = computeDieGrid(items.length);
      const col = Math.max(0, Math.min(cols - 1, Math.floor((x / rect.width) * cols)));
      const row = Math.max(0, Math.min(rows - 1, Math.floor((y / rect.height) * rows)));
      const idx = row * cols + col;
      onHoverChange(idx < items.length ? idx : null);
    },
    [items.length, onHoverChange],
  );

  const handleMouseLeave = useCallback(() => {
    onHoverChange(null);
  }, [onHoverChange]);

  return (
    <div ref={hostRef} className={styles.canvasHost}>
      <canvas
        ref={canvasRef}
        className={styles.canvas}
        onMouseMove={handleMouseMove}
        onMouseLeave={handleMouseLeave}
        aria-label={`Compute die slot matrix (${items.length} slots)`}
      />
    </div>
  );
});

export default SlotDieMatrix;
