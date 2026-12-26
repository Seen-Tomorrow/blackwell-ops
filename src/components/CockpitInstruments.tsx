/**
 * TASK — one task preset switch plus the resolved sampler badges.
 *
 * The same CHAT / CODING / LONG-DOC / BATCH names are used by AUTOPILOT and by
 * the ASSISTED cockpit. The preset switch reuses the AUTOPILOT rail segment
 * (primary scale); CUSTOM opens the exact-value drawer, and editing any value
 * flips the derived task to CUSTOM automatically.
 *
 * CockpitInstruments is the one authoritative layout for the Assisted
 * instrument row: BATCH//UBATCH left, TASK right, TWEAKS collapsed underneath.
 */

import { useEffect, useRef, useState } from "react";
import type { ModelMetadata, UserEditedTemplateParam } from "../lib/types";
import {
  formatParamValue,
  sameParamValue,
  samplerDefs,
  samplerFingerprint,
  visibleParamValuesOf,
  type ParamValue,
} from "../lib/engineSurfaces";
import {
  detectSamplerTask,
  FULL_AUTO_WORKLOADS,
  type FullAutoWorkload,
} from "../lib/fullAutoGoals";
import BatchRangeSlider from "./BatchRangeSlider";
import SegmentSwitch from "./SegmentSwitch";
import TweaksPanel from "./TweaksPanel";

interface SamplerTaskProps {
  defs: UserEditedTemplateParam[];
  config: Record<string, unknown>;
  onChange: (key: string, value: string | number) => void;
  onTask: (task: FullAutoWorkload) => void;
  /** Sampler the model header recommends (`general.sampling.*`); null = none published. */
  modelSampler?: Record<string, number> | null;
  onModelDefaults?: () => void;
  /** Current slot count — the penalty warning only matters at high concurrency. */
  parallel?: number;
}

const BASE_TASK_OPTIONS = FULL_AUTO_WORKLOADS.map((task) => ({
  id: task.id as string,
  label: task.label,
  title: task.note,
}));

/** TASK chips, plus M DEFAULTS when the model header publishes sampler values. */
function taskOptionsWith(modelSampler: Record<string, number> | null) {
  const modelChip = modelSampler
    ? [
        {
          id: "model",
          label: "M DEFAULTS",
          title: `From the model header — ${Object.entries(modelSampler)
            .map(([key, value]) => `${key} ${value}`)
            .join(" · ")}`,
        },
      ]
    : [];
  return [
    ...BASE_TASK_OPTIONS,
    ...modelChip,
    { id: "custom", label: "CUSTOM", title: "Custom sampler values" },
  ];
}

const PENALTY_WARNING =
  "Presence / repeat penalty forces a full-vocab CPU scan. At high slot counts this can roughly halve TG throughput.";

/** How long the resolved sampler values stay visible after a TASK pick. */
const TASK_PREVIEW_MS = 3000;

/** Cache RAM is shown in GiB (MiB → 8G / 16G / 32G) to stay compact. */
function formatCacheRam(value: ParamValue): string {
  const n = Number(value);
  if (!Number.isFinite(n) || n <= 0) return String(value).toUpperCase();
  return n >= 1024 ? `${Math.round(n / 1024)}G` : `${n}M`;
}

/** Disk prompt cache size (off / -1 = MAX / MiB → 16G / 32G / 64G). */
function formatCacheDisk(value: ParamValue): string {
  const s = String(value).trim().toLowerCase();
  if (s === "off" || s === "0") return "OFF";
  if (s === "-1") return "MAX";
  return formatCacheRam(value);
}

