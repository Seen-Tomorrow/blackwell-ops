import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { SecretStatus } from "../lib/types";
import ConfigTabShell, { configShellStyles } from "./ConfigTabShell";
import styles from "./SecretsConfig.module.css";

export default function SecretsConfig() {
  const [slots, setSlots] = useState<SecretStatus[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [editingKey, setEditingKey] = useState<string | null>(null);
  const [draft, setDraft] = useState("");
  const [busyKey, setBusyKey] = useState<string | null>(null);
  const [flash, setFlash] = useState<string | null>(null);
  const flashTimerRef = useRef<number | null>(null);

  const load = useCallback(async () => {
    try {
      setError(null);
      const list = await invoke<SecretStatus[]>("list_app_secrets");
      setSlots(list);
    } catch (e) {
      const msg = typeof e === "string" ? e : String(e);
      setError(msg);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void load();
    return () => {
      if (flashTimerRef.current !== null) window.clearTimeout(flashTimerRef.current);
    };
  }, [load]);

  const showFlash = (msg: string) => {
    if (flashTimerRef.current !== null) window.clearTimeout(flashTimerRef.current);
    setFlash(msg);
    flashTimerRef.current = window.setTimeout(() => {
      flashTimerRef.current = null;
      setFlash(null);
    }, 1400);
  };

  const startEdit = (key: string) => {
    setEditingKey(key);
    setDraft("");
    setError(null);
  };

  const cancelEdit = () => {
    setEditingKey(null);
    setDraft("");
  };

  const handleSave = async (key: string) => {
    const value = draft.trim();
    if (!value) {
      setError("Paste a token before saving.");
      return;
    }
    setBusyKey(key);
    setError(null);
    try {
      const updated = await invoke<SecretStatus>("set_app_secret", { key, value });
      setSlots((prev) => prev.map((s) => (s.key === key ? updated : s)));
      setEditingKey(null);
      setDraft("");
      showFlash(`${updated.label} saved to OS credential store`);
    } catch (e) {
      setError(typeof e === "string" ? e : String(e));
    } finally {
      setBusyKey(null);
    }
  };

  const handleDelete = async (slot: SecretStatus) => {
    if (!slot.configured) return;
    setBusyKey(slot.key);
    setError(null);
    try {
      await invoke("delete_app_secret", { key: slot.key });
      await load();
      showFlash(`${slot.label} removed`);
    } catch (e) {
      setError(typeof e === "string" ? e : String(e));
    } finally {
      setBusyKey(null);
    }
  };

  if (loading) {
    return (
      <div className={styles.loadingWrap}>
        <span className={styles.loadingText}>LOADING SECRETS…</span>
      </div>
    );
  }

  const configuredCount = slots.filter((s) => s.configured).length;

  return (
    <ConfigTabShell
      kicker="API TOKENS"
      left={
        <>
          <div className={configShellStyles.pills}>
            <span className={`${configShellStyles.pill} ${configuredCount > 0 ? configShellStyles.pillOk : ""}`}>
              {configuredCount}/{slots.length} SET
            </span>
            <span className={configShellStyles.pill}>OS CREDENTIAL MANAGER</span>
          </div>
          <span className={configShellStyles.hint}>
            Never written to app_config.json or browser storage — backend reads them automatically.
          </span>
        </>
      }
      banner={
        flash || error ? (
          <div className={styles.bannerStack}>
            {flash && (
              <div className={`${configShellStyles.banner} ${configShellStyles.bannerOk}`}>
                {flash}
              </div>
            )}
            {error && (
              <div className={`${configShellStyles.banner} ${configShellStyles.bannerError}`}>
                {error}
              </div>
            )}
          </div>
        ) : null
      }
    >
      <div className={styles.list}>
        {slots.map((slot) => {
          const isEditing = editingKey === slot.key;
          const busy = busyKey === slot.key;
          return (
            <div
              key={slot.key}
              className={styles.card}
            >
              <div className={styles.cardTop}>
                <div className={styles.cardMeta}>
                  <p className={styles.label}>{slot.label}</p>
                  <p className={styles.desc}>{slot.description}</p>
                </div>
                <span
                  className={`${styles.badge}${slot.configured ? ` ${styles.badgeSet}` : ""}`}
                >
                  {slot.configured ? "SET" : "NOT SET"}
                </span>
              </div>

              {slot.configured && !isEditing && slot.preview && (
                <p className={styles.preview}>
                  Saved: <span className={styles.previewVal}>{slot.preview}</span>
                </p>
              )}

              {isEditing ? (
                <div className={styles.editStack}>
                  <input
                    type="password"
                    autoComplete="off"
                    spellCheck={false}
                    placeholder={slot.key === "hf_token" ? "hf_…" : "ghp_…"}
                    value={draft}
                    onChange={(e) => setDraft(e.target.value)}
                    className={`theme-input ${styles.input}`}
                  />
                  <div className={styles.actions}>
                    <button
                      type="button"
                      onClick={cancelEdit}
                      disabled={busy}
                      className={configShellStyles.btn}
                    >
                      CANCEL
                    </button>
                    <button
                      type="button"
                      onClick={() => void handleSave(slot.key)}
                      disabled={busy}
                      className={styles.btnSave}
                    >
                      {busy ? "SAVING…" : slot.configured ? "UPDATE" : "SAVE"}
                    </button>
                  </div>
                </div>
              ) : (
                <div className={styles.actions}>
                  {slot.configured && (
                    <button
                      type="button"
                      onClick={() => void handleDelete(slot)}
                      disabled={busy}
                      className={styles.btnRemove}
                    >
                      {busy ? "…" : "REMOVE"}
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={() => startEdit(slot.key)}
                    disabled={busy}
                    className={configShellStyles.btn}
                  >
                    {slot.configured ? "CHANGE" : "ADD TOKEN"}
                  </button>
                </div>
              )}
            </div>
          );
        })}
      </div>
    </ConfigTabShell>
  );
}