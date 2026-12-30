import styles from "./FusionMicroReadout.module.css";

interface FusionMicroReadoutProps {
  live: boolean;
  tokensText: string;
  prefillMs: string | null;
  decodeTtftMs: string | null;
  elapsedMs: string;
  specAcceptText: string | null;
  specAcceptTitle?: string;
  specAcceptLabel?: string;
}

function Cell({
  label,
  value,
  live,
  className,
  title,
}: {
  label: string;
  value: string;
  live: boolean;
  className: string;
  title?: string;
}) {
  return (
    <div
      className={`${styles.cell} ${className}${live ? "" : ` ${styles.cellIdle}`}`}
      title={title}
    >
      <span className={styles.label}>{label}</span>
      <span
        className={`${styles.value} ${live ? styles.valueLive : styles.valueIdle}`}
      >
        {value}
      </span>
    </div>
  );
}

/** Precision last-request strip — label over value, fixed cells, no jitter. */
export default function FusionMicroReadout({
  live,
  tokensText,
  prefillMs,
  decodeTtftMs,
  elapsedMs,
  specAcceptText,
  specAcceptTitle,
  specAcceptLabel,
}: FusionMicroReadoutProps) {
  const ruleClass = live ? styles.ruleLive : styles.ruleIdle;
  return (
    <div className={`${styles.root}${live ? "" : ` ${styles.idle}`}`}>
      <Cell label="TOK" value={tokensText} live={live} className={styles.tokens} />
      <span className={`${styles.rule} ${ruleClass}`} aria-hidden>
        |
      </span>
      <Cell
        label="PP"
        value={prefillMs ?? "--"}
        live={live}
        className={styles.pp}
        title="Prompt prefill duration"
      />
      <span className={`${styles.rule} ${ruleClass}`} aria-hidden>
        |
      </span>
      <Cell
        label="+1ST"
        value={decodeTtftMs ?? "--"}
        live={live}
        className={styles.decode}
        title="First output token after prefill"
      />
      <span className={`${styles.rule} ${ruleClass}`} aria-hidden>
        |
      </span>
      <Cell
        label="TIME"
        value={elapsedMs}
        live={live}
        className={styles.elapsed}
        title="Generation elapsed time (starts once all active slots finish prefill)"
      />
      {specAcceptText != null && (
        <>
          <span className={`${styles.rule} ${ruleClass}`} aria-hidden>
            |
          </span>
          <Cell
            value={specAcceptText}
            live={live}
            label={specAcceptLabel ?? "SPEC ACC"}
            className={styles.mtp}
            title={specAcceptTitle}
          />
        </>
      )}
    </div>
  );
}
