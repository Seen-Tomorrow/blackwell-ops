import type { ReactNode } from "react";
import { ToastAnchor } from "./Toast";
import HeaderMaintenanceStrip from "./HeaderMaintenanceStrip";
import styles from "./TabPageHeader.module.css";

interface TabPageHeaderProps {
  title: string;
  showIcon?: boolean;
  meta?: ReactNode;
  actions?: ReactNode;
  rightActions?: ReactNode;
}

export default function TabPageHeader({
  title,
  showIcon = true,
  meta,
  actions,
  rightActions,
}: TabPageHeaderProps) {
  return (
    <div className={styles.header}>
      <div className={styles.left}>
        <h2 className={styles.title}>
          {showIcon ? `✦ ${title}` : title}
        </h2>
        {meta}
        {actions}
      </div>
      <ToastAnchor className="tab-page-header__toast-anchor" />
      {/* Background library passes (metadata → VRAM fit) */}
      <HeaderMaintenanceStrip />
      {rightActions ? (
        <div className={styles.rightActions}>{rightActions}</div>
      ) : null}
    </div>
  );
}