function SamplerTask({
  defs,
  config,
  onChange,
  onTask,
  modelSampler = null,
  onModelDefaults,
  parallel,
}: SamplerTaskProps) {
  const [open, setOpen] = useState(false);
  /** Resolved-value bubbles are a transient preview, not permanent chrome. */
  const [preview, setPreview] = useState(false);
  const previewTimer = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (previewTimer.current != null) window.clearTimeout(previewTimer.current);
    };
  }, []);

  const sampler = samplerDefs(defs);
  if (sampler.length === 0) return null;

  const parallelSlots = parallel ?? (Number(config.parallel ?? 1) || 1);
  const modelActive =
    modelSampler != null &&
    Object.keys(modelSampler).length > 0 &&
    Object.entries(modelSampler).every(([key, value]) =>
      sameParamValue(config[key], value),
    );
  const active = modelActive ? "model" : detectSamplerTask(config);
  const fingerprint = samplerFingerprint(sampler, config);
  const presence = Number(config.presence_penalty ?? 0);
  const repeat = Number(config.repeat_penalty ?? 1);
  const frequency = Number(config.frequency_penalty ?? 0);
  const penaltyAtLoad = (presence > 0 || repeat !== 1 || frequency > 0) && parallelSlots >= 8;

  /** Any task pick re-flashes the resolved values — including re-picking the
   *  already-selected task, which is the "show me what this writes" gesture. */
  const flashPreview = () => {
    if (previewTimer.current != null) window.clearTimeout(previewTimer.current);
    setPreview(true);
    previewTimer.current = window.setTimeout(() => {
      previewTimer.current = null;
      setPreview(false);
    }, TASK_PREVIEW_MS);
  };

  const select = (id: string) => {
    if (id === "custom") {
      setOpen((prev) => !prev);
      return;
    }
    if (id === "model") {
      flashPreview();
      onModelDefaults?.();
      setOpen(false);
      return;
    }
    const task = FULL_AUTO_WORKLOADS.find((item) => item.id === id);
    if (task) {
      flashPreview();
      onTask(task.id);
      setOpen(false);
    }
  };

  return (
    <div className="cockpit-instrument cockpit-instrument--task">
      <div className="cockpit-instrument__task-row">
        <span className="cockpit-instrument__label">TASK</span>
        <SegmentSwitch
          ariaLabel="Task sampler preset"
          options={taskOptionsWith(modelSampler)}
          selectedId={open ? "custom" : active}
          onSelect={select}
          size="compact"
          tone="accent"
          className="segment-switch--gpu-bezel cockpit-instrument-segment cockpit-task-segment"
        />
        {penaltyAtLoad ? (
          <span className="cockpit-instrument__warn" title={PENALTY_WARNING}>
            PENALTY CPU
          </span>
        ) : null}
      </div>
      <span
        className={`cockpit-instrument__finger preview-fade${
          preview ? " preview-fade--on" : ""
        }`}
        aria-label="Resolved sampler values"
        aria-hidden={!preview}
      >
        {fingerprint.map((item) => (
          <span
            key={item.key}
            className={`cockpit-instrument__finger-item${
              item.tuned ? " cockpit-instrument__finger-item--tuned" : ""
            }`}
            title={item.key}
          >
            <span className="cockpit-instrument__finger-key">{item.label}</span>
            {item.value}
          </span>
        ))}
      </span>
      {open ? (
        <div className="cockpit-instrument__drawer">
          {sampler.map((def) => {
            const values = visibleParamValuesOf(def);
            const current = config[def.key];
            const recommended = FULL_AUTO_WORKLOADS
              .map((task) => (task.sampler as Record<string, ParamValue>)[def.key])
              .filter((value): value is ParamValue => value !== undefined);
            const extra =
              current !== undefined && !values.some((value) => sameParamValue(current, value))
                ? [current as ParamValue]
                : [];
            const allValues: ParamValue[] = [];
            for (const value of [...values, ...recommended, ...extra]) {
              if (!allValues.some((existing) => sameParamValue(existing, value))) {
                allValues.push(value);
              }
            }
            if (allValues.length > 1 && allValues.every((v) => Number.isFinite(Number(v)))) {
              allValues.sort((a, b) => Number(a) - Number(b));
            }
            return (
              <div key={def.key} className="cockpit-instrument__drawer-row">
                <span className="cockpit-instrument__drawer-label" title={def.label}>
                  {def.label}
                </span>
                <div className="cockpit-instrument__values">
                  {allValues.map((value) => {
                    const selected = sameParamValue(current, value);
                    return (
                      <button
                        key={`${def.key}-${String(value)}`}
                        type="button"
                        className={`cockpit-instrument__value${
                          selected ? " cockpit-instrument__value--active" : ""
                        }`}
                        onClick={() => onChange(def.key, value)}
                      >
                        {formatParamValue(value)}
                      </button>
                    );
                  })}
                </div>
              </div>
            );
          })}
        </div>
      ) : null}
    </div>
  );
}

interface CockpitInstrumentsProps {
  defs: UserEditedTemplateParam[];
  config: Record<string, unknown>;
  onChange: (key: string, value: string | number) => void;
  onTask: (task: FullAutoWorkload) => void;
  /** Sampler the model header recommends (`general.sampling.*`); null = none published. */
  modelSampler?: Record<string, number> | null;
  onModelDefaults?: () => void;
  /** No cockpit surface (custom provider) — own the outer face too. */
  standalone?: boolean;
  /** Cockpit renders the batch slider in its own grid cell; standalone keeps it here. */
  showBatch?: boolean;
  /** Selected model path — the expert calibration launches it. */
  modelPath?: string | null;
  /** Expert knobs are only meaningful for a MoE model. */
  modelIsMoe?: boolean;
  modelMeta?: ModelMetadata | null;
  providerId?: string;
}

/**
 * PROMPT CACHE — its own compartment in the instrument row. The TASK presets write
 * `cache_ram`, but the control belongs next to them, not inside the TASK chip line.
 */
