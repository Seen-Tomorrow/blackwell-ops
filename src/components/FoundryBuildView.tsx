import { useFoundry, useFoundryBuildLog } from "../hooks/useFoundry";
import { useCompileElapsed } from "../hooks/useCompileElapsed";
import { useCompileEta } from "../hooks/useCompileEta";
import { isCompileStep, phaseKey, phaseLabel } from "../lib/foundryPhases";
import {
  formatEdgeCounter,
  formatEta,
  overallPercent,
} from "../lib/foundryProgress";
import { ENV_META, normalizeBinaryProfile } from "../lib/foundry_constants";
import styles from "./FoundryBuildView.module.css";

const STAGE_RAIL = ["REPO", "CONFIGURE", "BUILD", "VALIDATE", "PUBLISH"] as const;

function railIndex(percent: number): number {
  if (percent >= 99) return 4;
  if (percent >= 96) return 3;
  if (percent >= 24) return 2;
  if (percent >= 18) return 1;
  return 0;
}

interface FoundryBuildViewProps {
  /** Open the FOUNDRY → LOG sub-tab; the inline drawer is gone. */
  onOpenLog?: () => void;
}

function FoundryLogCountLink({ onOpenLog }: { onOpenLog: () => void }) {
  const { entries } = useFoundryBuildLog();
  return (
    <button type="button" className={styles.logLink} onClick={onOpenLog}>
      LOG · {entries.length}
    </button>
  );
}

function FoundryBuildLastError() {
  const { entries } = useFoundryBuildLog();
  if (entries.length === 0) return null;
  return <p className={styles.lastError}>Last error: {entries[entries.length - 1].text}</p>;
}

/**
 * Live build/result view on the FOUNDRY page.
 *
 * Progress, result and actions only. The full configure/compile log lives in the
 * LOG sub-tab, provider-owned so leaving the page never loses it.
 */
