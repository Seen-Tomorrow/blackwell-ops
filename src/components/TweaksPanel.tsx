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
import type { ModelMetadata, UserEditedTemplateParam } from "../lib/types";
import {
  COMPAT_KEYS,
  countTuned,
  formatParamValue,
  isParamTuned,
  visibleParamValuesOf,
} from "../lib/engineSurfaces";
import { inspectMoeActiveExperts, resolveExpertUsedOverride } from "../lib/moeActiveExperts";
import SegmentSwitch from "./SegmentSwitch";
import styles from "./TweaksPanel.module.css";

const TWEAK_KEY_SET = new Set<string>(COMPAT_KEYS);

interface TweaksPanelProps {
  defs: UserEditedTemplateParam[];
  config: Record<string, unknown>;
  onChange: (key: string, value: string | number) => void;
  modelIsMoe?: boolean;
  modelMeta?: ModelMetadata | null;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  row?: boolean;
}

export default function TweaksPanel({
  defs,
  config,
  onChange,
  modelIsMoe = false,
  modelMeta = null,
  open: controlledOpen,
  onOpenChange,
  row = false,
}: TweaksPanelProps) {
  const [uncontrolledOpen, setUncontrolledOpen] = useState(false);
  const open = controlledOpen ?? uncontrolledOpen;
  const toggleOpen = () => {
    const next = !open;
    if (onOpenChange) onOpenChange(next);
    else setUncontrolledOpen(next);
  };
  const tweaks = defs.filter(
    (def) => TWEAK_KEY_SET.has(def.key) || (modelIsMoe && def.key === "moe_cache_cpu_share"),
  );
  const expertSpec = inspectMoeActiveExperts(modelMeta);
  const expertResolved = resolveExpertUsedOverride(modelMeta, config.expert_used_override);
  if (tweaks.length === 0 && !expertSpec.isMoe) return null;

  const changed = countTuned(tweaks, config) + (expertResolved.isReduced ? 1 : 0);
  // Two rows of three, sized for the tweaks we may add later rather than just today's.
  const TWEAK_COLUMNS = 3;
  const columns = Array.from({ length: TWEAK_COLUMNS }, (_, column) =>
    tweaks.filter((_, index) => index % TWEAK_COLUMNS === column),
  );

  return (
    <div
      className={`${styles.root}${
        row ? ` ${styles.rootRow}` : ""
      }${
        open ? "" : row ? ` ${styles.rootRowCollapsed}` : ` ${styles.rootCollapsed}`
      }`}
    >
      <button
        type="button"
        className={`${styles.head}${row ? ` ${styles.headRow}` : ""}`}
        onClick={toggleOpen}
        aria-expanded={open}
        title={open ? "Hide TWEAKS" : "Show TWEAKS"}
      >
        <span className={styles.label}>TWEAKS</span>
        <span className={styles.headRight}>
          <span
            className={styles.state}
            title="Tweak values that differ from the template"
          >
            {changed} customized
          </span>
          <span
            className={`${styles.chevron}${
              open ? ` ${styles.chevronOpen}` : ""
            }`}
            aria-hidden
          >
            ▶
          </span>
        </span>
      </button>
      {open ? (
        <>
          <div className={styles.tweaksGrid}>
            {columns.map((column, columnIndex) => (
              <div className={styles.tweaksCol} key={`tweak-col-${columnIndex}`}>
                {column.map((def) => {
                  const values = visibleParamValuesOf(def);
                  const current = String(config[def.key] ?? def.defaultValue ?? "");
                  return (
                    <Fragment key={def.key}>
                      <span
                        className={`${styles.tweakLabel}${
                          isParamTuned(def, config) ? ` ${styles.tweakLabelTuned}` : ""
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
        </>
      ) : null}
    </div>
  );
}
