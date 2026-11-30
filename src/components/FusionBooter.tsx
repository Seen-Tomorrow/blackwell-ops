import type { GpuInfo } from "../lib/types";
import { useFusionBooterState, phaseIndex } from "../hooks/useFusionBooterState";
import {
  LOAD_PHASE_LABELS,
  LOAD_PHASE_ORDER,
  type LoadPhaseId,
} from "../lib/fusionLoadParser";
import FusionStopButton from "./FusionStopButton";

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
  return (
    <svg
      className={`fusion-boot-stream${active ? " is-flowing" : ""}${hot ? " is-hot" : ""}`}
      viewBox="0 0 800 90"
      preserveAspectRatio="none"
      aria-hidden
    >
      <defs>
        <linearGradient id="fusion-boot-fade" x1="0" y1="0" x2="1" y2="0">
          <stop offset="0%" stopColor="currentColor" stopOpacity="0" />
          <stop offset="14%" stopColor="currentColor" stopOpacity="1" />
          <stop offset="86%" stopColor="currentColor" stopOpacity="1" />
          <stop offset="100%" stopColor="currentColor" stopOpacity="0" />
        </linearGradient>
        <mask id="fusion-boot-edge-mask">
          <rect x="0" y="0" width="800" height="90" fill="url(#fusion-boot-fade)" />
        </mask>
      </defs>
      <g mask="url(#fusion-boot-edge-mask)">
        <line x1="0" y1="15" x2="800" y2="15" className="fusion-boot-stream__rail" />
        <line x1="0" y1="30" x2="800" y2="30" className="fusion-boot-stream__rail" />
        <line x1="0" y1="45" x2="800" y2="45" className="fusion-boot-stream__rail fusion-boot-stream__rail--core" />
        <line x1="0" y1="60" x2="800" y2="60" className="fusion-boot-stream__rail" />
        <line x1="0" y1="75" x2="800" y2="75" className="fusion-boot-stream__rail" />

        <line x1="0" y1="15" x2="800" y2="15" className="fusion-boot-stream__pulse fusion-boot-stream__pulse--1" />
        <line x1="0" y1="30" x2="800" y2="30" className="fusion-boot-stream__pulse fusion-boot-stream__pulse--2" />
        <line x1="0" y1="45" x2="800" y2="45" className="fusion-boot-stream__pulse fusion-boot-stream__pulse--3" />
        <line x1="0" y1="60" x2="800" y2="60" className="fusion-boot-stream__pulse fusion-boot-stream__pulse--4" />
        <line x1="0" y1="75" x2="800" y2="75" className="fusion-boot-stream__pulse fusion-boot-stream__pulse--5" />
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
      className={`fusion-boot-disk fusion-disk-hero${
        readyWaiting ? " is-ready" : hot ? " is-hot" : warm ? " is-warm" : " is-idle"
      }`}
      aria-label={
        readyWaiting
          ? "Engine ready, waiting for pair"
          : `NVMe read ${value} mebibytes per second`
      }
    >
      <span className="fusion-boot-disk__corner fusion-boot-disk__corner--tl" aria-hidden />
      <span className="fusion-boot-disk__corner fusion-boot-disk__corner--tr" aria-hidden />
      <span className="fusion-boot-disk__corner fusion-boot-disk__corner--bl" aria-hidden />
      <span className="fusion-boot-disk__corner fusion-boot-disk__corner--br" aria-hidden />

      <div className="fusion-boot-disk__head">
        <span className="fusion-boot-disk__dot" aria-hidden />
        <span className="fusion-boot-disk__lab">
          {readyWaiting ? "ENGINE READY" : "NVMe DMA READ"}
        </span>
      </div>

      {readyWaiting ? (
        <span className="fusion-boot-disk__ready-text">WAITING FOR PAIR</span>
      ) : (
        <div className="fusion-boot-disk__readout">
          <span className="fusion-boot-disk__value fusion-disk-hero__value fusion-instrument__value">
            {value}
          </span>
          <span className="fusion-boot-disk__unit">MiB/s</span>
        </div>
      )}

      <div className="fusion-boot-disk__meter" aria-hidden>
        <div
          className="fusion-boot-disk__meter-fill"
          style={{ width: `${Math.max(readyWaiting ? 100 : warm || hot ? 4 : 0, meterPct)}%` }}
        />
      </div>
    </div>
  );
}

