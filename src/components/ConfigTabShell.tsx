//! Unified outer container + gunmetal top strip for every CONFIG subtab.
//!
//! Keeps identical side padding, strip geometry, typography, and scroll behavior across
//! ENGINE, PARAMETERS, PATHS, RUNTIME, DISTRIBUTION, SECRETS, and RECOVERY.

import type { ReactNode } from "react";
import styles from "./ConfigTabShell.module.css";

export { styles as configShellStyles };

interface ConfigTabShellProps {
  /** Short uppercase label at the far left of the gunmetal top strip. */
  kicker: string;
  /** Optional status pills, toggles, or concise hint inline next to the kicker. */
  left?: ReactNode;
  /** Optional right-aligned controls in the top strip. */
  actions?: ReactNode;
  /** Optional second compact row inside the gunmetal strip (e.g. preflight chips). */
  subRow?: ReactNode;
  /** Optional feedback / error banner rendered directly beneath the top strip. */
  banner?: ReactNode;
  /** "scroll" (default) wraps children in a vertically scrolling body; "flex" hands full height to children. */
  layout?: "scroll" | "flex";
  /** Optional extra class on the outer container (e.g. "dist-panel"). */
  className?: string;
  children: ReactNode;
}

export default function ConfigTabShell({
  kicker,
  left,
  actions,
  subRow,
  banner,
  layout = "scroll",
  className,
  children,
}: ConfigTabShellProps) {
  return (
    <div
      className={`${styles.shell}${className ? ` ${className}` : ""}`}
      data-config-page
    >
      <header className={`${styles.topStrip} industrial-panel-face`}>
        <div className={styles.stripRow}>
          <div className={styles.stripLeft}>
            <span className={styles.kicker}>{kicker}</span>
            {left}
          </div>
          {actions && <div className={styles.stripActions}>{actions}</div>}
        </div>
        {subRow && <div className={styles.stripSubRow}>{subRow}</div>}
      </header>

      {banner}

      {layout === "scroll" ? (
        <div className={`${styles.scrollBody} eink-scrollbar`}>{children}</div>
      ) : (
        <div className={styles.flexBody}>{children}</div>
      )}
    </div>
  );
}
