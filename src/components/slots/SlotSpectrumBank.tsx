import { memo, useCallback, useEffect, useRef, useState } from "react";
import { computeSpecGrid, formatTokenCount, type SlotRenderItem } from "./slotModel";
import { useSlotCanvasPalette, withAlpha, type SlotCanvasPalette } from "./slotCanvasTheme";
import styles from "./SlotBank.module.css";

interface SlotSpectrumBankProps {
  items: SlotRenderItem[];
  hoveredIdx: number | null;
  onHoverChange: (idx: number | null) => void;
}

function drawSoloLedTape(
  ctx: CanvasRenderingContext2D,
  w: number,
  h: number,
  slot: SlotRenderItem,
  pal: SlotCanvasPalette,
  hovered: boolean,
): void {
  const padX = 6;
  const padY = 6;
  const innerW = Math.max(20, w - padX * 2);
  const innerH = Math.max(20, h - padY * 2);
  const isPp = slot.phase === "PP";
  const isTg = slot.phase === "TG" || (slot.isProcessing && !isPp);
  const active = isPp || isTg;
  const phaseColor = isPp ? pal.warn : isTg ? pal.accent : pal.textMuted;

  // Top telemetry header
  const headY = padY + 12;
  const used =
    slot.sessionDecoded > 0
      ? slot.sessionDecoded
      : Math.round((slot.pct / 100) * slot.capacity);

  ctx.textBaseline = "middle";
  ctx.textAlign = "left";
  ctx.font = `700 ${Math.min(18, Math.max(12, Math.floor(innerH * 0.14)))}px ${pal.monoFont}`;
  ctx.fillStyle = active ? pal.text : withAlpha(pal.text, 0.8);
  const pctStr = `${Math.round(slot.pct)}%`;
  ctx.fillText(pctStr, padX, headY);
  const pctW = ctx.measureText(pctStr).width;

  ctx.font = `500 10px ${pal.monoFont}`;
  ctx.fillStyle = withAlpha(pal.textMuted, 0.9);
  ctx.fillText(
    `${formatTokenCount(used)} / ${formatTokenCount(slot.capacity)}`,
    padX + pctW + 8,
    headY + 1,
  );

  ctx.textAlign = "right";
  ctx.font = `700 9px ${pal.monoFont}`;
  ctx.fillStyle = active ? phaseColor : withAlpha(pal.textMuted, 0.8);
  ctx.fillText(
    isPp ? "PREFILL" : isTg ? (slot.speculative ? "SPEC" : "LIVE") : slot.pct > 0 ? "CACHED" : "IDLE",
    padX + innerW,
    headY,
  );

  // 32-LED precision horizontal VU strip
  const leds = 32;
  const ledGap = 2;
  const ledY = Math.round(padY + innerH * 0.28);
  const ledH = Math.max(18, Math.round(innerH * 0.5));
  const ledW = (innerW - ledGap * (leds - 1)) / leds;
  const litExact = (slot.pct / 100) * leds;
  const cachedExact =
    isPp && slot.promptCache > 0 && slot.capacity > 0
      ? Math.min(slot.pct / 100, slot.promptCache / slot.capacity) * leds
      : 0;

  if (hovered) {
    ctx.strokeStyle = withAlpha(pal.text, 0.45);
    ctx.lineWidth = 1;
    ctx.strokeRect(padX - 2.5, ledY - 2.5, innerW + 5, ledH + 5);
  }

  for (let i = 0; i < leds; i++) {
    const lx = padX + i * (ledW + ledGap);
    ctx.fillStyle = withAlpha(pal.barBg, 0.85);
    ctx.fillRect(lx, ledY, ledW, ledH);
    ctx.strokeStyle = withAlpha(pal.border, 0.35);
    ctx.lineWidth = 1;
    ctx.strokeRect(lx + 0.5, ledY + 0.5, Math.max(0.5, ledW - 1), ledH - 1);

    if (i < litExact) {
      const isHead = i === Math.floor(litExact) || (i === leds - 1 && litExact >= leds);
      const isCached = i < cachedExact;
      ctx.fillStyle = isCached
        ? withAlpha(pal.accent, 0.48)
        : isHead && active
          ? (isPp ? pal.warn : pal.accentBright)
          : active
            ? withAlpha(phaseColor, 0.86)
            : withAlpha(pal.textMuted, 0.52);
      ctx.fillRect(lx + 0.5, ledY + 0.5, Math.max(1, ledW - 1), ledH - 1);
    } else if (active && i === 0) {
      ctx.fillStyle = withAlpha(phaseColor, 0.7);
      ctx.fillRect(lx + 0.5, ledY + 0.5, Math.max(1, ledW - 1), ledH - 1);
    }
  }

  // Ruler scale
  const scaleY = padY + innerH - 6;
  ctx.font = `600 8px ${pal.monoFont}`;
  ctx.fillStyle = withAlpha(pal.textMuted, 0.72);
  ctx.textAlign = "left";
  ctx.fillText(slot.isRoot ? "S1·ROOT" : "S1", padX, scaleY);
  ctx.textAlign = "center";
  ctx.fillText("25%", padX + innerW * 0.25, scaleY);
  ctx.fillText("50%", padX + innerW * 0.5, scaleY);
  ctx.fillText("75%", padX + innerW * 0.75, scaleY);
  ctx.textAlign = "right";
  ctx.fillText(formatTokenCount(slot.capacity), padX + innerW, scaleY);
}

