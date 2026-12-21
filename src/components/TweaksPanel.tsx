/**
 * TWEAKS — compatibility / runtime flags as segment rows.
 *
 * Jinja, SWA full, FIM infill and reasoning preservation are launch-or-not
 * flags, not tuning knobs. Each row uses the same compact segment chrome as the
 * cockpit VISION / FLASH / LOAD flags, and the block stays collapsed by default
 * (it is reference chrome, not the main path).
 *
 * Layout is a two-column table: within a column the label track is `max-content`
 * (as wide as that column's longest label), so the switches line up in a clean
 * track while staying right next to their own label — no reserved blank column.
 */

import { Fragment, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { ModelMetadata, UserEditedTemplateParam } from "../lib/types";
import {
  COMPAT_KEYS,
  countTuned,
  formatParamValue,
  isParamTuned,
  visibleParamValuesOf,
} from "../lib/engineSurfaces";
import { inspectMoeActiveExperts, resolveExpertUsedOverride } from "../lib/moeActiveExperts";
import {
  formatReapTokens,
  inspectReapSupport,
  REAP_PRUNE_STEPS,
  resolveReapState,
  type ReapProfileSummary,
} from "../lib/reapProfile";
import SegmentSwitch from "./SegmentSwitch";
import styles from "./TweaksPanel.module.css";

const TWEAK_KEY_SET = new Set<string>(COMPAT_KEYS);

interface TweaksPanelProps {
  defs: UserEditedTemplateParam[];
  config: Record<string, unknown>;
  onChange: (key: string, value: string | number) => void;
  onBatchChange?: (patch: Record<string, string | number>) => void;
  modelPath?: string | null;
  modelIsMoe?: boolean;
  modelMeta?: ModelMetadata | null;
  reapProfiles?: ReapProfileSummary[];
  reapSavedGb?: number;
  onRefreshReapProfiles?: () => void;
}

export default function TweaksPanel({
  defs,
  config,
  onChange,
  onBatchChange,
  modelPath = null,
  modelIsMoe = false,
  modelMeta = null,
  reapProfiles = [],
  reapSavedGb = 0,
  onRefreshReapProfiles,
}: TweaksPanelProps) {
  const [open, setOpen] = useState(false);
  const tweaks = defs.filter(
    (def) => TWEAK_KEY_SET.has(def.key) || (modelIsMoe && def.key === "moe_cache_cpu_share"),
  );
  const expertSpec = inspectMoeActiveExperts(modelMeta);
  const expertResolved = resolveExpertUsedOverride(modelMeta, config.expert_used_override);
  const reapSpec = inspectReapSupport(modelMeta);
  const reapState = resolveReapState(config, reapProfiles, modelMeta);
  if (tweaks.length === 0 && !expertSpec.isMoe && !reapSpec.supported) return null;

  const patchConfig = (patch: Record<string, string | number>) => {
    if (onBatchChange) {
      onBatchChange(patch);
    } else {
      for (const [k, v] of Object.entries(patch)) {
        onChange(k, v);
      }
    }
  };

  const changed =
    countTuned(tweaks, config) +
    (expertResolved.isReduced ? 1 : 0) +
    (reapState.effectivePrunePct > 0 || reapState.collectArmed ? 1 : 0);
  // Two rows of three, sized for the tweaks we may add later rather than just today's.
  const TWEAK_COLUMNS = 3;
  const columns = Array.from({ length: TWEAK_COLUMNS }, (_, column) =>
    tweaks.filter((_, index) => index % TWEAK_COLUMNS === column),
  );

  const handleDeleteReap = async () => {
    if (!modelPath || !reapState.hasProfile) return;
    try {
      await invoke<boolean>("delete_reap_profile", {
        modelPath,
        profileName: reapState.profileName,
      });
      patchConfig({ reap_prune_pct: 0, reap_collect: "off" });
      onRefreshReapProfiles?.();
    } catch {
      // Non-fatal: leave UI state intact if delete fails.
    }
  };

  const reapTooltip = reapState.activeProfile
    ? `On-the-fly Virtual REAP compaction (zero GGUF edits) · profile "${reapState.activeProfile.name}" (${reapState.activeProfile.total_tokens.toLocaleString()} cal tokens, ${reapState.activeProfile.profiled_layers}/${reapState.activeProfile.n_layer} layers · bottom 10/20/30% mass = ${reapState.activeProfile.bottom_10_mass_pct}% / ${reapState.activeProfile.bottom_20_mass_pct}% / ${reapState.activeProfile.bottom_30_mass_pct}%)`
    : "On-the-fly Virtual REAP compaction (zero GGUF edits) — click REC and run one session to calibrate a saliency profile for this model";

  return (
    <div
      className={`cockpit-instrument cockpit-instrument--tweaks${
        open ? "" : " cockpit-instrument--tweaks--collapsed"
      }`}
    >
      <button
        type="button"
        className="cockpit-instrument__head cockpit-instrument__head--toggle"
        onClick={() => setOpen((prev) => !prev)}
        aria-expanded={open}
        title={open ? "Hide TWEAKS" : "Show TWEAKS"}
      >
        <span className="cockpit-instrument__label">TWEAKS</span>
        <span className="cockpit-instrument__head-right">
          {reapState.collectArmed ? (
            <span className={`${styles.headPill} ${styles.headPillRec}`}>REAP REC</span>
          ) : reapState.effectivePrunePct > 0 ? (
            <span className={styles.headPill}>
              REAP -{reapState.effectivePrunePct}%
              {reapSavedGb > 0.05 ? ` · -${reapSavedGb.toFixed(1)}G` : ""}
            </span>
          ) : null}
          <span
            className="cockpit-instrument__state"
            title="Tweak values that differ from the template"
          >
            {changed} customized
          </span>
          <span
            className={`cockpit-instrument__chevron${
              open ? " cockpit-instrument__chevron--open" : ""
            }`}
            aria-hidden
          >
            ▶
          </span>
        </span>
      </button>
      {open ? (
        <>
          <div className="cockpit-tweaks-grid">
            {columns.map((column, columnIndex) => (
              <div className="cockpit-tweaks-col" key={`tweak-col-${columnIndex}`}>
                {column.map((def) => {
                  const values = visibleParamValuesOf(def);
                  const current = String(config[def.key] ?? def.defaultValue ?? "");
                  return (
                    <Fragment key={def.key}>
                      <span
                        className={`cockpit-tweak-label${
                          isParamTuned(def, config) ? " cockpit-tweak-label--tuned" : ""
                        }`}
                        title={def.note ?? def.label}
                      >
                        {def.label}
                      </span>
                      <SegmentSwitch
                        ariaLabel={def.label}
                        options={values.map((value) => ({
                          id: String(value),
                          label: formatParamValue(value).toUpperCase(),
                        }))}
                        selectedId={current}
                        onSelect={(id) => {
                          const value = values.find((item) => String(item) === id);
                          if (value !== undefined) onChange(def.key, value);
                        }}
                        size="compact"
                        tone="accent"
                        className="segment-switch--gpu-bezel segment-switch--cockpit-flag"
                      />
                    </Fragment>
                  );
                })}
              </div>
            ))}
          </div>
          {expertSpec.isMoe ? (
            <div
              className={styles.expertsRow}
              title={
                expertSpec.supported
                  ? `Reduce active experts per token via --override-kv ${expertSpec.architecture}.expert_used_count=int:<N> (faster TG & higher cache hit rate at lower quality; reload required)`
                  : (expertSpec.disabledReason ?? "Active expert override unavailable for this architecture")
              }
            >
              <span
                className={`${styles.expertsLabel}${
                  expertResolved.isReduced ? ` ${styles.expertsLabelTuned}` : ""
                }`}
              >
                ACTIVE EXPERTS
              </span>
              <input
                type="range"
                className={styles.expertsSlider}
                min={expertSpec.minUsed}
                max={expertSpec.nativeUsed}
                step={1}
                disabled={!expertSpec.supported}
                value={expertSpec.supported ? expertResolved.effective : expertSpec.nativeUsed}
                onChange={(e) => {
                  const v = Math.round(Number(e.target.value));
                  onChange("expert_used_override", v >= expertSpec.nativeUsed ? 0 : v);
                }}
                aria-label="Active experts per token (reduce only)"
              />
              <span
                className={`${styles.expertsValue}${
                  !expertSpec.supported ? ` ${styles.expertsValueMuted}` : ""
                }`}
              >
                {!expertSpec.supported
                  ? `${expertSpec.nativeUsed} (LOCKED · GROUPED)`
                  : expertResolved.isReduced
                    ? `${expertResolved.effective} / ${expertSpec.nativeUsed}`
                    : `${expertSpec.nativeUsed} (NATIVE)`}
              </span>
              {expertResolved.isReduced ? (
                <button
                  type="button"
                  className={styles.expertsReset}
                  onClick={() => onChange("expert_used_override", 0)}
                  title="Restore model native active expert count"
                >
                  NATIVE
                </button>
              ) : null}
            </div>
          ) : null}
          {reapSpec.supported ? (
            <div className={styles.reapRow} title={reapTooltip}>
              <span
                className={`${styles.expertsLabel}${
                  reapState.collectArmed
                    ? ` ${styles.reapBadgeRec}`
                    : reapState.effectivePrunePct > 0
                      ? ` ${styles.expertsLabelTuned}`
                      : ""
                }`}
              >
                VIRTUAL REAP
              </span>
              <SegmentSwitch
                ariaLabel="Virtual REAP expert compaction percentage"
                options={REAP_PRUNE_STEPS.map((pct) => ({
                  id: String(pct),
                  label: pct === 0 ? "OFF" : `${pct}%`,
                  disabled: pct > 0 && (!reapState.hasProfile || reapState.collectArmed),
                  title:
                    pct === 0
                      ? "Disable Virtual REAP (load all native experts)"
                      : !reapState.hasProfile
                        ? "Calibrate a REAP profile first via REC"
                        : reapState.collectArmed
                          ? "Disable REC first before compacting"
                          : `Prune bottom ${pct}% experts on load (zero disk edits)`,
                }))}
                selectedId={String(reapState.effectivePrunePct)}
                onSelect={(id) => {
                  const pct = Number(id) || 0;
                  patchConfig({
                    reap_profile: reapState.profileName,
                    reap_prune_pct: pct,
                    reap_collect: "off",
                  });
                }}
                size="compact"
                tone="accent"
                className="segment-switch--gpu-bezel segment-switch--cockpit-flag"
              />
              <span className={styles.reapMeta}>
                {reapProfiles.length > 1 ? (
                  <select
                    className={styles.reapSelect}
                    value={reapState.profileName}
                    onChange={(e) =>
                      patchConfig({
                        reap_profile: e.target.value,
                      })
                    }
                    aria-label="Virtual REAP profile"
                  >
                    {reapProfiles.map((p) => (
                      <option key={p.name} value={p.name}>
                        {p.name} ({formatReapTokens(p.total_tokens)})
                      </option>
                    ))}
                  </select>
                ) : (
                  <span
                    className={`${styles.reapBadge}${
                      reapState.effectivePrunePct > 0
                        ? ` ${styles.reapBadgeActive}`
                        : reapState.collectArmed
                          ? ` ${styles.reapBadgeRec}`
                          : ""
                    }`}
                  >
                    {reapState.activeProfile
                      ? `${reapState.activeProfile.name.toUpperCase()} · ${formatReapTokens(reapState.activeProfile.total_tokens)}${
                          reapState.effectivePrunePct > 0
                            ? ` · ${reapState.keptExperts}/${reapSpec.totalExperts}${
                                reapSavedGb > 0.05 ? ` (-${reapSavedGb.toFixed(1)}G)` : ""
                              }`
                            : ""
                        }`
                      : "NO PROFILE"}
                  </span>
                )}
                <button
                  type="button"
                  className={`${styles.reapBtn}${
                    reapState.collectArmed ? ` ${styles.reapBtnRecActive}` : ""
                  }`}
                  onClick={() => {
                    const nextCollect = !reapState.collectArmed;
                    patchConfig({
                      reap_profile: reapState.profileName,
                      reap_collect: nextCollect ? "on" : "off",
                      ...(nextCollect ? { reap_prune_pct: 0 } : {}),
                    });
                  }}
                  title={
                    reapState.collectArmed
                      ? "Disarm REAP saliency recording"
                      : reapState.hasProfile
                        ? "Arm associative RE-FEED on next launch (accumulates new tokens into this profile; sets prune to OFF while recording)"
                        : "Arm REAP saliency recording on next launch to calibrate this model"
                  }
                >
                  {reapState.collectArmed
                    ? "REC ARMED"
                    : reapState.hasProfile
                      ? "RE-FEED"
                      : "REC"}
                </button>
                {reapState.hasProfile ? (
                  <button
                    type="button"
                    className={`${styles.reapBtn} ${styles.reapBtnDanger}`}
                    onClick={() => void handleDeleteReap()}
                    title={`Delete "${reapState.profileName}" REAP profile`}
                  >
                    DEL
                  </button>
                ) : null}
              </span>
            </div>
          ) : null}
        </>
      ) : null}
    </div>
  );
}
