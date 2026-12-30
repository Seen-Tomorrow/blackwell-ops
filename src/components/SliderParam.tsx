/**
 * CTX / slider param — custom track + numeric input.
 */

import React from "react";
import {
  formatCtxChipLabel,
  useSliderParamState,
  type SliderParamSharedProps,
} from "../lib/sliderParamUtils";
import CustomSliderParam from "./CustomSliderParam";
import styles from "./SliderParam.module.css";

interface SliderParamProps extends SliderParamSharedProps {
  /** Per-slot token count (shown as rounded K/M chip when parallel > 1). */
  perSlotTokens?: number;
  perSlotTitle?: string;
  /** Reserve fixed per-slot field width (avoids track jump when parallel > 1). */
  perSlotReserve?: boolean;
}

export default function SliderParam({
  perSlotTokens,
  perSlotTitle,
  perSlotReserve = false,
  ...props
}: SliderParamProps) {
  const {
    shownValue,
    userEdited,
    beginEdit,
    finishEdit,
    handleInputChange,
    handleInputKeyDown,
  } = useSliderParamState(props);

  const showPerSlotField = perSlotReserve || (perSlotTokens != null && perSlotTokens > 0);
  const perSlotLabel =
    perSlotTokens != null && perSlotTokens > 0 ? formatCtxChipLabel(perSlotTokens) : undefined;

  return (
    <div className={styles.row}>
      <CustomSliderParam {...props} />

      <input
        type="text"
        value={shownValue}
        onFocus={beginEdit}
        onChange={handleInputChange}
        onBlur={finishEdit}
        onKeyDown={handleInputKeyDown}
        className={`${styles.valueInput} ${styles.chipReserve} value-chip-active${
          userEdited ? ` ${styles.userInput}` : ""
        }`}
      />

      {showPerSlotField && (
        <div className={`${styles.perSlotStack} ${styles.chipReserve}`} title={perSlotTitle}>
          <span className={`${styles.perSlotChip} value-chip`}>
            {perSlotLabel ?? "—"}
          </span>
          <span className={styles.perSlotCaption}>/slot</span>
        </div>
      )}
    </div>
  );
}