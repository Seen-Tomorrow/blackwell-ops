import type { ReactNode } from "react";
import type { OutputConsoleCategory } from "../lib/outputConsole";
import OutputConsoleHeader from "./OutputConsoleHeader";
import styles from "./OutputConsoleInlineDock.module.css";

interface OutputConsoleInlineDockProps {
  liveLine: string;
  activeCategory: OutputConsoleCategory;
  onCategoryChange: (category: OutputConsoleCategory) => void;
  isExpanded: boolean;
  onToggle: () => void;
  statusLeft: ReactNode;
  statusRight: ReactNode;
}

export default function OutputConsoleInlineDock({
  liveLine,
  activeCategory,
  onCategoryChange,
  isExpanded,
  onToggle,
  statusLeft,
  statusRight,
}: OutputConsoleInlineDockProps) {
  const handleToggle = () => onToggle();

  return (
    <div
      className={`app-footer-console ${styles.console}${
        isExpanded ? ` ${styles.expandedOpen}` : ""
      }`}
    >
      {!isExpanded && (
        <OutputConsoleHeader
          activeCategory={activeCategory}
          onCategoryChange={onCategoryChange}
          showControls={false}
          compact
          dockChevron={{ onToggle: handleToggle }}
          className={styles.header}
        />
      )}

      <div className={styles.status}>
        <div className={styles.statusLeft}>
          {statusLeft}
        </div>

        <div
          className={`app-footer-console__live ${styles.live}`}
          onClick={handleToggle}
          title={isExpanded ? "Click to close console" : "Click to expand console"}
          role="button"
          tabIndex={0}
          onKeyDown={(e) => {
            if (e.key === "Enter" || e.key === " ") {
              e.preventDefault();
              handleToggle();
            }
          }}
        >
          <span className={styles.liveLabel}>
            Live
          </span>
          <div className={styles.liveText}>
            {liveLine}
          </div>
        </div>

        <div className={styles.statusRight}>
          {isExpanded ? (
            <button
              type="button"
              className={`app-footer-console__collapse ${styles.collapse}`}
              onClick={handleToggle}
              title="Close console"
            >
              ▼
            </button>
          ) : null}

          <div className={styles.statusRightInner}>{statusRight}</div>
        </div>
      </div>
    </div>
  );
}