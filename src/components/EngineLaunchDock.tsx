import type { ReactNode } from "react";
import type { ConfigViewMode, ModelEntry, StackEntry } from "../lib/types";
import type { LaunchDockPosition } from "../lib/storage";
import RunningEnginesPanel from "./RunningEnginesPanel";
import styles from "./EngineLaunchDock.module.css";

/**
 * Shared launch dock — rendered at the BOTTOM bar or the RIGHT RAIL.
 * The orchestrator owns all launch/config state and passes slices down;
 * this component is pure presentational structure for the two dock layouts.
 *
 * Position-specific differences (wrapper, warning text, replace-confirm id,
 * running-engines panel, custom-flags placement) are handled here so the
 * duplicated alias/port/action markup lives in exactly ONE place.
 */
export default function EngineLaunchDock(props: EngineLaunchDockProps) {
  const {
    position,
    showRightColumn: _showRightColumn = false,
    // flags pill (bottom only)
    launchDockCollapsed = false,
    onExpandCollapsedDock = () => {},
    // warnings
    fullAutoFixed,
    modelIsDraftOnly,
    // custom flags renderer
    renderCustomFlags,
    uiDensityCompact,
    configView,
    // alias
    aliasDisplayValue,
    aliasIsUserSet,
    aliasShowClr,
    autoAlias,
    onAliasChange,
    onAliasFocus,
    onAliasBlur,
    onAliasClear,
    // port
    portRow,
    // action
    isDev,
    onOpenNobsproofCmd,
    onOpenLlamaBenchCmd,
    onToggleNsysProfile,
    nsysProfileArmed = false,
    launchDisabled,
    replaceLaunchConfirmOpen,
    onCancelReplaceLaunch,
    acknowledgeReplaceLaunch,
    onLaunchClick,
    launchHint,
    launchAck,
    customFlagsReplaceActive,
    customFlagsLaunchActive,
    isCustomProvider,
    hasModel,
    selectedProfileIsBuilding,
    specNeedsExternalDraft,
    draftPathValid,
    // rail running engines
    enginesInRail,
    stack,
    models,
    selectedSlotIdx,
    onSelectEngine,
    secondarySlotIdx = null,
    onPinSecondary,
    isHotSwapStale,
    onHotSwap,
  } = props;

  const rail = position === "right";
  const collapsed = !rail && launchDockCollapsed;

  const renderWarnings = () => (
    <>
      {modelIsDraftOnly && (
        <div
          className={`${styles.mtpWarn}${rail ? ` ${styles.mtpWarnRail}` : ""}`}
          role="status"
        >
          <span className={styles.mtpWarnTitle}>{fullAutoFixed ? "Wrong model" : "Draft model"}</span>
          {" — "}
          <span className={styles.mtpWarnDetail}>
            {fullAutoFixed
              ? "This file is a draft helper, not a main model. Pick a full chat model from the list."
              : "Cannot launch draft GGUF as main. Filter catalog to MAIN and pick the base model."}
          </span>
        </div>
      )}
    </>
  );

  const renderAliasPort = () => (
    <div className={`${styles.meta}${rail ? ` ${styles.metaRail}` : ""}`}>
      <div className={styles.alias}>
        <span
          className={styles.label}
          title={
            aliasIsUserSet
              ? "Alias — user set"
              : `Alias — autoset to ${autoAlias}`
          }
        >
          Alias
        </span>
        <div
          className={`${styles.aliasField}${
            aliasShowClr ? ` ${styles.aliasFieldHasClr}` : ""
          }`}
        >
          <input
            type="text"
            value={aliasDisplayValue}
            onFocus={onAliasFocus}
            onBlur={onAliasBlur}
            onChange={(e) => onAliasChange(e.target.value)}
            title={
              aliasIsUserSet
                ? "User-set launch alias"
                : `Autoset to ${autoAlias} — updates as engines start/stop`
            }
            className={`${styles.aliasInput} ${
              aliasIsUserSet
                ? `value-chip-active ${styles.aliasInputUser}`
                : "value-chip"
            }`}
          />
          {aliasShowClr ? (
            <button
              type="button"
              className={styles.aliasClr}
              title={`Clear custom alias — revert to ${autoAlias}`}
              onMouseDown={(e) => e.preventDefault()}
              onClick={onAliasClear}
            >
              CLR
            </button>
          ) : null}
        </div>
      </div>
      {portRow && (
        <div className={styles.port}>
          {portRow}
        </div>
      )}
    </div>
  );

  const renderAction = (replaceId: string) => (
    <div className={`${styles.action}${rail ? ` ${styles.actionRail}` : ""}`}>
      {replaceLaunchConfirmOpen && (
        <div
          className={styles.replaceConfirm}
          role="alertdialog"
          aria-labelledby={replaceId}
        >
          <p id={replaceId} className={styles.replaceConfirmNote}>
            <span className={styles.replaceConfirmTitle}>Replace mode</span>
            {" — "}
            panel settings are ignored. Only your custom flags are sent to the engine.
          </p>
          <div className={styles.replaceConfirmActions}>
            <button
              type="button"
              onClick={acknowledgeReplaceLaunch}
              className={styles.replaceConfirmLaunch}
            >
              Launch anyway
            </button>
            <button
              type="button"
              onClick={onCancelReplaceLaunch}
              className={styles.replaceConfirmCancel}
            >
              Cancel
            </button>
          </div>
        </div>
      )}
      <button
        onClick={onLaunchClick}
        disabled={launchDisabled}
        title={
          launchDisabled
            ? !hasModel
              ? "Select a model first"
              : modelIsDraftOnly
                ? "Draft models cannot launch as mains"
                : selectedProfileIsBuilding
                  ? "Binary profile is building"
                  : specNeedsExternalDraft && !draftPathValid
                    ? "Select a draft model for speculative decoding"
                    : "Launch blocked"
            : customFlagsReplaceActive
              ? "REPLACE mode — panel config is bypassed; only custom flags are used"
              : customFlagsLaunchActive
                ? "APPEND mode — custom flags are added to panel config"
                : isCustomProvider
                  ? "Custom provider — VRAM forecast does not block launch"
                  : undefined
        }
        className={`config-launch-btn ${styles.launchBtn}${launchAck ? ` ${styles.launchAck}` : ""}${customFlagsLaunchActive ? ` ${styles.launchBtnCustomActive}` : ""}`}
      >
        {customFlagsLaunchActive && (
          <span
            className={`${styles.launchBtnCustomWarn}${
              customFlagsReplaceActive ? "" : ` ${styles.launchBtnCustomWarnAppend}`
            }`}
          >
            Custom engine config active
          </span>
        )}
        <span className={styles.launchBtnLabel}>LAUNCH ENGINE</span>
        <span className={styles.launchBtnHint}>
          {launchHint ?? "Ctrl+Enter"}
        </span>
      </button>
      <div className={styles.aux}>
        <button
          type="button"
          onClick={onOpenLlamaBenchCmd}
          disabled={launchDisabled}
          className={styles.auxBtn}
          title="llama-bench — map launch knobs → industry bench in external CMD. Edit config/llama-bench/defaults.json for -p/-n sweeps."
        >
          BENCH
        </button>
        <button
          type="button"
          onClick={onOpenNobsproofCmd}
          disabled={launchDisabled}
          className={styles.auxBtn}
          title="Open the exact launch CLI in a new CMD window"
        >
          CMD
        </button>
        {isDev && (
          <button
            type="button"
            onClick={onToggleNsysProfile}
            className={`${styles.nsysBtn}${nsysProfileArmed ? ` ${styles.nsysBtnOn}` : ""}`}
            title={
              nsysProfileArmed
                ? "Nsight ON — next Launch wraps llama-server in nsys. Fusion/bench/stop stay in-app. Stop finalizes config/nsys/*.nsys-rep. Click to disarm."
                : "Nsight OFF — click to arm. Next Launch wraps the engine in nsys (same slot, not an external CMD). Edit config/nsys/defaults.json for trace flags."
            }
          >
            NSYS
          </button>
        )}
      </div>
    </div>
  );

  // ── Rail variant (full-height right column) ─────────────────────────────
  if (rail) {
    return (
      <div className={styles.railLaunch}>
        <div className={`${styles.dock} ${styles.dockRail}`}>
          <div className={`${styles.content} ${styles.contentRail}`}>
            {enginesInRail && onSelectEngine && models && (
              <RunningEnginesPanel
                stack={stack}
                models={models}
                selectedSlotIdx={selectedSlotIdx ?? null}
                onSelectEngine={onSelectEngine}
                secondarySlotIdx={secondarySlotIdx}
                onPinSecondary={onPinSecondary}
                variant="rail"
                isHotSwapStale={isHotSwapStale}
                onHotSwap={onHotSwap}
              />
            )}
            {renderWarnings()}
            <div className={`${styles.grid} ${styles.gridRail}`}>
              {configView === "full" && (
                <div className={`${styles.railFlags} eink-scrollbar`}>
                  {renderCustomFlags("rail")}
                </div>
              )}
              {renderAliasPort()}
              {renderAction("replace-confirm-title-rail")}
            </div>
          </div>
        </div>
      </div>
    );
  }

  // ── Bottom variant (full-width bottom bar) ──────────────────────────────
  return (
    <div className={styles.dock}>
      <div className={styles.content}>
        {launchDockCollapsed && customFlagsLaunchActive && configView === "full" && (
          <button
            type="button"
            onClick={onExpandCollapsedDock}
            className={styles.flagsPill}
            title="Expand dock to edit custom flags"
          >
            CUSTOM FLAGS {customFlagsReplaceActive ? "REPLACE" : "APPEND"} — click to expand
          </button>
        )}
        {renderWarnings()}
        <div className={`${styles.grid}${collapsed ? ` ${styles.gridCollapsed}` : ""}`}>
          <div className={styles.left}>
            {renderAliasPort()}
            {!uiDensityCompact && !launchDockCollapsed && renderCustomFlags("bar")}
          </div>
          {renderAction("replace-confirm-title")}
        </div>
      </div>
    </div>
  );
}

