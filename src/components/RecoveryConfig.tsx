import { useCallback, useEffect, useState, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  dispatchClearLocalStorage,
  dispatchResetAppConfig,
} from "../lib/events";
import ConfigTabShell, { configShellStyles } from "./ConfigTabShell";
import styles from "./RecoveryConfig.module.css";

interface RecoveryModalProps {
  title: string;
  children: ReactNode;
  confirmLabel: string;
  confirmClassName?: string;
  busy?: boolean;
  onCancel: () => void;
  onConfirm: () => void;
}

function RecoveryModal({
  title,
  children,
  confirmLabel,
  confirmClassName = "value-chip-active",
  busy = false,
  onCancel,
  onConfirm,
}: RecoveryModalProps) {
  return (
    <div
      className={styles.backdrop}
      onClick={onCancel}
    >
      <div
        className={styles.modalCard}
        onClick={(e) => e.stopPropagation()}
      >
        <h3 className={styles.modalTitle}>{title}</h3>
        <div className={styles.modalBody}>
          {children}
        </div>
        <div className={styles.modalActions}>
          <button
            type="button"
            onClick={onCancel}
            disabled={busy}
            className={`value-chip ${styles.modalBtn}`}
          >
            CANCEL
          </button>
          <button
            type="button"
            onClick={onConfirm}
            disabled={busy}
            className={`${confirmClassName} ${styles.modalBtn}`}
          >
            {busy ? "WORKING…" : confirmLabel}
          </button>
        </div>
      </div>
    </div>
  );
}

export default function RecoveryConfig() {
  const [configDir, setConfigDir] = useState<string | null>(null);
  const [showClearLs, setShowClearLs] = useState(false);
  const [showResetConfig, setShowResetConfig] = useState(false);
  const [resetting, setResetting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    invoke<string>("get_config_dir")
      .then((path) => setConfigDir(path))
      .catch(() => setConfigDir(null));
  }, []);

  const handleResetConfig = useCallback(async () => {
    setResetting(true);
    setError(null);
    try {
      await dispatchResetAppConfig();
    } catch (err) {
      const msg = typeof err === "string" ? err : "Could not reset config.";
      setError(msg);
      setResetting(false);
    }
  }, []);

  return (
    <ConfigTabShell
      kicker="RECOVERY"
      left={
        <>
          <div className={configShellStyles.pills}>
            <span className={configShellStyles.pill}>PORTABLE DATA</span>
            {configDir && (
              <span className={configShellStyles.pill} title={configDir}>
                {configDir}
              </span>
            )}
          </div>
          <span className={configShellStyles.hint}>
            Reset UI preferences or portable app data when something is stuck.
          </span>
        </>
      }
      banner={
        error ? (
          <div className={`${configShellStyles.banner} ${configShellStyles.bannerError}`}>
            {error}
          </div>
        ) : null
      }
    >
      <div className={styles.sections}>
        <section className={styles.panel}>
            <h3 className={styles.heading}>
              CLEAR LOCAL STORAGE
            </h3>
            <p className={styles.copy}>
              Removes BlackOps UI preferences stored in the webview (theme, zoom, density, bench chips,
              catalog overrides, split widths, log search, onboarding keys, and per-provider localStorage).
              Does not touch files under <span className={styles.emphasis}>config/</span> on disk.
            </p>
            <button
              type="button"
              onClick={() => setShowClearLs(true)}
              className={`value-chip ${styles.actionBtn}`}
            >
              CLEAR LOCAL STORAGE…
            </button>
          </section>

          <section className={`${styles.panel} ${styles.panelWarn}`}>
            <h3 className={`${styles.heading} ${styles.headingWarn}`}>
              RESET CONFIG
            </h3>
            <p className={styles.copy}>
              Resets portable app data under <span className={styles.emphasis}>config/</span>: linked model
              paths (cleared so onboarding lets you link or create a folder), GGUF metadata cache,
              VRAM fit scan cache, learned VRAM, download queue state, and per-provider parameter
              overrides. Replays the setup checklist on reload. Does not clear localStorage (use CLEAR
              LOCAL STORAGE above).
            </p>
            <ul className={styles.list}>
              <li>Does <span className={styles.notText}>not</span> delete GGUF model files on disk</li>
              <li>Does <span className={styles.notText}>not</span> delete foundry builds or runtime binaries</li>
              <li>Does <span className={styles.notText}>not</span> remove HuggingFace tokens in the OS keyring</li>
              <li>Stop running engines before resetting</li>
            </ul>
            <button
              type="button"
              onClick={() => setShowResetConfig(true)}
              className={`value-chip ${styles.actionBtn} ${styles.actionBtnWarn}`}
            >
              RESET CONFIG…
            </button>
          </section>
      </div>

      {showClearLs && (
        <RecoveryModal
          title="CLEAR LOCAL STORAGE"
          confirmLabel="YES, CLEAR"
          onCancel={() => setShowClearLs(false)}
          onConfirm={() => dispatchClearLocalStorage(true)}
        >
          <p>
            This clears every <span className={styles.emphasis}>BlackOps-*</span> key from browser
            localStorage: theme, zoom, UI density, bench control chips, catalog launch overrides,
            column layouts, log search, fusion tray state, and onboarding dismissal flags.
          </p>
          <p className={styles.modalBodyPspaced}>
            <span className={styles.emphasis}>config/</span> on disk is untouched — model paths, metadata
            cache, and provider overrides remain. The app reloads immediately.
          </p>
          <p className={`${styles.modalBodyPspaced} ${styles.modalMuted}`}>
            Use this when UI prefs are corrupt. If the catalog or paths are wrong, use RESET CONFIG instead.
          </p>
        </RecoveryModal>
      )}

      {showResetConfig && (
        <RecoveryModal
          title="RESET CONFIG"
          confirmLabel="YES, RESET CONFIG"
          confirmClassName={`value-chip ${styles.modalBtnWarn}`}
          busy={resetting}
          onCancel={() => !resetting && setShowResetConfig(false)}
          onConfirm={() => void handleResetConfig()}
        >
          <p>
            This resets the portable <span className={styles.emphasis}>config/</span> folder next to the
            app executable{configDir ? <> ({configDir})</> : null}.
          </p>
          <p className={styles.modalBodyPspaced}>
            <span className={styles.emphasis}>Removed:</span> linked model folders, GGUF scan cache,
            VRAM fit cache, learned VRAM, download manifests, and all per-provider parameter overrides.
          </p>
          <p className={styles.modalBodyPspaced}>
            <span className={styles.emphasis}>Kept:</span> GGUF files wherever they live on disk, foundry
            artifacts, runtime binaries, and secrets stored in the OS credential manager.
          </p>
          <p className={`${styles.modalBodyPspaced} ${styles.modalWarn}`}>
            The app reloads and the setup checklist runs again. Stop all engines first.
          </p>
        </RecoveryModal>
      )}
    </ConfigTabShell>
  );
}