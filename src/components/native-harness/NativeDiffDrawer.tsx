import { memo, useMemo, useState } from "react";
import type { NativeTurnCheckpoint } from "../../lib/nativeHarnessClient";
import styles from "./NativeDiffDrawer.module.css";

type Props = {
  checkpoints: NativeTurnCheckpoint[];
  onRevertTurn: (turnId: string) => void;
  onRevertFile: (turnId: string, relPath: string) => void;
  onClose: () => void;
};

function renderColorDiff(diff: string) {
  return diff.split("\n").map((line, i) => {
    if (line.startsWith("+") && !line.startsWith("+++")) {
      return (
        <span key={i} className={styles.diffLineAdd}>
          {line}
        </span>
      );
    }
    if (line.startsWith("-") && !line.startsWith("---")) {
      return (
        <span key={i} className={styles.diffLineDel}>
          {line}
        </span>
      );
    }
    if (line.startsWith("@@") || line.startsWith("---") || line.startsWith("+++")) {
      return (
        <span key={i} className={styles.diffLineMeta}>
          {line}
        </span>
      );
    }
    return (
      <span key={i}>
        {line}
        {"\n"}
      </span>
    );
  });
}

const DiffFileCard = memo(function DiffFileCard({
  file,
  turnId,
  autoOpen,
  onRevertFile,
}: {
  file: NativeTurnCheckpoint["files"][number];
  turnId: string;
  autoOpen: boolean;
  onRevertFile: (turnId: string, relPath: string) => void;
}) {
  const [open, setOpen] = useState(autoOpen);
  const diffNodes = useMemo(
    () => (open && file.diff ? renderColorDiff(file.diff) : null),
    [open, file.diff],
  );
  return (
    <details
      className={styles.fileCard}
      open={open}
      onToggle={(e) => setOpen((e.currentTarget as HTMLDetailsElement).open)}
    >
      <summary className={styles.fileSummary}>
        <span
          className={`${styles.filePath} ${file.reverted ? styles.fileReverted : ""}`}
          title={file.relPath}
        >
          {!file.existedBefore && <span className={styles.fileNewTag}>NEW</span>}
          {file.relPath}
        </span>
        <span className={styles.statAdd}>+{file.additions}</span>
        <span className={styles.statDel}>-{file.deletions}</span>
        <button
          type="button"
          className={`${styles.btn} ${!file.reverted ? styles.btnUndo : ""}`}
          disabled={file.reverted}
          onClick={(e) => {
            e.preventDefault();
            e.stopPropagation();
            onRevertFile(turnId, file.relPath);
          }}
        >
          {file.reverted ? "✓" : "UNDO"}
        </button>
      </summary>
      {diffNodes && <pre className={styles.diffPre}>{diffNodes}</pre>}
    </details>
  );
});

export default memo(function NativeDiffDrawer({
  checkpoints,
  onRevertTurn,
  onRevertFile,
  onClose,
}: Props) {
  const activeFiles = useMemo(
    () =>
      checkpoints.reduce(
        (acc, turn) => acc + turn.files.filter((f) => !f.reverted).length,
        0,
      ),
    [checkpoints],
  );

  return (
    <aside className={styles.drawer} data-native-diff-drawer="">
      <div className={styles.header}>
        <div className={styles.headerTitleGroup}>
          <span className={styles.headerTitle}>CHECKPOINTS &amp; DIFFS</span>
          <span
            className={`${styles.headerCount} ${
              activeFiles > 0 ? styles.headerCountActive : ""
            }`}
          >
            {activeFiles} ACTIVE
          </span>
        </div>
        <button
          type="button"
          className={styles.btn}
          aria-label="Close checkpoints drawer"
          onClick={onClose}
        >
          ✕
        </button>
      </div>

      <div className={styles.body}>
        {checkpoints.length === 0 ? (
          <div className={styles.empty}>
            No workspace file edits recorded in this session yet. Every edit automatically creates a
            zero-git per-turn undo checkpoint.
          </div>
        ) : (
          checkpoints.map((turn, turnIdx) => {
            const anyActive = turn.files.some((f) => !f.reverted);
            const autoOpenDiff = turnIdx === 0 && turn.files.length <= 3;
            const totalAdd = turn.files.reduce((sum, f) => sum + f.additions, 0);
            const totalDel = turn.files.reduce((sum, f) => sum + f.deletions, 0);
            return (
              <div
                key={turn.turnId}
                className={`${styles.turnCard} ${!anyActive ? styles.turnCardReverted : ""}`}
              >
                <div className={styles.turnHeader}>
                  <div className={styles.turnMeta}>
                    <span className={styles.turnId} title={turn.turnId}>
                      {turn.turnId.slice(0, 12)}
                    </span>
                    <span className={styles.turnStats}>
                      <span>
                        {turn.files.length}f
                      </span>
                      <span className={styles.statAdd}>+{totalAdd}</span>
                      <span className={styles.statDel}>-{totalDel}</span>
                    </span>
                  </div>
                  <button
                    type="button"
                    className={`${styles.btn} ${anyActive ? styles.btnUndo : ""}`}
                    data-native-undo-turn={turn.turnId}
                    disabled={!anyActive}
                    onClick={() => onRevertTurn(turn.turnId)}
                  >
                    {anyActive ? "UNDO TURN" : "REVERTED"}
                  </button>
                </div>

                {turn.files.map((file) => (
                  <DiffFileCard
                    key={file.path}
                    file={file}
                    turnId={turn.turnId}
                    autoOpen={autoOpenDiff}
                    onRevertFile={onRevertFile}
                  />
                ))}
              </div>
            );
          })
        )}
      </div>
    </aside>
  );
});
