import { useFoundry } from "../hooks/useFoundry";
import { useCompileElapsed } from "../hooks/useCompileElapsed";
import { useCompileEta } from "../hooks/useCompileEta";
import { ENV_META, normalizeBinaryProfile } from "../lib/foundry_constants";
import { isCompileStep, phaseKey, phaseLabel } from "../lib/foundryPhases";
import { formatEdgeCounter, formatEta, overallPercent } from "../lib/foundryProgress";
import styles from "./NavBadge.module.css";

/**
 * Rich FOUNDRY primary-nav segment content.
 *
 * The segment is permanently wide (see `.app-header__primary-option--foundry`), so
 * the background process can show env, stage/counter, percent, timer and a progress
 * bar without resizing the whole switch. Idle it reads FOUNDRY / NO BUILD.
 */
export default function FoundryNavBadge() {
  const { buildProgress, compileStartedAt } = useFoundry();

  const key = buildProgress ? phaseKey(buildProgress.step) : "idle";
  const complete = key === "complete";
  const failed = key === "error";
  const waiting = key === "waiting-confirm";
  const starting = Boolean(buildProgress) && !buildProgress?.buildId;
  const edge = buildProgress?.progress ?? null;
  // A failed edge arrives before the process exits (in-flight compiles drain), so the
  // phase can still read Building while the build is already dead.
  const failedNow = failed || Boolean(edge?.failed);
  const compileActive =
    Boolean(buildProgress) &&
    isCompileStep(buildProgress?.step ?? "") &&
    !waiting &&
    !complete &&
    !failedNow;
  // Hooks must run unconditionally, before the idle early-return.
  const eta = useCompileEta(edge, compileActive);
  const elapsed = useCompileElapsed(compileStartedAt, compileActive, complete || failed);
  if (!buildProgress) {
    return (
      <span className={`${styles.badge} ${styles.idle}`}>
        <span className={styles.name}>FOUNDRY</span>
        <span className={styles.idleText}>NO BUILD</span>
      </span>
    );
  }

  const env = normalizeBinaryProfile(buildProgress.environment);
  const envLabel = ENV_META[env].label;
  const counter = formatEdgeCounter(edge);
  const percent = complete
    ? 100
    : Math.max(0, Math.min(100, overallPercent(buildProgress.step, edge)));
  // `useCompileEta` keeps its last number when it goes inactive; a failed build must
  // not keep advertising a countdown.
  const etaLabel = !failedNow && eta != null && eta > 0.5 ? formatEta(eta) : null;
  const queue = buildProgress.queuedEnvironments
    .map((queued) => ENV_META[normalizeBinaryProfile(queued)].label)
    .join(" + ");

  if (starting) {
    return (
      <span className={`${styles.badge} ${styles.starting}`}>
        <span className={styles.name}>FOUNDRY</span>
        <span className={styles.idleText}>STARTING…</span>
      </span>
    );
  }

  const stage = complete
    ? "DONE"
    : failedNow
      ? "FAILED"
      : waiting
        ? "REVIEW"
        : phaseLabel(buildProgress.step);
  const toneClass = complete
    ? styles.toneDone
    : failedNow
      ? styles.toneError
      : waiting
        ? styles.tonePaused
        : styles.toneActive;

  return (
    <span
      className={`${styles.badge} ${toneClass}`}
      title={[
        `${envLabel} · ${stage}`,
        counter ? `${counter} edges` : null,
        etaLabel ? `~${etaLabel} left` : null,
        queue ? `next ${queue}` : null,
        buildProgress.providerId,
      ].filter(Boolean).join(" · ")}
    >
      <span className={styles.top}>
        <span className={styles.mark} aria-hidden>⚒</span>
        <span className={styles.env}>{envLabel}</span>
        <span className={styles.stage}>{stage}</span>
        {counter && <span className={styles.counter}>{counter}</span>}
        <span className={styles.pct}>{Math.round(percent)}%</span>
      </span>
      <span className={styles.bottom}>
        <span
          className={styles.track}
          role="progressbar"
          aria-label="Build progress"
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={Math.round(percent)}
        >
          <span className={styles.fill} style={{ width: `${percent}%` }} />
        </span>
        {etaLabel && <span className={styles.eta}>~{etaLabel}</span>}
        <span className={styles.timer}>{elapsed}</span>
      </span>
    </span>
  );
}