function drawSpectrumBanks(
  ctx: CanvasRenderingContext2D,
  w: number,
  h: number,
  items: SlotRenderItem[],
  pal: SlotCanvasPalette,
  hoveredIdx: number | null,
): void {
  const n = items.length;
  const { cols, rows } = computeSpecGrid(n);
  const padX = 2;
  const padY = 2;
  const rowGap = rows > 1 ? 6 : 0;
  const colGap = cols <= 16 ? 3 : cols <= 32 ? 2 : 1;

  const bankH = Math.max(12, (h - padY * 2 - rowGap * (rows - 1)) / rows);
  const barW = Math.max(1.5, (w - padX * 2 - colGap * (cols - 1)) / cols);

  for (let row = 0; row < rows; row++) {
    const bankTop = padY + row * (bankH + rowGap);

    // Subtle oscilloscope reference gridlines at 25% / 50% / 75%
    ctx.fillStyle = withAlpha(pal.border, 0.28);
    for (const frac of [0.25, 0.5, 0.75]) {
      const gy = Math.round(bankTop + bankH * (1 - frac)) + 0.5;
      ctx.fillRect(padX, gy, w - padX * 2, 1);
    }

    if (row > 0) {
      ctx.fillStyle = withAlpha(pal.border, 0.6);
      ctx.fillRect(padX, Math.round(bankTop - rowGap / 2), w - padX * 2, 1);
    }

    const rowStart = row * cols;
    const rowEnd = Math.min(n, rowStart + cols);

    for (let idx = rowStart; idx < rowEnd; idx++) {
      const col = idx - rowStart;
      const slot = items[idx]!;
      const x = padX + col * (barW + colGap);

      const isPp = slot.phase === "PP";
      const isTg = slot.phase === "TG" || (slot.isProcessing && !isPp);
      const active = isPp || isTg;
      const isHover = hoveredIdx === idx;
      const phaseColor = isPp ? pal.warn : isTg ? pal.accent : pal.textMuted;

      // Recessed VU channel column
      ctx.fillStyle = withAlpha(pal.barBg, 0.68);
      ctx.fillRect(x, bankTop, barW, bankH);

      // Subtle active channel backlight
      if (active) {
        ctx.fillStyle = withAlpha(phaseColor, 0.12);
        ctx.fillRect(x, bankTop, barW, bankH);
      }

      // Bottom-up VU fill with hardware LED notch bands
      if (slot.pct > 0 || active) {
        const rawH = (slot.pct / 100) * bankH;
        const fillH = Math.min(bankH, active ? Math.max(3, rawH) : Math.max(2, rawH));
        const fy = bankTop + bankH - fillH;

        ctx.fillStyle = active
          ? withAlpha(phaseColor, 0.84)
          : withAlpha(pal.textMuted, 0.45);
        ctx.fillRect(x, fy, barW, fillH);

        // Micro horizontal LED segment cutouts every 5px for tactile hardware meter feel
        if (fillH > 6 && barW >= 2.5) {
          ctx.fillStyle = withAlpha(pal.barBg, 0.45);
          for (let sy = bankTop + bankH - 5; sy > fy + 2; sy -= 5) {
            ctx.fillRect(x, Math.round(sy), barW, 1);
          }
        }

        // Bright 2px peak cap on the active fill head
        if (active) {
          ctx.fillStyle = isPp ? pal.warn : pal.accentBright;
          ctx.fillRect(x, fy, barW, Math.min(2, fillH));
        }

        // Cached prompt sub-slice at base during PP
        if (isPp && slot.promptCache > 0 && slot.sessionDecoded > 0) {
          const cacheH = fillH * Math.min(0.85, slot.promptCache / slot.sessionDecoded);
          if (cacheH >= 1.5) {
            ctx.fillStyle = withAlpha(pal.accent, 0.55);
            ctx.fillRect(x, bankTop + bankH - cacheH, barW, cacheH);
          }
        }
      }

      // S1 ROOT top cap notch
      if (slot.isRoot) {
        ctx.fillStyle = pal.accentBright;
        ctx.fillRect(x, bankTop, barW, 2);
      }

      // Hover crosshair outline
      if (isHover) {
        ctx.strokeStyle = pal.text;
        ctx.lineWidth = 1;
        ctx.strokeRect(x + 0.5, bankTop + 0.5, Math.max(1, barW - 1), bankH - 1);
      }
    }
  }
}

/**
 * Template 2: SPEC — Tall VU spectrum equalizer for 1–128 slots.
 * Pure event-driven HiDPI canvas (redraws only on slotCtx, hover, resize, or theme change).
 */
const SlotSpectrumBank = memo(function SlotSpectrumBank({
  items,
  hoveredIdx,
  onHoverChange,
}: SlotSpectrumBankProps) {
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
      drawSoloLedTape(ctx, size.w, size.h, items[0]!, palette, hoveredIdx === 0);
    } else {
      drawSpectrumBanks(ctx, size.w, size.h, items, palette, hoveredIdx);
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
      const { cols, rows } = computeSpecGrid(items.length);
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
        aria-label={`VU spectrum slot bank (${items.length} slots)`}
      />
    </div>
  );
});

export default SlotSpectrumBank;
