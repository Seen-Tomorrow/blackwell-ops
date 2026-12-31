import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type {
  NativeHarnessStatus,
  NativePolicyMode,
  NativeSwarmMode,
  NativeToolPackPolicy,
} from "../../lib/nativeHarnessClient";
import styles from "./NativeSettingsPopover.module.css";

const POLICY_OPTIONS: Array<{ id: NativePolicyMode; label: string }> = [
  { id: "readonly", label: "RO" },
  { id: "ask", label: "ASK" },
  { id: "block", label: "BLOCK" },
  { id: "allow", label: "ALLOW" },
];

const SWARM_OPTIONS: Array<{ id: NativeSwarmMode; label: string }> = [
  { id: "worker_pool", label: "WORKER" },
  { id: "tiered", label: "TIERED" },
  { id: "brain_first", label: "BRAIN+" },
];

const BUDGET_OPTIONS: Array<{ value: number | null; label: string }> = [
  { value: null, label: "AUTO" },
  { value: 0, label: "OFF" },
  { value: 2048, label: "2K" },
  { value: 4096, label: "4K" },
  { value: 8192, label: "8K" },
];

const PACK_ITEMS: Array<{ key: keyof NativeToolPackPolicy; label: string }> = [
  { key: "fs", label: "FS" },
  { key: "edit", label: "EDIT" },
  { key: "exec", label: "EXEC" },
  { key: "winDiag", label: "WIN-DIAG" },
  { key: "winAdmin", label: "WIN-MAINT" },
  { key: "web", label: "WEB" },
  { key: "swarm", label: "FLUX" },
];

type Props = {
  status: NativeHarnessStatus | null;
  thinkingBudget: number | null;
  onThinkingBudgetChange: (v: number | null) => void;
  showThinking: boolean;
  onToggleShowThinking: () => void;
  onPolicyChange: (mode: NativePolicyMode) => void;
  onSwarmModeChange: (mode: NativeSwarmMode) => void;
  onTogglePack: (key: keyof NativeToolPackPolicy) => void;
  onToggleExternalReads: () => void;
  onBraveKeyChanged: () => void;
  onCompactNow: () => void;
  onVerifyAudit: () => void;
  onShowBenchmark: () => void;
  hasActiveSession: boolean;
  isRunning: boolean;
};

