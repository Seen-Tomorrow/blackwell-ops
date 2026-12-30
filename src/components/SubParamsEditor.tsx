// Inline sub-params editor for a single value (e.g. "-flag1 value1 ...").
// Extracted from ParamConfigPanel.

import styles from "./SubParamsEditor.module.css";

export interface SubParamsEditorTarget {
  paramKey: string;
  valueName: string;
}

interface SubParamsEditorProps {
  editingValue: SubParamsEditorTarget;
  subArgsText: Record<string, string>;
  onTextChange: (key: string, val: string) => void;
  onSave: () => void;
  onDelete: (paramKey: string, valueName: string) => void;
  onCancel: () => void;
}

export default function SubParamsEditor({
  editingValue,
  subArgsText,
  onTextChange,
  onSave,
  onDelete,
  onCancel,
}: SubParamsEditorProps) {
  const key = editingValue.paramKey + "::" + editingValue.valueName;
  return (
    <div className={styles.root}>
      <span className={styles.valueName}>{editingValue.valueName}</span>
      <input
        type="text"
        value={subArgsText[key] || ""}
        onChange={(e) => onTextChange(key, e.target.value)}
        placeholder="-flag1 value1 -flag2 value2 ..."
        className={styles.input}
      />
      <button onClick={onSave} className={styles.saveBtn}>SAVE</button>
      <button
        onClick={() => onDelete(editingValue.paramKey, editingValue.valueName)}
        className={styles.deleteBtn}
        title="Remove this sub-param entry"
      >
        ×
      </button>
      <button onClick={onCancel} className={styles.cancelBtn}>✕</button>
    </div>
  );
}