function PromptCache({
  defs,
  config,
  onChange,
}: {
  defs: UserEditedTemplateParam[];
  config: Record<string, unknown>;
  onChange: (key: string, value: string | number) => void;
}) {
  const cacheDef = defs.find((def) => def.key === "cache_ram");
  const cacheValues =
    cacheDef && !cacheDef.hidden && !cacheDef.userHidden
      ? visibleParamValuesOf(cacheDef)
      : [];
  const diskDef = defs.find((def) => def.key === "cache_disk");
  const diskValues =
    diskDef && !diskDef.hidden && !diskDef.userHidden
      ? visibleParamValuesOf(diskDef)
      : [];
  if (cacheValues.length === 0 && diskValues.length === 0) return null;

  const cacheCurrent =
    String(config.cache_ram ?? "").trim() !== ""
      ? String(config.cache_ram)
      : String(cacheValues[0] ?? "");
  const cacheOptions = cacheValues.map(String);
  if (cacheCurrent && !cacheOptions.includes(cacheCurrent)) {
    cacheOptions.push(cacheCurrent);
  }

  const diskCurrent =
    String(config.cache_disk ?? "").trim() !== ""
      ? String(config.cache_disk)
      : String(diskDef?.defaultValue ?? diskValues[0] ?? "off");
  const diskOptions = diskValues.map(String);
  if (diskCurrent && !diskOptions.includes(diskCurrent)) {
    diskOptions.push(diskCurrent);
  }
  const ramDisabled = Number(cacheCurrent) === 0;

  return (
    <div className="cockpit-instrument cockpit-instrument--cache">
      {cacheValues.length > 0 ? (
        <div className="cockpit-instrument__pair">
          <span className="cockpit-instrument__label">PROMPT CACHE</span>
          <SegmentSwitch
            ariaLabel="Prompt cache"
            options={cacheOptions.map((value) => ({
              id: value,
              label: formatCacheRam(value),
            }))}
            selectedId={cacheCurrent}
            onSelect={(id) => {
              const picked = cacheValues.find((value) => String(value) === id);
              onChange("cache_ram", picked ?? id);
            }}
            size="compact"
            tone="accent"
            className="segment-switch--gpu-bezel cockpit-instrument-segment cockpit-cache-segment"
          />
        </div>
      ) : null}
      {diskValues.length > 0 ? (
        <div className="cockpit-instrument__pair">
          <span
            className="cockpit-instrument__label"
            title={
              ramDisabled
                ? "Disk prompt cache requires RAM prompt cache > 0"
                : "Persist evicted RAM prompt cache entries to disk across restarts (--cache-disk)"
            }
          >
            DISK
          </span>
          <SegmentSwitch
            ariaLabel="Disk prompt cache"
            options={diskOptions.map((value) => ({
              id: value,
              label: formatCacheDisk(value),
            }))}
            selectedId={ramDisabled ? "off" : diskCurrent}
            onSelect={(id) => {
              if (ramDisabled) return;
              const picked = diskValues.find((value) => String(value) === id);
              onChange("cache_disk", picked ?? id);
            }}
            disabled={ramDisabled}
            size="compact"
            tone="accent"
            className="segment-switch--gpu-bezel cockpit-instrument-segment cockpit-cache-segment"
          />
        </div>
      ) : null}
    </div>
  );
}

/**
 * Instrument row for the ASSISTED cockpit (and the standalone fallback).
 *
 * Cockpit (no BATCH — it lives in the grid): one continuous full-width block split into
 * three compartments — TASK | PROMPT CACHE | TWEAKS. Standalone keeps BATCH and stacks
 * TASK / PROMPT CACHE / TWEAKS beside it.
 */
export function CockpitInstruments({
  defs,
  config,
  onChange,
  onTask,
  modelSampler = null,
  onModelDefaults,
  standalone = false,
  showBatch = true,
  modelPath = null,
  modelIsMoe = false,
  modelMeta = null,
  providerId = "",
}: CockpitInstrumentsProps) {
  const [tweaksOpen, setTweaksOpen] = useState(false);

  return (
    <div
      className={`cockpit-instruments${
        standalone ? " cockpit-instruments--standalone" : ""
      }${showBatch ? "" : " cockpit-instruments--row"}${
        tweaksOpen ? " cockpit-instruments--tweaks-open" : ""
      }`}
    >
      {showBatch ? <BatchRangeSlider defs={defs} config={config} onChange={onChange} /> : null}
      {/* TASK and PROMPT CACHE share one compartment and one line — the presets write
          cache_ram, so the two controls belong side by side, not in separate boxes. */}
      <div className="cockpit-instrument-group">
        <SamplerTask
          defs={defs}
          config={config}
          onChange={onChange}
          onTask={onTask}
          modelSampler={modelSampler}
          onModelDefaults={onModelDefaults}
        />
        <PromptCache defs={defs} config={config} onChange={onChange} />
      </div>
      <TweaksPanel
        defs={defs}
        config={config}
        onChange={onChange}
        modelIsMoe={modelIsMoe}
        modelMeta={modelMeta}
        open={tweaksOpen}
        onOpenChange={setTweaksOpen}
      />
    </div>
  );
}
