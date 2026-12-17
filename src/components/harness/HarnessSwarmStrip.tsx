import { useEffect, useRef, useState } from "react";
import type { HarnessThreadState } from "../../lib/harnessClient";
import { getFusionSlot, subscribeFusionSlot } from "../../lib/fusionSlotStore";
import {
  SWARM_HISTORY_COLS,
  SWARM_PEAK_HOLD_MS,
  SWARM_PULSE_DURATION_MS,
  SWARM_SPARK_HISTORY,
  getSwarmHistory,
  subscribeSwarmHistory,
  touchSwarmHeldHero,
} from "../../lib/swarmHistoryStore";
import type { FusionUpdate, StackEntry } from "../../lib/types";
import styles from "./HarnessSwarmStrip.module.css";
import { buildSwarmSummary, type SwarmSummary } from "./swarmTelemetry";

interface Props {
  entries: StackEntry[];
  threads: Record<string, HarnessThreadState>;
  activeThreadId: string | null;
  onWatchThread?: (thread: HarnessThreadState) => void;
}

interface ThemePalette {
  accent: string;
  accentBright: string;
  warn: string;
  info: string;
  border: string;
  muted: string;
  bg: string;
}

function readThemePalette(el: HTMLElement): ThemePalette {
  const cs = getComputedStyle(el);
  const pick = (name: string) => cs.getPropertyValue(name).trim();
  return {
    accent: pick("--theme-accent") || pick("--theme-accent-bright"),
    accentBright: pick("--theme-accent-bright") || pick("--theme-accent"),
    warn: pick("--theme-warn") || pick("--theme-accent"),
    info: pick("--theme-info") || pick("--theme-accent"),
    border: pick("--theme-border") || pick("--theme-text-muted"),
    muted: pick("--theme-text-muted") || pick("--theme-text"),
    bg: pick("--theme-bg") || pick("--theme-panel"),
  };
}

