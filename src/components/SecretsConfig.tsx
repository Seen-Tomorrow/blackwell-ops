import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { SecretStatus } from "../lib/types";
import ConfigTabShell, { configShellStyles } from "./ConfigTabShell";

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
      <div className="flex-1 flex items-center justify-center">
        <span className="type-body font-mono cfg-mut animate-pulse">LOADING SECRETS…</span>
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
          <div className="flex flex-col gap-1.5 shrink-0">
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
      <div className="space-y-3">
        {slots.map((slot) => {
          const isEditing = editingKey === slot.key;
          const busy = busyKey === slot.key;
          return (
            <div
              key={slot.key}
              className="theme-surface-row rounded-sm p-3 flex flex-col gap-2"
            >
              <div className="flex items-start justify-between gap-2">
                <div className="min-w-0">
                  <p className="type-body font-mono theme-accent-text tracking-wider">{slot.label}</p>
                  <p className="type-tiny font-mono cfg-mut mt-0.5">{slot.description}</p>
                </div>
                <span
                  className={`type-micro font-mono px-1.5 py-0.5 rounded-sm border flex-shrink-0 ${
                    slot.configured
                      ? "cfg-bord--acc--a40 cfg-acc--a90 cfg-fill--a10"
                      : "border-[color:var(--theme-frame-border-strong)] cfg-mut"
                  }`}
                >
                  {slot.configured ? "SET" : "NOT SET"}
                </span>
              </div>

              {slot.configured && !isEditing && slot.preview && (
                <p className="type-label font-mono cfg-mut--a80">
                  Saved: <span className="cfg-mut">{slot.preview}</span>
                </p>
              )}

              {isEditing ? (
                <div className="flex flex-col gap-2">
                  <input
                    type="password"
                    autoComplete="off"
                    spellCheck={false}
                    placeholder={slot.key === "hf_token" ? "hf_…" : "ghp_…"}
                    value={draft}
                    onChange={(e) => setDraft(e.target.value)}
                    className="theme-input w-full px-2 py-1.5 type-body font-mono rounded-sm focus:outline-none focus:cfg-bord--acc--a50"
                  />
                  <div className="flex items-center gap-2 justify-end">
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
                      className="type-tiny font-mono px-2 py-0.5 rounded-sm cfg-fill--a20 border cfg-bord--acc--a50 cfg-acc hover:cfg-fill--a30 disabled:opacity-40"
                    >
                      {busy ? "SAVING…" : slot.configured ? "UPDATE" : "SAVE"}
                    </button>
                  </div>
                </div>
              ) : (
                <div className="flex items-center gap-2 justify-end">
                  {slot.configured && (
                    <button
                      type="button"
                      onClick={() => void handleDelete(slot)}
                      disabled={busy}
                      className="type-tiny font-mono px-2 py-0.5 rounded-sm border cfg-bord--dng--a40 cfg-dng--a80 hover:cfg-fill--dng--a10 disabled:opacity-40"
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