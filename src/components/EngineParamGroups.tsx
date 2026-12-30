import {
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type ReactNode,
} from "react";
import type {
  ConfigViewMode,
  UserEditedTemplateParam,
} from "../lib/types";
import type { SpecCapability } from "../lib/specDraft";
import { filterParamValuesForConfigView } from "../lib/launchProfile";
import { paramValuesMatch } from "../lib/paramConfigResolve";
import { formatCtxChipLabel } from "../lib/sliderParamUtils";
import {
  essentialsSpecChipLabel,
  specTypeNeedsExternalDraft,
} from "../lib/specDraft";
import {
  SPEC_PROFILE_MTP,
  SPEC_PROFILE_DFLASH,
} from "../lib/specProfiles";
import SliderParam from "./SliderParam";
import styles from "./EngineParamGroups.module.css";

export function configChipOptionClass(active: boolean): string {
  return `${styles.segOpt}${active ? ` ${styles.segOptActive}` : ""}`;
}

/**
 * Engine-config param chip rail — renders value options as one continuous bezel
 * track with a sliding accent thumb, same language as the cockpit VISION/FLASH/LOAD
 * flag segments (no per-value separators). Theme tokens only. Children must be the
 * option buttons (rendered with data-seg-i for measurement).
 */
export function ConfigChipSegment({
  activeIndex,
  ariaLabel,
  surface = "eink",
  children,
}: {
  activeIndex: number;
  ariaLabel: string;
  surface?: "eink" | "dock";
  children: ReactNode[];
}) {
  const rootRef = useRef<HTMLDivElement>(null);
  const [thumb, setThumb] = useState({ left: 2, top: 2, width: 0, height: 0 });

  useLayoutEffect(() => {
    const root = rootRef.current;
    if (!root) return;
    const measure = () => {
      const slot = root.querySelector<HTMLElement>(`[data-seg-i="${activeIndex}"]`);
      if (!slot) return;
      // offset* is relative to the rail — works when chips wrap to a 2nd row
      // (a full-height thumb would paint both rows and look like dual selection).
      const left = slot.offsetLeft;
      const top = slot.offsetTop;
      const width = slot.offsetWidth;
      const height = slot.offsetHeight;
      setThumb((prev) =>
        prev.left === left && prev.top === top && prev.width === width && prev.height === height
          ? prev
          : { left, top, width, height },
      );
    };
    measure();
    if (typeof ResizeObserver !== "undefined") {
      const ro = new ResizeObserver(measure);
      ro.observe(root);
      root.querySelectorAll("[data-seg-i]").forEach((el) => ro.observe(el));
      return () => ro.disconnect();
    }
    window.addEventListener("resize", measure);
    return () => {
      window.removeEventListener("resize", measure);
    };
  }, [activeIndex, children.length]);

  return (
    <div
      ref={rootRef}
      className={`${styles.valueSegment}${surface === "eink" ? ` ${styles.valueSegmentEink}` : ""}`}
      role="group"
      aria-label={ariaLabel}
      style={
        {
          "--seg-thumb-left": `${thumb.left}px`,
          "--seg-thumb-top": `${thumb.top}px`,
          "--seg-thumb-width": `${thumb.width}px`,
          "--seg-thumb-height": `${thumb.height}px`,
        } as CSSProperties
      }
    >
      <span className={styles.valueSegmentThumb} aria-hidden />
      {children}
    </div>
  );
}

function paramRowKey(def: UserEditedTemplateParam, idx?: number): string {
  return `${def.key || "param"}-${def.order}-${idx ?? 0}`;
}

const BASE_PORT_CHIP_TOOLTIP = "Set your starting port, we will increment from here";

export const SPEC_DECODING_GROUP = "SPECULATIVE-DECODING"; // legacy label only

function resolveParallelSlots(
  config: Record<string, unknown>,
  params: UserEditedTemplateParam[],
): number {
  const raw = config.parallel;
  if (raw != null && raw !== "") {
    const n = Number(raw);
    if (Number.isFinite(n) && n > 0) return n;
  }
  const parallelDef = params.find((p) => p.key === "parallel");
  const fallback = parallelDef?.defaultValue ?? parallelDef?.values?.[0] ?? 1;
  const n = Number(fallback);
  return Number.isFinite(n) && n > 0 ? n : 1;
}

const SPEC_TYPE_BY_CAPABILITY: Record<SpecCapability, string> = {
  dflash: "draft-dflash",
  mtp: "draft-mtp",
  eagle3: "draft-eagle3",
};

function filterSpecTypeValues(
  values: (string | number)[],
  caps: SpecCapability[],
  essentialsSimpleMode?: boolean,
): (string | number)[] {
  // draft-mtp is a manual lane: baked-in nextn or a user-picked external head.
  // Detection only labels it; launch validates the head, so never hide the value.
  const allowed = new Set<string>(["draft-mtp"]);
  for (const cap of caps) {
    if (essentialsSimpleMode && cap !== "mtp" && cap !== "dflash") continue;
    allowed.add(SPEC_TYPE_BY_CAPABILITY[cap]);
  }
  return values.filter((v) => {
    const s = String(v).toLowerCase();
    if (essentialsSimpleMode) return allowed.has(s);
    if (s.startsWith("ngram") || s === "draft-simple") return true;
    return allowed.has(s);
  });
}

