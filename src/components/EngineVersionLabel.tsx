import { engineVersionParts } from "../lib/engineOverview";
import styles from "./EngineVersionLabel.module.css";

/** Version as text, build number as a chip; the commit is never shown. */
export default function EngineVersionLabel({
  version,
  badgeSize,
}: {
  version: string | null | undefined;
  badgeSize?: "tiny" | "micro";
}) {
  const { name, build } = engineVersionParts(version);
  if (!name && !build) return <span className={styles.unknown}>unknown</span>;
  const badgeCls =
    badgeSize === "tiny"
      ? `${styles.badge} ${styles.badgeTiny}`
      : badgeSize === "micro"
        ? `${styles.badge} ${styles.badgeMicro}`
        : styles.badge;
  return (
    <span className={styles.version}>
      {name && <span>{build ? `version: ${name}` : name}</span>}
      {build && <span className={badgeCls}>build: {build}</span>}
    </span>
  );
}
