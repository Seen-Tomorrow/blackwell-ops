import {
  OUTPUT_CONSOLE_CATEGORIES,
  OUTPUT_CONSOLE_CATEGORY_LABELS,
  type OutputConsoleCategory,
} from "../lib/outputConsole";
import styles from "./OutputConsoleHeader.module.css";

interface OutputConsoleHeaderProps {
  activeCategory: OutputConsoleCategory;
  onCategoryChange: (category: OutputConsoleCategory) => void;
  onClearCategory?: () => void;
  onCopyCategory?: () => void;
  onSaveCategory?: () => void;
  onOpenLogsFolder?: () => void;
  onClearAll?: () => void;
  onDetach?: () => void;
  onDock?: () => void;
  onClose?: () => void;
  isDetached?: boolean;
  compact?: boolean;
  showTitle?: boolean;
  showControls?: boolean;
  /** Footer collapsed: expand chevron on the right */
  dockChevron?: { onToggle: () => void };
  onMouseDown?: (event: React.MouseEvent) => void;
  className?: string;
}

export default function OutputConsoleHeader({
  activeCategory,
  onCategoryChange,
  onClearCategory,
  onCopyCategory,
  onSaveCategory,
  onOpenLogsFolder,
  onClearAll,
  onDetach,
  onDock,
  onClose,
  isDetached = false,
  compact = false,
  showTitle = true,
  showControls = true,
  dockChevron,
  onMouseDown,
  className = "",
}: OutputConsoleHeaderProps) {
  const showRightSlot = showControls || dockChevron;
  const headerClass = [
    styles.header,
    compact ? styles.headerCompact : isDetached ? styles.headerDetached : styles.headerDocked,
    isDetached ? styles.headerDrag : "",
    className,
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <div className={headerClass} onMouseDown={onMouseDown}>
      {showTitle ? (
        <div className={styles.titleGroup}>
          <span className={styles.title}>BLACKWELL OUTPUT CONSOLE</span>
        </div>
      ) : null}

      <div className={styles.tabsWrap}>
        <div className={`${styles.tabsScroll} eink-scrollbar`}>
          {OUTPUT_CONSOLE_CATEGORIES.map((cat) => (
            <button
              key={cat}
              type="button"
              onClick={() => onCategoryChange(cat)}
              className={`${styles.tab} ${activeCategory === cat ? styles.tabActive : styles.tabIdle}`}
              title={`${OUTPUT_CONSOLE_CATEGORY_LABELS[cat]} log`}
            >
              {OUTPUT_CONSOLE_CATEGORY_LABELS[cat]}
            </button>
          ))}
        </div>
      </div>

      {showRightSlot ? (
        <div className={styles.rightSlot}>
          {showControls ? (
            <>
              <div className={`${styles.divider}${compact ? ` ${styles.dividerCompact}` : ""}`} />

              <button
                type="button"
                onClick={onCopyCategory}
                className={`${styles.actionBtn}${compact ? ` ${styles.actionBtnCompact}` : ""}`}
                title="Copy tab to clipboard"
                aria-label="Copy tab to clipboard"
              >
                CP
              </button>
              <button
                type="button"
                onClick={onSaveCategory}
                className={`${styles.actionBtn} ${styles.actionBtnSave}${compact ? ` ${styles.actionBtnCompact}` : ""}`}
                title="Save tab as…"
                aria-label="Save tab as"
              >
                S
              </button>
              <button
                type="button"
                onClick={onOpenLogsFolder}
                className={`${styles.actionBtn}${compact ? ` ${styles.actionBtnCompact}` : ""}`}
                title="Open log folder"
                aria-label="Open log folder"
              >
                DIR
              </button>

              <div className={styles.actionDanger}>
                <button
                  type="button"
                  onClick={onClearCategory}
                  className={`${styles.actionBtn} ${styles.actionBtnClear}${compact ? ` ${styles.actionBtnCompact}` : ""}`}
                  title="Clear tab"
                  aria-label="Clear tab"
                >
                  C
                </button>
                <button
                  type="button"
                  onClick={onClearAll}
                  className={`${styles.actionBtn} ${styles.actionBtnClear}${compact ? ` ${styles.actionBtnCompact}` : ""}`}
                  title="Clear all categories"
                  aria-label="Clear all categories"
                >
                  ALL
                </button>
              </div>

              {isDetached ? (
                <>
                  <button
                    type="button"
                    onClick={onDock}
                    className={`${styles.utilityBtn}${compact ? ` ${styles.utilityBtnCompact}` : ""}`}
                  >
                    DOCK
                  </button>
                  <button
                    type="button"
                    onClick={onClose}
                    className={`${styles.closeBtn}${compact ? ` ${styles.closeBtnCompact}` : ""}`}
                  >
                    ✕
                  </button>
                </>
              ) : (
                <>
                  <button
                    type="button"
                    onClick={onDetach}
                    className={`${styles.utilityBtn}${compact ? ` ${styles.utilityBtnCompact}` : ""}`}
                  >
                    DETACH
                  </button>
                  <button
                    type="button"
                    onClick={onClose}
                    className={`${styles.closeBtn}${compact ? ` ${styles.closeBtnCompact}` : ""}`}
                  >
                    ✕
                  </button>
                </>
              )}
            </>
          ) : dockChevron ? (
            <button
              type="button"
              onClick={dockChevron.onToggle}
              className={`${styles.chevronBtn}${compact ? ` ${styles.closeBtnCompact}` : ""}`}
              title="Expand console"
            >
              ▲
            </button>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}