function applyEssentialsSpecPreset(
  _specType: string,
  _updateParam: (key: string, value: string | number) => void,
): void {
  // Profile templates own defaults — Boost no longer pushes hardcoded presets.
}

const GROUP_LABEL_OVERRIDES: Record<string, string> = {
  "ABOVE-CONFIG-LEFT": "MEMORY",
  "ABOVE-CONFIG-RIGHT": "MEMORY",
};

// Group metadata derived dynamically from template — no hardcoded group names.
export interface ParamGroupMeta { id: string; label: string; alwaysOpen: boolean }
export function deriveParamGroups(groupKeys: string[]): ParamGroupMeta[] {
  return groupKeys.map(id => ({
    id,
    label: GROUP_LABEL_OVERRIDES[id] ?? id.toUpperCase(),
    alwaysOpen: id === 'Core' || id === 'Performance', // Core/Performance always open by convention
  }));
}

export { resolveParallelSlots };

/**
 * Shared read-only state the param-group render helpers need. The orchestrator
 * builds this once (useMemo) and passes it down — no prop-drilling through the
 * section tree.
 */
export interface ParamGroupsCtx {
  config: Record<string, any>;
  fullAutoFixed: boolean;
  configView: ConfigViewMode;
  specCapabilities: SpecCapability[];
  specSimpleMode: boolean;
  providerDefaultKeys: Set<string>;
  updateParam: (key: string, value: string | number) => void;
  allParamsResolved: UserEditedTemplateParam[];
  groupedParams: Record<string, UserEditedTemplateParam[]>;
  collapsedGroups: Set<string>;
  toggleGroup: (groupId: string) => void;
}

