import { useEffect } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  formatReapTokens,
  REAP_PRUNE_STEPS,
  type DeadExpertScanReport,
  type ReapProfileSummary,
  type ResolvedReapState,
} from "../lib/reapProfile";
import styles from "./ReapSwapControls.module.css";

export interface ReapSwapBundle {
  supported: boolean;
  nLayer: number;
  nExpert: number;
  profiles: ReapProfileSummary[];
  state: ResolvedReapState;
  savedGb: number;
  onPatch: (patch: Record<string, string | number>) => void;
  onRefresh: () => void;
}

interface ReapPickerPanelProps {
  modelPath: string;
  nLayer: number;
  nExpert: number;
  profiles: ReapProfileSummary[];
  reapState: ResolvedReapState;
  scanBusy: boolean;
  scanReport: DeadExpertScanReport | null;
  scanError: string | null;
  onSelectProfile: (profilePath: string) => void;
  onClear: () => void;
  onToggleRec: () => void;
  onBrowseImport: () => void;
  onScanDead: (saveProfile: boolean) => void;
  onDeleteProfile: (profilePath: string) => void;
  onClose: () => void;
}

export function ReapPickerPanel({
  nLayer,
  nExpert,
  profiles,
  reapState,
  scanBusy,
  scanReport,
  scanError,
  onSelectProfile,
  onClear,
  onToggleRec,
  onBrowseImport,
  onScanDead,
  onDeleteProfile,
  onClose,
}: ReapPickerPanelProps) {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  return (
    <div className={`${styles.picker} font-mono`} role="region" aria-label="Virtual REAP profiles">
      <div className={styles.pickerHead}>
        <div className={styles.pickerTitleGroup}>
          <span className={styles.pickerTitle}>REAP PROFILES</span>
          <span className={styles.pickerSub}>
            model_EXTRAS\reap · {nLayer > 0 ? `${nLayer}L × ${nExpert}E` : `${nExpert}E`}
          </span>
        </div>
        <div className={styles.pickerActions}>
          <button
            type="button"
            className={`${styles.actionBtn} ${styles.actionBtnAccent}`}
            onClick={onBrowseImport}
            title="Pick a .reap profile file from disk (copied into model_EXTRAS\reap if external)"
          >
            LOAD .REAP…
          </button>
          <button
            type="button"
            className={`${styles.actionBtn}${reapState.collectArmed ? ` ${styles.actionBtnRec}` : ""}`}
            onClick={onToggleRec}
            title={
              reapState.collectArmed
                ? "Disarm REAP saliency recording"
                : reapState.hasProfile
                  ? "Arm associative RE-FEED on next launch (accumulates into active profile)"
                  : "Arm REAP saliency recording on next launch to calibrate this model"
            }
          >
            {reapState.collectArmed ? "REC ARMED" : reapState.hasProfile ? "RE-FEED" : "REC NEW"}
          </button>
          <button
            type="button"
            className={styles.actionBtn}
            disabled={scanBusy}
            onClick={() => onScanDead(false)}
            title="Static GGUF scan for exact-zero / collapsed experts & routers (no GPU, ~2–5s)"
          >
            {scanBusy ? "SCANNING…" : "SCAN DEAD"}
          </button>
          <button
            type="button"
            className={styles.actionBtn}
            onClick={onClose}
            aria-label="Close REAP picker"
          >
            ×
          </button>
        </div>
      </div>

      {scanError ? (
        <div className={`${styles.scanBanner} ${styles.scanError}`}>
          <span>SCAN ERROR: {scanError}</span>
        </div>
      ) : scanReport ? (
        <div className={styles.scanBanner}>
          <span>
            {scanReport.verdict} ({(scanReport.elapsed_ms / 1000).toFixed(1)}s)
          </span>
          {(scanReport.dead_expert_slices > 0 || scanReport.zero_router_rows > 0) &&
          !scanReport.saved_profile_path ? (
            <button
              type="button"
              className={`${styles.actionBtn} ${styles.actionBtnAccent}`}
              disabled={scanBusy}
              onClick={() => onScanDead(true)}
            >
              SAVE DEAD-ZERO.REAP
            </button>
          ) : null}
        </div>
      ) : null}

      <div className={styles.rows}>
        <div
          className={`${styles.row} ${styles.rowClickable}${
            !reapState.collectArmed && reapState.effectivePrunePct === 0 ? ` ${styles.rowActive}` : ""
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
          <span className={styles.rowName}>OFF — Load all {nExpert} experts natively</span>
          <span className={styles.rowMeta}>0% pruned</span>
          <span />
          <span />
        </div>

        {profiles.length === 0 ? (
          <div className={styles.emptyNote}>
            No .reap profiles in model_EXTRAS\reap yet — click REC NEW to calibrate during a session or LOAD .REAP… to import one.
          </div>
        ) : (
          profiles.map((p) => {
            const isSelected =
              reapState.activeProfile?.path.toLowerCase() === p.path.toLowerCase() &&
              (reapState.effectivePrunePct > 0 || reapState.collectArmed);
            return (
              <div
                key={p.path}
                className={`${styles.row}${
                  p.compatible ? ` ${styles.rowClickable}` : ` ${styles.rowDisabled}`
                }${isSelected ? ` ${styles.rowActive}` : ""}`}
                title={`${p.path}\n${p.profiled_layers}/${p.n_layer} layers · bottom 10/20/30% mass = ${p.bottom_10_mass_pct}% / ${p.bottom_20_mass_pct}% / ${p.bottom_30_mass_pct}%`}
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
                <span className={styles.rowMeta}>{formatReapTokens(p.total_tokens)}</span>
                <span className={styles.rowMeta}>
                  {p.n_layer}L×{p.n_expert}E · bot20 {p.bottom_20_mass_pct}%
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

interface ReapExtraStripProps {
  totalExperts: number;
  reapState: ResolvedReapState;
  reapSavedGb: number;
  scanBusy: boolean;
  scanReport: DeadExpertScanReport | null;
  onSetPrunePct: (pct: number) => void;
  onToggleRec: () => void;
  onScanDead: (saveProfile: boolean) => void;
  onBrowseImport: () => void;
  onOpenPicker: () => void;
}

export function ReapExtraStrip({
  totalExperts,
  reapState,
  reapSavedGb,
  scanBusy,
  scanReport,
  onSetPrunePct,
  onToggleRec,
  onScanDead,
  onBrowseImport,
  onOpenPicker,
}: ReapExtraStripProps) {
  return (
    <div
      className={`${styles.strip}${reapState.collectArmed ? ` ${styles.stripRec}` : ""}`}
      role="region"
      aria-label="Virtual REAP compaction controls"
    >
      <span className={styles.stripLabel}>REAP PRUNE</span>
      <div className={styles.stripGroup} role="group" aria-label="Virtual REAP prune percentage">
        {REAP_PRUNE_STEPS.map((pct) => {
          const active = reapState.effectivePrunePct === pct && !reapState.collectArmed;
          const disabled = pct > 0 && (!reapState.hasProfile || reapState.collectArmed);
          return (
            <button
              key={pct}
              type="button"
              className={`${styles.stepBtn}${active ? ` ${styles.stepBtnActive}` : ""}`}
              disabled={disabled}
              onClick={() => onSetPrunePct(pct)}
              title={
                pct === 0
                  ? "Disable compaction (load all native experts)"
                  : !reapState.hasProfile
                    ? "Load or record a compatible .reap profile first"
                    : reapState.collectArmed
                      ? "Disarm REC before compacting"
                      : `Prune bottom ${pct}% experts on load (zero disk GGUF edits)`
              }
            >
              {pct === 0 ? "OFF" : `${pct}%`}
            </button>
          );
        })}
      </div>

      <span className={styles.divider} aria-hidden="true">|</span>

      <button
        type="button"
        className={styles.profileChip}
        onClick={onOpenPicker}
        title="Click to switch, import, or manage .reap profiles in model_EXTRAS\reap"
      >
        {reapState.activeProfile
          ? `${reapState.activeProfile.name.toUpperCase()} · ${formatReapTokens(reapState.activeProfile.total_tokens)}${
              reapState.effectivePrunePct > 0
                ? ` · ${reapState.keptExperts}/${totalExperts}${
                    reapSavedGb > 0.05 ? ` (-${reapSavedGb.toFixed(1)}G)` : ""
                  }`
                : ""
            }`
          : "NO PROFILE"}
      </button>

      {scanReport ? (
        <span className={styles.scanInline} title={scanReport.verdict}>
          · {scanReport.dead_expert_slices > 0 ? `${scanReport.dead_expert_slices} DEAD (-${scanReport.dead_gib.toFixed(2)}G)` : "0 DEAD"}
        </span>
      ) : null}

      <div className={styles.stripRight}>
        <button
          type="button"
          className={`${styles.actionBtn}${reapState.collectArmed ? ` ${styles.actionBtnRec}` : ""}`}
          onClick={onToggleRec}
          title={
            reapState.collectArmed
              ? "Disarm REAP recording"
              : reapState.hasProfile
                ? "Arm associative RE-FEED on next launch"
                : "Arm REAP recording on next launch"
          }
        >
          {reapState.collectArmed ? "REC ARMED" : reapState.hasProfile ? "RE-FEED" : "REC"}
        </button>
        <button
          type="button"
          className={styles.actionBtn}
          disabled={scanBusy}
          onClick={() => onScanDead(false)}
          title="Scan GGUF statically for exact-zero / dead experts & routers (~2–5s)"
        >
          {scanBusy ? "SCAN…" : "SCAN DEAD"}
        </button>
        <button
          type="button"
          className={styles.actionBtn}
          onClick={onBrowseImport}
          title="Load a .reap profile file via file picker"
        >
          LOAD…
        </button>
      </div>
    </div>
  );
}

/** Convenience helper for opening the native .reap file dialog seeded at model_EXTRAS\reap. */
export async function pickAndImportReapProfile(
  modelPath: string,
  nLayer: number,
  nExpert: number,
): Promise<ReapProfileSummary | null> {
  const storeDir = await invoke<string>("get_reap_store_dir").catch(() => "");
  const picked = await invoke<string | null>("open_file_dialog", {
    title: "Select Virtual REAP Profile (.reap)",
    filter: "reap",
    initialDir: storeDir || null,
  });
  if (!picked) return null;
  return invoke<ReapProfileSummary>("import_reap_profile", {
    modelPath,
    sourcePath: picked,
    nLayer: nLayer > 0 ? nLayer : null,
    nExpert: nExpert > 0 ? nExpert : null,
  });
}
