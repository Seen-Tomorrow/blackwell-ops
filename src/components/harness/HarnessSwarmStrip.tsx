import { useEffect, useRef, useState, type CSSProperties } from "react";
import type { HarnessThreadState } from "../../lib/harnessTypes";
import { getFusionSlot, subscribeFusionSlot } from "../../lib/fusionSlotStore";
import {
  SWARM_HISTORY_COLS,
  SWARM_PEAK_HOLD_MS,
  SWARM_PULSE_DURATION_MS,
  SWARM_SAMPLE_INTERVAL_MS,
  SWARM_SPARK_HISTORY,
  getSwarmHistory,
  subscribeSwarmHistory,
  touchSwarmHeldHero,
  type SwarmTraceSample,
} from "../../lib/swarmHistoryStore";
import type { FusionUpdate, StackEntry } from "../../lib/types";
import { withAlpha } from "../slots/slotCanvasTheme";
import styles from "./HarnessSwarmStrip.module.css";
import { buildSwarmSummary, type SwarmSummary } from "./swarmTelemetry";

interface Props {
  entries: StackEntry[];
  threads: Record<string, HarnessThreadState>;
  activeThreadId: string | null;
  onWatchThread?: (thread: HarnessThreadState) => void;
  onStopThread?: (threadId?: string) => void;
}

interface ThemePalette {
  text: string;
  muted: string;
  border: string;
  track: string;
  accent: string;
  accentBright: string;
  warn: string;
  info: string;
  roleWorker: string;
  ctxLearned: string;
}

interface HoverCursor {
  col: number;
  laneIdx: number;
}

interface HoverReadout {
  laneIdx: number;
  text: string;
}

function resolveColorVar(probe: HTMLElement, cssExpr: string): string {
  probe.style.color = "";
  probe.style.color = cssExpr;
  return getComputedStyle(probe).color || "transparent";
}

function readThemePalette(anchor: HTMLElement): ThemePalette {
  const probe = document.createElement("span");
  probe.style.position = "absolute";
  probe.style.visibility = "hidden";
  probe.style.pointerEvents = "none";
  anchor.appendChild(probe);

  try {
    return {
      text: resolveColorVar(probe, "var(--glass-text)"),
      muted: resolveColorVar(probe, "var(--glass-muted)"),
      border: resolveColorVar(probe, "var(--glass-border)"),
      track: resolveColorVar(probe, "var(--glass-track)"),
      accent: resolveColorVar(probe, "var(--accent)"),
      accentBright: resolveColorVar(probe, "var(--accent-bright)"),
      warn: resolveColorVar(probe, "var(--warn)"),
      info: resolveColorVar(probe, "var(--info)"),
      roleWorker: resolveColorVar(probe, "var(--role-worker)"),
      ctxLearned: resolveColorVar(probe, "var(--ctx-learned)"),
    };
  } finally {
    probe.remove();
  }
}

function buildPpHatchPattern(
  ctx: CanvasRenderingContext2D,
  warnColor: string,
): CanvasPattern | null {
  const tile = document.createElement("canvas");
  tile.width = 8;
  tile.height = 8;
  const tctx = tile.getContext("2d");
  if (!tctx) return null;
  tctx.strokeStyle = withAlpha(warnColor, 0.34);
  tctx.lineWidth = 1.2;
  tctx.beginPath();
  tctx.moveTo(-2, 8);
  tctx.lineTo(8, -2);
  tctx.moveTo(2, 12);
  tctx.lineTo(12, 2);
  tctx.stroke();
  return ctx.createPattern(tile, "repeat");
}

function fmtRate(tps: number): string {
  if (tps >= 1000) return `${(tps / 1000).toFixed(1)}k`;
  return String(Math.round(tps));
}

function traceSmoothArea(
  ctx: CanvasRenderingContext2D,
  points: Array<{ x: number; y: number }>,
  yBase: number,
  strokeOnly: boolean,
): void {
  if (points.length === 0) return;
  if (points.length === 1) {
    const p = points[0];
    ctx.beginPath();
    if (!strokeOnly) {
      ctx.rect(p.x - 1, p.y, 2, Math.max(1, yBase - p.y));
    } else {
      ctx.moveTo(p.x - 1, p.y);
      ctx.lineTo(p.x + 1, p.y);
    }
    return;
  }

  ctx.beginPath();
  if (!strokeOnly) {
    ctx.moveTo(points[0].x, yBase);
    ctx.lineTo(points[0].x, points[0].y);
  } else {
    ctx.moveTo(points[0].x, points[0].y);
  }

  for (let i = 1; i < points.length - 1; i++) {
    const xc = (points[i].x + points[i + 1].x) * 0.5;
    const yc = (points[i].y + points[i + 1].y) * 0.5;
    ctx.quadraticCurveTo(points[i].x, points[i].y, xc, yc);
  }
  const last = points[points.length - 1];
  ctx.lineTo(last.x, last.y);

  if (!strokeOnly) {
    ctx.lineTo(last.x, yBase);
    ctx.closePath();
  }
}

