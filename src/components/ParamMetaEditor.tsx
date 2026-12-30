// Full param metadata editor — label, ptype, flag, group, values, sub-params.
// Extracted from ParamConfigPanel.

import { useState } from "react";
import { FACTORY_PARAM_LOCKED_TOOLTIP } from "../lib/paramSurface";
import styles from "./ParamMetaEditor.module.css";

export interface ParamMetaForm {
  label: string;
  ptype: string;
  flag: string;
  pattern: string;
  uiGroup: string;
  customGroup: string;
  values: (string | number)[];
  defaultValue: string | number;
  subParams: Record<string, string>;
}

interface ParamMetaEditorProps {
  editingKey: string;
  form: ParamMetaForm;
  onFieldChange: <K extends keyof ParamMetaForm>(field: K, val: ParamMetaForm[K]) => void;
  onSave: () => void;
  onCancel: () => void;
  existingGroups: string[];
  lockGroup?: boolean;
}

export default function ParamMetaEditor({
  editingKey,
  form,
  onFieldChange,
  onSave,
  onCancel,
  existingGroups,
  lockGroup = false,
}: ParamMetaEditorProps) {
  const [newValInput, setNewValInput] = useState("");
  const [selSubKey, setSelSubKey] = useState<string>("");

  const addValueToForm = () => {
    const t = newValInput.trim();
    if (!t) return;
    let p: string | number;
    if (/^-?\d+$/.test(t)) p = parseInt(t, 10);
    else if (/^-?\d+\.\d+$/.test(t)) p = parseFloat(t);
    else p = t;
    const vals = form.values.includes(p) ? form.values : [...form.values, p];
    onFieldChange("values", vals);
    setNewValInput("");
  };

  return (
    <div className={styles.root}>
      <div className={styles.head}>
        <span className={styles.title}>{editingKey} — PARAM METADATA</span>
        <button onClick={onCancel} className={styles.closeBtn}>✕</button>
      </div>

      <div className={`${styles.field} ${styles.labelRow}`}>
        <span className={styles.fieldLabel}>label</span>
        <input
          type="text"
          value={form.label}
          onChange={(e) => onFieldChange("label", e.target.value)}
          placeholder={editingKey}
          className={styles.input}
        />
      </div>

      <div className={styles.rowGap}>
        <div className={styles.field}>
          <span className={styles.fieldLabel}>ptype</span>
          <select value={form.ptype}
            onChange={(e) => onFieldChange("ptype", e.target.value)}
            className={styles.select}>
            <option value="arg_select">arg_select</option>
            <option value="arg_select_double">arg_select_double</option>
            <option value="slider">slider</option>
            <option value="logic_only">logic_only</option>
            <option value="switch_onoff">switch_onoff</option>
            <option value="switch_inverted">switch_inverted</option>
            <option value="path_scanner">path_scanner</option>
          </select>
        </div>

        {form.ptype !== "logic_only" && (
          <div className={styles.field}>
            <span className={styles.fieldLabel}>flag</span>
            <input type="text" value={form.flag}
              onChange={(e) => onFieldChange("flag", e.target.value)}
              placeholder="-my-flag"
              className={`${styles.input} ${styles.inputFlag}`} />
          </div>
        )}
      </div>

      <div className={styles.groupRow}>
        <div className={`${styles.field} ${styles.fieldFlex}`}>
          <span className={styles.fieldLabel}>group</span>
          <select
            disabled={lockGroup}
            title={lockGroup ? FACTORY_PARAM_LOCKED_TOOLTIP : undefined}
            value={
              form.uiGroup === "__custom__" ||
              (form.uiGroup && !existingGroups.includes(form.uiGroup))
                ? "__custom__"
                : form.uiGroup || "__none__"
            }
            onChange={(e) => {
              const v = e.target.value;
              if (v === "__custom__") {
                onFieldChange("uiGroup", "__custom__");
              } else if (v === "__none__") {
                onFieldChange("uiGroup", "");
                onFieldChange("customGroup", "");
              } else {
                onFieldChange("uiGroup", v);
                onFieldChange("customGroup", "");
              }
            }}
            className={`${styles.select} ${styles.selectFull}`}
          >
            <option value="__none__">— No group (Feature Flags) —</option>
            {existingGroups.map((g) => (
              <option key={g} value={g}>{g}</option>
            ))}
            <option value="__custom__">✏ Custom...</option>
          </select>
          {(form.uiGroup === "__custom__" ||
            (form.uiGroup && !existingGroups.includes(form.uiGroup))) && (
            <input
              type="text"
              value={
                form.uiGroup === "__custom__"
                  ? form.customGroup
                  : form.uiGroup
              }
              onChange={(e) => {
                onFieldChange("uiGroup", "__custom__");
                onFieldChange("customGroup", e.target.value);
              }}
              placeholder="New group name..."
              className={`${styles.input} ${styles.inputCustomGroup}`}
            />
          )}
        </div>

        {form.ptype === "path_scanner" && (
          <div className={styles.field}>
            <span className={styles.fieldLabel}>pattern</span>
            <input type="text" value={form.pattern}
              onChange={(e) => onFieldChange("pattern", e.target.value)}
              placeholder="*mmproj*"
              className={`${styles.input} ${styles.inputPattern}`} />
          </div>
        )}
      </div>

      <div className={styles.valuesBlock}>
        <span className={styles.valuesLabel}>values:</span>
        {form.values.map((v, i) => (
          <span key={i} className={`${styles.valChip}${String(v) === String(form.defaultValue) ? ` ${styles.valChipDefault}` : ""}`}>
            {String(v)}
            <button onClick={() => {
              const newVals = form.values.filter((_, idx) => idx !== i);
              const spCopy = { ...form.subParams };
              delete spCopy[String(v)];
              onFieldChange("subParams", spCopy);
              onFieldChange("values", newVals);
            }} className={styles.valDel}>×</button>
            <button onClick={() => onFieldChange("defaultValue", v)}
              title="Set as default" className={`${styles.valStar}${String(v) === String(form.defaultValue) ? ` ${styles.valStarActive}` : ""}`}>*</button>
          </span>
        ))}
        <input type="text" value={newValInput}
          onChange={(e) => setNewValInput(e.target.value)}
          onKeyDown={(e) => { if (e.key === "Enter") { e.preventDefault(); addValueToForm(); } }}
          placeholder="+add"
          className={styles.addValInput} />
        <button onClick={addValueToForm}
          disabled={!newValInput.trim()}
          className={styles.addValBtn}>+VAL</button>
      </div>

      {(() => {
        const hasSubParams = Object.keys(form.subParams).some(k => form.subParams[k]?.trim());
        const showSection = form.ptype === "logic_only" || hasSubParams;
        if (!showSection) return null;
        return (
          <div className={styles.subSection}>
            <span className={styles.valuesLabel}>sub-params:</span>
            {form.values.map(v => {
              const k = String(v);
              return (
                <div key={k} className={styles.subRow}>
                  <button onClick={() => setSelSubKey(k)}
                    className={`${styles.subKeyBtn}${selSubKey === k ? ` ${styles.subKeyBtnActive}` : ""}`}>
                    {k}
                  </button>
                  <input type="text"
                    value={form.subParams[k] || ""}
                    onChange={(e) => {
                      const sp = {...form.subParams};
                      if (e.target.value.trim()) sp[k] = e.target.value;
                      else delete sp[k];
                      onFieldChange("subParams", sp);
                    }}
                    placeholder="(no args)"
                    className={styles.subInput} />
                </div>
              );
            })}
          </div>
        );
      })()}

      <button onClick={onSave} className={styles.applyBtn}>APPLY</button>
    </div>
  );
}
