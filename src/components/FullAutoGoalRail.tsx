import type { ReactNode } from "react";
import CockpitNavSegment from "./CockpitNavSegment";
import {
  FULL_AUTO_GOALS,
  FULL_AUTO_WORKLOADS,
  type FullAutoFitState,
  type FullAutoGoal,
  type FullAutoWorkload,
} from "../lib/fullAutoGoals";
import styles from "./FullAutoGoalRail.module.css";

interface FullAutoGoalRailProps {
  goal: FullAutoGoal | null;
  workload: FullAutoWorkload | null;
  hero?: boolean;
  fitState?: FullAutoFitState;
  fixing?: boolean;
  onGoal: (goal: FullAutoGoal) => void;
  onWorkload: (workload: FullAutoWorkload) => void;
  modelDefaultsAvailable?: boolean;
  modelDefaultsActive?: boolean;
  onModelDefaults?: () => void;
  onFix?: () => void;
  onTakeControl?: () => void;
  /** Compact SPEC switch, tucked under the GOAL segment. */
  specSlot?: ReactNode;
  /** Full-width SPEC-EXTRA/draft row, inside the same rail. */
  specExtraSlot?: ReactNode;
}

/** Autopilot goal + task picker — two big segments, manual controls one click away. */
export default function FullAutoGoalRail({
  goal,
  workload,
  hero = false,
  fitState,
  fixing = false,
  onGoal,
  onWorkload,
  modelDefaultsAvailable = false,
  modelDefaultsActive = false,
  onModelDefaults,
  onFix,
  onTakeControl,
  specSlot,
  specExtraSlot,
}: FullAutoGoalRailProps) {
  const taskOptions = [
    ...(modelDefaultsAvailable && onModelDefaults
      ? [
          {
            id: "model",
            label: "MODEL",
            title: "Use the model author's recommended sampling values from GGUF metadata",
          },
        ]
      : []),
    ...FULL_AUTO_WORKLOADS.map((option) => ({
      id: option.id,
      label: option.label,
      title: option.note,
    })),
  ];
  const selectedTaskId = modelDefaultsActive && modelDefaultsAvailable ? "model" : (workload ?? "");
  return (
    <div className={`${styles.rail}${hero ? ` ${styles.hero}` : ""}`}>
      <div className={styles.row}>
        <div className={styles.col}>
          <span className={styles.colLabel}>
            GOAL
          </span>
          <CockpitNavSegment
            ariaLabel="Autopilot goal"
            options={FULL_AUTO_GOALS.map((option) => ({
              id: option.id,
              label: option.label,
              title: option.note,
            }))}
            selectedId={goal ?? ""}
            onSelect={(id) => {
              if (id) onGoal(id as FullAutoGoal);
            }}
            size="primary"
            className={styles.seg}
          />
          {specSlot ? (
            <div className={styles.specSlot}>
              {specSlot}
            </div>
          ) : null}
        </div>
        <div className={styles.col}>
          <span className={styles.colLabel}>
            TASK
          </span>
          <CockpitNavSegment
            ariaLabel="Autopilot task"
            options={taskOptions}
            selectedId={selectedTaskId}
            onSelect={(id) => {
              if (id === "model") {
                onModelDefaults?.();
              } else if (id) {
                onWorkload(id as FullAutoWorkload);
              }
            }}
            size="primary"
            className={styles.seg}
          />
        </div>
      </div>
      {specExtraSlot ? (
        <div className={styles.specExtraSlot}>
          {specExtraSlot}
        </div>
      ) : null}
      {fitState === "tight" && onFix ? (
        <div className={styles.actionRow}>
          <button
            type="button"
            className={styles.take}
            onClick={onFix}
            disabled={fixing}
            title="Run the low-VRAM FIT probe, then correct CTX/batch — or let FASTEST try a split after the single GPU fails"
          >
            {fixing ? "PROBING…" : "LOW-VRAM PROBE"}
          </button>
        </div>
      ) : null}
      {onTakeControl ? (
        <div className={styles.actionRow}>
          <button
            type="button"
            className={styles.take}
            onClick={onTakeControl}
            title="Switch to ASSISTED and unlock the cockpit"
          >
            TAKE CONTROL
          </button>
        </div>
      ) : null}
    </div>
  );
}
