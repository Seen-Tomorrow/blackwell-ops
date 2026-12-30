import { useId } from "react";
import type { GpuInfo } from "../lib/types";
import { useFusionBooterState, phaseIndex } from "../hooks/useFusionBooterState";
import {
  LOAD_PHASE_LABELS,
  LOAD_PHASE_ORDER,
  type LoadPhaseId,
} from "../lib/fusionLoadParser";
import FusionStopButton from "./FusionStopButton";
import styles from "./FusionBooter.module.css";

interface FusionBooterProps {
  slotIdx: number;
  alias: string;
  port: number;
  gpus: GpuInfo[];
  gpuMask: string;
  vramTargetMib?: number;
  modelLayerTotal?: number;
  gpuLoadTargetsMib?: Record<number, number>;
  /** Dual-mode sync: this slot is already ready, holding boot view until its sibling finishes. */
  readyWaiting?: boolean;
  /** Abort the in-flight model load (same stop path as the engine rail). */
  onStop?: () => void;
  stopPending?: boolean;
}

function formatDiskRate(n: number): string {
  return Math.round(n).toLocaleString("en-US");
}

function formatTimer(elapsedSec: number): string {
  const mm = Math.floor(elapsedSec / 60);
  const ss = Math.floor(elapsedSec % 60);
  return `${mm}:${ss.toString().padStart(2, "0")}`;
}

function BootDataStream({ active, hot }: { active: boolean; hot: boolean }) {
  const uid = useId();
  const fadeId = `fusion-boot-fade-${uid}`;
  const maskId = `fusion-boot-edge-mask-${uid}`;
  return (
    <svg
      className={`${styles.stream}${active ? ` ${styles.streamFlowing}` : ""}${hot ? ` ${styles.streamHot}` : ""}`}
      viewBox="0 0 800 90"
      preserveAspectRatio="none"
      aria-hidden
    >
      <defs>
        <linearGradient id={fadeId} x1="0" y1="0" x2="1" y2="0">
          <stop offset="0%" stopColor="currentColor" stopOpacity="0" />
          <stop offset="14%" stopColor="currentColor" stopOpacity="1" />
          <stop offset="86%" stopColor="currentColor" stopOpacity="1" />
          <stop offset="100%" stopColor="currentColor" stopOpacity="0" />
        </linearGradient>
        <mask id={maskId}>
          <rect x="0" y="0" width="800" height="90" fill={`url(#${fadeId})`} />
        </mask>
      </defs>
      <g mask={`url(#${maskId})`}>
        <line x1="0" y1="15" x2="800" y2="15" className={styles.streamRail} />
        <line x1="0" y1="30" x2="800" y2="30" className={styles.streamRail} />
        <line x1="0" y1="45" x2="800" y2="45" className={`${styles.streamRail} ${styles.streamRailCore}`} />
        <line x1="0" y1="60" x2="800" y2="60" className={styles.streamRail} />
        <line x1="0" y1="75" x2="800" y2="75" className={styles.streamRail} />

        <line x1="0" y1="15" x2="800" y2="15" className={`${styles.streamPulse} ${styles.streamPulse1}`} />
        <line x1="0" y1="30" x2="800" y2="30" className={`${styles.streamPulse} ${styles.streamPulse2}`} />
        <line x1="0" y1="45" x2="800" y2="45" className={`${styles.streamPulse} ${styles.streamPulse3}`} />
        <line x1="0" y1="60" x2="800" y2="60" className={`${styles.streamPulse} ${styles.streamPulse4}`} />
        <line x1="0" y1="75" x2="800" y2="75" className={`${styles.streamPulse} ${styles.streamPulse5}`} />
      </g>
    </svg>
  );
}

