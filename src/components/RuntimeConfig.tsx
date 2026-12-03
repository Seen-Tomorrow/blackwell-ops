import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { gpuTierIntervalsMs } from "../context/TelemetryContext";
import {
  TELEMETRY_POLL,
  clampTelemetryPollMs,
  loadPcieThroughputEnabled,
  loadTelemetryPollIntervals,
  savePcieThroughputEnabled,
  saveTelemetryPollMs,
  type TelemetryPollSource,
} from "../lib/storage";
import ConfigTabShell, { configShellStyles } from "./ConfigTabShell";

const MONITOR_ROWS: Array<{ source: TelemetryPollSource; label: string }> = [
  { source: "gpu", label: "GPU" },
  { source: "cpu", label: "CPU" },
  { source: "ram", label: "RAM" },
];

const ENGINE_ROWS: Array<{ source: TelemetryPollSource; label: string }> = [
  { source: "fusion", label: "FUSION" },
  { source: "disk", label: "DISK I/O" },
];

const POLL_ROWS = [...MONITOR_ROWS, ...ENGINE_ROWS];

type RuntimeSettingsStatus = {
  session_log: boolean;
  session_log_active: boolean;
  session_log_env: boolean | null;
  session_dir: string | null;
  cpu_affinity: string;
};

function Chip({
  active,
  disabled,
  label,
  onClick,
}: {
  active: boolean;
  disabled?: boolean;
  label: string;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      disabled={disabled}
      onClick={onClick}
      className={`type-label font-mono px-2 py-0.5 rounded-sm border ${
        active ? "value-chip-active" : "value-chip"
      } disabled:opacity-40`}
    >
      {label}
    </button>
  );
}

