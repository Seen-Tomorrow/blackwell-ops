import { useState } from "react";
import { createPortal } from "react-dom";
import type { GpuControlDeviceInfo, GpuControlOcMode, GpuControlSharedPreset } from "../lib/types";
import styles from "./GpuOverclockPanel.module.css";

interface GpuOverclockPanelProps {
  ocMode: GpuControlOcMode;
  syncGroupCount: number;
  syncGroupName: string;
  selectedGpuIndex: number;
  sliderDevice: GpuControlDeviceInfo | null;
  activePreset: GpuControlSharedPreset;
  busy: boolean;
  elevated: boolean | null;
  devicesCount: number;
  initialLoading: boolean;
  error: string | null;
  status: string | null;
  ocActive?: boolean;
  layout?: "page" | "rail";
  /** Initial expanded state; rail footer defaults to collapsed. */
  defaultExpanded?: boolean;
  onModeChange: (mode: GpuControlOcMode) => void;
  onPatchPreset: (patch: Partial<GpuControlSharedPreset>) => void;
  onApply: () => void | Promise<void>;
  onResetAll: () => void | Promise<void>;
  onResetGpu: () => void | Promise<void>;
  /** Hot-switch Windows driver model (nvidia-smi -dm). */
  onSetDriverModel?: (mode: "tcc" | "wddm") => void | Promise<void>;
  /** Notify parent when OC body expands (rail can free vertical space). */
  onExpandedChange?: (expanded: boolean) => void;
  /** When provided (overlay mode), clicking the header closes the overlay instead of collapsing it. */
  onClose?: () => void;
}

const modeBtn = `app-nav-tab ${styles.btnBase} ${styles.modeBtn}`;
const actionBtn = `app-nav-tab ${styles.btnBase} ${styles.actionBtn}`;
const railModeBtn = `app-nav-tab ${styles.btnBase} ${styles.railBtn} ${styles.railBtnMode}`;
const railActionBtn = `app-nav-tab ${styles.btnBase} ${styles.railBtn} ${styles.railBtnAction}`;

/** UI slider caps for clock offsets (Inspector accepts higher; these are our guardrails). */
const OC_CORE_OFFSET_MAX_MHZ = 300;
const OC_MEM_OFFSET_MAX_MHZ = 3000;

function sliderDefaultPct(min: number, max: number, mark: number): number {
  if (max <= min) return 0;
  const clamped = Math.min(max, Math.max(min, mark));
  return ((clamped - min) / (max - min)) * 100;
}

