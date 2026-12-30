import { useState, type ReactNode } from "react";
import {
  loadConfigParamLegend,
  saveConfigParamLegend,
  type ConfigParamLegendState,
} from "../lib/storage";
import { configShellStyles } from "./ConfigTabShell";
import styles from "./ConfigParamLegend.module.css";

interface ConfigParamLegendProps {
  editorUnlocked: boolean;
  isDevActor?: boolean;
}

function LegendChip({
  children,
  className,
}: {
  children: ReactNode;
  className: string;
}) {
  return (
    <span className={`${styles.chip} ${className}`}>
      {children}
    </span>
  );
}

function LegendRow({ chip, label }: { chip: ReactNode; label: string }) {
  return (
    <div className={styles.row}>
      <div className={styles.chipSlot}>{chip}</div>
      <span className={styles.rowLabel}>{label}</span>
    </div>
  );
}

function LegendSection({
  title,
  children,
}: {
  title: string;
  children: ReactNode;
}) {
  return (
    <div className={styles.section}>
      <div className={styles.sectionTitle}>
        {title}
      </div>
      <div className={styles.sectionBody}>{children}</div>
    </div>
  );
}

/** CONFIG / PARAMETERS — value chip states and editor controls. */
export default function ConfigParamLegend({
  editorUnlocked,
  isDevActor = false,
}: ConfigParamLegendProps) {
  const [expanded, setExpanded] = useState(
    () => loadConfigParamLegend() === "open",
  );

  const setLegendState = (open: boolean) => {
    setExpanded(open);
    const state: ConfigParamLegendState = open ? "open" : "stowed";
    saveConfigParamLegend(state);
  };

  if (!editorUnlocked) {
    return (
      <span className={configShellStyles.hint}>
        Unlock EDITOR to customize values or add CLI flags · RESET TO DEFAULTS restores the shipped preset.
      </span>
    );
  }

  if (!expanded) {
    return (
      <button
        type="button"
        onClick={() => setLegendState(true)}
        className={configShellStyles.btn}
        title="Show value chip and control legend"
      >
        <span>LEGEND</span>
        <span className={styles.collapsedArrow}>▶</span>
      </button>
    );
  }

  return (
    <div className={styles.panel}>
      <button
        type="button"
        onClick={() => setLegendState(false)}
        className={styles.toggle}
        title="Collapse legend"
      >
        <span>Legend</span>
        <span className={styles.toggleArrow}>▼</span>
      </button>
      <div className={styles.grid}>
        <LegendSection title="Value chips">
          <LegendRow
            chip={
              <LegendChip className="value-chip value-chip--factory-default">
                32K
              </LegendChip>
            }
            label="Factory default"
          />
          <LegendRow
            chip={
              <LegendChip className="value-chip value-chip--user-default">
                64K
              </LegendChip>
            }
            label="Default you set (*)"
          />
          <LegendRow
            chip={
              <LegendChip className="value-chip value-chip--user-added">
                custom
              </LegendChip>
            }
            label="Value you added (+ add)"
          />
          <LegendRow
            chip={
              <LegendChip className="value-chip">
                opt
              </LegendChip>
            }
            label="Other available choice"
          />
          <LegendRow
            chip={
              <LegendChip className={`value-chip value-chip--hidden ${styles.chipHidden}`}>
                old
              </LegendChip>
            }
            label="Hidden — click eye to show"
          />
        </LegendSection>

        <LegendSection title="Controls">
          <LegendRow chip={<span className={`${styles.glyphAcc} ${styles.glyphSm}`}>*</span>} label="Set as default" />
          <LegendRow chip={<span className={`${styles.glyphDng} ${styles.glyphSm}`}>×</span>} label="Delete custom value" />
          <LegendRow
            chip={
              <svg width="12" height="12" viewBox="0 0 24 24" className={styles.glyphAcc}>
                <path
                  d="M3 12s4-7 9-7 9 7 9 7-4 7-9 7-9-7-9-7z"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="2"
                />
                <circle cx="12" cy="12" r="3" fill="none" stroke="currentColor" strokeWidth="2" />
              </svg>
            }
            label="Hide or show value"
          />
          <LegendRow chip={<span className={`${styles.glyphAcc} ${styles.glyphMd}`}>R</span>} label="Restore factory row" />
          <LegendRow chip={<span className={`${styles.glyphMut} ${styles.glyphBody}`}>◯</span>} label="Hide catalog-added row" />
          <LegendRow chip={<span className={`${styles.glyphAcc} ${styles.glyphMd}`}>E</span>} label="Edit catalog-added param" />
          <LegendRow chip={<span className={`${styles.glyphDng} ${styles.glyphMd}`}>D</span>} label="Delete catalog-added param" />
          {isDevActor && (
            <>
              <LegendRow chip={<span className={`${styles.glyphMut} ${styles.glyphBody}`}>☰</span>} label="Drag to reorder (DEV)" />
              <LegendRow chip={<span className={`${styles.glyphAcc} ${styles.glyphTiny}`}>ESS</span>} label="Curate Essentials (DEV)" />
              <LegendRow
                chip={<span className={styles.glyphRen}>REN</span>}
                label="Rename group (DEV)"
              />
            </>
          )}
        </LegendSection>
      </div>
      <p className={styles.note}>
        Factory parameter rows are wired to cockpit controls: add/delete your own values, hide/show shipped options, or change defaults.
      </p>
      <p className={styles.noteSub}>
        Params added via <span className={styles.noteWarn}>+ ADD NEW FROM CATALOG</span> appear at the top in{" "}
        <span className={styles.noteWarn}>USER-ADDED-FROM-CATALOG</span> with full edit &amp; delete control.{" "}
        <span className={styles.noteMut}>RESET TO DEFAULTS</span> restores the shipped template immediately while keeping binaries, endpoints, and per-model settings.
      </p>
    </div>
  );
}
