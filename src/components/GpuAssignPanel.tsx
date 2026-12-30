import type { GpuInfo, VramManifest } from "../lib/types";
import { parseDeviceSelection } from "../lib/gpuSelection";
import SegmentSwitch from "./SegmentSwitch";
import styles from "./GpuAssignPanel.module.css";

function paramChipClass(active: boolean, disabled?: boolean): string {
  const base = active ? "value-chip-active" : "value-chip";
  return disabled ? `${base} ${styles.chipLocked}` : base;
}

function isSplitModeActive(split: unknown): boolean {
  const mode = String(split ?? "none").trim();
  return mode.length > 0 && mode.toUpperCase() !== "NONE";
}

/**
 * Multi-option segment switch — same chrome language as ASSISTED / FULL AUTO.
 * Thin wrapper over SegmentSwitch (compact + accent) with the legacy
 * `segment-switch--gpu-bezel` class so bezel CSS keeps matching.
 */
export function GpuSegmentSwitch({
  options,
  selectedId,
  disabled,
  ariaLabel,
  onSelect,
  title,
}: {
  options: { id: string; label: string; title?: string }[];
  selectedId: string;
  disabled?: boolean;
  ariaLabel: string;
  onSelect: (id: string) => void;
  title?: string;
}) {
  return (
    <SegmentSwitch
      options={options}
      selectedId={selectedId}
      disabled={disabled}
      ariaLabel={ariaLabel}
      onSelect={onSelect}
      title={title}
      size="compact"
      tone="accent"
      className={`segment-switch--gpu-bezel${disabled ? " segment-switch--gpu-bezel-disabled" : ""}`}
    />
  );
}


interface GpuAssignPanelProps {
  gpus: GpuInfo[];
  deviceValue: unknown;
  splitValue: unknown;
  splitValues: (string | number)[];
  selectedGpuIndices?: number[];
  onDeviceChange: (value: string) => void;
  onDeviceToggle?: (gpuIndex: number) => void;
  onSplitChange: (value: string | number) => void;
  /** FULL AUTO — hatched, non-interactive chrome. */
  chromeDisabled?: boolean;
  deviceLocked?: boolean;
  splitLocked?: boolean;
  hideSplitNone?: boolean;
  /** Hide tensor/row when provider spawn_profile.tensor_split is false. */
  hideTensorSplit?: boolean;
  /** Compact row for industrial-display-frame top chrome. */
  bezel?: boolean;
  /** @deprecated Split driver badge removed from chrome. Kept for call-site compat. */
  manifest?: VramManifest | null;
}

