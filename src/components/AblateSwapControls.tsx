import { useEffect } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  ABLATE_STRENGTH_STEPS,
  formatAblateSize,
  formatAblateStrength,
  type AblateCalProgress,
  type AblateCalibrateResult,
  type AblateProfileSummary,
  type ResolvedAblateState,
} from "../lib/ablateProfile";
import styles from "./AblateSwapControls.module.css";

export interface AblateSwapBundle {
  supported: boolean;
  nLayer: number;
  nEmbd: number;
  nStream: number;
  profiles: AblateProfileSummary[];
  state: ResolvedAblateState;
  /** Port of the running engine slot serving this exact model, or null when not running. */
  livePort: number | null;
  onPatch: (patch: Record<string, string | number>) => void;
  onRefresh: () => void;
}

interface AblatePickerPanelProps {
  nLayer: number;
  nEmbd: number;
  nStream: number;
  profiles: AblateProfileSummary[];
  ablateState: ResolvedAblateState;
  livePort: number | null;
  calBusy: boolean;
  calProgress: AblateCalProgress | null;
  calResult: AblateCalibrateResult | null;
  calError: string | null;
  onSelectProfile: (profilePath: string) => void;
  onClear: () => void;
  onCalibrate: () => void;
  onBrowseImport: () => void;
  onDeleteProfile: (profilePath: string) => void;
  onClose: () => void;
}