function DiskIoHero({
  mibPerS,
  readyWaiting = false,
}: {
  mibPerS: number;
  readyWaiting?: boolean;
}) {
  const value = formatDiskRate(mibPerS);
  const hot = !readyWaiting && mibPerS >= 4096;
  const warm = !readyWaiting && !hot && mibPerS > 8;
  // Normalize against a Gen5 NVMe ceiling (~14,000 MiB/s) for the live throughput meter.
  const meterPct = readyWaiting ? 100 : Math.min(100, Math.max(0, (mibPerS / 14000) * 100));

  return (
    <div
      className={`${styles.disk}${
        readyWaiting ? ` ${styles.diskReady}` : hot ? ` ${styles.diskHot}` : warm ? ` ${styles.diskWarm}` : ""
      }`}
      aria-label={
        readyWaiting
          ? "Engine ready, waiting for pair"
          : `NVMe read ${value} mebibytes per second`
      }
    >
      <div className={styles.diskHead}>
        <span className={styles.diskDot} aria-hidden />
        <span className={styles.diskLab}>
          {readyWaiting ? "ENGINE READY" : "NVMe DMA READ"}
        </span>
      </div>

      {readyWaiting ? (
        <span className={styles.diskReadyText}>WAITING FOR PAIR</span>
      ) : (
        <div className={styles.diskReadout}>
          <span className={styles.diskValue}>
            {value}
          </span>
          <span className={styles.diskUnit}>MiB/s</span>
        </div>
      )}

      <div className={styles.diskMeter} aria-hidden>
        <div
          className={styles.diskMeterFill}
          style={{
            transform: `scaleX(${Math.max(readyWaiting ? 100 : warm || hot ? 4 : 0, meterPct) / 100})`,
          }}
        />
      </div>
    </div>
  );
}

export function BootPhaseLadder({
  phase,
  loadProgress01,
  hidePendingProgress = false,
}: {
  phase: LoadPhaseId;
  loadProgress01: number;
  hidePendingProgress?: boolean;
}) {
  const current = phaseIndex(phase);
  const hasPct = loadProgress01 >= 0;
  const fillPct = hasPct ? Math.min(100, Math.round(loadProgress01 * 100)) : null;
  const showProgress = !hidePendingProgress || fillPct != null;
  return (
    <div className={styles.phase} aria-label="Load phase">
      <div className={styles.phaseSteps} role="list">
        {LOAD_PHASE_ORDER.map((id, i) => {
          const done = i < current;
          const active = i === current;
          return (
            <div
              key={id}
              className={`${styles.phaseStep}${done ? ` ${styles.phaseStepDone}` : active ? ` ${styles.phaseStepActive}` : ""}`}
              role="listitem"
            >
              <div className={styles.phaseBar} />
              <span className={styles.phaseLab}>{LOAD_PHASE_LABELS[id]}</span>
            </div>
          );
        })}
      </div>
      {showProgress ? (
        <div
          className={styles.phaseProgress}
          aria-label={fillPct != null ? `Load progress ${fillPct} percent` : "Load progress pending"}
        >
          <div className={styles.phaseProgressTrack}>
            <div
              className={styles.phaseProgressFill}
              style={{ transform: `scaleX(${fillPct != null ? Math.max(2, fillPct) / 100 : 0})` }}
            />
          </div>
          <span className={styles.phaseProgressVal}>
            {fillPct != null ? `${fillPct}%` : "—"}
          </span>
        </div>
      ) : null}
    </div>
  );
}