function traceRoundedRect(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  w: number,
  h: number,
  r: number,
): void {
  const rad = Math.max(0, Math.min(r, w * 0.5, h * 0.5));
  ctx.beginPath();
  if (typeof ctx.roundRect === "function") {
    ctx.roundRect(x, y, w, h, rad);
  } else {
    ctx.moveTo(x + rad, y);
    ctx.lineTo(x + w - rad, y);
    ctx.quadraticCurveTo(x + w, y, x + w, y + rad);
    ctx.lineTo(x + w, y + h - rad);
    ctx.quadraticCurveTo(x + w, y + h, x + w - rad, y + h);
    ctx.lineTo(x + rad, y + h);
    ctx.quadraticCurveTo(x, y + h, x, y + h - rad);
    ctx.lineTo(x, y + rad);
    ctx.quadraticCurveTo(x, y, x + rad, y);
    ctx.closePath();
  }
}

function smoothIntensities(buf: SwarmTraceSample[], start: number, end: number): number[] {
  const len = end - start;
  const out = new Array<number>(len);
  for (let i = 0; i < len; i++) {
    const c = buf[start + i].intensity;
    const l = i > 0 ? buf[start + i - 1].intensity : c;
    const r = i < len - 1 ? buf[start + i + 1].intensity : c;
    out[i] = l * 0.25 + c * 0.5 + r * 0.25;
  }
  return out;
}

function formatHoverReadout(
  col: number,
  laneIdx: number,
  sum: SwarmSummary,
): HoverReadout | null {
  const lane = sum.lanes[laneIdx];
  if (!lane) return null;
  const hist = getSwarmHistory();
  const buf = hist.laneHistory.get(lane.key) ?? [];
  const startCol = SWARM_HISTORY_COLS - buf.length;
  const sample = col >= startCol ? buf[col - startCol] : undefined;
  const secAgo = ((SWARM_HISTORY_COLS - 1 - col) * SWARM_SAMPLE_INTERVAL_MS) / 1000;
  const timeTag = secAgo < 0.15 ? "NOW" : `-${secAgo.toFixed(1)}s`;

  if (!sample || sample.phase === "IDLE") {
    return { laneIdx, text: `@ ${timeTag} · ${lane.slotTag} · IDLE` };
  }
  if (sample.phase === "TG") {
    const rate = sample.tps && sample.tps > 0 ? ` ${fmtRate(sample.tps)} t/s` : "";
    return { laneIdx, text: `@ ${timeTag} · ${lane.slotTag} · TG${rate}` };
  }
  if (sample.phase === "PP") {
    const rate = sample.tps && sample.tps > 0 ? ` ${fmtRate(sample.tps)} t/s` : "";
    const kv =
      sample.cacheRatio > 0 ? ` · KV ${Math.round(sample.cacheRatio * 100)}%` : "";
    return { laneIdx, text: `@ ${timeTag} · ${lane.slotTag} · PP${rate}${kv}` };
  }
  return { laneIdx, text: `@ ${timeTag} · ${lane.slotTag} · TOOL` };
}