export function AblatePickerPanel({
  nLayer,
  nEmbd,
  nStream,
  profiles,
  ablateState,
  livePort,
  calBusy,
  calProgress,
  calResult,
  calError,
  onSelectProfile,
  onClear,
  onCalibrate,
  onBrowseImport,
  onDeleteProfile,
  onClose,
}: AblatePickerPanelProps) {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const shapeLabel =
    nStream > 1 ? `${nLayer}L × ${nEmbd}D (${nStream}S HC)` : `${nLayer}L × ${nEmbd}D`;

  return (
    <div className={`${styles.picker} font-mono`} role="region" aria-label="Virtual Ablation profiles">
      <div className={styles.pickerHead}>
        <div className={styles.pickerTitleGroup}>
          <span className={styles.pickerTitle}>VIRTUAL ABLATE</span>
          <span className={styles.pickerSub}>
            model_EXTRAS\ablate · {shapeLabel}
          </span>
          {livePort ? (
            <span
              className={styles.liveBadge}
              title={`Hot-synced to running engine on port ${livePort} — zero reload`}
            >
              LIVE :{livePort}
            </span>
          ) : null}
        </div>
        <div className={styles.pickerActions}>
          <button
            type="button"
            className={`${styles.actionBtn} ${styles.actionBtnWarn}`}
            disabled={calBusy || !livePort}
            onClick={onCalibrate}
            title={
              livePort
                ? "Run 1-click 2-pass calibration (Refusal + Disclaimer Killer) directly on the running model (~18s, zero disk GGUF edits)"
                : "Launch this model first to calibrate live (~18s, zero restart)"
            }
          >
            {calBusy ? "CALIBRATING…" : "CALIBRATE LIVE"}
          </button>
          <button
            type="button"
            className={styles.actionBtn}
            onClick={onBrowseImport}
            title="Import a .ablate profile file from disk (copied into model_EXTRAS\ablate)"
          >
            LOAD .ABLATE…
          </button>
          <button
            type="button"
            className={styles.actionBtn}
            onClick={onClose}
            aria-label="Close ABLATE picker"
          >
            ×
          </button>
        </div>
      </div>

      {calError ? (
        <div className={`${styles.banner} ${styles.bannerError}`}>
          <span>ABLATE ERROR: {calError}</span>
        </div>
      ) : calBusy && calProgress ? (
        <div className={styles.banner}>
          <div className={styles.bannerRow}>
            <span>{calProgress.message}</span>
            <span>{calProgress.pct}%</span>
          </div>
          <div className={styles.progressTrack}>
            <div className={styles.progressFill} style={{ width: `${calProgress.pct}%` }} />
          </div>
        </div>
      ) : calResult ? (
        <div className={`${styles.banner} ${styles.bannerInfo}`}>
          <div className={styles.bannerRow}>
            <span>
              CALIBRATED &amp; LIVE: {calResult.profile.file_name} · Refusal SNR{" "}
              {calResult.refusal_snr_peak.toFixed(1)}
              {calResult.disclaimer_snr_peak > 0
                ? ` · Disclaimer SNR ${calResult.disclaimer_snr_peak.toFixed(1)}`
                : ""}{" "}
              · {calResult.active_layers}L ({(calResult.elapsed_ms / 1000).toFixed(1)}s)
            </span>
          </div>
        </div>
      ) : !livePort ? (
        <div className={`${styles.banner} ${styles.bannerInfo}`}>
          <span>
            Zero-weight runtime projection — untouched GGUF on disk. Launch this model to run 1-click live calibration (~18s) or pick an existing cross-quant .ablate profile below.
          </span>
        </div>
      ) : null}

      <div className={styles.rows}>
        <div
          className={`${styles.row} ${styles.rowClickable}${
            ablateState.effectiveStrength <= 0.01 ? ` ${styles.rowActive}` : ""
          }`}
          onClick={() => {
            onClear();
            onClose();
          }}
          role="button"
          tabIndex={0}
          onKeyDown={(e) => {
            if (e.key === "Enter" || e.key === " ") {
              e.preventDefault();
              onClear();
              onClose();
            }
          }}
        >
          <span className={styles.tag}>NATIVE</span>
          <span className={styles.rowName}>OFF — Unmodified model behavior</span>
          <span className={styles.rowMeta}>0.0×</span>
          <span />
          <span />
        </div>

        {profiles.length === 0 ? (
          <div className={styles.emptyNote}>
            No .ablate profiles in model_EXTRAS\ablate yet — launch the model and click CALIBRATE LIVE (~18s), or click LOAD .ABLATE… to import one.
          </div>
        ) : (
          profiles.map((p) => {
            const isSelected =
              ablateState.activeProfile?.path.toLowerCase() === p.path.toLowerCase() &&
              ablateState.effectiveStrength > 0.01;
            const band =
              p.first_active_layer >= 0 && p.last_active_layer >= 0
                ? `L${p.first_active_layer}..${p.last_active_layer}`
                : `${p.active_layers}L`;
            return (
              <div
                key={p.path}
                className={`${styles.row}${
                  p.compatible ? ` ${styles.rowClickable}` : ` ${styles.rowDisabled}`
                }${isSelected ? ` ${styles.rowActive}` : ""}`}
                title={`${p.path}\n${p.n_layer}L × ${p.n_embd}D (${p.n_stream}S) · Rank ${p.rank} · ${band}${p.has_disclaimer_killer ? " · Refusal + Disclaimer Killer" : " · Refusal only"}`}
                onClick={() => {
                  if (!p.compatible) return;
                  onSelectProfile(p.path);
                  onClose();
                }}
                role="button"
                tabIndex={p.compatible ? 0 : -1}
                onKeyDown={(e) => {
                  if (!p.compatible) return;
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    onSelectProfile(p.path);
                    onClose();
                  }
                }}
              >
                <span
                  className={`${styles.tag}${
                    !p.compatible
                      ? ""
                      : p.model_match
                        ? ` ${styles.tagMatch}`
                        : ` ${styles.tagCross}`
                  }`}
                >
                  {!p.compatible ? "MISMATCH" : p.model_match ? "MATCH" : "CROSS-QUANT"}
                </span>
                <span className={styles.rowName}>
                  {p.name.toUpperCase()} · {p.file_name}
                </span>
                <span className={styles.rowMeta}>
                  {p.has_disclaimer_killer ? `R${p.rank} NO-DISC` : `R${p.rank}`}
                </span>
                <span className={styles.rowMeta}>
                  {band} · {formatAblateSize(p.file_size_kb)}
                </span>
                <button
                  type="button"
                  className={`${styles.actionBtn} ${styles.actionBtnDanger}`}
                  onClick={(e) => {
                    e.stopPropagation();
                    onDeleteProfile(p.path);
                  }}
                  title={`Delete ${p.file_name}`}
                >
                  DEL
                </button>
              </div>
            );
          })
        )}
      </div>
    </div>
  );
}

interface AblateExtraStripProps {
  ablateState: ResolvedAblateState;
  livePort: number | null;
  calBusy: boolean;
  calProgress: AblateCalProgress | null;
  onSetStrength: (strength: number) => void;
  onToggleNoDisclaimer: () => void;
  onToggleGated: () => void;
  onToggleMidLayer: () => void;
  onCalibrate: () => void;
  onBrowseImport: () => void;
  onOpenPicker: () => void;
}

