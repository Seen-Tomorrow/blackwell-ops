/**
 * Built-in zero-overhead benchmark & social screen recorder (`REC ▾`).
 *
 * Captures the exact Blackwell OPS window or Fusion bezel at 60/30 fps via CCD1-pinned
 * headless DXGI capture + idle Blackwell NVENC (X-ready H.264/HEVC/AV1) or zero-copy AMF HEVC,
 * with optional Auto-record Bench sync for TG / PP / BOTH / A/B runs.
 */

import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useDownloadTasks } from "../hooks/useDownloadTasks";
import { useTauriListen } from "../hooks/useTauriListen";
import {
  EVENTS,
  type BenchRunEndedDetail,
  type BenchRunStartedDetail,
} from "../lib/events";
import {
  loadScreenRecorderPrefs,
  saveScreenRecorderPrefs,
  type ScreenRecorderPrefs,
} from "../lib/storage";
import type {
  ScreenCropRect,
  ScreenRecordEncoder,
  ScreenRecordFps,
  ScreenRecordProbe,
  ScreenRecordQuality,
  ScreenRecordStatus,
  ScreenRecordTarget,
} from "../lib/types";
import styles from "./ScreenRecorderControl.module.css";

const AUTO_STOP_HOLD_MS = 1500;

function formatElapsed(ms: number): string {
  const totalSec = Math.max(0, Math.floor(ms / 1000));
  const m = Math.floor(totalSec / 60);
  const s = totalSec % 60;
  return `${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
}

function formatBytes(bytes: number): string {
  const mib = bytes / (1024 * 1024);
  return mib >= 1 ? `${mib.toFixed(1)} MiB` : `${Math.max(1, Math.round(bytes / 1024))} KiB`;
}

function fileBasename(path: string): string {
  const parts = path.split(/[\\/]/);
  return parts[parts.length - 1] || path;
}

function measureFusionCropRect(): ScreenCropRect | null {
  const el = document.querySelector("[data-fusion-share-frame]");
  if (!el) return null;
  const r = el.getBoundingClientRect();
  const dpr = window.devicePixelRatio || 1;
  if (r.width < 64 || r.height < 64) return null;
  return {
    x: r.left * dpr,
    y: r.top * dpr,
    width: r.width * dpr,
    height: r.height * dpr,
  };
}

export default function ScreenRecorderControl() {
  const [prefs, setPrefs] = useState<ScreenRecorderPrefs>(() => loadScreenRecorderPrefs());
  const [probe, setProbe] = useState<ScreenRecordProbe | null>(null);
  const [status, setStatus] = useState<ScreenRecordStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [installingFfmpeg, setInstallingFfmpeg] = useState(false);
  const [menuOpen, setMenuOpen] = useState(false);
  const [localError, setLocalError] = useState<string | null>(null);
  const [nowTick, setNowTick] = useState<number>(() => Date.now());
  const toolchainTasks = useDownloadTasks("toolchain");
  const ffmpegTask = toolchainTasks.find(
    (t) =>
      t.quantType === "ffmpeg" &&
      ["queued", "downloading", "paused", "scanning"].includes(t.status),
  );
  const ffmpegPct =
    ffmpegTask && ffmpegTask.totalBytes > 0
      ? Math.min(100, Math.round((ffmpegTask.downloadedBytes / ffmpegTask.totalBytes) * 100))
      : null;

  const rootRef = useRef<HTMLDivElement | null>(null);
  const prefsRef = useRef(prefs);
  prefsRef.current = prefs;
  const statusRef = useRef(status);
  statusRef.current = status;

  // Tracks whether the active recording was started automatically by Auto-record Bench.
  const autoStartedRef = useRef(false);
  const abSessionActiveRef = useRef(false);
  const autoStopTimerRef = useRef<number | null>(null);

  const updatePrefs = useCallback((patch: Partial<ScreenRecorderPrefs>) => {
    setPrefs((prev) => {
      const next = { ...prev, ...patch };
      saveScreenRecorderPrefs(next);
      return next;
    });
  }, []);

  const refreshProbe = useCallback(async () => {
    try {
      const res = await invoke<ScreenRecordProbe>("probe_screen_recorder");
      setProbe(res);
    } catch {
      /* ignore probe errors */
    }
  }, []);

  useEffect(() => {
    void refreshProbe();
    let active = true;
    void invoke<ScreenRecordStatus>("get_screen_record_status")
      .then((res) => {
        if (active) setStatus(res);
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, [refreshProbe]);

  useTauriListen<{ type?: string; taskKind?: string }>("download-event", (payload) => {
    if (payload?.taskKind === "toolchain" && payload?.type === "completed") {
      void refreshProbe();
    }
  });

  const handleInstallFfmpeg = useCallback(async () => {
    setInstallingFfmpeg(true);
    setLocalError(null);
    try {
      await invoke("start_toolchain_download", { pack: "ffmpeg" });
    } catch (e) {
      setLocalError(typeof e === "string" ? e : String(e));
    } finally {
      setInstallingFfmpeg(false);
    }
  }, []);

  useTauriListen<ScreenRecordStatus>("screen-record-status", (next) => {
    setStatus(next);
    if (!next.recording) {
      autoStartedRef.current = false;
    }
    if (next.error) setLocalError(next.error);
  });

  // Keep backend updated with the live [data-fusion-share-frame] physical rect so headless
  // automation (`engine-test.py rec-start --target fusion`) crops cleanly without CDP.
  useEffect(() => {
    let timer: number | null = null;
    const syncRect = () => {
      if (timer !== null) window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        timer = null;
        const rect = measureFusionCropRect();
        if (rect) {
          void invoke("set_fusion_capture_rect", { rect }).catch(() => {});
        }
      }, 150);
    };
    syncRect();
    const targetEl = document.querySelector("[data-fusion-share-frame]");
    const ro =
      targetEl && typeof ResizeObserver !== "undefined"
        ? new ResizeObserver(() => syncRect())
        : null;
    if (ro && targetEl) ro.observe(targetEl);
    window.addEventListener("resize", syncRect);
    return () => {
      if (timer !== null) window.clearTimeout(timer);
      ro?.disconnect();
      window.removeEventListener("resize", syncRect);
    };
  }, []);

  // Lightweight 500ms timer tick while actively recording (zero Rust polling).
  const isRecording = Boolean(status?.recording);
  useEffect(() => {
    if (!isRecording) return;
    setNowTick(Date.now());
    const id = window.setInterval(() => setNowTick(Date.now()), 500);
    return () => window.clearInterval(id);
  }, [isRecording]);

  // Close settings popover on outside click or Escape.
  useEffect(() => {
    if (!menuOpen) return;
    const onPointerDown = (e: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) {
        setMenuOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setMenuOpen(false);
    };
    window.addEventListener("mousedown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("mousedown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [menuOpen]);

  const startRecording = useCallback(async (label?: string, isAuto = false) => {
    if (autoStopTimerRef.current !== null) {
      window.clearTimeout(autoStopTimerRef.current);
      autoStopTimerRef.current = null;
    }
    setBusy(true);
    setLocalError(null);
    const p = prefsRef.current;
    const cropRect = p.target === "fusion" ? measureFusionCropRect() : null;
    try {
      const next = await invoke<ScreenRecordStatus>("start_screen_recording", {
        request: {
          fps: p.fps,
          encoder: p.encoder,
          target: p.target,
          quality: p.quality,
          crop_rect: cropRect,
          label: label ?? null,
          output_dir: null,
        },
      });
      autoStartedRef.current = isAuto;
      setStatus(next);
    } catch (e) {
      autoStartedRef.current = false;
      setLocalError(typeof e === "string" ? e : String(e));
      setMenuOpen(true);
    } finally {
      setBusy(false);
    }
  }, []);

  const stopRecording = useCallback(async () => {
    if (autoStopTimerRef.current !== null) {
      window.clearTimeout(autoStopTimerRef.current);
      autoStopTimerRef.current = null;
    }
    setBusy(true);
    try {
      const next = await invoke<ScreenRecordStatus>("stop_screen_recording");
      autoStartedRef.current = false;
      setStatus(next);
      if (next.error) setLocalError(next.error);
    } catch (e) {
      setLocalError(typeof e === "string" ? e : String(e));
    } finally {
      setBusy(false);
    }
  }, []);

  // Auto-record Bench hook: starts on TG / PP / BOTH / A/B and holds 1.5s after finish.
  useEffect(() => {
    const onStart = (ev: Event) => {
      const detail = (ev as CustomEvent<BenchRunStartedDetail>).detail;
      if (!detail) return;
      if (detail.mode === "ab") abSessionActiveRef.current = true;
      if (!prefsRef.current.autoRecordBench) return;
      if (statusRef.current?.recording) {
        // Already recording (manual or outer A/B) — cancel any pending hold-stop timer.
        if (autoStopTimerRef.current !== null) {
          window.clearTimeout(autoStopTimerRef.current);
          autoStopTimerRef.current = null;
        }
        return;
      }
      void startRecording(`bench-${detail.mode}`, true);
    };

    const onEnd = (ev: Event) => {
      const detail = (ev as CustomEvent<BenchRunEndedDetail>).detail;
      if (!detail) return;
      if (detail.mode === "ab") {
        abSessionActiveRef.current = false;
      } else if (abSessionActiveRef.current) {
        // Inner pane finish inside an active RUN A/B sweep — keep recording until A/B completes.
        return;
      }
      if (!autoStartedRef.current || !statusRef.current?.recording) return;
      if (autoStopTimerRef.current !== null) {
        window.clearTimeout(autoStopTimerRef.current);
      }
      const holdMs = detail.aborted ? 250 : AUTO_STOP_HOLD_MS;
      autoStopTimerRef.current = window.setTimeout(() => {
        autoStopTimerRef.current = null;
        if (autoStartedRef.current && statusRef.current?.recording) {
          void stopRecording();
        }
      }, holdMs);
    };

    window.addEventListener(EVENTS.benchRunStarted, onStart);
    window.addEventListener(EVENTS.benchRunEnded, onEnd);
    return () => {
      window.removeEventListener(EVENTS.benchRunStarted, onStart);
      window.removeEventListener(EVENTS.benchRunEnded, onEnd);
      if (autoStopTimerRef.current !== null) {
        window.clearTimeout(autoStopTimerRef.current);
        autoStopTimerRef.current = null;
      }
    };
  }, [startRecording, stopRecording]);

  const elapsedMs = isRecording
    ? status?.started_at_ms != null
      ? Math.max(status.elapsed_ms, nowTick - status.started_at_ms)
      : status?.elapsed_ms ?? 0
    : 0;

  const revealPath = (path: string) => {
    void invoke("reveal_path_in_explorer", { path }).catch(() => {});
  };

  const errText = localError || status?.error || null;
  const unavailable = probe !== null && !probe.available;

  const handleRecClick = () => {
    if (busy) return;
    if (isRecording) {
      void stopRecording();
    } else if (unavailable) {
      setMenuOpen(true);
    } else {
      void startRecording(undefined, false);
    }
  };

  const recTitle = isRecording
    ? `Recording ${status?.encoder_used ?? ""} (${status?.width ?? 0}×${status?.height ?? 0} @ ${status?.fps ?? prefs.fps}fps) — click to stop & save MP4`
    : unavailable
      ? "FFmpeg not found — click ▾ for setup hint"
      : prefs.autoRecordBench
        ? `Record ${prefs.target === "fusion" ? "Fusion frame" : "Window"} @ ${prefs.fps}fps (Auto-record Bench ON)`
        : `Record ${prefs.target === "fusion" ? "Fusion frame" : "Window"} @ ${prefs.fps}fps for X / sharing`;

  return (
    <div ref={rootRef} className={styles.root}>
      <div className={styles.split}>
        <button
          type="button"
          disabled={busy}
          onClick={handleRecClick}
          title={recTitle}
          className={`${styles.recBtn}${
            isRecording
              ? ` ${styles.recBtnLive}`
              : prefs.autoRecordBench
                ? ` ${styles.recBtnArmed}`
                : ""
          }`}
          data-rec-active={isRecording ? "1" : undefined}
        >
          <span className={`${styles.dot}${isRecording ? ` ${styles.dotLive}` : ""}`} />
          <span>
            {isRecording
              ? formatElapsed(elapsedMs)
              : prefs.autoRecordBench
                ? "REC·A"
                : "REC"}
          </span>
        </button>
        <button
          type="button"
          onClick={() => setMenuOpen((o) => !o)}
          aria-expanded={menuOpen}
          title="Screen recorder settings (Target, FPS, Encoder, Auto-record Bench)"
          className={`${styles.menuBtn}${menuOpen ? ` ${styles.menuBtnOpen}` : ""}`}
          data-rec-menu-toggle="1"
        >
          {menuOpen ? "▴" : "▾"}
        </button>
      </div>

      {menuOpen ? (
        <div className={styles.popover} role="dialog" aria-label="Screen recorder settings">
          <div className={styles.popHeader}>
            <span className={styles.popTitle}>BENCH CAPTURE (MP4)</span>
            {probe?.ccd_pinned_supported ? (
              <span
                className={styles.ccdTag}
                title="Capture & muxer pinned to compute CCD1 so CCD0 3D V-Cache stays untouched"
              >
                CCD1 PIN
              </span>
            ) : null}
          </div>

          <div className={styles.row}>
            <span className={styles.rowLabel}>TARGET</span>
            <div className={styles.seg}>
              {(["fusion", "window"] as ScreenRecordTarget[]).map((t) => (
                <button
                  key={t}
                  type="button"
                  disabled={isRecording}
                  onClick={() => updatePrefs({ target: t })}
                  className={`${styles.segBtn}${
                    prefs.target === t ? ` ${styles.segBtnActive}` : ""
                  }`}
                >
                  {t === "fusion" ? "FUSION" : "WINDOW"}
                </button>
              ))}
            </div>
          </div>

          <div className={styles.row}>
            <span className={styles.rowLabel}>FPS</span>
            <div className={styles.seg}>
              {([60, 30] as ScreenRecordFps[]).map((f) => (
                <button
                  key={f}
                  type="button"
                  disabled={isRecording}
                  onClick={() => updatePrefs({ fps: f })}
                  className={`${styles.segBtn}${
                    prefs.fps === f ? ` ${styles.segBtnActive}` : ""
                  }`}
                >
                  {f} FPS
                </button>
              ))}
            </div>
          </div>

          <div className={styles.row}>
            <span className={styles.rowLabel}>QUALITY</span>
            <div className={styles.seg}>
              {(
                [
                  {
                    id: "master",
                    label: "X MASTER",
                    title:
                      "CQ 10 + Spatial/Temporal AQ + BT.709 + 2× crisp integer upscale (<=1080p) so text stays razor-sharp after X re-encoding",
                  },
                  {
                    id: "native",
                    label: "1× HQ",
                    title: "Native 1:1 resolution, CQ 12 + AQ + BT.709",
                  },
                  {
                    id: "compact",
                    label: "SMALL",
                    title: "Lightweight 1:1 clip (CQ 18) for quick chat sharing",
                  },
                ] as const
              ).map((q) => (
                <button
                  key={q.id}
                  type="button"
                  disabled={isRecording}
                  title={q.title}
                  onClick={() => updatePrefs({ quality: q.id as ScreenRecordQuality })}
                  className={`${styles.segBtn}${
                    prefs.quality === q.id ? ` ${styles.segBtnActive}` : ""
                  }`}
                >
                  {q.label}
                </button>
              ))}
            </div>
          </div>

          <div className={styles.row}>
            <span className={styles.rowLabel}>ENCODER</span>
            <select
              className={styles.select}
              disabled={isRecording}
              value={prefs.encoder}
              onChange={(e) =>
                updatePrefs({ encoder: e.target.value as ScreenRecordEncoder })
              }
            >
              <option value="auto">AUTO (X H.264)</option>
              <option value="nvenc_h264" disabled={probe !== null && !probe.has_nvenc_h264}>
                NVENC H.264 (Idle GPU)
              </option>
              <option value="nvenc_hevc" disabled={probe !== null && !probe.has_nvenc_hevc}>
                NVENC HEVC (Idle GPU)
              </option>
              <option value="nvenc_av1" disabled={probe !== null && !probe.has_nvenc_av1}>
                NVENC AV1 (Idle GPU)
              </option>
              <option value="amf_hevc" disabled={probe !== null && !probe.has_amf_hevc}>
                AMF HEVC (iGPU Zero-Copy)
              </option>
            </select>
          </div>

          <div className={styles.toggleRow}>
            <div className={styles.toggleMeta}>
              <span className={styles.rowLabel}>AUTO-RECORD BENCH</span>
              <span className={styles.toggleSub}>
                Captures TG / PP / A/B runs (+1.5s hold)
              </span>
            </div>
            <button
              type="button"
              onClick={() => updatePrefs({ autoRecordBench: !prefs.autoRecordBench })}
              className={`${styles.toggleBtn}${
                prefs.autoRecordBench ? ` ${styles.toggleBtnOn}` : ""
              }`}
            >
              {prefs.autoRecordBench ? "ON" : "OFF"}
            </button>
          </div>

          <div className={styles.statusBox}>
            {unavailable ? (
              <div className={`${styles.statusLine} ${styles.statusLineErr}`}>
                {ffmpegTask
                  ? ffmpegTask.status === "scanning"
                    ? "Extracting portable FFmpeg…"
                    : `Downloading portable FFmpeg…${ffmpegPct !== null ? ` ${ffmpegPct}%` : ""}`
                  : "Portable FFmpeg not installed yet."}
              </div>
            ) : isRecording ? (
              <div className={`${styles.statusLine} ${styles.statusLineLive}`}>
                LIVE · {status?.encoder_used} · {status?.width}×{status?.height} @{" "}
                {status?.fps}fps{status?.ccd_pinned ? " · CCD1" : ""}
              </div>
            ) : errText ? (
              <div className={`${styles.statusLine} ${styles.statusLineErr}`}>
                {errText}
              </div>
            ) : status?.last_output_path ? (
              <div className={styles.statusLine}>
                Saved {fileBasename(status.last_output_path)}
                {status.last_duration_ms != null
                  ? ` · ${(status.last_duration_ms / 1000).toFixed(1)}s`
                  : ""}
                {status.last_file_bytes != null
                  ? ` · ${formatBytes(status.last_file_bytes)}`
                  : ""}
              </div>
            ) : (
              <div className={styles.statusLine}>
                Ready · H.264 MP4 (faststart) · saves to recordings/
              </div>
            )}

            <div className={styles.clipActions}>
              {unavailable ? (
                <button
                  type="button"
                  className={styles.actionBtn}
                  disabled={installingFfmpeg || Boolean(ffmpegTask)}
                  onClick={() => void handleInstallFfmpeg()}
                >
                  {ffmpegTask
                    ? ffmpegTask.status === "scanning"
                      ? "EXTRACTING…"
                      : `INSTALLING…${ffmpegPct !== null ? ` ${ffmpegPct}%` : ""}`
                    : installingFfmpeg
                      ? "STARTING…"
                      : "INSTALL FFMPEG (35 MB)"}
                </button>
              ) : null}
              {status?.last_output_path ? (
                <button
                  type="button"
                  className={styles.actionBtn}
                  onClick={() => revealPath(status.last_output_path!)}
                >
                  REVEAL CLIP
                </button>
              ) : null}
              {probe?.default_output_dir ? (
                <button
                  type="button"
                  className={styles.actionBtn}
                  onClick={() => revealPath(probe.default_output_dir)}
                >
                  FOLDER
                </button>
              ) : null}
            </div>
          </div>
        </div>
      ) : null}
    </div>
  );
}