export default function GpuOverclockPanel({
  ocMode,
  syncGroupCount,
  syncGroupName,
  selectedGpuIndex,
  sliderDevice,
  activePreset,
  busy,
  elevated,
  devicesCount,
  initialLoading,
  error,
  status,
  ocActive = false,
  onModeChange,
  onPatchPreset,
  onApply,
  onResetAll,
  onResetGpu,
  onSetDriverModel,
  onExpandedChange,
  onClose,
  layout = "page",
  defaultExpanded = false,
}: GpuOverclockPanelProps) {
  const [expanded, setExpanded] = useState(defaultExpanded);
  const [tccConfirmOpen, setTccConfirmOpen] = useState(false);
  const rail = layout === "rail";

  const setExpandedAndNotify = (next: boolean | ((v: boolean) => boolean)) => {
    setExpanded((prev) => {
      const value = typeof next === "function" ? next(prev) : next;
      onExpandedChange?.(value);
      return value;
    });
  };

  const powerMin = sliderDevice ? Math.round(sliderDevice.powerMinW) : 0;
  const powerMax = sliderDevice ? Math.round(sliderDevice.powerMaxW) : 0;
  const powerDefault = sliderDevice ? Math.round(sliderDevice.powerDefaultW) : 0;

  const targetLabel =
    ocMode === "sync" && syncGroupCount > 0
      ? `${syncGroupCount}× ${syncGroupName}`
      : `GPU ${selectedGpuIndex}`;

  const driverModel = (sliderDevice?.driverModel ?? "").toUpperCase();
  const driverPending = (sliderDevice?.driverModelPending ?? "").toUpperCase();
  const driverKnown = driverModel === "TCC" || driverModel === "WDDM";
  const driverActive = driverPending || driverModel;
  const isTcc = driverModel === "TCC";
  const isWddm = driverModel === "WDDM";

  const feedback = error ?? (status && !error ? status : null);
  const feedbackTone = error
    ? styles.feedbackError
    : feedback
      ? styles.feedbackOk
      : styles.feedbackEmpty;

  const requestTcc = () => {
    if (!onSetDriverModel || busy || devicesCount === 0 || isTcc) return;
    setTccConfirmOpen(true);
  };

  const confirmTcc = () => {
    setTccConfirmOpen(false);
    void onSetDriverModel?.("tcc");
  };

  const requestWddm = () => {
    if (!onSetDriverModel || busy || devicesCount === 0 || isWddm) return;
    void onSetDriverModel("wddm");
  };

  const tccBtnClass = isTcc ? styles.btnTccActive : styles.btnTcc;
  const wddmBtnClass = isWddm ? styles.btnWddmActive : styles.btnWddm;

  const driverModelRow = onSetDriverModel ? (
    <div className={styles.driverModel}>
      <div className={styles.driverHead}>
        <span className={styles.driverLabel}>Driver model</span>
        <span
          className={styles.driverVal}
          title={
            driverPending && driverPending !== driverModel
              ? `current ${driverModel || "?"} · pending ${driverPending}`
              : driverModel || "N/A"
          }
        >
          {driverKnown ? (
            <>
              <span className={isTcc ? styles.driverTcc : styles.driverWddm}>
                {driverModel}
              </span>
              {driverPending && driverPending !== driverModel ? (
                <span className={styles.driverPending}> → {driverPending}</span>
              ) : null}
            </>
          ) : (
            <span className={styles.driverMuted}>{driverActive || "N/A"}</span>
          )}
        </span>
      </div>
      <div className={styles.driverGrid}>
        <button
          type="button"
          disabled={busy || devicesCount === 0 || isTcc}
          onClick={requestTcc}
          className={`${rail ? railModeBtn : modeBtn} ${tccBtnClass}`}
          title="switch to TCC mode (compute). Confirms before switch."
        >
          TCC
        </button>
        <button
          type="button"
          disabled={busy || devicesCount === 0 || isWddm}
          onClick={requestWddm}
          className={`${rail ? railModeBtn : modeBtn} ${wddmBtnClass}`}
          title="switch to WDDM mode (display)."
        >
          WDDM
        </button>
      </div>
      <p className={styles.driverHint}>
        Hot switch · UAC ·  stop engines first
      </p>
      <p> </p>
    </div>
  ) : null;

  const tccConfirmModal =
    tccConfirmOpen && typeof document !== "undefined"
      ? createPortal(
          <div
            className={styles.tccBackdrop}
            role="presentation"
            onMouseDown={(e) => {
              if (e.target === e.currentTarget && !busy) setTccConfirmOpen(false);
            }}
          >
            <div
              className={styles.tccModal}
              role="dialog"
              aria-modal="true"
              aria-labelledby="gpu-oc-tcc-title"
            >
              <h3 id="gpu-oc-tcc-title" className={styles.tccTitle}>
                Switch to TCC?
              </h3>
              <p className={styles.tccTarget}>{targetLabel}</p>
              <ul className={styles.tccList}>
                <li>
                  May not work on consumer GeForce cards — <strong>RTX PRO / datacenter verified</strong>.
                </li>
                <li>
                  Not for monitor-connected GPUs. Use <strong>iGPU or another WDDM dGPU</strong> for
                  display, before switching.
                </li>
                <li>
                  Under TCC the card leaves the WDDM world until switched back — no desktop /
                  Task Manager GPU view / gaming on that device.
                </li>
                <li>Hot switch needs admin (UAC). Topology will blink and rediscover.</li>
              </ul>
              <div className={styles.tccActions}>
                <button
                  type="button"
                  className={`${styles.tccBtn} ${styles.tccBtnNo}`}
                  disabled={busy}
                  onClick={() => setTccConfirmOpen(false)}
                >
                  NO
                </button>
                <button
                  type="button"
                  className={`${styles.tccBtn} ${styles.tccBtnYes}`}
                  disabled={busy}
                  onClick={confirmTcc}
                >
                  YES — TCC
                </button>
              </div>
            </div>
          </div>,
          document.body,
        )
      : null;

  return (
    <div className={`${styles.root}${rail ? ` ${styles.rail}` : ""}`}>
      <button
        type="button"
        onClick={() => (onClose ? onClose() : setExpandedAndNotify((v) => !v))}
        title={onClose ? "Close GPU overclock panel" : undefined}
        className={`${styles.header}${ocActive ? ` ${styles.headerActive}` : ""}`}
      >
        <span className={styles.headerTop}>
          <span className={styles.title}>
            OVERCLOCKING [at your own risk]
          </span>
          <span className={styles.toggle}>
            {onClose ? "×" : expanded ? "▴" : "▾"}
          </span>
        </span>
        <span className={`${styles.feedback} ${feedbackTone}`} aria-live="polite">
          {feedback ?? ""}
        </span>
      </button>

      {expanded && (
        <div className={rail ? styles.railBody : styles.pageBody}>
          {rail ? (
            <div className={styles.railStack}>
              <div className={`${styles.railBtnRow} ${styles.railBtnRowMode}`}>
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => onModeChange("sync")}
                  className={`${railModeBtn}${ocMode === "sync" ? " app-nav-tab-active" : ""}`}
                >
                  SYNC
                </button>
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => onModeChange("individual")}
                  className={`${railModeBtn}${ocMode === "individual" ? " app-nav-tab-active" : ""}`}
                >
                  PER GPU
                </button>
              </div>
              <p className={styles.railTarget} title={targetLabel}>
                {targetLabel}
              </p>

              {sliderDevice ? (
                <div className={styles.railSliders}>
                  <OcSlider
                    label="POWER"
                    value={activePreset.powerLimitW}
                    display={`${activePreset.powerLimitW}W`}
                    min={powerMin}
                    max={powerMax}
                    step={5}
                    disabled={busy}
                    defaultMark={powerDefault}
                    defaultTitle={`Driver default: ${powerDefault}W`}
                    compact
                    onChange={(v) => onPatchPreset({ powerLimitW: v })}
                  />
                  <OcSlider
                    label="CORE"
                    value={activePreset.coreOffsetMhz}
                    display={`+${Math.min(activePreset.coreOffsetMhz, OC_CORE_OFFSET_MAX_MHZ)} MHz`}
                    min={0}
                    max={OC_CORE_OFFSET_MAX_MHZ}
                    step={5}
                    disabled={busy}
                    defaultMark={0}
                    defaultTitle="Factory offset: +0 MHz"
                    compact
                    onChange={(v) => onPatchPreset({ coreOffsetMhz: v })}
                  />
                  <OcSlider
                    label="MEMORY"
                    value={activePreset.memOffsetMhz}
                    display={`+${Math.min(activePreset.memOffsetMhz, OC_MEM_OFFSET_MAX_MHZ)} MHz`}
                    min={0}
                    max={OC_MEM_OFFSET_MAX_MHZ}
                    step={50}
                    disabled={busy}
                    defaultMark={0}
                    defaultTitle="Factory offset: +0 MHz"
                    compact
                    onChange={(v) => onPatchPreset({ memOffsetMhz: v })}
                  />
                </div>
              ) : (
                <p className={styles.railEmpty}>
                  {initialLoading ? "Loading…" : "Select a GPU block above"}
                </p>
              )}

              {driverModelRow}

              <div className={styles.railBtnRow}>
                <button
                  type="button"
                  disabled={busy || devicesCount === 0}
                  onClick={() => void onApply()}
                  className={`${railActionBtn} ${styles.railBtnApply} app-nav-tab-active`}
                >
                  {busy ? "…" : "APPLY"}
                  {elevated !== true && (
                    <span className={styles.uacRail}>UAC</span>
                  )}
                </button>
                <button
                  type="button"
                  disabled={busy || devicesCount === 0}
                  onClick={() => void onResetAll()}
                  className={railActionBtn}
                >
                  RESET ALL
                </button>
                <button
                  type="button"
                  disabled={busy || devicesCount === 0}
                  onClick={() => void onResetGpu()}
                  className={railActionBtn}
                >
                  RESET
                </button>
              </div>
            </div>
          ) : (
            <div className={styles.pageGrid}>
              <div className={styles.modeCol}>
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => onModeChange("sync")}
                  className={`${modeBtn}${ocMode === "sync" ? " app-nav-tab-active" : ""}`}
                >
                  SYNC
                </button>
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => onModeChange("individual")}
                  className={`${modeBtn}${ocMode === "individual" ? " app-nav-tab-active" : ""}`}
                >
                  PER GPU
                </button>
                <p className={styles.pageTarget} title={targetLabel}>
                  {targetLabel}
                </p>
              </div>

              <div className={styles.sliderCol}>
                {sliderDevice ? (
                  <>
                    <OcSlider
                      label="POWER"
                      value={activePreset.powerLimitW}
                      display={`${activePreset.powerLimitW}W`}
                      min={powerMin}
                      max={powerMax}
                      step={5}
                      disabled={busy}
                      defaultMark={powerDefault}
                      defaultTitle={`Driver default: ${powerDefault}W`}
                      onChange={(v) => onPatchPreset({ powerLimitW: v })}
                    />
                    <OcSlider
                      label="CORE"
                      value={activePreset.coreOffsetMhz}
                      display={`+${Math.min(activePreset.coreOffsetMhz, OC_CORE_OFFSET_MAX_MHZ)} MHz`}
                      min={0}
                      max={OC_CORE_OFFSET_MAX_MHZ}
                      step={5}
                      disabled={busy}
                      defaultMark={0}
                      defaultTitle="Factory offset: +0 MHz"
                      onChange={(v) => onPatchPreset({ coreOffsetMhz: v })}
                    />
                    <OcSlider
                      label="MEMORY"
                      value={activePreset.memOffsetMhz}
                      display={`+${Math.min(activePreset.memOffsetMhz, OC_MEM_OFFSET_MAX_MHZ)} MHz`}
                      min={0}
                      max={OC_MEM_OFFSET_MAX_MHZ}
                      step={50}
                      disabled={busy}
                      defaultMark={0}
                      defaultTitle="Factory offset: +0 MHz"
                      onChange={(v) => onPatchPreset({ memOffsetMhz: v })}
                    />
                  </>
                ) : (
                  <div className={styles.pageEmptyWrap}>
                    <p className={styles.pageEmptyText}>
                      {initialLoading ? "Loading…" : "Select a GPU block below"}
                    </p>
                  </div>
                )}
              </div>

              <button
                type="button"
                disabled={busy || devicesCount === 0}
                onClick={() => void onApply()}
                className={`${actionBtn} ${styles.actionBtnFill} app-nav-tab-active`}
              >
                {busy ? "…" : "APPLY"}
                {elevated !== true && (
                  <span className={styles.uacPage}>UAC</span>
                )}
              </button>

              <div className={styles.resetCol}>
                <button
                  type="button"
                  disabled={busy || devicesCount === 0}
                  onClick={() => void onResetAll()}
                  className={`${actionBtn} ${styles.actionBtnFlex}`}
                >
                  RESET ALL
                </button>
                <button
                  type="button"
                  disabled={busy || devicesCount === 0}
                  onClick={() => void onResetGpu()}
                  className={`${actionBtn} ${styles.actionBtnFlex}`}
                >
                  RESET GPU
                </button>
              </div>
            </div>
          )}

          {!rail && driverModelRow ? (
            <div className={styles.driverDivider}>{driverModelRow}</div>
          ) : null}
        </div>
      )}
      {tccConfirmModal}
    </div>
  );
}

