import styles from "./ModelStatsRow.module.css";

interface ModelStatsRowProps {
  downloads: number;
  likes: number;
  quants: number;
  /** Non-quant artifacts the repo also ships (drafts, swap pieces, sidecars). */
  extras?: number;
  /** Every artifact summed — the number that decides whether the repo is even an option. */
  totalBytes?: number;
}

export default function ModelStatsRow({ downloads, likes, quants, extras = 0, totalBytes = 0 }: ModelStatsRowProps) {
  return (
    <div className={styles.row}>
      <div className={styles.cell}>
        <div className={styles.num}>{formatNum(downloads)}</div>
        <div className={styles.lab}>Downloads</div>
      </div>
      <div className={styles.rule} />
      <div className={styles.cell}>
        <div className={styles.num}>{formatNum(likes)}</div>
        <div className={styles.lab}>Likes</div>
      </div>
      <div className={styles.rule} />
      <div className={styles.cell}>
        <div className={styles.num}>{quants}</div>
        <div className={styles.lab}>Quants</div>
      </div>
      {extras > 0 && (
        <>
          <div className={styles.rule} />
          <div className={styles.cell}>
            <div className={`${styles.num} ${styles.numExtra}`}>{extras}</div>
            <div className={styles.lab}>Extras</div>
          </div>
        </>
      )}
      {totalBytes > 0 && (
        <>
          <div className={styles.rule} />
          <div className={styles.cell}>
            <div className={styles.num}>{formatSize(totalBytes)}</div>
            <div className={styles.lab}>Repo</div>
          </div>
        </>
      )}
    </div>
  );
}

function formatNum(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}K`;
  return String(n);
}

function formatSize(bytes: number): string {
  const tb = bytes / 1e12;
  if (tb >= 1) return `${tb.toFixed(2)} TB`;
  const gb = bytes / 1e9;
  if (gb >= 1) return `${gb.toFixed(0)} GB`;
  return `${(bytes / 1e6).toFixed(0)} MB`;
}