function PhaseLadder({
  phase,
  loadProgress01,
}: {
  phase: LoadPhaseId;
  loadProgress01: number;
}) {
  const current = phaseIndex(phase);
  const hasPct = loadProgress01 >= 0;
  const fillPct = hasPct ? Math.min(100, Math.round(loadProgress01 * 100)) : null;
  return (
    <div className="fusion-boot-phase" aria-label="Load phase">
      <div className="fusion-boot-phase__steps" role="list">
        {LOAD_PHASE_ORDER.map((id, i) => {
          const done = i < current;
          const active = i === current;
          const state = done ? "is-done" : active ? "is-active" : "is-todo";
          return (
            <div key={id} className={`fusion-boot-phase__step ${state}`} role="listitem">
              <div className="fusion-boot-phase__bar" />
              <span className="fusion-boot-phase__lab">{LOAD_PHASE_LABELS[id]}</span>
            </div>
          );
        })}
      </div>
      <div
        className={`fusion-boot-phase__progress${fillPct == null ? " is-pending" : ""}`}
        aria-label={fillPct != null ? `Load progress ${fillPct} percent` : "Load progress pending"}
      >
        <div className="fusion-boot-phase__progress-track">
          <div
            className="fusion-boot-phase__progress-fill"
            style={{ width: fillPct != null ? `${Math.max(2, fillPct)}%` : "0%" }}
          />
        </div>
        <span className="fusion-boot-phase__progress-val">
          {fillPct != null ? `${fillPct}%` : "—"}
        </span>
      </div>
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
      <div className="fusion-boot fusion-boot--failed">
        <div className="fusion-boot__header">
          <span className="fusion-boot__title fusion-boot__title--fail">LOAD FAILED</span>
          <span className="fusion-boot__ident">
            {alias.toUpperCase()} :{port}
          </span>
        </div>
        <div className="fusion-boot-fail">
          <p className="fusion-boot-fail__reason">{state.loadErrorReason}</p>
          <p className="fusion-boot-fail__hint">Check engine logs · adjust CTX / layers / VRAM</p>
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

  return (
    <div
      className={`fusion-boot${
        state.progressSource === "sse"
          ? " fusion-boot--src-sse"
          : state.progressSource === "logs"
            ? " fusion-boot--src-logs"
            : ""
      }`}
    >
      <div className="fusion-boot__header">
        <span className="fusion-boot__title">
          {readyWaiting ? "ENGINE READY" : "ENGINE BOOT"}
        </span>
        <span
          className={`fusion-boot__src fusion-boot__src--${state.progressSource}`}
          title={srcTitle}
        >
          SRC {srcLabel}
        </span>
        <span className="fusion-boot__timer" title="Time since load started">
          {formatTimer(state.elapsedSec)}
        </span>
        <span className="fusion-boot__ident">
          {alias.toUpperCase()} :{port}
        </span>
      </div>

      <div className="fusion-boot__body">
        <BootDataStream active={!readyWaiting} hot={!readyWaiting && state.diskReadMibPerS >= 4096} />
        <DiskIoHero mibPerS={readyWaiting ? 0 : state.diskReadMibPerS} readyWaiting={readyWaiting} />
        {onStop ? (
          <FusionStopButton
            label={stopPending ? "STOPPING…" : readyWaiting ? "STOP" : "STOP LOADING"}
            onClick={onStop}
            disabled={stopPending}
            title="Abort this model load and stop the engine slot"
            className="fusion-boot__stop"
          />
        ) : null}
      </div>

      <PhaseLadder phase={effectivePhase} loadProgress01={effectiveProgress01} />

      <div className="fusion-boot__footer">
        <div className="fusion-boot-meta">
          <div className="fusion-boot-meta__cell">
            <span className="fusion-boot-meta__lab">LAYER</span>
            <span className="fusion-boot-meta__val">{layerLabel}</span>
            {layerPct != null && (
              <span className="fusion-boot-meta__unit">{layerPct}%</span>
            )}
          </div>
          <div className="fusion-boot-meta__cell">
            <span className="fusion-boot-meta__lab">LOAD</span>
            <span className="fusion-boot-meta__val">
              {effectiveProgress01 >= 0
                ? `${Math.round(effectiveProgress01 * 100)}%`
                : "—"}
            </span>
            {!readyWaiting && state.loadStage ? (
              <span className="fusion-boot-meta__unit" title={state.loadStage}>
                {state.loadStage.replace(/_/g, " ").slice(0, 14)}
              </span>
            ) : null}
          </div>
          <div className="fusion-boot-meta__cell">
            <span className="fusion-boot-meta__lab">PHASE</span>
            <span className="fusion-boot-meta__val">{LOAD_PHASE_LABELS[effectivePhase]}</span>
          </div>
          <div className="fusion-boot-meta__cell">
            <span className="fusion-boot-meta__lab">ELAPSED</span>
            <span className="fusion-boot-meta__val">{state.elapsedSec}s</span>
          </div>
        </div>
      </div>
    </div>
  );
}