export default function FoundryBuildView({ onOpenLog }: FoundryBuildViewProps) {
  const {
    buildProgress,
    compileStartedAt,
    confirmConfigure,
    cancelBuild,
    dismissBuild,
  } = useFoundry();

  const step = buildProgress?.step ?? "initializing";
  const key = phaseKey(step);
  const waiting = key === "waiting-confirm";
  const complete = key === "complete";
  const failed = key === "error";
  const starting = Boolean(buildProgress) && !buildProgress?.buildId;
  const compiling = isCompileStep(step);
  const edge = buildProgress?.progress ?? null;
  // A failed edge arrives before the process exits: in-flight CUDA compiles keep
  // draining for minutes, so the phase is still Building while the build is dead.
  const failedNow = failed || Boolean(edge?.failed);
  const compileActive = compiling && !waiting && !complete && !failedNow;
  const env = normalizeBinaryProfile(buildProgress?.environment);
  const envLabel = ENV_META[env].label;
  const counter = formatEdgeCounter(edge);
  const percent = Math.max(0, Math.min(100, overallPercent(step, edge)));
  const eta = useCompileEta(edge, compileActive);
  // `useCompileEta` keeps its last number when it goes inactive; a failed build must
  // not keep advertising a countdown.
  const etaLabel = !failedNow && eta != null && eta > 0.5 ? formatEta(eta) : null;
  const elapsed = useCompileElapsed(compileStartedAt, compileActive, complete || failed);
  const queue = buildProgress?.queuedEnvironments ?? [];
  const queueLabel = queue
    .map((queued) => ENV_META[normalizeBinaryProfile(queued)].label)
    .join(" + ");

  const stage = starting
    ? "STARTING"
    : complete
      ? "DONE"
      : failedNow
        ? "FAILED"
        : waiting
          ? "REVIEW"
          : phaseLabel(step);

  return (
    <section className={styles.view}>
      <div className={styles.head}>
        <span className={styles.env}>{envLabel}</span>
        <span className={styles.provider}>{buildProgress?.providerId}</span>
        {queueLabel && <span className={styles.next}>NEXT {queueLabel}</span>}
        {onOpenLog && <FoundryLogCountLink onOpenLog={onOpenLog} />}
      </div>

      {complete ? (
        <div className={styles.completePlate} role="status" aria-live="polite">
          <span className={styles.completeIcon} aria-hidden>✓</span>
          <span className={styles.completeBody}>
            <span className={styles.completeKicker}>ENGINE BUILD COMPLETE</span>
            <span className={styles.completeTitle}>SET AS THE ACTUAL SOURCE</span>
            <span className={styles.completeMeta}>
              {envLabel} · BUILD {buildProgress?.buildId ?? "—"} · {buildProgress?.providerId}
            </span>
          </span>
          <span className={styles.completeStamp} aria-hidden>FOUNDRY</span>
        </div>
      ) : failed ? (
        <div className={styles.failPlate} role="alert">
          <span className={styles.failTitle}>✖ BUILD FAILED</span>
          <span className={styles.failMeta}>
            {envLabel} · {buildProgress?.providerId}
          </span>
        </div>
      ) : (
        <div className={styles.hero}>
          <div className={styles.heroTop}>
            <span className={styles.heroStage}>
              <span className={styles.heroKicker}>STAGE</span>
              <span className={styles.heroStageLabel}>{stage}</span>
            </span>
            <span className={styles.heroPct}>
              {Math.round(percent)}
              <span className={styles.heroPctUnit}>%</span>
            </span>
          </div>

          <div
            className={styles.heroBar}
            role="progressbar"
            aria-label="Build progress"
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={Math.round(percent)}
          >
            <span className={styles.heroFill} style={{ width: `${percent}%` }} />
          </div>

          <div className={styles.heroMeta}>
            <span className={styles.heroCounter}>{counter ?? "—"}</span>
            {edge?.kind && <span className={styles.heroKind}>{edge.kind}</span>}
            <span className={styles.heroEta}>
              {etaLabel ? `~${etaLabel} LEFT` : failedNow ? "FAILED" : compileActive ? "ESTIMATING…" : "WAITING"}
            </span>
            <span className={styles.heroTimer}>{elapsed}</span>
          </div>

          {edge?.label && (
            <p className={styles.heroFile} title={edge.label}>{edge.label}</p>
          )}

          <ol className={styles.stageRail} aria-label="Build stages">
            {STAGE_RAIL.map((label, index) => {
              const state = index < railIndex(percent) ? "done" : index === railIndex(percent) ? "active" : "pending";
              const stateCls =
                state === "done"
                  ? styles.stageStepDone
                  : state === "active"
                    ? styles.stageStepActive
                    : "";
              return (
                <li
                  key={label}
                  className={`${styles.stageStep}${stateCls ? ` ${stateCls}` : ""}`}
                  aria-current={index === railIndex(percent) ? "step" : undefined}
                >
                  <span className={styles.stageDot} aria-hidden />
                  <span className={styles.stageLabel}>{label}</span>
                </li>
              );
            })}
          </ol>
        </div>
      )}

      {waiting && (
        <div className={styles.pause}>
          <span className={styles.pauseText}>
            Configure finished. Review the LOG tab, then start the compile.
          </span>
          <button type="button" className={styles.buildBtn} onClick={() => void confirmConfigure()}>
            BUILD NOW
          </button>
        </div>
      )}

      {failed && <FoundryBuildLastError />}

      <div className={styles.actions}>
        <span className={styles.hint}>
          Leave this page anytime — the build keeps running in the FOUNDRY tab.
        </span>
        {waiting ? (
          <button type="button" className={styles.btn} onClick={() => void cancelBuild()}>
            CANCEL BUILD
          </button>
        ) : complete || failed ? (
          <>
            <button type="button" className={styles.btn} onClick={() => void dismissBuild()}>
              DISMISS
            </button>
            <button type="button" className={styles.buildBtn} onClick={() => void dismissBuild()}>
              BUILD AGAIN
            </button>
          </>
        ) : (
          <button type="button" className={`${styles.btn} ${styles.btnDanger}`} onClick={() => void cancelBuild()}>
            CANCEL BUILD
          </button>
        )}
      </div>
    </section>
  );
}