/** Param row renderer (chip or slider). Pure — reads state from `ctx`. */
export function renderParamRow(
  ctx: ParamGroupsCtx,
  def: UserEditedTemplateParam,
  isLocked?: boolean,
  rowIdx?: number,
  opts?: { surface?: "eink" | "dock"; rail?: boolean },
): ReactNode {
  const surface = opts?.surface ?? "eink";
  const isDock = surface === "dock";
  const isDockRail = isDock && Boolean(opts?.rail);
  const { config, fullAutoFixed, configView, specCapabilities, specSimpleMode, providerDefaultKeys, updateParam, allParamsResolved } = ctx;
  // Merge values + userAddedValues (user-added params from ConfigPage admin edit)
  const seenVals = new Set((def.values || []).map(v => String(v)));
  const allValues = [...(def.values || []), ...(def.userAddedValues || []).filter(v => !seenVals.has(String(v)))];
  // Full Auto hides the chip matrix; if chips ever show, use essentials filter
  // (not "full") so essentialsHiddenValues still apply.
  let baseValues = filterParamValuesForConfigView(
    def,
    allValues,
    fullAutoFixed ? "essentials" : configView,
  );
  if (def.key === "spec_type" && specCapabilities.length > 0) {
    baseValues = filterSpecTypeValues(baseValues, specCapabilities, specSimpleMode);
  }
  const currentValue = config[def.key];

  // Yellow accent: user-added params (not in provider default params, not system-injected via dock)
  const isUserAdded = providerDefaultKeys.size > 0 && !providerDefaultKeys.has(def.key) && !def.dock;

  // ── Slider ptype — render range input instead of value chips ───────────
  if (def.ptype === 'slider') {
    const ctxNumeric =
      def.key === "ctx"
        ? (typeof currentValue === "number" ? currentValue : parseInt(String(currentValue), 10))
        : 0;
    const ctxSlotCount = def.key === "ctx" ? resolveParallelSlots(config, allParamsResolved) : 1;
    const ctxPerSlot =
      def.key === "ctx" && ctxSlotCount > 1 && Number.isFinite(ctxNumeric) && ctxNumeric > 0
        ? Math.floor(ctxNumeric / ctxSlotCount)
        : 0;
    return (
      <div
        key={paramRowKey(def, rowIdx)}
        className={`${styles.paramRow} ${styles.sliderParamRow}${isLocked ? ` ${styles.paramRowLocked}` : ""}`}
      >
        <div className={`${styles.userRail}${isUserAdded ? ` ${styles.userBar}` : ""}`} />
        <span
          className={`${styles.paramLabel} ${styles.sliderParamLabel}${!isDock ? ` ${styles.paramLabelEink}` : ""}${def.key === "ctx" && ctxPerSlot > 0 ? ` ${styles.sliderParamLabelAuto}` : ""}${isUserAdded ? ` ${styles.userLabel}` : ""}`}
          title={def.key === "ctx" && ctxPerSlot > 0
            ? `${formatCtxChipLabel(ctxNumeric)} (${ctxNumeric}) ÷ ${ctxSlotCount} slots = ${formatCtxChipLabel(ctxPerSlot)} per slot`
            : def.label}
        >
          {def.label}
        </span>
        <div className={styles.sliderField}>
          <SliderParam
            paramKey={def.key}
            currentValue={currentValue}
            defaultValue={def.defaultValue}
            onChange={(v) => updateParam(def.key, v)}
            step={def.step ?? 1024}
            values={baseValues}
            perSlotReserve={ctxSlotCount > 1}
            perSlotTokens={ctxPerSlot > 0 ? ctxPerSlot : undefined}
            perSlotTitle={
              ctxPerSlot > 0
                ? `Per slot: ${formatCtxChipLabel(ctxNumeric)} (${ctxNumeric}) ÷ ${ctxSlotCount}`
                : undefined
            }
          />
        </div>
      </div>
    );
  }

  const renderedValues = baseValues;

  return (
    <div
      key={paramRowKey(def, rowIdx)}
      className={`${styles.paramRow}${isDock ? ` ${styles.paramRowDock}` : ""}${isDockRail ? ` ${styles.paramRowDockRail}` : ""}${isLocked ? ` ${styles.paramRowLocked}` : ""}`}
    >
      {!isDock && <div className={`${styles.userRail}${isUserAdded ? ` ${styles.userBar}` : ""}`} />}
      <span
        className={`${styles.paramLabel}${isDock ? ` ${styles.paramLabelDock}` : ` ${styles.paramLabelEink}`}${isUserAdded ? ` ${styles.userLabel}` : ""}`}
        title={def.label}
      >
        {specSimpleMode && def.key === "spec_type" ? "MODE" : def.label}
      </span>

      <div className={`${styles.chipRow}${isDock ? ` ${styles.chipRowDock}` : ""}`}>
        <ConfigChipSegment
          activeIndex={Math.max(0, renderedValues.findIndex((v) => paramValuesMatch(currentValue, v)))}
          ariaLabel={`${def.label} values`}
          surface={surface}
        >
          {renderedValues.map((val, valIdx) => {
            const active = paramValuesMatch(currentValue, val);
            return (
              <button
                key={`${paramRowKey(def, rowIdx)}-val-${valIdx}-${String(val)}`}
                type="button"
                tabIndex={isLocked ? -1 : 0}
                data-seg-i={valIdx}
                data-selected={active ? "1" : undefined}
                title={def.key === "base_port" ? BASE_PORT_CHIP_TOOLTIP : undefined}
                onClick={() => {
                  if (isLocked) return;
                  updateParam(def.key, val);
                  if (def.key === "spec_type") {
                    if (specSimpleMode) {
                      applyEssentialsSpecPreset(String(val), updateParam);
                    }
                    // MTP (and other non-external modes) must not keep a DFlash draft path.
                    if (!specTypeNeedsExternalDraft(String(val))) {
                      updateParam("spec_draft_model", "off");
                    }
                  }
                }}
                className={configChipOptionClass(active)}
              >
                {specSimpleMode && def.key === "spec_type"
                  ? essentialsSpecChipLabel(String(val))
                  : String(val)}
              </button>
            );
          })}
        </ConfigChipSegment>
      </div>
    </div>
  );
}

/** A single param group tile (header + rows). Pure — reads `ctx`. */
export function renderParamGroup(
  ctx: ParamGroupsCtx,
  group: ParamGroupMeta,
): ReactNode {
  const {
    groupedParams,
    collapsedGroups,
    toggleGroup,
  } = ctx;

  if (
    group.id === SPEC_DECODING_GROUP
    || group.id === SPEC_PROFILE_MTP
    || group.id === SPEC_PROFILE_DFLASH
  ) {
    // Cockpit owns Boost + profile knobs. Classic chip block removed for profile groups.
    return null;
  }

  const groupParams = groupedParams[group.id];

  if (!groupParams || groupParams.length === 0) return null;

  const isCollapsed = collapsedGroups.has(group.id);

  return (
    <div key={group.id}>
      {group.alwaysOpen ? (
        <div className={styles.groupHeader}>
          <span className={styles.groupHeaderLabel}>{group.label}</span>
        </div>
      ) : (
        <div className={styles.groupHeader}>
          <button
            type="button"
            onClick={() => toggleGroup(group.id)}
            className={styles.groupToggleBtn}
          >
            <span className={styles.groupArrow}>{isCollapsed ? "▶" : "▼"}</span>
            <span className={styles.groupHeaderLabel}>{group.label}</span>
            <span className={styles.groupCount}>({groupParams.length})</span>
          </button>
        </div>
      )}

      {!isCollapsed && (
        <div className={styles.groupList}>
          {groupParams.map((def, i) => renderParamRow(ctx, def, false, i))}
        </div>
      )}
    </div>
  );
}