export default function HarnessSwarmStrip({
  entries,
  threads,
  activeThreadId,
  onWatchThread,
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

  const analyzerCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const sparkCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const paletteRef = useRef<ThemePalette | null>(null);

  // Refresh palette whenever `data-theme` changes.
  useEffect(() => {
    const syncPalette = () => {
      if (analyzerCanvasRef.current) {
        paletteRef.current = readThemePalette(analyzerCanvasRef.current);
      }
    };
    syncPalette();
    const obs = new MutationObserver(syncPalette);
    obs.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["data-theme", "data-style"],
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

  // Event-driven canvas drawing (10 Hz on store samples + ResizeObserver) instead of
  // an unconditional 60-240 Hz rAF + getBoundingClientRect() loop while idle.
  // Only spins rAF during the 700 ms spawn/done pulse animation window.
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
      const pal = paletteRef.current ?? (canvas ? readThemePalette(canvas) : null);
      if (canvas && pal && sum.lanes.length > 0) {
        paletteRef.current = pal;
        const { w, h, dpr } = syncCanvasSize(canvas);
        const ctx = canvas.getContext("2d");
        if (ctx && w > 0 && h > 0) {
          ctx.save();
          ctx.scale(dpr, dpr);
          ctx.clearRect(0, 0, w, h);

          // Vertical 10s gridlines
          ctx.strokeStyle = pal.border;
          ctx.globalAlpha = 0.25;
          ctx.lineWidth = 1;
          for (let frac = 1 / 3; frac < 0.99; frac += 1 / 3) {
            const gx = Math.round(w * frac) + 0.5;
            ctx.beginPath();
            ctx.moveTo(gx, 0);
            ctx.lineTo(gx, h);
            ctx.stroke();
          }

          const laneCount = sum.lanes.length;
          const rowH = h / laneCount;
          const stepW = w / SWARM_HISTORY_COLS;

          for (let i = 0; i < laneCount; i++) {
            const lane = sum.lanes[i];
            const yTop = i * rowH;
            const yMid = yTop + rowH * 0.5;

            // Subtle divider between BRAIN and WORKER engines
            if (i > 0 && sum.lanes[i - 1].engineSlotIdx !== lane.engineSlotIdx) {
              ctx.globalAlpha = 0.45;
              ctx.strokeStyle = pal.border;
              ctx.beginPath();
              ctx.moveTo(0, Math.round(yTop) + 0.5);
              ctx.lineTo(w, Math.round(yTop) + 0.5);
              ctx.stroke();
            }

            // Base hairline rail
            ctx.globalAlpha = 0.22;
            ctx.strokeStyle = pal.border;
            ctx.beginPath();
            ctx.moveTo(0, yMid);
            ctx.lineTo(w, yMid);
            ctx.stroke();

            const buf = hist.laneHistory.get(lane.key) ?? [];
            const startCol = SWARM_HISTORY_COLS - buf.length;
            const maxBarH = Math.max(4, rowH - 4);

            for (let c = 0; c < buf.length; c++) {
              const sample = buf[c];
              if (sample.phase === "IDLE") continue;
              const x = (startCol + c) * stepW;
              const barW = Math.max(1.2, stepW + 0.4);

              if (sample.phase === "TG") {
                const bh = Math.max(3, maxBarH * sample.intensity);
                ctx.globalAlpha = 0.86;
                ctx.fillStyle = pal.accentBright;
                ctx.fillRect(x, yMid - bh * 0.5, barW, bh);
              } else if (sample.phase === "PP") {
                const bh = maxBarH * 0.85;
                ctx.globalAlpha = 0.85;
                ctx.fillStyle = pal.warn;
                ctx.fillRect(x, yMid - bh * 0.5, barW, bh);
                if (sample.cacheRatio > 0) {
                  ctx.globalAlpha = 0.9;
                  ctx.fillStyle = pal.accent;
                  ctx.fillRect(x, yMid + bh * 0.5 - bh * sample.cacheRatio * 0.45, barW, bh * sample.cacheRatio * 0.45);
                }
              } else if (sample.phase === "TOOL") {
                if (c % 2 === 0) {
                  ctx.globalAlpha = 0.8;
                  ctx.fillStyle = pal.info;
                  ctx.fillRect(x, yMid - 2, barW, 4);
                }
              }
            }

            // Dispatch/completion pulse blip along the lane
            for (const p of hist.pulses) {
              if (p.laneKey !== lane.key) continue;
              const elapsed = now - p.startedAt;
              if (elapsed < 0 || elapsed >= SWARM_PULSE_DURATION_MS) continue;
              const t = elapsed / SWARM_PULSE_DURATION_MS;
              const px = w - t * w * 0.22;
              ctx.globalAlpha = (1 - t) * 0.95;
              ctx.fillStyle = p.kind === "spawn" ? pal.warn : pal.accentBright;
              ctx.fillRect(px - 3, yTop + 1, 6, Math.max(2, rowH - 2));
            }
          }

          ctx.restore();
        }
      }

      const spCanvas = sparkCanvasRef.current;
      if (spCanvas && pal) {
        const { w, h, dpr } = syncCanvasSize(spCanvas);
        const ctx = spCanvas.getContext("2d");
        const pts = hist.sparkHistory;
        if (ctx && w > 0 && h > 0 && pts.length > 0) {
          ctx.save();
          ctx.scale(dpr, dpr);
          ctx.clearRect(0, 0, w, h);
          let peak = 120;
          for (let i = 0; i < pts.length; i += 1) {
            const sumPt = pts[i].brain + pts[i].worker;
            if (sumPt > peak) peak = sumPt;
          }
          const colW = w / SWARM_SPARK_HISTORY;
          const offset = SWARM_SPARK_HISTORY - pts.length;
          for (let i = 0; i < pts.length; i++) {
            const p = pts[i];
            const total = p.brain + p.worker;
            if (total <= 0) continue;
            const x = (offset + i) * colW;
            const totalH = Math.max(1.5, (total / peak) * (h - 2));
            const workerH = (p.worker / total) * totalH;
            const brainH = totalH - workerH;
            if (workerH > 0) {
              ctx.globalAlpha = 0.72;
              ctx.fillStyle = pal.accent;
              ctx.fillRect(x, h - workerH, Math.max(1, colW - 0.5), workerH);
            }
            if (brainH > 0) {
              ctx.globalAlpha = 0.95;
              ctx.fillStyle = pal.accentBright;
              ctx.fillRect(x, h - totalH, Math.max(1, colW - 0.5), brainH);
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

    const ro =
      typeof ResizeObserver !== "undefined"
        ? new ResizeObserver((entries) => {
            for (const entry of entries) {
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
      if (raf) cancelAnimationFrame(raf);
      ro?.disconnect();
      unsubHistory();
      document.removeEventListener("visibilitychange", onVis);
    };
  }, []);

  const nowMs = performance.now();
  touchSwarmHeldHero(summary.totalTgTps, nowMs);
  const heldHero = getSwarmHistory().heldHero;
  const showLiveHero = summary.totalTgTps > 0;
  const heroVal = showLiveHero
    ? summary.totalTgTps
    : nowMs - heldHero.at <= SWARM_PEAK_HOLD_MS
      ? heldHero.value
      : 0;

  return (
    <div className={styles.swarmStrip}>
      <div className={styles.heroCard}>
        <div className={styles.heroTop}>
          <span className={styles.heroTitle}>SWARM TOK/S</span>
          <span
            className={`${styles.heroSlotsPill} ${
              summary.activeSlots > 0 ? styles.heroSlotsPillActive : ""
            }`}
          >
            {summary.activeSlots}/{summary.totalSlots} SLOTS
          </span>
        </div>

        <div className={styles.heroFigureRow}>
          <span
            className={`${styles.heroValue} ${showLiveHero ? styles.heroValueActive : ""}`}
          >
            {heroVal > 0 ? heroVal.toFixed(0) : "--"}
          </span>
          <span className={styles.heroUnit}>tok/s</span>
        </div>

        <div className={styles.heroSpark} aria-hidden>
          <canvas ref={sparkCanvasRef} className={styles.heroSparkCanvas} />
        </div>

        <div className={styles.heroBreakdown}>
          <span className={summary.brainTgTps > 0 ? styles.breakdownAccent : undefined}>
            B {summary.brainTgTps > 0 ? Math.round(summary.brainTgTps) : "--"}
          </span>
          <span className={summary.workerTgTps > 0 ? styles.breakdownAccent : undefined}>
            W {summary.workerTgTps > 0 ? Math.round(summary.workerTgTps) : "--"}
          </span>
          {summary.totalPpTps > 0 && (
            <span className={styles.breakdownWarn}>PP {Math.round(summary.totalPpTps)}</span>
          )}
          {summary.avgCacheHitPct != null && (
            <span>KV {summary.avgCacheHitPct}%</span>
          )}
        </div>
      </div>

      <div className={styles.analyzerWrap}>
        <div className={styles.analyzerHeader}>
          <span>LOGIC ANALYZER · 30S</span>
          <div className={styles.legend}>
            <span className={styles.legendItem}>
              <span className={`${styles.legendDot} ${styles.legendTg}`} />
              TG
            </span>
            <span className={styles.legendItem}>
              <span className={`${styles.legendDot} ${styles.legendPp}`} />
              PP
            </span>
            <span className={styles.legendItem}>
              <span className={`${styles.legendDot} ${styles.legendTool}`} />
              TOOL
            </span>
          </div>
        </div>

        <div className={styles.analyzerBody}>
          <div className={styles.canvasHost}>
            <canvas ref={analyzerCanvasRef} className={styles.analyzerCanvas} />
          </div>

          <div className={styles.inspectorCol}>
            {summary.lanes.map((lane) => {
              const targetThread = lane.threadId ? threads[lane.threadId] : undefined;
              const badgeText =
                lane.phase === "TG"
                  ? lane.genTps > 0
                    ? `${Math.round(lane.genTps)} t/s`
                    : "TG"
                  : lane.phase === "PP"
                    ? `PP ${Math.round(lane.ppProgress * 100)}%`
                    : lane.phase === "TOOL"
                      ? lane.toolName ?? "TOOL"
                      : "—";
              const badgeClass =
                lane.phase === "TG"
                  ? styles.laneBadgeTg
                  : lane.phase === "PP"
                    ? styles.laneBadgePp
                    : lane.phase === "TOOL"
                      ? styles.laneBadgeTool
                      : styles.laneBadgeIdle;
              const rowContent = (
                <>
                  <span
                    className={`${styles.laneTag} ${lane.isRoot ? styles.laneTagRoot : ""}`}
                  >
                    {lane.slotTag}
                  </span>
                  <span
                    className={`${styles.laneAgent} ${
                      !lane.agentLabel ? styles.laneAgentIdle : ""
                    }`}
                  >
                    {lane.agentLabel ?? "idle"}
                  </span>
                  <span className={`${styles.laneBadge} ${badgeClass}`}>{badgeText}</span>
                  <span className={styles.laneCtxTrack} title={`${Math.round(lane.ctxPct)}% CTX`}>
                    <span
                      className={`${styles.laneCtxFill} ${
                        lane.phase === "PP" ? styles.laneCtxFillPp : ""
                      }`}
                      style={{ transform: `scaleX(${Math.round(lane.ctxPct) / 100})` }}
                    />
                  </span>
                </>
              );

              if (targetThread && onWatchThread) {
                return (
                  <button
                    key={lane.key}
                    type="button"
                    className={`${styles.laneRow} ${styles.laneRowButton}`}
                    title={`Watch ${lane.agentLabel ?? lane.slotTag} in split view`}
                    onClick={() => onWatchThread(targetThread)}
                  >
                    {rowContent}
                  </button>
                );
              }
              return (
                <div key={lane.key} className={styles.laneRow}>
                  {rowContent}
                </div>
              );
            })}
          </div>
        </div>
      </div>
    </div>
  );
}