export interface EngineLaunchDockProps {
  position: LaunchDockPosition;
  showRightColumn?: boolean;
  /** Bottom: collapsed flags pill. */
  launchDockCollapsed?: boolean;
  onExpandCollapsedDock?: () => void;
  /** Warnings. */
  fullAutoFixed: boolean;
  modelIsDraftOnly: boolean;
  /** Custom flags block renderer (orchestrator owns editor state + popover). */
  renderCustomFlags: (variant?: "bar" | "rail") => ReactNode;
  uiDensityCompact: boolean;
  configView: ConfigViewMode;
  /** Alias. */
  aliasDisplayValue: string;
  aliasIsUserSet: boolean;
  aliasShowClr: boolean;
  autoAlias: string;
  onAliasChange: (value: string) => void;
  onAliasFocus: (e: React.FocusEvent<HTMLInputElement>) => void;
  onAliasBlur: () => void;
  onAliasClear: () => void;
  /** Port param row (rendered by the orchestrator's shared row renderer). */
  portRow: ReactNode | null;
  /** Launch action. */
  isDev: boolean;
  onOpenNobsproofCmd: () => void;
  onOpenLlamaBenchCmd: () => void;
  onToggleNsysProfile: () => void;
  nsysProfileArmed?: boolean;
  launchDisabled: boolean;
  replaceLaunchConfirmOpen: boolean;
  onCancelReplaceLaunch: () => void;
  acknowledgeReplaceLaunch: () => void;
  onLaunchClick: () => void;
  launchHint?: string;
  launchAck: boolean;
  customFlagsReplaceActive: boolean;
  customFlagsLaunchActive: boolean;
  isCustomProvider: boolean;
  hasModel: boolean;
  selectedProfileIsBuilding: boolean;
  specNeedsExternalDraft: boolean;
  draftPathValid: boolean;
  /** Rail: running engines panel. */
  enginesInRail: boolean;
  stack: StackEntry[];
  models?: ModelEntry[];
  selectedSlotIdx: number | null;
  onSelectEngine?: (slotIdx: number) => void;
  secondarySlotIdx?: number | null;
  onPinSecondary?: (slotIdx: number) => void;
  isHotSwapStale?: (entry: StackEntry) => boolean;
  onHotSwap?: (entry: StackEntry) => void;
}