export default function HarnessSwarmStrip({
  entries,
  threads,
  activeThreadId,
  onWatchThread,
  onStopThread,
}: Props) {
  const snapshotsRef = useRef<Map<number, FusionUpdate>>(new Map());
  const entriesRef = useRef(entries);
  entriesRef.current = entries;
  const threadsRef = useRef(threads);
  threadsRef.current = threads;
  const activeThreadIdRef = useRef(activeThreadId);
  activeThreadIdRef.current = activeThreadId;

  // Populate initial snapshots synchronously from fusionSlotStore.
  for (const e of entries) {
    if (!snapshotsRef.current.has(e.idx)) {
      const snap = getFusionSlot(e.idx);
      if (snap) snapshotsRef.current.set(e.idx, snap);
    }
  }

  const [summary, setSummary] = useState<SwarmSummary>(() =>
    buildSwarmSummary(entries, snapshotsRef.current, threads, activeThreadId),
  );
  const [hoverReadout, setHoverReadout] = useState<HoverReadout | null>(null);

  const rootRef = useRef<HTMLDivElement | null>(null);
  const analyzerCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const sparkCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const paletteRef = useRef<ThemePalette | null>(null);
  const hatchPatternRef = useRef<CanvasPattern | null>(null);
  const hoverRef = useRef<HoverCursor | null>(null);
  const scheduleDrawRef = useRef<() => void>(() => {});
  const lastHoverKeyRef = useRef<string>("");

  // Refresh palette whenever theme or display-face attributes change.
  useEffect(() => {
    const syncPalette = () => {
      if (rootRef.current) {
        paletteRef.current = readThemePalette(rootRef.current);
        hatchPatternRef.current = null;
        scheduleDrawRef.current();
      }
    };
    syncPalette();
    const obs = new MutationObserver(syncPalette);
    obs.observe(document.documentElement, {
      attributes: true,
      attributeFilter: [
        "data-theme",
        "data-display-face",
        "data-display-texture",
        "data-style",
        "style",
        "class",
      ],
    });
    return () => obs.disconnect();
  }, []);

  // Recompute summary when stack / threads change, throttled across 25ms fusion ticks.
  const entryKey = entries.map((e) => `${e.idx}:${e.port}:${e.parallel ?? 1}`).join("|");
  useEffect(() => {
    for (const e of entriesRef.current) {
      const snap = getFusionSlot(e.idx);
      if (snap) snapshotsRef.current.set(e.idx, snap);
    }
    setSummary(
      buildSwarmSummary(
        entriesRef.current,
        snapshotsRef.current,
        threadsRef.current,
        activeThreadIdRef.current,
      ),
    );
  }, [entryKey, threads, activeThreadId]);

  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | null = null;
    const scheduleFlush = () => {
      if (timer) return;
      timer = setTimeout(() => {
        timer = null;
        setSummary(
          buildSwarmSummary(
            entriesRef.current,
            snapshotsRef.current,
            threadsRef.current,
            activeThreadIdRef.current,
          ),
        );
      }, 120);
    };

    const unsubs = entries.map((e) =>
      subscribeFusionSlot(e.idx, () => {
        const snap = getFusionSlot(e.idx);
        if (snap) snapshotsRef.current.set(e.idx, snap);
        scheduleFlush();
      }),
    );

    return () => {
      if (timer) clearTimeout(timer);
      for (const u of unsubs) u();
    };
  }, [entryKey]);

  // Event-driven HiDPI canvas rendering (10 Hz store samples, ResizeObserver, hover move).
  // Only keeps vsync rAF alive during the 700 ms spawn/done pulse animation window.
  useEffect(() => {
    let raf = 0;
    let disposed = false;
    const sizeCache = new WeakMap<HTMLCanvasElement, { w: number; h: number }>();

    const measureCanvas = (canvas: HTMLCanvasElement) => {
      const rect = canvas.getBoundingClientRect();
      const size = { w: rect.width, h: rect.height };
      sizeCache.set(canvas, size);
      return size;
    };

    const syncCanvasSize = (canvas: HTMLCanvasElement) => {
      const cached = sizeCache.get(canvas) ?? measureCanvas(canvas);
      const dpr = window.devicePixelRatio || 1;
      const w = Math.max(1, Math.round(cached.w * dpr));
      const h = Math.max(1, Math.round(cached.h * dpr));
      if (canvas.width !== w || canvas.height !== h) {
        canvas.width = w;
        canvas.height = h;
      }
      return { w: cached.w, h: cached.h, dpr };
    };

    const drawFrame = (now: number) => {
      raf = 0;
      if (disposed || document.hidden) return;

      const sum = buildSwarmSummary(
        entriesRef.current,
        snapshotsRef.current,
        threadsRef.current,
        activeThreadIdRef.current,
      );
      const hist = getSwarmHistory();

      const canvas = analyzerCanvasRef.current;
      const anchor = rootRef.current ?? canvas;
      const pal = paletteRef.current ?? (anchor ? readThemePalette(anchor) : null);

      if (canvas && pal && sum.lanes.length > 0) {
        paletteRef.current = pal;
        const { w, h, dpr } = syncCanvasSize(canvas);
        const ctx = canvas.getContext("2d");
        if (ctx && w > 0 && h > 0) {
          if (!hatchPatternRef.current) {
            hatchPatternRef.current = buildPpHatchPattern(ctx, pal.warn);
          }

          ctx.save();
          ctx.scale(dpr, dpr);
          ctx.clearRect(0, 0, w, h);

          const laneCount = sum.lanes.length;
          const rowH = h / laneCount;
          const stepW = w / SWARM_HISTORY_COLS;
          const hover = hoverRef.current;

          // Lane zebra shading, group dividers & baselines
          for (let i = 0; i < laneCount; i++) {
            const lane = sum.lanes[i];
            const yTop = i * rowH;

            if (i % 2 === 1) {
              ctx.fillStyle = withAlpha(pal.text, 0.025);
              ctx.fillRect(0, yTop, w, rowH);
            }

            if (hover && hover.laneIdx === i) {
              ctx.fillStyle = withAlpha(pal.text, 0.045);
              ctx.fillRect(0, yTop, w, rowH);
            }

            if (i > 0 && sum.lanes[i - 1].engineSlotIdx !== lane.engineSlotIdx) {
              const gy = Math.round(yTop) + 0.5;
              ctx.strokeStyle = withAlpha(pal.border, 0.9);
              ctx.lineWidth = 1;
              ctx.beginPath();
              ctx.moveTo(0, gy);
              ctx.lineTo(w, gy);
              ctx.stroke();
            }

            const nextIsGroupBreak =
              i < laneCount - 1 && sum.lanes[i + 1].engineSlotIdx !== lane.engineSlotIdx;
            if (!nextIsGroupBreak) {
              const yBase = yTop + rowH - 3.5;
              ctx.strokeStyle = withAlpha(pal.border, 0.28);
              ctx.lineWidth = 1;
              ctx.beginPath();
              ctx.moveTo(0, yBase);
              ctx.lineTo(w, yBase);
              ctx.stroke();
            }
          }

          // Vertical dashed time gridlines (-20s, -10s)
          ctx.save();
          ctx.strokeStyle = withAlpha(pal.border, 0.65);
          ctx.lineWidth = 1;
          ctx.setLineDash([2, 3]);
          for (const frac of [1 / 3, 2 / 3]) {
            const gx = Math.round(w * frac) + 0.5;
            ctx.beginPath();
            ctx.moveTo(gx, 0);
            ctx.lineTo(gx, h);
            ctx.stroke();
          }
          ctx.restore();

          // Coalesced per-lane optical traces
          for (let i = 0; i < laneCount; i++) {
            const lane = sum.lanes[i];
            const buf = hist.laneHistory.get(lane.key) ?? [];
            if (buf.length === 0) continue;

            const yTop = i * rowH;
            const yMid = yTop + rowH * 0.5;
            const yBase = yTop + rowH - 3.5;
            const maxWaveH = Math.max(6, rowH - 7);
            const startCol = SWARM_HISTORY_COLS - buf.length;
            const waveColor = lane.engineRole === "worker" ? pal.accent : pal.accentBright;

            let rStart = 0;
            while (rStart < buf.length) {
              const phase = buf[rStart].phase;
              if (phase === "IDLE") {
                rStart += 1;
                continue;
              }
              let rEnd = rStart + 1;
              while (rEnd < buf.length && buf[rEnd].phase === phase) {
                rEnd += 1;
              }

              const x0 = (startCol + rStart) * stepW;
              const x1 = (startCol + rEnd) * stepW;
              const spanW = Math.max(1.5, x1 - x0);

              if (phase === "TG") {
                const smoothed = smoothIntensities(buf, rStart, rEnd);
                const pts: Array<{ x: number; y: number }> = [];
                for (let k = 0; k < smoothed.length; k++) {
                  const px = (startCol + rStart + k + 0.5) * stepW;
                  const py = yBase - Math.max(0.14, smoothed[k]) * maxWaveH;
                  pts.push({ x: px, y: py });
                }

                const grad = ctx.createLinearGradient(0, yBase - maxWaveH, 0, yBase);
                grad.addColorStop(0, withAlpha(waveColor, 0.38));
                grad.addColorStop(1, withAlpha(waveColor, 0.04));

                traceSmoothArea(ctx, pts, yBase, false);
                ctx.fillStyle = grad;
                ctx.fill();

                ctx.strokeStyle = withAlpha(waveColor, 0.95);
                ctx.lineWidth = 1.6;
                ctx.lineJoin = "round";
                ctx.lineCap = "round";
                traceSmoothArea(ctx, pts, yBase, true);
                ctx.stroke();

                if (rEnd === buf.length && lane.phase === "TG" && pts.length > 0) {
                  const tip = pts[pts.length - 1];
                  ctx.fillStyle = withAlpha(waveColor, 0.28);
                  ctx.beginPath();
                  ctx.arc(tip.x, tip.y, 4.5, 0, Math.PI * 2);
                  ctx.fill();
                  ctx.fillStyle = waveColor;
                  ctx.beginPath();
                  ctx.arc(tip.x, tip.y, 2.2, 0, Math.PI * 2);
                  ctx.fill();
                }
              } else if (phase === "PP") {
                const capH = Math.max(7, Math.min(13, rowH - 7));
                const capY = yMid - capH * 0.5;
                const capR = Math.min(3.5, capH * 0.4, spanW * 0.4);

                ctx.save();
                traceRoundedRect(ctx, x0, capY, spanW, capH, capR);
                ctx.clip();

                ctx.fillStyle = withAlpha(pal.warn, 0.2);
                ctx.fillRect(x0, capY, spanW, capH);

                if (hatchPatternRef.current) {
                  ctx.fillStyle = hatchPatternRef.current;
                  ctx.fillRect(x0, capY, spanW, capH);
                }

                // KV cache hit floor inside prefill capsule
                const kvFloorH = Math.max(2, Math.min(3.2, capH * 0.28));
                ctx.fillStyle = withAlpha(pal.ctxLearned, 0.85);
                for (let k = rStart; k < rEnd; k++) {
                  const ratio = buf[k].cacheRatio;
                  if (ratio <= 0) continue;
                  const kx = (startCol + k) * stepW;
                  const kw = Math.max(1.2, stepW + 0.35);
                  const kh = Math.max(1.5, kvFloorH * Math.min(1, ratio + 0.15));
                  ctx.fillRect(kx, capY + capH - kh, kw, kh);
                }
                ctx.restore();

                ctx.strokeStyle = withAlpha(pal.warn, 0.88);
                ctx.lineWidth = 1;
                traceRoundedRect(ctx, x0 + 0.5, capY + 0.5, Math.max(1, spanW - 1), Math.max(1, capH - 1), capR);
                ctx.stroke();
              } else if (phase === "TOOL") {
                const capH = Math.max(5, Math.min(7, rowH - 11));
                const capY = yMid - capH * 0.5;
                const capR = capH * 0.5;

                traceRoundedRect(ctx, x0, capY, spanW, capH, capR);
                ctx.fillStyle = withAlpha(pal.info, 0.2);
                ctx.fill();
                ctx.strokeStyle = withAlpha(pal.info, 0.82);
                ctx.lineWidth = 1;
                ctx.stroke();

                if (spanW > 10) {
                  ctx.strokeStyle = withAlpha(pal.info, 0.5);
                  ctx.lineWidth = 1;
                  ctx.beginPath();
                  ctx.moveTo(x0 + 4, yMid);
                  ctx.lineTo(x0 + spanW - 4, yMid);
                  ctx.stroke();
                }
              }

              rStart = rEnd;
            }

            // Sleek spawn / done pulse shimmer beam from right NOW edge
            for (const p of hist.pulses) {
              if (p.laneKey !== lane.key) continue;
              const elapsed = now - p.startedAt;
              if (elapsed < 0 || elapsed >= SWARM_PULSE_DURATION_MS) continue;
              const t = elapsed / SWARM_PULSE_DURATION_MS;
              const beamColor = p.kind === "spawn" ? pal.warn : pal.accentBright;
              const px = w - 1 - t * 28;
              const beamW = 24;
              const grad = ctx.createLinearGradient(px - beamW, 0, px + 2, 0);
              grad.addColorStop(0, withAlpha(beamColor, 0));
              grad.addColorStop(0.85, withAlpha(beamColor, (1 - t) * 0.55));
              grad.addColorStop(1, withAlpha(beamColor, (1 - t) * 0.92));
              ctx.fillStyle = grad;
              ctx.fillRect(px - beamW, yTop + 1, beamW + 2, Math.max(2, rowH - 2));
            }
          }

          // Hover crosshair & ring marker
          if (hover && hover.laneIdx >= 0 && hover.laneIdx < laneCount) {
            const hx = Math.round((hover.col + 0.5) * stepW) + 0.5;
            ctx.strokeStyle = withAlpha(pal.text, 0.45);
            ctx.lineWidth = 1;
            ctx.beginPath();
            ctx.moveTo(hx, 0);
            ctx.lineTo(hx, h);
            ctx.stroke();

            const lane = sum.lanes[hover.laneIdx];
            const buf = hist.laneHistory.get(lane.key) ?? [];
            const startCol = SWARM_HISTORY_COLS - buf.length;
            const sample = hover.col >= startCol ? buf[hover.col - startCol] : undefined;
            const yTop = hover.laneIdx * rowH;
            const yMid = yTop + rowH * 0.5;
            const yBase = yTop + rowH - 3.5;
            const maxWaveH = Math.max(6, rowH - 7);

            const my =
              sample?.phase === "TG"
                ? yBase - Math.max(0.14, sample.intensity) * maxWaveH
                : yMid;
            const dotColor =
              sample?.phase === "TG"
                ? lane.engineRole === "worker"
                  ? pal.accent
                  : pal.accentBright
                : sample?.phase === "PP"
                  ? pal.warn
                  : sample?.phase === "TOOL"
                    ? pal.info
                    : pal.muted;

            ctx.fillStyle = dotColor;
            ctx.beginPath();
            ctx.arc(hx, my, 3, 0, Math.PI * 2);
            ctx.fill();
            ctx.strokeStyle = withAlpha(pal.text, 0.85);
            ctx.lineWidth = 1;
            ctx.stroke();
          }

          ctx.restore();
        }
      }

      // Smooth stacked area sparkline in hero bay
      const spCanvas = sparkCanvasRef.current;
      if (spCanvas && pal) {
        const { w, h, dpr } = syncCanvasSize(spCanvas);
        const ctx = spCanvas.getContext("2d");
        const pts = hist.sparkHistory;
        if (ctx && w > 0 && h > 0) {
          ctx.save();
          ctx.scale(dpr, dpr);
          ctx.clearRect(0, 0, w, h);

          // 50% horizontal dashed reference hairline
          ctx.save();
          ctx.strokeStyle = withAlpha(pal.border, 0.5);
          ctx.lineWidth = 1;
          ctx.setLineDash([2, 3]);
          const midY = Math.round(h * 0.5) + 0.5;
          ctx.beginPath();
          ctx.moveTo(0, midY);
          ctx.lineTo(w, midY);
          ctx.stroke();
          ctx.restore();

          if (pts.length > 0) {
            let peak = 120;
            for (let i = 0; i < pts.length; i++) {
              const tot = pts[i].brain + pts[i].worker;
              if (tot > peak) peak = tot;
            }
            const colW = w / SWARM_SPARK_HISTORY;
            const offset = SWARM_SPARK_HISTORY - pts.length;
            const yBase = h - 1;
            const usableH = Math.max(4, h - 5);

            const totalPts: Array<{ x: number; y: number }> = [];
            const workerPts: Array<{ x: number; y: number }> = [];
            let hasWorker = false;
            for (let i = 0; i < pts.length; i++) {
              const p = pts[i];
              const total = p.brain + p.worker;
              if (p.worker > 0) hasWorker = true;
              const x = (offset + i + 0.5) * colW;
              totalPts.push({ x, y: yBase - (total / peak) * usableH });
              workerPts.push({ x, y: yBase - (p.worker / peak) * usableH });
            }

            // Total throughput area (brain + worker)
            const totalGrad = ctx.createLinearGradient(0, 2, 0, yBase);
            totalGrad.addColorStop(0, withAlpha(pal.accentBright, 0.34));
            totalGrad.addColorStop(1, withAlpha(pal.accentBright, 0.03));
            traceSmoothArea(ctx, totalPts, yBase, false);
            ctx.fillStyle = totalGrad;
            ctx.fill();

            ctx.strokeStyle = pal.accentBright;
            ctx.lineWidth = 1.5;
            ctx.lineJoin = "round";
            ctx.lineCap = "round";
            traceSmoothArea(ctx, totalPts, yBase, true);
            ctx.stroke();

            // Worker throughput sub-area when active
            if (hasWorker) {
              const workerGrad = ctx.createLinearGradient(0, 2, 0, yBase);
              workerGrad.addColorStop(0, withAlpha(pal.roleWorker, 0.24));
              workerGrad.addColorStop(1, withAlpha(pal.roleWorker, 0.02));
              traceSmoothArea(ctx, workerPts, yBase, false);
              ctx.fillStyle = workerGrad;
              ctx.fill();

              ctx.strokeStyle = withAlpha(pal.roleWorker, 0.72);
              ctx.lineWidth = 1;
              traceSmoothArea(ctx, workerPts, yBase, true);
              ctx.stroke();
            }

            // Live glowing tip dot
            if (sum.totalTgTps > 0 && totalPts.length > 0) {
              const tip = totalPts[totalPts.length - 1];
              ctx.fillStyle = withAlpha(pal.accentBright, 0.3);
              ctx.beginPath();
              ctx.arc(tip.x, tip.y, 5, 0, Math.PI * 2);
              ctx.fill();
              ctx.fillStyle = pal.accentBright;
              ctx.beginPath();
              ctx.arc(tip.x, tip.y, 2.4, 0, Math.PI * 2);
              ctx.fill();
            }
          }

          ctx.restore();
        }
      }

      // Only keep vsync rAF alive while a 700 ms spawn/done pulse is actively animating.
      const hasLivePulse = hist.pulses.some(
        (p) => now - p.startedAt >= 0 && now - p.startedAt < SWARM_PULSE_DURATION_MS,
      );
      if (hasLivePulse && !disposed) {
        raf = requestAnimationFrame(drawFrame);
      }
    };

    const scheduleDraw = () => {
      if (disposed || document.hidden || raf !== 0) return;
      raf = requestAnimationFrame(drawFrame);
    };
    scheduleDrawRef.current = scheduleDraw;

    const ro =
      typeof ResizeObserver !== "undefined"
        ? new ResizeObserver((roEntries) => {
            for (const entry of roEntries) {
              const target = entry.target as HTMLCanvasElement;
              sizeCache.set(target, {
                w: entry.contentRect.width,
                h: entry.contentRect.height,
              });
            }
            scheduleDraw();
          })
        : null;
    if (ro) {
      if (analyzerCanvasRef.current) ro.observe(analyzerCanvasRef.current);
      if (sparkCanvasRef.current) ro.observe(sparkCanvasRef.current);
    }

    const unsubHistory = subscribeSwarmHistory(scheduleDraw);
    const onVis = () => {
      if (!document.hidden) scheduleDraw();
    };
    document.addEventListener("visibilitychange", onVis);
    scheduleDraw();

    return () => {
      disposed = true;
      scheduleDrawRef.current = () => {};
      if (raf) cancelAnimationFrame(raf);
      ro?.disconnect();
      unsubHistory();
      document.removeEventListener("visibilitychange", onVis);
    };
  }, []);

  const handleCanvasMouseMove = (e: React.MouseEvent<HTMLCanvasElement>) => {
    const laneCount = summary.lanes.length;
    if (laneCount === 0) return;
    const rect = e.currentTarget.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return;

    const relX = Math.max(0, Math.min(rect.width - 1, e.clientX - rect.left));
    const relY = Math.max(0, Math.min(rect.height - 1, e.clientY - rect.top));
    const col = Math.min(
      SWARM_HISTORY_COLS - 1,
      Math.max(0, Math.floor((relX / rect.width) * SWARM_HISTORY_COLS)),
    );
    const laneIdx = Math.min(
      laneCount - 1,
      Math.max(0, Math.floor((relY / rect.height) * laneCount)),
    );

    const key = `${col}:${laneIdx}`;
    hoverRef.current = { col, laneIdx };
    if (lastHoverKeyRef.current !== key) {
      lastHoverKeyRef.current = key;
      setHoverReadout(formatHoverReadout(col, laneIdx, summary));
      scheduleDrawRef.current();
    }
  };

  const handleCanvasMouseLeave = () => {
    if (hoverRef.current === null) return;
    hoverRef.current = null;
    lastHoverKeyRef.current = "";
    setHoverReadout(null);
    scheduleDrawRef.current();
  };

  const nowMs = performance.now();
  touchSwarmHeldHero(summary.totalTgTps, nowMs);
  const histSnap = getSwarmHistory();
  const heldHero = histSnap.heldHero;
  const showLiveHero = summary.totalTgTps > 0;
  const heroVal = showLiveHero
    ? summary.totalTgTps
    : nowMs - heldHero.at <= SWARM_PEAK_HOLD_MS
      ? heldHero.value
      : 0;

  let sparkPeak = 0;
  for (let i = 0; i < histSnap.sparkHistory.length; i++) {
    const p = histSnap.sparkHistory[i];
    const tot = p.brain + p.worker;
    if (tot > sparkPeak) sparkPeak = tot;
  }

  const heroDotClass =
    summary.decodingSlots > 0
      ? styles.heroLiveTg
      : summary.prefillingSlots > 0
        ? styles.heroLivePp
        : summary.toolSlots > 0
          ? styles.heroLiveTool
          : "";

  const matrixStyle: CSSProperties = {
    ["--lane-count" as string]: String(Math.max(1, summary.lanes.length)),
    minHeight: summary.lanes.length > 6 ? `${summary.lanes.length * 24}px` : "100%",
  };

  const ledLanes = summary.lanes.slice(0, 10);
  const hasActiveSubagents = summary.lanes.some(
    (l) => !l.isRoot && l.threadActive && Boolean(l.threadId),
  );

  return (
    <div ref={rootRef} className={styles.swarmStrip}>
      <div className={styles.heroBay}>
        <div className={styles.heroTop}>
          <span className={styles.heroTitleGroup}>
            <span className={`${styles.heroLiveDot} ${heroDotClass}`} aria-hidden="true" />
            <span>FLUX</span>
          </span>
          <span
            className={styles.slotLedRack}
            title={`${summary.activeSlots}/${summary.totalSlots} slots active`}
          >
            {ledLanes.map((lane) => {
              const ledTone =
                lane.phase === "TG"
                  ? styles.slotLedTg
                  : lane.phase === "PP"
                    ? styles.slotLedPp
                    : lane.phase === "TOOL"
                      ? styles.slotLedTool
                      : "";
              return (
                <span
                  key={lane.key}
                  className={`${styles.slotLed} ${ledTone}`}
                  aria-hidden="true"
                />
              );
            })}
            <span className={styles.slotCount}>
              {summary.activeSlots}/{summary.totalSlots}
            </span>
          </span>
        </div>

        <div className={styles.heroFigureRow}>
          <span className={`${styles.heroValue} ${showLiveHero ? styles.heroValueActive : ""}`}>
            {heroVal > 0 ? heroVal.toFixed(0) : "--"}
          </span>
          <span className={styles.heroUnit}>tok/s</span>
          {sparkPeak > 0 && (
            <span className={styles.heroPeak}>PK {Math.round(sparkPeak)}</span>
          )}
        </div>

        <div className={styles.heroSpark} aria-hidden="true">
          <canvas ref={sparkCanvasRef} className={styles.heroSparkCanvas} />
        </div>

        <div className={styles.heroBreakdown}>
          <span
            className={`${styles.breakdownItem} ${
              summary.brainTgTps > 0 ? styles.breakdownAccent : ""
            }`}
          >
            B {summary.brainTgTps > 0 ? Math.round(summary.brainTgTps) : "--"}
          </span>
          <span
            className={`${styles.breakdownItem} ${
              summary.workerTgTps > 0 ? styles.breakdownWorker : ""
            }`}
          >
            W {summary.workerTgTps > 0 ? Math.round(summary.workerTgTps) : "--"}
          </span>
          {summary.totalPpTps > 0 && (
            <span className={`${styles.breakdownItem} ${styles.breakdownWarn}`}>
              PP {fmtRate(summary.totalPpTps)}
            </span>
          )}
          {summary.avgCacheHitPct != null && (
            <span className={`${styles.breakdownItem} ${styles.breakdownKv}`}>
              KV {summary.avgCacheHitPct}%
            </span>
          )}
        </div>
      </div>

      <div className={styles.scopeBay}>
        <div className={styles.scopeHeader}>
          <div className={styles.scopeHeaderLeft}>
            <span>CHANNELS</span>
            {hasActiveSubagents && onStopThread && (
              <button
                type="button"
                className={styles.channelStopAllBtn}
                data-native-flux-stop-all=""
                title="Stop all running and queued subagents"
                onClick={() => onStopThread()}
              >
                STOP ALL
              </button>
            )}
          </div>
          {hoverReadout ? (
            <span className={styles.hoverReadout}>{hoverReadout.text}</span>
          ) : (
            <div className={styles.timeAxis} aria-hidden="true">
              <span>-30s</span>
              <span>-20s</span>
              <span>-10s</span>
              <span>NOW</span>
            </div>
          )}
          <div className={styles.legend}>
            <span className={styles.legendItem}>
              <span className={`${styles.legendChip} ${styles.legendTg}`} />
              TG
            </span>
            <span className={styles.legendItem}>
              <span className={`${styles.legendChip} ${styles.legendPp}`} />
              PP
            </span>
            <span className={styles.legendItem}>
              <span className={`${styles.legendChip} ${styles.legendTool}`} />
              TOOL
            </span>
          </div>
        </div>

        <div className={styles.scopeMatrixWrap}>
          <div className={styles.scopeMatrix} style={matrixStyle}>
            <div className={styles.channelCol}>
              {summary.lanes.map((lane, i) => {
                const targetThread = lane.threadId ? threads[lane.threadId] : undefined;
                const watchable = Boolean(targetThread && onWatchThread);
                const isWatched = Boolean(
                  activeThreadId && lane.threadId && activeThreadId === lane.threadId,
                );
                const canStop = Boolean(
                  !lane.isRoot && lane.threadActive && targetThread && onStopThread,
                );
                const isGroupBreak =
                  i > 0 && summary.lanes[i - 1].engineSlotIdx !== lane.engineSlotIdx;
                const isHovered = hoverReadout?.laneIdx === i;
                const ledTone =
                  lane.phase === "TG"
                    ? styles.channelLedTg
                    : lane.phase === "PP"
                      ? styles.channelLedPp
                      : lane.phase === "TOOL"
                        ? styles.channelLedTool
                        : "";
                const tagTone = lane.isRoot
                  ? styles.laneTagRoot
                  : lane.engineRole === "worker"
                    ? styles.laneTagWorker
                    : "";
                const rowCls = `${styles.channelRow}${
                  watchable ? ` ${styles.channelRowButton}` : ""
                }${isWatched ? ` ${styles.channelRowWatched}` : ""}${
                  isGroupBreak ? ` ${styles.laneGroupDivider}` : ""
                }${isHovered ? ` ${styles.laneHovered}` : ""}`;
                const inner = (
                  <>
                    <span className={`${styles.channelLed} ${ledTone}`} aria-hidden="true" />
                    <span className={`${styles.laneTag} ${tagTone}`}>{lane.slotTag}</span>
                    {canStop && targetThread && onStopThread && (
                      <button
                        type="button"
                        className={styles.channelStopBtn}
                        data-native-flux-stop={targetThread.id}
                        title={`Stop ${lane.agentLabel ?? lane.slotTag} and release its slot`}
                        aria-label={`Stop ${lane.agentLabel ?? lane.slotTag}`}
                        onClick={(e) => {
                          e.stopPropagation();
                          onStopThread(targetThread.id);
                        }}
                      >
                        ■
                      </button>
                    )}
                    <span
                      className={`${styles.laneAgent} ${
                        !lane.agentLabel || (!lane.isRoot && !lane.threadActive)
                          ? styles.laneAgentIdle
                          : ""
                      }`}
                    >
                      {lane.agentLabel ?? "idle"}
                    </span>
                  </>
                );
                if (watchable && targetThread && onWatchThread) {
                  return (
                    <div
                      key={lane.key}
                      role="button"
                      tabIndex={0}
                      className={rowCls}
                      title={
                        isWatched
                          ? `Viewing ${lane.agentLabel ?? lane.slotTag}`
                          : `Switch to ${lane.agentLabel ?? lane.slotTag}`
                      }
                      onClick={() => onWatchThread(targetThread)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter" || e.key === " ") {
                          e.preventDefault();
                          onWatchThread(targetThread);
                        }
                      }}
                    >
                      {inner}
                    </div>
                  );
                }
                return (
                  <div key={lane.key} className={rowCls}>
                    {inner}
                  </div>
                );
              })}
            </div>

            <div className={styles.canvasHost}>
              <canvas
                ref={analyzerCanvasRef}
                className={styles.analyzerCanvas}
                onMouseMove={handleCanvasMouseMove}
                onMouseLeave={handleCanvasMouseLeave}
              />
            </div>

            <div className={styles.liveCol}>
              {summary.lanes.map((lane, i) => {
                const isGroupBreak =
                  i > 0 && summary.lanes[i - 1].engineSlotIdx !== lane.engineSlotIdx;
                const isHovered = hoverReadout?.laneIdx === i;
                const badgeText =
                  lane.phase === "TG"
                    ? lane.genTps > 0
                      ? `${fmtRate(lane.genTps)} t/s`
                      : "TG"
                    : lane.phase === "PP"
                      ? `PP ${Math.round(lane.ppProgress * 100)}%`
                      : lane.phase === "TOOL"
                        ? lane.toolName ?? "TOOL"
                        : "·";
                const badgeClass =
                  lane.phase === "TG"
                    ? styles.laneBadgeTg
                    : lane.phase === "PP"
                      ? styles.laneBadgePp
                      : lane.phase === "TOOL"
                        ? styles.laneBadgeTool
                        : styles.laneBadgeIdle;
                return (
                  <div
                    key={lane.key}
                    className={`${styles.liveRow}${
                      isGroupBreak ? ` ${styles.laneGroupDivider}` : ""
                    }${isHovered ? ` ${styles.laneHovered}` : ""}`}
                  >
                    <span className={`${styles.laneBadge} ${badgeClass}`}>{badgeText}</span>
                    <span className={styles.laneCtxTrack} title={`${Math.round(lane.ctxPct)}% CTX`}>
                      <span
                        className={`${styles.laneCtxFill} ${
                          lane.phase === "PP" ? styles.laneCtxFillPp : ""
                        }`}
                        style={{ transform: `scaleX(${Math.round(lane.ctxPct) / 100})` }}
                      />
                    </span>
                  </div>
                );
              })}
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