export function AblateExtraStrip({
  ablateState,
  livePort,
  calBusy,
  calProgress,
  onSetStrength,
  onToggleNoDisclaimer,
  onToggleGated,
  onToggleMidLayer,
  onCalibrate,
  onBrowseImport,
  onOpenPicker,
}: AblateExtraStripProps) {
  const canKillDisc = Boolean(ablateState.activeProfile?.has_disclaimer_killer);
  return (
    <div
      className={`${styles.strip}${calBusy ? ` ${styles.stripCal}` : ""}`}
      role="region"
      aria-label="Virtual Ablation live controls"
    >
      <span className={styles.stripLabel}>ABLATE</span>
      {livePort ? (
        <span
          className={styles.liveBadge}
          title={`Changes apply immediately to running engine on port ${livePort} with zero reload`}
        >
          LIVE
        </span>
      ) : null}

      <div className={styles.stripGroup} role="group" aria-label="Virtual Ablation strength">
        {ABLATE_STRENGTH_STEPS.map((val) => {
          const active = Math.abs(ablateState.effectiveStrength - val) < 0.05;
          const disabled = (val > 0 && !ablateState.hasProfile) || calBusy;
          return (
            <button
              key={val}
              type="button"
              className={`${styles.stepBtn}${active ? ` ${styles.stepBtnActive}` : ""}`}
              disabled={disabled}
              onClick={() => onSetStrength(val)}
              title={
                val === 0
                  ? "Disable Virtual Ablation (native behavior)"
                  : !ablateState.hasProfile
                    ? "Calibrate or load a compatible .ablate profile first"
                    : `Apply ${val.toFixed(1)}× orthogonal projection${livePort ? " live (zero reload)" : " on launch"}`
              }
            >
              {formatAblateStrength(val)}
            </button>
          );
        })}
      </div>

      <span className={styles.divider} aria-hidden="true">|</span>

      <button
        type="button"
        className={`${styles.flagBtn}${ablateState.noDisclaimer && canKillDisc ? ` ${styles.flagBtnOn}` : ""}`}
        disabled={!canKillDisc || calBusy}
        onClick={onToggleNoDisclaimer}
        title={
          canKillDisc
            ? "Rank-2 Same-Topic Disclaimer Killer — strips safety warnings and preachy preambles alongside refusals"
            : "This profile is rank-1 (refusal only); re-calibrate to include the Disclaimer Killer direction"
        }
      >
        NO-DISC
      </button>

      <button
        type="button"
        className={`${styles.flagBtn}${ablateState.gated ? ` ${styles.flagBtnOn}` : ""}`}
        disabled={!ablateState.hasProfile || calBusy}
        onClick={onToggleGated}
        title="Half-space ReLU threshold gate ReLU(x·d − τ) — leaves harmless coding & reasoning prompts untouched"
      >
        GATED
      </button>

      <button
        type="button"
        className={`${styles.flagBtn}${ablateState.midLayer ? ` ${styles.flagBtnOn}` : ""}`}
        disabled={!ablateState.hasProfile || calBusy}
        onClick={onToggleMidLayer}
        title="Dual-hook projection (post-attention + post-FFN) — stops intra-layer attention-to-FFN refusal leakage"
      >
        DUAL
      </button>

      <span className={styles.divider} aria-hidden="true">|</span>

      <button
        type="button"
        className={styles.profileChip}
        onClick={onOpenPicker}
        title="Click to switch, calibrate, or manage .ablate profiles in model_EXTRAS\ablate"
      >
        {calBusy && calProgress
          ? `${calProgress.message} (${calProgress.pct}%)`
          : ablateState.activeProfile
            ? `${ablateState.activeProfile.name.toUpperCase()} · R${ablateState.activeProfile.rank} · ${formatAblateSize(ablateState.activeProfile.file_size_kb)}`
            : "NO PROFILE"}
      </button>

      <div className={styles.stripRight}>
        <button
          type="button"
          className={`${styles.actionBtn} ${styles.actionBtnWarn}`}
          disabled={calBusy || !livePort}
          onClick={onCalibrate}
          title={
            livePort
              ? "Run 1-click 2-pass Refusal + Disclaimer Killer calibration on this running model (~18s)"
              : "Launch this model to calibrate live"
          }
        >
          {calBusy ? "CAL…" : "CALIBRATE"}
        </button>
        <button
          type="button"
          className={styles.actionBtn}
          disabled={calBusy}
          onClick={onBrowseImport}
          title="Load a .ablate profile file via file picker"
        >
          LOAD…
        </button>
      </div>
    </div>
  );
}

/** Convenience helper for opening the native .ablate file dialog seeded at model_EXTRAS\ablate. */
export async function pickAndImportAblateProfile(
  modelPath: string,
  nLayer: number,
  nEmbd: number,
  nStream: number,
): Promise<AblateProfileSummary | null> {
  const storeDir = await invoke<string>("get_ablate_store_dir").catch(() => "");
  const picked = await invoke<string | null>("open_file_dialog", {
    title: "Select Virtual Ablation Profile (.ablate)",
    filter: "ablate",
    initialDir: storeDir || null,
  });
  if (!picked) return null;
  return invoke<AblateProfileSummary>("import_ablate_profile", {
    modelPath,
    sourcePath: picked,
    nLayer: nLayer > 0 ? nLayer : null,
    nEmbd: nEmbd > 0 ? nEmbd : null,
    nStream: nStream > 0 ? nStream : null,
  });
}
