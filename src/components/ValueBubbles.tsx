/**
 * ValueBubbles — Render parameter values as clickable bubbles.
 *
 * STYLING (theme value-chip tokens — not Tailwind cfg-bord--acc/N):
 * - Idle              → .value-chip
 * - Selected          → .value-chip-active
 * - Factory default   → .value-chip--factory-default
 * - User-set default  → .value-chip--user-default
 * - User-added value  → .value-chip--user-added
 * - Hidden            → .value-chip--hidden
 */

import React, { useState, useCallback, useMemo } from "react";
import { compareParamValues, isNumericLiteral } from "../lib/paramValueSort";
import styles from "./ValueBubbles.module.css";

type ValueBubbleItem = { val: string | number; isUserAdded: boolean };

interface ValueBubblesProps {
  paramKey: string;
  editorUnlocked?: boolean;     // CONFIG editor unlocked — show value/row controls
  currentValue?: string | number; // the value currently selected for this model+provider
  onOverrideChange?: (value: string | number) => void;   // user selects a different value
  addValue?: (value: string | number) => void;            // admin adds new value to param's available list
  toggleHiddenValue?: (_key: string, value: string | number) => void;
  hiddenValues?: (string | number)[];
  /** Toggle value out of Essentials engine view only. */
  toggleEssentialsHiddenValue?: (_key: string, value: string | number) => void;
  essentialsHiddenValues?: (string | number)[];
  availableValues?: (string | number)[];
  userAddedValues?: (string | number)[];
  /** Current default for this param (what the UI shows as selected by default). */
  defaultValue?: string | number;
  /** Factory default from provider default config — never changes. Used to distinguish factory vs admin-set defaults. */
  factoryDefault?: string | number;
  onChangeDefault?: (value: string | number) => void;  // admin marks this value as the new default
  ptype?: 'switch' | 'switch_onoff' | 'switch_inverted' | 'arg_select' | 'arg_select_double' | 'slider' | 'path_scanner' | 'logic_only';
  /** Called when user clicks × on override bubble to clear it. */
  onClearOverride?: () => void;
  /** Opens editor for this specific value's sub_params (admin only). */
  onEditValue?: (value: string | number) => void;
  removeValue?: (value: string | number) => void;
  /**
   * When set, × only shown if true. Default: allow all when removeValue is set.
   * Used for protected groups: factory values hide-only; user values removable.
   */
  canRemoveValue?: (value: string | number, isUserAdded: boolean) => boolean;
  /** Sub-params injected by Rust templates.rs when a specific value is selected (e.g. MOE_OPTIMAL). */
  subParams?: Record<string, string[]>;
}