function OcSlider({
  label,
  value,
  display,
  min,
  max,
  step,
  disabled,
  defaultMark,
  defaultTitle,
  compact = false,
  onChange,
}: {
  label: string;
  value: number;
  display: string;
  min: number;
  max: number;
  step: number;
  disabled: boolean;
  defaultMark?: number;
  defaultTitle?: string;
  compact?: boolean;
  onChange: (v: number) => void;
}) {
  const clampedValue = Math.min(max, Math.max(min, value));
  const showDefault =
    defaultMark != null && max > min && defaultMark >= min && defaultMark <= max;
  const defaultPct = showDefault ? sliderDefaultPct(min, max, defaultMark) : 0;

  return (
    <label className={`${styles.sliderRow}${compact ? ` ${styles.sliderRowCompact}` : ""}`}>
      <span className={`${styles.sliderLabel}${compact ? ` ${styles.sliderLabelCompact}` : ""}`}>
        {label}
      </span>
      <div className={styles.sliderTrackWrap}>
        {showDefault && (
          <span
            className={styles.sliderDefaultMark}
            style={{ left: `${defaultPct}%` }}
            title={defaultTitle}
          />
        )}
        <input
          type="range"
          min={min}
          max={max}
          step={step}
          value={clampedValue}
          disabled={disabled}
          className={styles.slider}
          onChange={(e) => onChange(Number(e.target.value))}
        />
      </div>
      <span className={`${styles.sliderValue}${compact ? ` ${styles.sliderValueCompact}` : ""}`}>
        {display}
      </span>
    </label>
  );
}