export default function FusionBooter({
  slotIdx,
  alias,
  port,
  gpus,
  gpuMask,
  vramTargetMib,
  modelLayerTotal,
  gpuLoadTargetsMib,
  readyWaiting = false,
  onStop,
  stopPending = false,
}: FusionBooterProps) {
  const state = useFusionBooterState({
    slotIdx,
    port,
    gpuMask,
    vramTargetMib,
    modelLayerTotal,
    gpuLoadTargetsMib,
    gpus,
    active: !readyWaiting,
  });

  if (state.loadFailed) {
    return (
      <div className={`${styles.boot} ${styles.failed}`}>
        <div className={styles.header}>
          <span className={`${styles.title} ${styles.titleFail}`}>LOAD FAILED</span>
          <span className={styles.ident}>
            {alias.toUpperCase()} :{port}
          </span>
        </div>
        <div className={styles.fail}>
          <p className={styles.failReason}>{state.loadErrorReason}</p>
          <p className={styles.failHint}>Check engine logs · adjust CTX / layers / VRAM</p>
        </div>
      </div>
    );
  }

  const effectivePhase: LoadPhaseId = readyWaiting ? "ready" : state.phase;
  const effectiveProgress01 = readyWaiting ? 1 : state.loadProgress01;
  const layerLabel =
    state.layerTotal > 0
      ? `${Math.min(state.layerCurrent, state.layerTotal)} / ${state.layerTotal}`
      : state.layerCurrent > 0
        ? `${state.layerCurrent}`
        : "—";
  const layerPct =
    state.layerTotal > 0
      ? Math.min(100, Math.round((Math.min(state.layerCurrent, state.layerTotal) / state.layerTotal) * 100))
      : null;

  const srcLabel =
    state.progressSource === "sse"
      ? "SSE"
      : state.progressSource === "logs"
        ? "LOGS"
        : "—";
  const srcTitle =
    state.progressSource === "sse"
      ? "Progress from GET /models/sse (real load fraction)"
      : state.progressSource === "logs"
        ? "Progress from engine stderr / system events only"
        : "No progress feed yet (waiting for SSE or logs)";
  const srcClass =
    state.progressSource === "sse"
      ? styles.srcSse
      : state.progressSource === "logs"
        ? styles.srcLogs
        : styles.srcNone;

  return (
    <div className={styles.boot}>
      <div className={styles.header}>
        <span className={styles.title}>
          {readyWaiting ? "ENGINE READY" : "ENGINE BOOT"}
        </span>
        <span
          className={`${styles.src} ${srcClass}`}
          title={srcTitle}
        >
          SRC {srcLabel}
        </span>
        <span className={styles.timer} title="Time since load started">
          {formatTimer(state.elapsedSec)}
        </span>
        <span className={styles.ident}>
          {alias.toUpperCase()} :{port}
        </span>
      </div>

      <div className={styles.body}>
        <BootDataStream active={!readyWaiting} hot={!readyWaiting && state.diskReadMibPerS >= 4096} />
        <DiskIoHero mibPerS={readyWaiting ? 0 : state.diskReadMibPerS} readyWaiting={readyWaiting} />
        {onStop ? (
          <FusionStopButton
            label={stopPending ? "STOPPING…" : readyWaiting ? "STOP" : "STOP LOADING"}
            onClick={onStop}
            disabled={stopPending}
            title="Abort this model load and stop the engine slot"
            className={styles.stopBtn}
          />
        ) : null}
      </div>

      <BootPhaseLadder phase={effectivePhase} loadProgress01={effectiveProgress01} />

      <div className={styles.footer}>
        <div className={styles.meta}>
          <div className={styles.metaCell}>
            <span className={styles.metaLab}>LAYER</span>
            <span className={styles.metaVal}>{layerLabel}</span>
            {layerPct != null && (
              <span className={styles.metaUnit}>{layerPct}%</span>
            )}
          </div>
          <div className={styles.metaCell}>
            <span className={styles.metaLab}>LOAD</span>
            <span className={styles.metaVal}>
              {effectiveProgress01 >= 0
                ? `${Math.round(effectiveProgress01 * 100)}%`
                : "—"}
            </span>
            {!readyWaiting && state.loadStage ? (
              <span className={styles.metaUnit} title={state.loadStage}>
                {state.loadStage.replace(/_/g, " ").slice(0, 14)}
              </span>
            ) : null}
          </div>
          <div className={styles.metaCell}>
            <span className={styles.metaLab}>PHASE</span>
            <span className={styles.metaVal}>{LOAD_PHASE_LABELS[effectivePhase]}</span>
          </div>
          <div className={styles.metaCell}>
            <span className={styles.metaLab}>ELAPSED</span>
            <span className={styles.metaVal}>{state.elapsedSec}s</span>
          </div>
        </div>
      </div>
    </div>
  );
}
