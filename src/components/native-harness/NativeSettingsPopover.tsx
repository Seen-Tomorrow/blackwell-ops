import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  nativeHarnessMcpList,
  nativeHarnessMcpReload,
  nativeHarnessMcpSave,
  type NativeHarnessStatus,
  type NativeMcpServerConfig,
  type NativePolicyMode,
  type NativeSwarmMode,
  type NativeToolPackPolicy,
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
  { key: "mcp", label: "MCP" },
  { key: "browser", label: "BROWSER" },
  { key: "swarm", label: "FLUX" },
];

type SecretStatusLite = {
  key: string;
  configured: boolean;
  preview?: string | null;
};

const CLOUD_KEY_ITEMS: Array<{ key: string; label: string; placeholder: string }> = [
  { key: "openai_api_key", label: "OPENAI", placeholder: "sk-..." },
  { key: "anthropic_api_key", label: "ANTHROPIC", placeholder: "sk-ant-..." },
  { key: "gemini_api_key", label: "GEMINI", placeholder: "AIza..." },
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
  const [cloudKeyInputs, setCloudKeyInputs] = useState<Record<string, string>>({});
  const [cloudKeyConfigured, setCloudKeyConfigured] = useState<Record<string, boolean>>({});
  const [mcpConfigs, setMcpConfigs] = useState<NativeMcpServerConfig[]>([]);
  const [mcpStatus, setMcpStatus] = useState<string | null>(null);
  const [mcpBusy, setMcpBusy] = useState(false);
  const [newMcpId, setNewMcpId] = useState("");
  const [newMcpType, setNewMcpType] = useState<"http" | "stdio">("http");
  const [newMcpUrl, setNewMcpUrl] = useState("");
  const [newMcpCmd, setNewMcpCmd] = useState("");
  const [newMcpArgs, setNewMcpArgs] = useState("");
  const rootRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    void nativeHarnessMcpList()
      .then((list) => {
        if (!cancelled) setMcpConfigs(list);
      })
      .catch(() => {});
    void invoke<SecretStatusLite[]>("list_app_secrets")
      .then((list) => {
        if (cancelled) return;
        const map: Record<string, boolean> = {};
        for (const item of list) {
          map[item.key] = item.configured;
        }
        setCloudKeyConfigured(map);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [open]);

  const handleAddMcp = () => {
    const id = newMcpId.trim();
    if (!id) return;
    if (mcpConfigs.some((s) => s.id === id)) {
      setMcpStatus(`Server '${id}' already exists.`);
      return;
    }
    let transport: NativeMcpServerConfig["transport"];
    if (newMcpType === "http") {
      const endpoint_url = newMcpUrl.trim();
      if (!endpoint_url) return;
      transport = { type: "http", endpoint_url };
    } else {
      const command = newMcpCmd.trim();
      if (!command) return;
      const args = newMcpArgs
        .trim()
        .split(/\s+/)
        .filter((a) => a.length > 0);
      transport = { type: "stdio", command, args };
    }
    setMcpConfigs((prev) => [...prev, { id, enabled: true, requireApproval: false, transport }]);
    setNewMcpId("");
    setNewMcpUrl("");
    setNewMcpCmd("");
    setNewMcpArgs("");
    setMcpStatus("Unsaved changes.");
  };

  const handleSaveMcp = async () => {
    setMcpBusy(true);
    setMcpStatus(null);
    try {
      await nativeHarnessMcpSave(mcpConfigs);
      setMcpStatus("Saved.");
    } catch (err) {
      setMcpStatus(String(err));
    } finally {
      setMcpBusy(false);
    }
  };

  const handleReloadMcp = async () => {
    setMcpBusy(true);
    setMcpStatus(null);
    try {
      const report = await nativeHarnessMcpReload();
      setMcpStatus(
        report.errors.length > 0
          ? `Reloaded (${report.registeredTools} tools, ${report.errors.length} err)`
          : `Reloaded (${report.registeredTools} tools).`,
      );
    } catch (err) {
      setMcpStatus(String(err));
    } finally {
      setMcpBusy(false);
    }
  };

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

          <div className={styles.section}>
            <div className={styles.sectionLabel}>
              <span>MCP SERVERS</span>
              <span>{mcpConfigs.length}</span>
            </div>
            {mcpConfigs.length > 0 && (
              <div className={styles.mcpList}>
                {mcpConfigs.map((srv) => (
                  <div key={srv.id} className={styles.mcpItem}>
                    <div className={styles.mcpMeta}>
                      <span className={styles.mcpId}>{srv.id}</span>
                      <span className={styles.mcpType}>
                        {srv.transport.type.toUpperCase()} ·{" "}
                        {srv.transport.type === "http"
                          ? srv.transport.endpoint_url
                          : srv.transport.command}
                      </span>
                    </div>
                    <button
                      type="button"
                      className={`${styles.keyBtn} ${srv.enabled ? styles.segBtnActive : ""}`}
                      onClick={() => {
                        setMcpConfigs((prev) =>
                          prev.map((item) =>
                            item.id === srv.id ? { ...item, enabled: !item.enabled } : item,
                          ),
                        );
                        setMcpStatus("Unsaved changes.");
                      }}
                    >
                      {srv.enabled ? "ON" : "OFF"}
                    </button>
                    <button
                      type="button"
                      className={styles.keyBtn}
                      title={`Remove ${srv.id}`}
                      onClick={() => {
                        setMcpConfigs((prev) => prev.filter((item) => item.id !== srv.id));
                        setMcpStatus("Unsaved changes.");
                      }}
                    >
                      ×
                    </button>
                  </div>
                ))}
              </div>
            )}
            <div className={styles.mcpAddRow}>
              <input
                type="text"
                className={styles.keyInput}
                placeholder="Server id"
                value={newMcpId}
                onChange={(e) => setNewMcpId(e.target.value)}
              />
              <select
                className={styles.mcpSelect}
                aria-label="MCP transport type"
                value={newMcpType}
                onChange={(e) => setNewMcpType(e.target.value === "stdio" ? "stdio" : "http")}
              >
                <option value="http">HTTP</option>
                <option value="stdio">STDIO</option>
              </select>
            </div>
            {newMcpType === "http" ? (
              <div className={styles.keyRow}>
                <input
                  type="text"
                  className={styles.keyInput}
                  placeholder="http://127.0.0.1:8000/mcp"
                  value={newMcpUrl}
                  onChange={(e) => setNewMcpUrl(e.target.value)}
                />
                <button
                  type="button"
                  className={styles.keyBtn}
                  disabled={!newMcpId.trim() || !newMcpUrl.trim()}
                  onClick={handleAddMcp}
                >
                  ADD
                </button>
              </div>
            ) : (
              <div className={styles.mcpStdioStack}>
                <input
                  type="text"
                  className={styles.keyInput}
                  placeholder="Command (e.g. npx)"
                  value={newMcpCmd}
                  onChange={(e) => setNewMcpCmd(e.target.value)}
                />
                <div className={styles.keyRow}>
                  <input
                    type="text"
                    className={styles.keyInput}
                    placeholder="Args (space-separated)"
                    value={newMcpArgs}
                    onChange={(e) => setNewMcpArgs(e.target.value)}
                  />
                  <button
                    type="button"
                    className={styles.keyBtn}
                    disabled={!newMcpId.trim() || !newMcpCmd.trim()}
                    onClick={handleAddMcp}
                  >
                    ADD
                  </button>
                </div>
              </div>
            )}
            <div className={styles.mcpActions}>
              <button
                type="button"
                className={styles.keyBtn}
                disabled={mcpBusy}
                onClick={() => void handleSaveMcp()}
              >
                SAVE
              </button>
              <button
                type="button"
                className={styles.keyBtn}
                disabled={mcpBusy}
                onClick={() => void handleReloadMcp()}
              >
                RELOAD
              </button>
              {mcpStatus && <span className={styles.mcpStatus}>{mcpStatus}</span>}
            </div>
          </div>

          <div className={styles.section}>
            <div className={styles.sectionLabel}>
              <span>CLOUD ADVISER KEYS</span>
              <span>OS VAULT</span>
            </div>
            {CLOUD_KEY_ITEMS.map(({ key, label, placeholder }) => {
              const configured = Boolean(cloudKeyConfigured[key]);
              const val = cloudKeyInputs[key] ?? "";
              return (
                <div key={key} className={styles.keyRow}>
                  <span className={styles.keyLabel}>{label}</span>
                  <input
                    type="password"
                    className={styles.keyInput}
                    placeholder={configured ? "Saved" : placeholder}
                    value={val}
                    onChange={(e) =>
                      setCloudKeyInputs((prev) => ({ ...prev, [key]: e.target.value }))
                    }
                  />
                  <button
                    type="button"
                    className={styles.keyBtn}
                    disabled={!val.trim()}
                    onClick={() => {
                      const trimmed = val.trim();
                      if (!trimmed) return;
                      void invoke("set_app_secret", { key, value: trimmed })
                        .then(() => {
                          setCloudKeyInputs((prev) => ({ ...prev, [key]: "" }));
                          setCloudKeyConfigured((prev) => ({ ...prev, [key]: true }));
                          onBraveKeyChanged();
                        })
                        .catch(() => {});
                    }}
                  >
                    SAVE
                  </button>
                  {configured && (
                    <button
                      type="button"
                      className={styles.keyBtn}
                      onClick={() => {
                        void invoke("delete_app_secret", { key })
                          .then(() => {
                            setCloudKeyConfigured((prev) => ({ ...prev, [key]: false }));
                            onBraveKeyChanged();
                          })
                          .catch(() => {});
                      }}
                    >
                      CLR
                    </button>
                  )}
                </div>
              );
            })}
          </div>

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
