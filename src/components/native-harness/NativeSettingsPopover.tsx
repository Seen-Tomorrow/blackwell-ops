import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { openWorkspaceFolderDialog } from "../../lib/harnessTypes";
import {
  nativeHarnessCloudModelSet,
  nativeHarnessCloudModelsList,
  nativeHarnessListSkills,
  nativeHarnessMcpList,
  nativeHarnessMcpReload,
  nativeHarnessMcpSave,
  nativeHarnessWorkspaceRootsSet,
  type NativeCloudProviderId,
  type NativeHarnessStatus,
  type NativeMcpServerConfig,
  type NativePolicyMode,
  type NativeRemoteModelInfo,
  type NativeScheduleEntry,
  type NativeSkillSummary,
  type NativeSwarmMode,
  type NativeToolPackPolicy,
} from "../../lib/nativeHarnessClient";
import styles from "./NativeSettingsPopover.module.css";

type SettingsTab = "policy" | "ext" | "cloud" | "schedules";

const TAB_ITEMS: Array<{ id: SettingsTab; label: string }> = [
  { id: "policy", label: "Policy & Packs" },
  { id: "ext", label: "MCP & Skills" },
  { id: "cloud", label: "Cloud Advisers" },
  { id: "schedules", label: "Schedules & Roots" },
];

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

const SECRET_KEY_ITEMS: Array<{
  key: string;
  label: string;
  placeholder: string;
  provider?: NativeCloudProviderId;
}> = [
  { key: "openai_api_key", label: "OPENAI", placeholder: "sk-...", provider: "openai" },
  {
    key: "anthropic_api_key",
    label: "ANTHROPIC",
    placeholder: "sk-ant-...",
    provider: "anthropic",
  },
  { key: "gemini_api_key", label: "GEMINI", placeholder: "AIza...", provider: "gemini" },
  { key: "brave_api_key", label: "BRAVE", placeholder: "BSA..." },
];

function formatScheduleTiming(entry: NativeScheduleEntry): string {
  if (entry.kind === "cron") {
    return entry.cronExpression ? `CRON · ${entry.cronExpression}` : "CRON";
  }
  const secs = entry.durationSeconds ?? 0;
  if (secs >= 3600) return `TIMER · ${(secs / 3600).toFixed(secs % 3600 === 0 ? 0 : 1)}h`;
  if (secs >= 60) return `TIMER · ${Math.round(secs / 60)}m`;
  return `TIMER · ${secs}s`;
}

type Props = {
  status: NativeHarnessStatus | null;
  thinkingBudget: number | null;
  onThinkingBudgetChange: (v: number | null) => void;
  showThinking: boolean;
  onToggleShowThinking: () => void;
  chatFontSize: number;
  onChatFontSizeChange: (size: number) => void;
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
  workspaceCwd: string;
  schedules: NativeScheduleEntry[];
  schedulesError: string | null;
  onRefreshSchedules: () => void;
  onToggleSchedule: (id: string, enabled: boolean) => void;
  onDeleteSchedule: (id: string) => void;
  workspaceRoots: string[];
  onWorkspaceRootsApplied: (roots: string[]) => void;
};