export default function NativeSettingsPopover({
  status,
  thinkingBudget,
  onThinkingBudgetChange,
  showThinking,
  onToggleShowThinking,
  onPolicyChange,
  onSwarmModeChange,
  onTogglePack,
  onToggleExternalReads,
  onBraveKeyChanged,
  onCompactNow,
  onVerifyAudit,
  onShowBenchmark,
  hasActiveSession,
  isRunning,
}: Props) {
  const [open, setOpen] = useState(false);
  const [braveKeyInput, setBraveKeyInput] = useState("");
  const rootRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  return (
    <div ref={rootRef} className={styles.wrap}>
      <button
        type="button"
        className={`${styles.trigger} ${open ? styles.triggerOpen : ""}`}
        data-native-settings-trigger=""
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
      >
        <span>SETTINGS</span>
        <span aria-hidden="true">▾</span>
      </button>

      {open && (
        <div className={styles.popover} data-native-settings-popover="" role="dialog" aria-label="BW Native Settings">
          <div className={styles.section}>
            <div className={styles.sectionLabel}>
              <span>SECURITY POLICY</span>
              <span>{(status?.policyMode ?? "ask").toUpperCase()}</span>
            </div>
            <div className={styles.segRow}>
              {POLICY_OPTIONS.map((opt) => (
                <button
                  key={opt.id}
                  type="button"
                  data-native-policy-opt={opt.id}
                  className={`${styles.segBtn} ${
                    (status?.policyMode ?? "ask") === opt.id ? styles.segBtnActive : ""
                  }`}
                  onClick={() => onPolicyChange(opt.id)}
                >
                  {opt.label}
                </button>
              ))}
            </div>
          </div>

          <div className={styles.section}>
            <div className={styles.sectionLabel}>
              <span>FLUX ROUTING</span>
              <span>{(status?.swarmMode ?? "tiered").toUpperCase()}</span>
            </div>
            <div className={styles.segRow}>
              {SWARM_OPTIONS.map((opt) => (
                <button
                  key={opt.id}
                  type="button"
                  data-native-swarm-opt={opt.id}
                  className={`${styles.segBtn} ${
                    (status?.swarmMode ?? "tiered") === opt.id ? styles.segBtnActive : ""
                  }`}
                  onClick={() => onSwarmModeChange(opt.id)}
                >
                  {opt.label}
                </button>
              ))}
            </div>
          </div>

          <div className={styles.section}>
            <div className={styles.sectionLabel}>
              <span>ROOT THINKING BUDGET (NATIVE)</span>
              <span>
                {thinkingBudget === null ? "AUTO" : thinkingBudget === 0 ? "OFF" : `${thinkingBudget} TOK`}
              </span>
            </div>
            <div className={styles.segRow}>
              {BUDGET_OPTIONS.map((opt) => (
                <button
                  key={opt.label}
                  type="button"
                  className={`${styles.segBtn} ${
                    thinkingBudget === opt.value ? styles.segBtnActive : ""
                  }`}
                  onClick={() => onThinkingBudgetChange(opt.value)}
                >
                  {opt.label}
                </button>
              ))}
            </div>
          </div>

          {status && (
            <div className={styles.section}>
              <div className={styles.sectionLabel}>
                <span>TOOL PACKS</span>
                <span>{status.braveKeyConfigured ? "BRAVE OK" : "NO BRAVE KEY"}</span>
              </div>
              <div className={styles.packGrid}>
                {PACK_ITEMS.map(({ key, label }) => (
                  <button
                    key={key}
                    type="button"
                    className={`${styles.segBtn} ${status.packs[key] ? styles.segBtnActive : ""}`}
                    onClick={() => onTogglePack(key)}
                  >
                    {label}
                  </button>
                ))}
              </div>
              <button
                type="button"
                className={styles.toggleRow}
                onClick={onToggleShowThinking}
                title="Show or hide reasoning blocks in the timeline (does not change model effort)"
              >
                <span>SHOW REASONING</span>
                <strong>{showThinking ? "ON" : "OFF"}</strong>
              </button>
              <button
                type="button"
                className={styles.toggleRow}
                onClick={onToggleExternalReads}
                title="Allow read_file & grep_search outside workspace root (e.g. ~/.cargo/registry)"
              >
                <span>ALLOW EXTERNAL READS (RO)</span>
                <strong>{status.allowExternalReads ? "ON" : "OFF"}</strong>
              </button>
              {status.packs.web && (
                <div className={styles.keyRow}>
                  <input
                    type="password"
                    className={styles.keyInput}
                    placeholder={
                      status.braveKeyConfigured
                        ? "Brave key saved in OS Credential Manager"
                        : "Brave Search API key (BSA...)"
                    }
                    value={braveKeyInput}
                    onChange={(e) => setBraveKeyInput(e.target.value)}
                  />
                  <button
                    type="button"
                    className={styles.keyBtn}
                    disabled={!braveKeyInput.trim()}
                    onClick={() => {
                      const val = braveKeyInput.trim();
                      if (!val) return;
                      void invoke("set_app_secret", { key: "brave_api_key", value: val })
                        .then(() => {
                          setBraveKeyInput("");
                          onBraveKeyChanged();
                        })
                        .catch(() => {});
                    }}
                  >
                    SAVE
                  </button>
                  {status.braveKeyConfigured && (
                    <button
                      type="button"
                      className={styles.keyBtn}
                      onClick={() => {
                        void invoke("delete_app_secret", { key: "brave_api_key" })
                          .then(() => onBraveKeyChanged())
                          .catch(() => {});
                      }}
                    >
                      CLEAR
                    </button>
                  )}
                </div>
              )}
            </div>
          )}

          <div className={styles.actionRow}>
            <button
              type="button"
              className={styles.actionBtn}
              disabled={!hasActiveSession || isRunning}
              onClick={() => {
                setOpen(false);
                onCompactNow();
              }}
            >
              COMPACT
            </button>
            <button
              type="button"
              className={styles.actionBtn}
              onClick={() => {
                setOpen(false);
                onVerifyAudit();
              }}
            >
              AUDIT ✓
            </button>
            <button
              type="button"
              className={styles.actionBtn}
              disabled={!hasActiveSession}
              onClick={() => {
                setOpen(false);
                onShowBenchmark();
              }}
            >
              METRICS
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