export default function RuntimeConfig() {
  const [status, setStatus] = useState<RuntimeSettingsStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  // Telemetry cadences — persisted, and TelemetryContext re-arms on the storage notify.
  const [pollMs, setPollMs] = useState(loadTelemetryPollIntervals);
  const [pcieOn, setPcieOn] = useState(loadPcieThroughputEnabled);

  const setPoll = (source: TelemetryPollSource, ms: number) => {
    saveTelemetryPollMs(source, ms);
    setPollMs((prev) => ({ ...prev, [source]: clampTelemetryPollMs(source, ms) }));
  };

  const setPcie = (on: boolean) => {
    setPcieOn(on);
    savePcieThroughputEnabled(on);
  };

  const resetPoll = () => {
    for (const { source } of POLL_ROWS) {
      saveTelemetryPollMs(source, TELEMETRY_POLL[source].defaultMs);
    }
    savePcieThroughputEnabled(true);
    setPollMs(loadTelemetryPollIntervals());
    setPcieOn(true);
  };

  const gpuTiers = gpuTierIntervalsMs(pollMs.gpu);

  const renderPollRow = ({ source, label }: { source: TelemetryPollSource; label: string }) => {
    const spec = TELEMETRY_POLL[source];
    const ms = pollMs[source];
    const title =
      source === "fusion"
        ? `FUSION tick — ${ms} ms (a poll-path engine gets ~${Math.round(1000 / ms)} /slots requests/s)`
        : source === "disk"
          ? `DISK I/O PDH sampler — ${ms} ms, active only while a model is booting`
          : `${label} polling — ${ms} ms`;
    return (
      <label key={source} className="cfg-poll-row" title={title}>
        <span className="cfg-poll-row__label">{label}</span>
        <input
          type="range"
          className="cfg-poll-slider"
          min={spec.minMs}
          max={spec.maxMs}
          step={spec.stepMs}
          value={ms}
          onChange={(e) => setPoll(source, Number(e.target.value))}
          aria-label={`${label} polling interval`}
        />
        <span className="cfg-poll-row__value">
          {ms} ms
          <span className="cfg-poll-row__hz"> · {(1000 / ms).toFixed(1)} Hz</span>
        </span>
      </label>
    );
  };

  const load = useCallback(async () => {
    try {
      setError(null);
      const next = await invoke<RuntimeSettingsStatus>("get_runtime_settings");
      setStatus(next);
    } catch (e) {
      setError(typeof e === "string" ? e : String(e));
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  const save = async (patch: { session_log?: boolean; cpu_affinity?: string }) => {
    if (!status) return;
    setBusy(true);
    setError(null);
    try {
      const next = await invoke<RuntimeSettingsStatus>("set_runtime_settings", {
        sessionLog: patch.session_log ?? status.session_log,
        cpuAffinity: patch.cpu_affinity ?? status.cpu_affinity,
      });
      setStatus(next);
    } catch (e) {
      setError(typeof e === "string" ? e : String(e));
    } finally {
      setBusy(false);
    }
  };

  if (!status) {
    return (
      <div className="flex-1 flex items-center justify-center">
        <span className="type-body font-mono cfg-mut animate-pulse">LOADING RUNTIME…</span>
      </div>
    );
  }

  const envLocked = status.session_log_env != null;
  const affinityMode = status.cpu_affinity;
  const sessionLogOn = (status.session_log && !envLocked) || status.session_log_env === true;
  const affinityLabel =
    affinityMode === "auto" ? "PIN 8T" : affinityMode === "vcache16" ? "PIN 16T" : "OFF";

  return (
    <ConfigTabShell
      kicker="RUNTIME"
      left={
        <>
          <div className={configShellStyles.pills}>
            <span className={`${configShellStyles.pill} ${sessionLogOn ? configShellStyles.pillOk : ""}`}>
              SESSION LOG {sessionLogOn ? "ON" : "OFF"}
            </span>
            <span className={`${configShellStyles.pill} ${affinityMode !== "off" ? configShellStyles.pillOk : ""}`}>
              AFFINITY {affinityLabel}
            </span>
            <span className={`${configShellStyles.pill} ${pcieOn ? configShellStyles.pillOk : ""}`}>
              PCIE {pcieOn ? "ON" : "OFF"}
            </span>
          </div>
          <span className={configShellStyles.hint}>
            Host process policy, not a model parameters. Session log writes under config/logs/sessions.
          </span>
        </>
      }
      banner={
        error ? (
          <div className={`${configShellStyles.banner} ${configShellStyles.bannerError}`}>
            {error}
          </div>
        ) : null
      }
    >
      <div className="space-y-3">
        <div className="theme-surface-row rounded-sm p-3 flex flex-col gap-2">
          <div className="flex items-start justify-between gap-3">
            <div className="min-w-0">
              <p className="type-body font-mono theme-accent-text tracking-wider">SESSION LOG</p>
              <p className="type-tiny font-mono cfg-mut mt-0.5 leading-relaxed">
                Engine stderr, stdout, and launch.cmd. On by default. BLACKWELL_SESSION_LOG=0/1
                overrides this switch.
              </p>
            </div>
            <div className="flex gap-1 flex-shrink-0">
              <Chip
                label="ON"
                active={status.session_log && !envLocked || status.session_log_env === true}
                disabled={busy || envLocked}
                onClick={() => void save({ session_log: true })}
              />
              <Chip
                label="OFF"
                active={!status.session_log && !envLocked || status.session_log_env === false}
                disabled={busy || envLocked}
                onClick={() => void save({ session_log: false })}
              />
            </div>
          </div>
          <p className="type-tiny font-mono cfg-mut--a70">
            {envLocked
              ? `Env lock: BLACKWELL_SESSION_LOG=${status.session_log_env ? "1" : "0"} — switch ignored.`
              : status.session_log_active
                ? "Capturing this session."
                : "Capture paused. New lines are not written until you turn it back on."}
            {status.session_dir ? ` ${status.session_dir}` : ""}
          </p>
        </div>

        <div className="theme-surface-row rounded-sm p-3 flex flex-col gap-2">
          <div className="flex items-start justify-between gap-3">
            <div className="min-w-0">
              <p className="type-body font-mono theme-accent-text tracking-wider">CPU AFFINITY</p>
              <p className="type-tiny font-mono cfg-mut mt-0.5 leading-relaxed">
                PIN 8T pins the high half of the V-Cache CCD (ff00 on 9950X3D, --threads 8).
                PIN 16T pins the full V-Cache CCD (ffff on 9950X3D, --threads 16). Both apply
                decode + batch masks and OS process affinity. OFF leaves llama on all cores. This boosts generation speed for aplicable CPUs.
              </p>
            </div>
            <div className="flex gap-1 flex-shrink-0">
              <Chip
                label="PIN 8T"
                active={affinityMode === "auto"}
                disabled={busy}
                onClick={() => void save({ cpu_affinity: "auto" })}
              />
              <Chip
                label="PIN 16T"
                active={affinityMode === "vcache16"}
                disabled={busy}
                onClick={() => void save({ cpu_affinity: "vcache16" })}
              />
              <Chip
                label="OFF"
                active={affinityMode === "off"}
                disabled={busy}
                onClick={() => void save({ cpu_affinity: "off" })}
              />
            </div>
          </div>
          <p className="type-tiny font-mono cfg-mut--a70">
            Engine needs restart (model reload) for this to take effect.
          </p>
        </div>

        <div className="theme-surface-row rounded-sm p-3 flex flex-col gap-2">
          <div className="flex items-start justify-between gap-3">
            <div className="min-w-0">
              <p className="type-body font-mono theme-accent-text tracking-wider">
                TELEMETRY POLLING
              </p>
              <p className="type-tiny font-mono cfg-mut mt-0.5 leading-relaxed">
                Refresh cadence for the hardware monitor (GPU / CPU / RAM) and the app-wide engine
                ticks (FUSION drives /slots polling and the fusion meters, DISK I/O is the PDH
                sampler). Lower is fresher and costs more CPU/GPU — 250 ms is 4 Hz, 100 ms is
                10 Hz.
              </p>
            </div>
            <div className="flex gap-1 flex-shrink-0">
              <Chip label="DEFAULT" active={false} onClick={resetPoll} />
            </div>
          </div>
          <div className="cfg-poll-rows flex flex-col gap-1.5">
            {MONITOR_ROWS.map(renderPollRow)}
            <div className="cfg-poll-row cfg-poll-row--toggle">
              <span className="cfg-poll-row__label">PCIE</span>
              <span
                className="cfg-poll-row__note"
                title="nvmlDeviceGetPcieThroughput costs ~32 ms per call per card. One card refreshes per scan, cached 1 s; OFF reads no link counters at all."
              >
                Link counters ~32 ms/card — one card per scan, 1 s cache
              </span>
              <div className="flex items-center gap-1 flex-shrink-0">
                <Chip label="ON" active={pcieOn} onClick={() => setPcie(true)} />
                <Chip label="OFF" active={!pcieOn} onClick={() => setPcie(false)} />
              </div>
            </div>
            <div className="cfg-poll-divider" aria-hidden="true" />
            {ENGINE_ROWS.map(renderPollRow)}
          </div>
          <p className="type-tiny font-mono cfg-mut--a70">
            GPU background {gpuTiers.normal} ms · idle {gpuTiers.idle} ms. FUSION is the shared
            engine tick (/slots poll + fusion meters). DISK I/O only samples while a model boots —
            the sampler stops itself when idle. All changes apply immediately.
          </p>
        </div>

        <div className="theme-surface-row rounded-sm p-3 flex flex-col gap-2">
          <p className="type-body font-mono theme-accent-text tracking-wider">
            ENGINE LOAD INVENTORY
          </p>
          <p className="type-tiny font-mono cfg-mut mt-0.5 leading-relaxed">
            ....In maintanace...
          </p>
        </div>
      </div>
    </ConfigTabShell>
  );
}