export default function NativeSettingsPopover({
  status,
  thinkingBudget,
  onThinkingBudgetChange,
  showThinking,
  onToggleShowThinking,
  chatFontSize,
  onChatFontSizeChange,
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
  workspaceCwd,
  schedules,
  schedulesError,
  onRefreshSchedules,
  onToggleSchedule,
  onDeleteSchedule,
  workspaceRoots,
  onWorkspaceRootsApplied,
}: Props) {
  const [open, setOpen] = useState(false);
  const [activeTab, setActiveTab] = useState<SettingsTab>("policy");

  const [secretInputs, setSecretInputs] = useState<Record<string, string>>({});
  const [secretConfigured, setSecretConfigured] = useState<Record<string, boolean>>({});
  const [secretStatus, setSecretStatus] = useState<string | null>(null);
  const [cloudModels, setCloudModels] = useState<
    Partial<Record<NativeCloudProviderId, NativeRemoteModelInfo[]>>
  >({});
  const [cloudSelectedModel, setCloudSelectedModel] = useState<
    Partial<Record<NativeCloudProviderId, string>>
  >({});
  const [cloudLoading, setCloudLoading] = useState<
    Partial<Record<NativeCloudProviderId, boolean>>
  >({});
  const [cloudErrors, setCloudErrors] = useState<
    Partial<Record<NativeCloudProviderId, string>>
  >({});

  const [mcpConfigs, setMcpConfigs] = useState<NativeMcpServerConfig[]>([]);
  const [mcpStatus, setMcpStatus] = useState<string | null>(null);
  const [mcpBusy, setMcpBusy] = useState(false);
  const [newMcpId, setNewMcpId] = useState("");
  const [newMcpType, setNewMcpType] = useState<"http" | "stdio">("http");
  const [newMcpUrl, setNewMcpUrl] = useState("");
  const [newMcpCmd, setNewMcpCmd] = useState("");
  const [newMcpArgs, setNewMcpArgs] = useState("");

  const [skills, setSkills] = useState<NativeSkillSummary[]>([]);
  const [skillsLoading, setSkillsLoading] = useState(false);
  const [skillsError, setSkillsError] = useState<string | null>(null);

  const [rootDrafts, setRootDrafts] = useState<string[]>(workspaceRoots);
  const [newRootInput, setNewRootInput] = useState("");
  const [rootsStatus, setRootsStatus] = useState<string | null>(null);
  const [rootsError, setRootsError] = useState<string | null>(null);
  const [rootsBusy, setRootsBusy] = useState(false);

  const rootRef = useRef<HTMLDivElement | null>(null);
  const onRefreshSchedulesRef = useRef(onRefreshSchedules);
  onRefreshSchedulesRef.current = onRefreshSchedules;
  const cloudFetchAttemptedRef = useRef<Set<NativeCloudProviderId>>(new Set());

  const fetchCloudModels = useCallback(
    async (provider: NativeCloudProviderId, forceRefresh: boolean) => {
      setCloudLoading((prev) => ({ ...prev, [provider]: true }));
      setCloudErrors((prev) => {
        if (!prev[provider]) return prev;
        const next = { ...prev };
        delete next[provider];
        return next;
      });
      try {
        const res = await nativeHarnessCloudModelsList(provider, forceRefresh);
        setCloudModels((prev) => ({ ...prev, [provider]: res.models }));
        if (res.selectedModel) {
          setCloudSelectedModel((prev) => ({ ...prev, [provider]: res.selectedModel ?? "" }));
        }
      } catch (err) {
        setCloudErrors((prev) => ({ ...prev, [provider]: String(err) }));
      } finally {
        setCloudLoading((prev) => ({ ...prev, [provider]: false }));
      }
    },
    [],
  );

  const loadSkills = useCallback(async () => {
    setSkillsLoading(true);
    setSkillsError(null);
    try {
      const list = await nativeHarnessListSkills(workspaceCwd || null);
      setSkills(list);
    } catch (err) {
      setSkillsError(String(err));
    } finally {
      setSkillsLoading(false);
    }
  }, [workspaceCwd]);

  useEffect(() => {
    setRootDrafts(workspaceRoots);
  }, [workspaceRoots]);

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
        setSecretConfigured(map);
      })
      .catch(() => {});
    void loadSkills();
    onRefreshSchedulesRef.current();
    return () => {
      cancelled = true;
    };
  }, [open, loadSkills]);

  useEffect(() => {
    if (!open || activeTab !== "cloud") return;
    for (const item of SECRET_KEY_ITEMS) {
      if (!item.provider) continue;
      if (!secretConfigured[item.key]) continue;
      if (cloudFetchAttemptedRef.current.has(item.provider)) continue;
      cloudFetchAttemptedRef.current.add(item.provider);
      void fetchCloudModels(item.provider, false);
    }
  }, [open, activeTab, secretConfigured, fetchCloudModels]);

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

  const handleAddRoot = (pathValue: string) => {
    const trimmed = pathValue.trim();
    if (!trimmed) return;
    setRootsError(null);
    setRootDrafts((prev) => (prev.includes(trimmed) ? prev : [...prev, trimmed]));
    setNewRootInput("");
    setRootsStatus("Unsaved changes.");
  };

  const handleBrowseRoot = async () => {
    try {
      const picked = await openWorkspaceFolderDialog();
      if (picked) handleAddRoot(picked);
    } catch (err) {
      setRootsError(String(err));
    }
  };

  const handleApplyRoots = async () => {
    setRootsBusy(true);
    setRootsError(null);
    setRootsStatus(null);
    try {
      const applied = await nativeHarnessWorkspaceRootsSet(rootDrafts);
      setRootDrafts(applied);
      onWorkspaceRootsApplied(applied);
      setRootsStatus(`Applied ${applied.length} root${applied.length === 1 ? "" : "s"}.`);
    } catch (err) {
      setRootsError(String(err));
    } finally {
      setRootsBusy(false);
    }
  };

  const enabledSchedulesCount = schedules.filter((s) => s.enabled).length;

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
        <div
          className={styles.popover}
          data-native-settings-popover=""
          role="dialog"
          aria-label="BW Native Settings"
        >
          <div className={styles.popoverHeader}>
            <span className={styles.popoverTitle}>HARNESS SETTINGS</span>
            <button
              type="button"
              className={styles.keyBtn}
              aria-label="Close settings"
              onClick={() => setOpen(false)}
            >
              ✕
            </button>
          </div>

          <div className={styles.tabBar} role="tablist" aria-label="Settings sections">
            {TAB_ITEMS.map((tab) => (
              <button
                key={tab.id}
                type="button"
                role="tab"
                aria-selected={activeTab === tab.id}
                data-native-settings-tab={tab.id}
                className={`${styles.tabBtn} ${
                  activeTab === tab.id ? styles.tabBtnActive : ""
                }`}
                onClick={() => setActiveTab(tab.id)}
              >
                {tab.label}
              </button>
            ))}
          </div>

          <div className={styles.tabBody}>
            {activeTab === "policy" && (
              <>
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
                    <span>ROOT THINKING BUDGET</span>
                    <span>
                      {thinkingBudget === null
                        ? "AUTO"
                        : thinkingBudget === 0
                          ? "OFF"
                          : `${thinkingBudget} TOK`}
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
                  <div className={`${styles.section} ${styles.sectionDivider}`}>
                    <div className={styles.sectionLabel}>
                      <span>TOOL PACKS</span>
                      <span>
                        {Object.values(status.packs).filter(Boolean).length}/{PACK_ITEMS.length} ON
                      </span>
                    </div>
                    <div className={styles.packGrid}>
                      {PACK_ITEMS.map(({ key, label }) => (
                        <button
                          key={key}
                          type="button"
                          className={`${styles.segBtn} ${
                            status.packs[key] ? styles.segBtnActive : ""
                          }`}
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
                      title="Allow read_file & grep_search outside workspace root"
                    >
                      <span>ALLOW EXTERNAL READS (RO)</span>
                      <strong>{status.allowExternalReads ? "ON" : "OFF"}</strong>
                    </button>
                    <div className={styles.toggleRowStatic}>
                      <span>CHAT TEXT SIZE</span>
                      <div className={styles.fontCtrl}>
                        <button
                          type="button"
                          className={styles.fontCtrlBtn}
                          disabled={chatFontSize <= 11}
                          title="Smaller chat text"
                          onClick={() => onChatFontSizeChange(chatFontSize - 1)}
                        >
                          A−
                        </button>
                        <button
                          type="button"
                          className={styles.fontCtrlVal}
                          title="Reset chat text size to 14px"
                          onClick={() => onChatFontSizeChange(14)}
                        >
                          {chatFontSize}px
                        </button>
                        <button
                          type="button"
                          className={styles.fontCtrlBtn}
                          disabled={chatFontSize >= 20}
                          title="Larger chat text"
                          onClick={() => onChatFontSizeChange(chatFontSize + 1)}
                        >
                          A+
                        </button>
                      </div>
                    </div>
                  </div>
                )}
              </>
            )}

            {activeTab === "ext" && (
              <>
                <div className={styles.section}>
                  <div className={styles.sectionLabel}>
                    <span>MCP SERVERS</span>
                    <span>{mcpConfigs.length}</span>
                  </div>
                  {mcpConfigs.length > 0 ? (
                    <div className={styles.listBox}>
                      {mcpConfigs.map((srv) => (
                        <div key={srv.id} className={styles.itemCard}>
                          <div className={styles.itemMeta}>
                            <span className={styles.itemTitle}>{srv.id}</span>
                            <span className={styles.itemSub}>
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
                            className={`${styles.keyBtn} ${styles.keyBtnDanger}`}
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
                  ) : (
                    <div className={styles.emptyHint}>No MCP servers configured.</div>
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
                  <div className={styles.inlineActions}>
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
                    {mcpStatus && <span className={styles.statusText}>{mcpStatus}</span>}
                  </div>
                </div>

                <div className={`${styles.section} ${styles.sectionDivider}`}>
                  <div className={styles.sectionLabel}>
                    <span>DISCOVERED SKILLS (SKILL.MD)</span>
                    <button
                      type="button"
                      className={styles.keyBtn}
                      disabled={skillsLoading}
                      onClick={() => void loadSkills()}
                    >
                      {skillsLoading ? "…" : "REFRESH"}
                    </button>
                  </div>
                  {skillsError && (
                    <span className={`${styles.statusText} ${styles.statusError}`}>
                      {skillsError}
                    </span>
                  )}
                  {skills.length > 0 ? (
                    <div className={styles.listBox}>
                      {skills.map((skill) => {
                        const isWs = skill.scope.toLowerCase().includes("workspace");
                        return (
                          <div key={`${skill.scope}-${skill.name}`} className={styles.itemCard} title={skill.path}>
                            <div className={styles.itemMeta}>
                              <div className={styles.itemTitleRow}>
                                <span className={styles.itemTitle}>{skill.name}</span>
                                <span
                                  className={`${styles.scopePill} ${
                                    isWs ? styles.scopePillWorkspace : ""
                                  }`}
                                >
                                  {skill.scope.toUpperCase()}
                                </span>
                              </div>
                              {skill.description && (
                                <span className={styles.itemDesc}>{skill.description}</span>
                              )}
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  ) : (
                    <div className={styles.emptyHint}>
                      {skillsLoading
                        ? "Scanning global & workspace skills…"
                        : "No SKILL.md files discovered."}
                    </div>
                  )}
                </div>
              </>
            )}

            {activeTab === "cloud" && (
              <div className={styles.section}>
                <div className={styles.sectionLabel}>
                  <span>API CREDENTIALS</span>
                  <span>OS VAULT</span>
                </div>
                {SECRET_KEY_ITEMS.map(({ key, label, placeholder, provider }) => {
                  const configured =
                    key === "brave_api_key"
                      ? Boolean(secretConfigured[key] ?? status?.braveKeyConfigured)
                      : Boolean(secretConfigured[key]);
                  const val = secretInputs[key] ?? "";
                  const pModels = provider ? cloudModels[provider] ?? [] : [];
                  const pSelected = provider ? cloudSelectedModel[provider] ?? "" : "";
                  const pLoading = provider ? Boolean(cloudLoading[provider]) : false;
                  const pError = provider ? cloudErrors[provider] ?? null : null;
                  const selectOptions =
                    pSelected && !pModels.some((m) => m.id === pSelected)
                      ? [{ id: pSelected, displayName: pSelected, vision: true, audio: false }, ...pModels]
                      : pModels;
                  return (
                    <div key={key} className={styles.keyCard}>
                      <div className={styles.keyHeader}>
                        <span className={styles.keyLabel}>{label}</span>
                        <span
                          className={`${styles.keyState} ${
                            configured ? styles.keyStateOk : ""
                          }`}
                        >
                          {configured ? "CONFIGURED" : "NOT SET"}
                        </span>
                      </div>
                      <div className={styles.keyRow}>
                        <input
                          type="password"
                          className={styles.keyInput}
                          placeholder={configured ? "Saved in OS Credential Manager" : placeholder}
                          value={val}
                          onChange={(e) =>
                            setSecretInputs((prev) => ({ ...prev, [key]: e.target.value }))
                          }
                        />
                        <button
                          type="button"
                          className={styles.keyBtn}
                          disabled={!val.trim()}
                          onClick={() => {
                            const trimmed = val.trim();
                            if (!trimmed) return;
                            setSecretStatus(null);
                            void invoke("set_app_secret", { key, value: trimmed })
                              .then(() => {
                                setSecretInputs((prev) => ({ ...prev, [key]: "" }));
                                setSecretConfigured((prev) => ({ ...prev, [key]: true }));
                                setSecretStatus(`${label} key saved.`);
                                if (provider) {
                                  cloudFetchAttemptedRef.current.add(provider);
                                  void fetchCloudModels(provider, true);
                                }
                                onBraveKeyChanged();
                              })
                              .catch((err) => setSecretStatus(String(err)));
                          }}
                        >
                          SAVE
                        </button>
                        {configured && (
                          <button
                            type="button"
                            className={`${styles.keyBtn} ${styles.keyBtnDanger}`}
                            onClick={() => {
                              setSecretStatus(null);
                              void invoke("delete_app_secret", { key })
                                .then(() => {
                                  setSecretConfigured((prev) => ({ ...prev, [key]: false }));
                                  setSecretStatus(`${label} key cleared.`);
                                  if (provider) {
                                    cloudFetchAttemptedRef.current.delete(provider);
                                    setCloudModels((prev) => {
                                      const next = { ...prev };
                                      delete next[provider];
                                      return next;
                                    });
                                    setCloudSelectedModel((prev) => {
                                      const next = { ...prev };
                                      delete next[provider];
                                      return next;
                                    });
                                  }
                                  onBraveKeyChanged();
                                })
                                .catch((err) => setSecretStatus(String(err)));
                            }}
                          >
                            CLEAR
                          </button>
                        )}
                      </div>
                      {provider && configured && (
                        <>
                          <div className={styles.keyRow}>
                            <select
                              className={styles.keyInput}
                              value={pSelected}
                              disabled={pLoading || selectOptions.length === 0}
                              onChange={(e) => {
                                const modelId = e.target.value;
                                if (!modelId) return;
                                const info = selectOptions.find((m) => m.id === modelId);
                                setCloudSelectedModel((prev) => ({ ...prev, [provider]: modelId }));
                                void nativeHarnessCloudModelSet({
                                  provider,
                                  model: modelId,
                                  contextWindow: info?.contextWindow ?? null,
                                })
                                  .then(() => {
                                    setSecretStatus(`${label} model set to ${modelId}.`);
                                    onBraveKeyChanged();
                                  })
                                  .catch((err) => setSecretStatus(String(err)));
                              }}
                            >
                              {selectOptions.length === 0 ? (
                                <option value="">
                                  {pLoading ? "Fetching remote models…" : "No models fetched"}
                                </option>
                              ) : (
                                selectOptions.map((m) => (
                                  <option key={m.id} value={m.id}>
                                    {m.displayName && m.displayName !== m.id
                                      ? `${m.displayName} (${m.id})`
                                      : m.id}
                                  </option>
                                ))
                              )}
                            </select>
                            <button
                              type="button"
                              className={styles.keyBtn}
                              disabled={pLoading}
                              onClick={() => void fetchCloudModels(provider, true)}
                            >
                              {pLoading ? "…" : "FETCH"}
                            </button>
                          </div>
                          {pError && (
                            <span className={`${styles.statusText} ${styles.statusError}`}>
                              {pError}
                            </span>
                          )}
                        </>
                      )}
                    </div>
                  );
                })}
                {secretStatus && <span className={styles.statusText}>{secretStatus}</span>}
              </div>
            )}

            {activeTab === "schedules" && (
              <>
                <div className={styles.section}>
                  <div className={styles.sectionLabel}>
                    <span>
                      SCHEDULES ({enabledSchedulesCount}/{schedules.length} ON)
                    </span>
                    <button
                      type="button"
                      className={styles.keyBtn}
                      onClick={onRefreshSchedules}
                    >
                      REFRESH
                    </button>
                  </div>
                  {schedulesError && (
                    <span className={`${styles.statusText} ${styles.statusError}`}>
                      {schedulesError}
                    </span>
                  )}
                  {schedules.length > 0 ? (
                    <div className={styles.listBox}>
                      {schedules.map((entry) => (
                        <div key={entry.id} className={styles.itemCard}>
                          <div className={styles.itemMeta}>
                            <div className={styles.itemTitleRow}>
                              <span className={styles.itemTitle} title={entry.prompt}>
                                {entry.name || entry.id}
                              </span>
                              <span className={styles.scopePill}>
                                {entry.policyMode.toUpperCase()}
                              </span>
                            </div>
                            <span className={styles.itemSub}>
                              {formatScheduleTiming(entry)} · {entry.iterationsRun} run
                              {entry.maxIterations ? `/${entry.maxIterations}` : ""}
                              {entry.lastStatus ? ` · ${entry.lastStatus}` : ""}
                            </span>
                            {entry.lastError && (
                              <span className={`${styles.statusText} ${styles.statusError}`}>
                                {entry.lastError}
                              </span>
                            )}
                          </div>
                          <button
                            type="button"
                            className={`${styles.keyBtn} ${
                              entry.enabled ? styles.segBtnActive : ""
                            }`}
                            onClick={() => onToggleSchedule(entry.id, !entry.enabled)}
                          >
                            {entry.enabled ? "ON" : "OFF"}
                          </button>
                          <button
                            type="button"
                            className={`${styles.keyBtn} ${styles.keyBtnDanger}`}
                            onClick={() => onDeleteSchedule(entry.id)}
                          >
                            DELETE
                          </button>
                        </div>
                      ))}
                    </div>
                  ) : (
                    <div className={styles.emptyHint}>No scheduled automations registered.</div>
                  )}
                </div>

                <div className={`${styles.section} ${styles.sectionDivider}`}>
                  <div className={styles.sectionLabel}>
                    <span>WORKSPACE ROOTS ({rootDrafts.length})</span>
                    {workspaceCwd && (
                      <button
                        type="button"
                        className={styles.keyBtn}
                        onClick={() => handleAddRoot(workspaceCwd)}
                      >
                        + CURRENT
                      </button>
                    )}
                  </div>
                  {rootDrafts.length > 0 ? (
                    <div className={styles.listBox}>
                      {rootDrafts.map((root) => (
                        <div key={root} className={styles.itemCard}>
                          <div className={styles.itemMeta}>
                            <span className={styles.itemSub} title={root}>
                              {root}
                            </span>
                          </div>
                          <button
                            type="button"
                            className={`${styles.keyBtn} ${styles.keyBtnDanger}`}
                            title={`Remove ${root}`}
                            onClick={() => {
                              setRootDrafts((prev) => prev.filter((r) => r !== root));
                              setRootsStatus("Unsaved changes.");
                            }}
                          >
                            ×
                          </button>
                        </div>
                      ))}
                    </div>
                  ) : (
                    <div className={styles.emptyHint}>
                      Using active session workspace root only.
                    </div>
                  )}
                  <div className={styles.keyRow}>
                    <input
                      type="text"
                      className={styles.keyInput}
                      placeholder="Add directory path…"
                      value={newRootInput}
                      onChange={(e) => setNewRootInput(e.target.value)}
                    />
                    <button
                      type="button"
                      className={styles.keyBtn}
                      disabled={!newRootInput.trim()}
                      onClick={() => handleAddRoot(newRootInput)}
                    >
                      ADD
                    </button>
                    <button
                      type="button"
                      className={styles.keyBtn}
                      onClick={() => void handleBrowseRoot()}
                    >
                      BROWSE
                    </button>
                  </div>
                  <div className={styles.inlineActions}>
                    <button
                      type="button"
                      className={styles.keyBtn}
                      disabled={rootsBusy}
                      onClick={() => void handleApplyRoots()}
                    >
                      {rootsBusy ? "APPLYING…" : "APPLY ROOTS"}
                    </button>
                    {rootsStatus && <span className={styles.statusText}>{rootsStatus}</span>}
                    {rootsError && (
                      <span className={`${styles.statusText} ${styles.statusError}`}>
                        {rootsError}
                      </span>
                    )}
                  </div>
                </div>
              </>
            )}
          </div>

          {activeTab === "policy" && (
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
          )}
        </div>
      )}
    </div>
  );
}