export default function ValueBubbles({
  paramKey,
  editorUnlocked = false,
  currentValue = "",
  onOverrideChange,
  addValue,
  toggleHiddenValue,
  hiddenValues = [],
  toggleEssentialsHiddenValue,
  essentialsHiddenValues = [],
  availableValues,
  userAddedValues = [],
  defaultValue,
  factoryDefault,
  onChangeDefault,
  onEditValue,
  removeValue,
  canRemoveValue,
  ptype,
  onClearOverride,
  subParams,
}: ValueBubblesProps) {
  const [inputValue, setInputValue] = useState("");
  const [expandedSubs, setExpandedSubs] = useState<Record<string, boolean>>({});

  // ── Build unified display list (template values + user-added), deduped + sorted ──
  const allDisplayValues = useMemo(() => {
    const seen = new Set<string>();
    const userAddedSet = new Set((userAddedValues || []).map((v) => String(v)));
    const items: ValueBubbleItem[] = [];

    if (availableValues) {
      for (const v of availableValues) {
        const key = String(v);
        if (!seen.has(key)) {
          seen.add(key);
          items.push({ val: v, isUserAdded: userAddedSet.has(key) });
        }
      }
    }
    for (const v of userAddedValues || []) {
      const key = String(v);
      if (!seen.has(key)) {
        seen.add(key);
        items.push({ val: v, isUserAdded: true });
      }
    }
    if (items.length > 1 && items.every((i) => isNumericLiteral(i.val))) {
      return items.sort((a, b) => compareParamValues(a.val, b.val));
    }
    return items;
  }, [availableValues, userAddedValues]);

  // ── Submit value from input field ─────────────────────────────────────────────
  const submitValue = useCallback(() => {
    const trimmed = inputValue.trim();
    if (!trimmed) return;

    let parsed: string | number;
    if (/^-?\d+$/.test(trimmed)) parsed = parseInt(trimmed, 10);
    else if (/^-?\d+\.\d+$/.test(trimmed)) parsed = parseFloat(trimmed);
    else parsed = trimmed;

    if (addValue) {
      addValue(parsed);
      setInputValue("");
      return;
    }
    if (onOverrideChange) {
      onOverrideChange(parsed);
      setInputValue("");
    }
  }, [inputValue, addValue, onOverrideChange]);

  // ── Check if a value is hidden from catalog ───────────────────────────────────
  const isHidden = useCallback((val: string | number): boolean =>
    hiddenValues.some(hv => String(hv) === String(val)),
  [hiddenValues]);

  const isEssentialsHidden = useCallback((val: string | number): boolean =>
    essentialsHiddenValues.some((hv) => String(hv) === String(val)),
  [essentialsHiddenValues]);

  // ── Sub-args for a given value (from subParams mapping, case-insensitive key lookup) ─
  const getSubArgs = (val: string | number): string[] => {
    if (!subParams) return [];
    const normalized = String(val).toUpperCase();
    for (const [key, args] of Object.entries(subParams)) {
      if (key.toUpperCase() === normalized) return args;
    }
    return subParams[String(val)] || []; // fallback to exact match
  };
  const hasSubArgs = (val: string | number): boolean =>
    getSubArgs(val).length > 0;

  // ── Render single bubble ───────────────────────────────────────────────────────
  const renderBubble = (item: ValueBubbleItem, idx: number) => {
    const { val, isUserAdded } = item;
    const selected = String(val) === String(currentValue);
    const hidden = isHidden(val);
    const essHidden = isEssentialsHidden(val);

    // Hidden value — shown greyed-out with eye icon to un-hide
    if (hidden) {
      return (
        <span key={`hidden-${paramKey}-${idx}`}
          className={`value-chip value-chip--hidden ${styles.bubbleHidden}`}>
          {String(val)}
          {editorUnlocked && toggleHiddenValue && (
            <button onClick={() => toggleHiddenValue(paramKey, val)}
              className={`${styles.eyeBtn} ${styles.eyeBtnNoPad}`}
              title="Show value in catalog">
              <svg width="12" height="12" viewBox="0 0 24 24"><path d="M3 12s4-7 9-7 9 7 9 7-4 7-9 7-9-7-9-7z" fill="none" stroke="currentColor" strokeWidth="2"/><circle cx="12" cy="12" r="3" fill="none" stroke="currentColor" strokeWidth="2"/></svg>
            </button>
          )}
        </span>
      );
    }

    /*
     * Theme chips (value-chip*) — never Tailwind cfg-bord--acc/N (opacity on CSS
     * vars washes to white on dark / vanishes on ARCTIC).
     */
    const isDefault = defaultValue !== undefined && String(val) === String(defaultValue);
    const isFactoryDefault =
      factoryDefault !== undefined &&
      String(val).toUpperCase() === String(factoryDefault).toUpperCase();

    let chipClass = "value-chip";
    if (isUserAdded) {
      chipClass = "value-chip value-chip--user-added";
    } else if (isDefault && !isFactoryDefault) {
      chipClass = "value-chip value-chip--user-default";
    } else if (isDefault && isFactoryDefault) {
      chipClass = "value-chip value-chip--factory-default";
    } else if (selected) {
      chipClass = "value-chip value-chip-active";
    }

    return (
      <span
        key={`${paramKey}-${idx}`}
        role={onOverrideChange ? "button" : undefined}
        tabIndex={onOverrideChange ? 0 : undefined}
        onClick={() => {
          if (onOverrideChange) onOverrideChange(val);
        }}
        onKeyDown={(e) => {
          if (!onOverrideChange) return;
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            onOverrideChange(val);
          }
        }}
        className={`${styles.bubble} ${chipClass}${
          selected ? " value-chip-active" : ""
        }${essHidden ? ` ${styles.bubbleEssHidden}` : ""}`}
        data-selected={selected ? "1" : undefined}
      >

        {editorUnlocked && defaultValue !== undefined && String(val) !== String(defaultValue) && onChangeDefault && (
          <button
            type="button"
            onClick={(e) => {
              e.stopPropagation();
              onChangeDefault(val);
            }}
            className={styles.starBtn}
            title="Set as default value"
          >
            *
          </button>
        )}

        {editorUnlocked && toggleEssentialsHiddenValue && (
          <button
            type="button"
            onClick={(e) => {
              e.stopPropagation();
              toggleEssentialsHiddenValue(paramKey, val);
            }}
            className={`${styles.essBtn}${essHidden ? ` ${styles.essBtnOff}` : ""}`}
            title={
              essHidden
                ? "Excluded from Essentials engine view — click to include"
                : "In Essentials engine view — click to hide this value from Essentials only"
            }
          >
            ESS
          </button>
        )}

        <span className={essHidden ? styles.valTextEssHidden : undefined}>
          {String(val)}
        </span>

        {hasSubArgs(String(val)) && (
          <button onClick={(e) => {
            e.stopPropagation();
            setExpandedSubs(prev => ({ ...prev, [String(val)]: !prev[String(val)] }));
          }}
            className={styles.subToggle}
            title="Show injected CLI args">
            {expandedSubs[String(val)]
              ? <span className={styles.subArrowOpen}>&#x25B2;</span>
              : <span className={styles.subArrowClosed}>&#x25BC;</span>}
          </button>
        )}

        {hasSubArgs(String(val)) && expandedSubs[String(val)] && (
          <span className={styles.subArgs}>
            {(() => {
              const args = getSubArgs(String(val));
              return args.map((arg, i) => {
                let suffix = "";
                if (i >= args.length - 1) return <span key={i}>{arg}</span>;
                const nextFlag = args[i + 1]?.startsWith("-");
                if (nextFlag) suffix = "\u00A0\u2022\u00A0";
                else if (!arg.startsWith("-")) {}
                else suffix = " ";
                return <span key={i}>{arg}{suffix}</span>;
              });
            })()}
          </span>
        )}

        {editorUnlocked && removeValue && (canRemoveValue ? canRemoveValue(val, isUserAdded) : true) && (
          <button onClick={(e) => { e.stopPropagation(); removeValue(val); }}
            className={styles.delBtn}
            title={isUserAdded ? "Remove user value" : "Remove this value"}>
            ×
          </button>
        )}

        {editorUnlocked && (
          <button onClick={() => toggleHiddenValue?.(paramKey, val)}
            className={styles.eyeBtn}
            title="Hide this value (persists)">
            <svg width="12" height="12" viewBox="0 0 24 24"><path d="M3 12s4-7 9-7 9 7 9 7-4 7-9 7-9-7-9-7z" fill="none" stroke="currentColor" strokeWidth="2"/><circle cx="12" cy="12" r="3" fill="none" stroke="currentColor" strokeWidth="2"/></svg>
          </button>
        )}

        {editorUnlocked && onEditValue && hasSubArgs(String(val)) && (
          <button onClick={(e) => {
            e.stopPropagation();
            onEditValue(val);
          }}
            className={styles.eyeBtn}
            title="Edit sub-args for this value">
            E
          </button>
        )}
      </span>
    );
  };



  return (
    <div className={styles.root}>
      <div className={styles.list}>
        {allDisplayValues.map((item, idx) => renderBubble(item, idx))}

        {onOverrideChange && currentValue && ptype !== 'slider' &&
         !allDisplayValues.some(d => String(d.val) === String(currentValue)) && (
          <span className={styles.overrideChip}>
            {String(currentValue)}
            <button onClick={() => onClearOverride?.()}
              className={styles.overrideClear}
              title="Remove override">×</button>
          </span>
        )}

        {addValue && (
          <input type="text" placeholder="+ add" value={inputValue}
            onChange={(e) => setInputValue(e.target.value)}
            onKeyDown={(e) => { if (e.key === "Enter") { e.preventDefault(); submitValue(); } }}
            className={styles.addInput} />
        )}
      </div>
    </div>
  );
}