export default function GpuAssignPanel({
  gpus,
  deviceValue,
  splitValue,
  splitValues,
  selectedGpuIndices,
  onDeviceChange,
  onDeviceToggle,
  onSplitChange,
  chromeDisabled = false,
  deviceLocked = false,
  splitLocked = false,
  hideSplitNone = false,
  hideTensorSplit = false,
  bezel = false,
}: GpuAssignPanelProps) {
  if (gpus.length === 0) return null;

  const activeIndices = selectedGpuIndices?.length
    ? selectedGpuIndices
    : parseDeviceSelection(deviceValue, gpus);
  const activeSet = new Set(activeIndices);
  const deviceOptions = gpus.map((g) => ({ index: g.index, label: `GPU-${g.index}` }));
  const handleDeviceClick = (gpuIndex: number, label: string) => {
    if (onDeviceToggle) {
      onDeviceToggle(gpuIndex);
    } else {
      onDeviceChange(label);
    }
  };
  const visibleSplitValues = splitValues.filter((val) => {
    const mode = String(val).toLowerCase();
    if (hideSplitNone && mode === "none") return false;
    if (hideTensorSplit && (mode === "tensor" || mode === "row")) return false;
    return true;
  });
  const showSplitRow = gpus.length > 1;
  const chipDisabled = (locked: boolean) => chromeDisabled || locked;

  if (bezel) {
    const splitSegOpts = visibleSplitValues.map((val) => ({
      id: String(val),
      label: String(val).toUpperCase(),
    }));
    const splitSelectedId = (() => {
      const hit = splitSegOpts.find(
        (o) => o.id.toLowerCase() === String(splitValue).toLowerCase(),
      );
      return hit?.id ?? splitSegOpts[0]?.id ?? "";
    })();
    const devDisabled = chipDisabled(deviceLocked);

    return (
      <div
        className={`${styles.panel} ${styles.panelBezel}${chromeDisabled ? ` ${styles.chromeDisabled}` : ""}`}
        data-gpu-assign-panel
        data-bezel="1"
      >
        {/* Split first (content-hug), Device last (claims space to the right) */}
        <div className={`${styles.gridBezel}${!showSplitRow ? ` ${styles.gridBezelSolo}` : ""}`}>
          {showSplitRow && (
            <>
              <div className={`${styles.half} ${styles.halfBezel} ${styles.halfBezelSplit}`}>
                <div className={styles.splitHead}>
                  <span className={`${styles.label} ${styles.labelBezel}`}>Select split</span>
                </div>
                <GpuSegmentSwitch
                  ariaLabel="Split"
                  disabled={chipDisabled(splitLocked)}
                  selectedId={splitSelectedId}
                  options={splitSegOpts}
                  onSelect={(id) => onSplitChange(id)}
                />
              </div>
              <div className={styles.dividerBezel} aria-hidden />
            </>
          )}
          <div className={`${styles.half} ${styles.halfBezel} ${styles.halfBezelDevice}`}>
            <span className={`${styles.label} ${styles.labelBezel}`}>Select devices</span>
            <div
              className={[
                "segment-switch",
                "segment-switch--multi",
                "segment-switch--size-compact",
                "segment-switch--tone-accent",
                "segment-switch--gpu-bezel",
                "segment-switch--gpu-multi",
                devDisabled ? "segment-switch--disabled segment-switch--gpu-bezel-disabled" : "",
              ]
                .filter(Boolean)
                .join(" ")}
              role="group"
              aria-label="Device"
              title="Click GPUs to toggle (1 = solo, 2+ = split)"
            >
              {deviceOptions.map((opt) => {
                const isSelected = activeSet.has(opt.index);
                return (
                  <button
                    key={opt.label}
                    type="button"
                    disabled={devDisabled}
                    aria-pressed={isSelected}
                    onClick={() => {
                      if (devDisabled) return;
                      handleDeviceClick(opt.index, opt.label);
                    }}
                    className={[
                      "segment-switch__option",
                      isSelected ? "segment-switch__option--active" : "",
                      devDisabled ? "segment-switch__option--disabled" : "",
                    ]
                      .filter(Boolean)
                      .join(" ")}
                  >
                    {opt.label}
                  </button>
                );
              })}
            </div>
          </div>
        </div>
      </div>
    );
  }

  return (
    <div
      className={`${styles.panel}${chromeDisabled ? ` ${styles.chromeDisabled}` : ""}`}
      data-gpu-assign-panel
    >
      <div className={`${styles.grid}${!showSplitRow ? ` ${styles.gridSolo}` : ""}`}>
        {showSplitRow && (
          <>
            <div className={`${styles.half} ${styles.halfSplit}`}>
              <span className={`${styles.label} ${styles.labelSplit}`}>Select split</span>
              <div className={`${styles.chips} config-chip-row`}>
                {visibleSplitValues.map((val) => (
                  <button
                    key={String(val)}
                    type="button"
                    disabled={chipDisabled(splitLocked)}
                    onClick={() => onSplitChange(val)}
                    className={paramChipClass(
                      String(splitValue).toLowerCase() === String(val).toLowerCase(),
                      chromeDisabled || splitLocked,
                    )}
                  >
                    {String(val)}
                  </button>
                ))}
              </div>
            </div>
            <div className={styles.divider} aria-hidden />
          </>
        )}
        <div className={`${styles.half} ${styles.halfDevice}`}>
          <span className={styles.label}>Select devices</span>
          <div className={`${styles.chips} config-chip-row`}>
            {deviceOptions.map((opt) => {
              const isSelected = activeSet.has(opt.index);
              return (
                <button
                  key={opt.label}
                  type="button"
                  disabled={chipDisabled(deviceLocked)}
                  aria-pressed={isSelected}
                  onClick={() => handleDeviceClick(opt.index, opt.label)}
                  className={paramChipClass(isSelected, chromeDisabled || deviceLocked)}
                >
                  {opt.label}
                </button>
              );
            })}
          </div>
        </div>
      </div>
    </div>
  );
}
