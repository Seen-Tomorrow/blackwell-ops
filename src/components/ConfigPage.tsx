import "../styles/config-page.css";
// Config tab shell — content only. Section switching lives in the app header
// sub-rail (Layout). This file keeps the sub-tab body + PATHS panel.

import { useState, useEffect, useMemo, useCallback } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { ProviderConfig, ModelPathEntry, ModelEntry, PathDiskUsage, SwapStoreInfo } from "../lib/types";
import { hfCooldownMs, noteHfError } from "../lib/hfCache";
import { DEFAULT_PROVIDER_ID } from "../lib/types";
import EngineConfig from "./EngineConfig";
import SecretsConfig from "./SecretsConfig";
import RecoveryConfig from "./RecoveryConfig";
import ConfigTabShell, { configShellStyles } from "./ConfigTabShell";
import DistributionDevPanel from "./DistributionDevPanel";
import RuntimeConfig from "./RuntimeConfig";
import ParamConfigPanel from "./ParamConfigPanel";
import TabPageHeader from "./TabPageHeader";
import {
  cyclePowerUserState,
  isEditorUnlocked,
  loadPowerUserState,
  savePowerUserState,
  loadConfigDevPreviewAsUser,
  KEYS,
  subscribeStorage,
  type PowerUserState,
} from "../lib/storage";
import {
  dispatchAppEvent,
  EVENTS,
} from "../lib/events";
import type { SetupGuideState } from "../hooks/useSetupGuide";
import { isDevBuild } from "../lib/build";
import {
  resolveConfigActor,
  type ConfigActor,
} from "../lib/paramSurface";
import type { ConfigSubTab } from "../lib/appNav";

interface ConfigPageProps {
  providers?: ProviderConfig[];
  setupGuide: SetupGuideState;
  /** Controlled section — header sub-rail owns selection. */
  subTab: ConfigSubTab;
  onSubTabChange: (tab: ConfigSubTab) => void;
}

export default function ConfigPage({
  providers: externalProviders,
  setupGuide,
  subTab,
  onSubTabChange,
}: ConfigPageProps) {
  const [selectedProviderId, setSelectedProviderId] = useState<string>(DEFAULT_PROVIDER_ID);
  const [allProviders, setAllProviders] = useState<ProviderConfig[]>(externalProviders || []);
  // Power-user tri-state — synced with Layout.tsx header toggle
  const [powerUserState, setPowerUserState] = useState<PowerUserState>(loadPowerUserState);
  const editorUnlocked = isEditorUnlocked(powerUserState);
  const factoryExportEnabled = isDevBuild();
  /** DEV: preview CONFIG as user (restricted) vs unrestricted. */
  const [devPreviewAsUser, setDevPreviewAsUser] = useState(loadConfigDevPreviewAsUser);
  const configActor: ConfigActor = useMemo(
    () =>
      resolveConfigActor({
        editorUnlocked,
        isDev: isDevBuild(),
        devPreviewAsUser,
      }),
    [editorUnlocked, devPreviewAsUser],
  );

  // Keep local list aligned with App providers (Foundry + other pages share App state).
  useEffect(() => {
    if (externalProviders && externalProviders.length > 0) {
      setAllProviders(externalProviders);
    }
  }, [externalProviders]);

  useEffect(() => {
    return subscribeStorage(KEYS.powerUser, () => setPowerUserState(loadPowerUserState()));
  }, []);

  useEffect(() => {
    if (setupGuide.active && setupGuide.phase === "paths") {
      onSubTabChange("paths");
    }
  }, [setupGuide.active, setupGuide.phase, onSubTabChange]);

  // Non-dev cannot stay on DISTRIBUTION
  useEffect(() => {
    if (subTab === "distribution" && !factoryExportEnabled) {
      onSubTabChange("providers");
    }
  }, [subTab, factoryExportEnabled, onSubTabChange]);

  const handleEditorToggle = useCallback(() => {
    setPowerUserState(prev => {
      const next = cyclePowerUserState(prev);
      savePowerUserState(next);
      return next;
    });
  }, []);

  const effectiveSub =
    subTab === "distribution" && !factoryExportEnabled ? "providers" : subTab;

  return (
    <div className="h-full flex flex-col overflow-hidden" data-config-page>
      <TabPageHeader title="CONFIG" />

      {effectiveSub === "providers" ? (
        <div className="flex-1 flex flex-col overflow-hidden min-h-0">
          <EngineConfig providers={allProviders} onProvidersChange={setAllProviders} />
        </div>
      ) : effectiveSub === "distribution" && factoryExportEnabled ? (
        <div className="flex-1 flex flex-col overflow-hidden min-h-0">
          <DistributionDevPanel />
        </div>
      ) : effectiveSub === "paths" ? (
        <ModelPathsPanel />
      ) : effectiveSub === "runtime" ? (
        <RuntimeConfig />
      ) : effectiveSub === "secrets" ? (
        <SecretsConfig />
      ) : effectiveSub === "recovery" ? (
        <RecoveryConfig />
      ) : (
        <div className="flex-1 flex flex-col overflow-hidden min-h-0">
          <ParamConfigPanel
            providers={allProviders}
            selectedProviderId={selectedProviderId}
            setSelectedProviderId={setSelectedProviderId}
            onProvidersChange={setAllProviders}
            editorUnlocked={editorUnlocked}
            configActor={configActor}
            factoryExportEnabled={factoryExportEnabled}
            devPreviewAsUser={devPreviewAsUser}
            setDevPreviewAsUser={setDevPreviewAsUser}
            powerUserState={powerUserState}
            setPowerUserState={setPowerUserState}
            onEditorToggle={handleEditorToggle}
          />
        </div>
      )}
    </div>
  );
}

// ── Model Paths Panel ────────────────────────────────────────────────

function displayModelPath(path: string): string {
  if (path.startsWith("\\\\?\\UNC\\")) {
    return `\\\\${path.slice("\\\\?\\UNC\\".length)}`;
  }
  if (path.startsWith("\\\\?\\")) {
    return path.slice("\\\\?\\".length);
  }
  return path;
}

function normalizeModelPathKey(path: string): string {
  return displayModelPath(path).replace(/[/\\]+$/, "").toLowerCase();
}

function dedupeModelPaths(paths: ModelPathEntry[]): ModelPathEntry[] {
  const out: ModelPathEntry[] = [];
  for (const entry of paths) {
    const key = normalizeModelPathKey(entry.path);
    const idx = out.findIndex((e) => normalizeModelPathKey(e.path) === key);
    if (idx >= 0) {
      if (entry.isDefault) {
        out[idx] = { ...out[idx], isDefault: true };
      }
      continue;
    }
    out.push(entry);
  }
  return out;
}

function formatBytes(bytes: number): string {
  if (bytes === 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const i = Math.floor(Math.log(bytes) / Math.log(1024));
  return `${(bytes / Math.pow(1024, i)).toFixed(i > 1 ? 1 : 0)} ${units[i]}`;
}

function ModelPathsPanel() {
  const [paths, setPaths] = useState<ModelPathEntry[]>([]);
  const [diskUsage, setDiskUsage] = useState<PathDiskUsage[]>([]);
  const [loading, setLoading] = useState(true);
  const [pathError, setPathError] = useState<string | null>(null);
  const [store, setStore] = useState<SwapStoreInfo | null>(null);
  const [storeBusy, setStoreBusy] = useState(false);
  const [pairBusy, setPairBusy] = useState(false);
  const [pairReport, setPairReport] = useState<string | null>(null);

  const loadStore = useCallback(async () => {
    try {
      setStore(await invoke<SwapStoreInfo>("swap_store_info"));
    } catch (e) {
      console.error("Failed to read the SWAP store:", e);
    }
  }, []);

  const loadPaths = useCallback(async () => {
    try {
      const [p, d] = await Promise.all([
        invoke<ModelPathEntry[]>("list_model_paths"),
        invoke<PathDiskUsage[]>("get_disk_usage"),
      ]);
      setPaths(dedupeModelPaths(p));
      setDiskUsage(d);
    } catch (e) {
      console.error("Failed to load model paths:", e);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => { loadPaths(); loadStore(); }, [loadPaths, loadStore]);

  const handleAddPath = useCallback(async () => {
    try {
      setPathError(null);
      const selected: string | null = await invoke("open_folder_dialog", { title: "Select Model Folder" });
      if (selected) {
        await invoke("add_model_path", { path: selected, label: null });
        void loadPaths();
        void loadStore();
        dispatchAppEvent(EVENTS.modelPathsChanged);
      }
    } catch (e) {
      console.error("Failed to add model path:", e);
      setPathError(typeof e === "string" ? e : "Failed to add model path");
    }
  }, [loadPaths, loadStore]);

  const handleRemovePath = useCallback(async (path: string) => {
    try {
      setPathError(null);
      await invoke("remove_model_path", { path });
      void loadPaths();
      void loadStore();
      dispatchAppEvent(EVENTS.modelPathsChanged);
    } catch (e) {
      const msg = typeof e === "string" ? e : "Failed to unlink model path";
      console.error("Failed to unlink model path:", msg);
      setPathError(msg);
    }
  }, [loadPaths, loadStore]);

  const handleSetDefault = useCallback(async (path: string) => {
    try {
      await invoke("set_default_model_path", { path });
      void loadPaths();
      void loadStore();
      dispatchAppEvent(EVENTS.modelPathsChanged);
    } catch (e) {
      console.error("Failed to set default model path:", e);
    }
  }, [loadPaths, loadStore]);

  const changeStore = useCallback(async () => {
    try {
      setStoreBusy(true);
      setPathError(null);
      const selected: string | null = await invoke("open_folder_dialog", {
        title: "Select the SWAP store folder",
      });
      if (!selected) return;
      setStore(await invoke<SwapStoreInfo>("set_swap_store", { path: selected }));
      dispatchAppEvent(EVENTS.modelPathsChanged);
    } catch (e) {
      setPathError(typeof e === "string" ? e : "Could not change the SWAP store");
    } finally {
      setStoreBusy(false);
    }
  }, []);

  const moveStore = useCallback(async () => {
    try {
      setStoreBusy(true);
      setPathError(null);
      const selected: string | null = await invoke("open_folder_dialog", {
        title: "Move the SWAP store into…",
      });
      if (!selected) return;
      setStore(await invoke<SwapStoreInfo>("move_swap_store", { target: selected }));
      dispatchAppEvent(EVENTS.modelPathsChanged);
    } catch (e) {
      setPathError(typeof e === "string" ? e : "Could not move the SWAP store");
    } finally {
      setStoreBusy(false);
    }
  }, []);

  /**
   * One-shot check of the Hub pairings the catalog derives from folder names
   * (author/repo-GGUF/...). Those are trusted without asking the Hub, so a renamed or
   * invented folder looks paired until an update check fails. This walks them
   * sequentially, stops on a quota error, and reports the mismatches.
   */
  const verifyPairings = useCallback(async () => {
    try {
      setPairBusy(true);
      setPairReport(null);
      setPathError(null);
      const report = await invoke<{ models: ModelEntry[] }>("list_models");
      const candidates = (report.models ?? []).filter(
        (m) => m.hfMeta?.hfModelId && m.path,
      );
      let checked = 0;
      let confirmed = 0;
      let mismatched = 0;
      let stopped: string | null = null;
      for (const entry of candidates) {
        if (hfCooldownMs() > 0) {
          stopped = "Hub quota reached — continuing would only deepen it.";
          break;
        }
        if (checked >= 25) {
          stopped = "stopped after 25 models to stay inside the hourly quota";
          break;
        }
        const repoId = entry.hfMeta?.hfModelId ?? "";
        const fileName = entry.path.split(/[\\/]/).pop() ?? "";
        const sizeBytes = entry.metadata?.file_size_bytes ?? 0;
        try {
          const ok = await invoke<boolean>("verify_hf_pairing", {
            modelPath: entry.path,
            repoId,
            fileName,
            sizeBytes,
          });
          checked += 1;
          if (ok) confirmed += 1;
          else mismatched += 1;
        } catch (e) {
          noteHfError(e);
          stopped = typeof e === "string" ? e : "pairing check failed";
          break;
        }
      }
      const unpaired = (report.models ?? []).filter((m) => !m.hfMeta?.hfModelId).length;
      setPairReport(
        `${confirmed}/${checked} confirmed · ${mismatched} mismatched · ${unpaired} without a Hub id${
          stopped ? ` · ${stopped}` : ""
        }`,
      );
    } catch (e) {
      setPathError(typeof e === "string" ? e : "Pairing check failed");
    } finally {
      setPairBusy(false);
    }
  }, []);
  const fmtBytes = (bytes: number): string => {
    if (bytes >= 1e12) return `${(bytes / 1e12).toFixed(1)} TB`;
    if (bytes >= 1e9) return `${(bytes / 1e9).toFixed(1)} GB`;
    if (bytes >= 1e6) return `${Math.round(bytes / 1e6)} MB`;
    return `${Math.round(bytes / 1e3)} KB`;
  };

  const getUsage = useCallback((path: string): PathDiskUsage | undefined => {
    return diskUsage.find(d => d.path === path);
  }, [diskUsage]);

  const defaultEntry = useMemo(
    () => paths.find((p) => p.isDefault) ?? paths[0] ?? null,
    [paths],
  );
  const additionalPaths = useMemo(
    () => (defaultEntry ? paths.filter((p) => p.path !== defaultEntry.path) : []),
    [paths, defaultEntry],
  );
  const storeFollowsDefault = useMemo(() => {
    if (!defaultEntry || !store?.path) return false;
    const expected = `${normalizeModelPathKey(defaultEntry.path)}\\model_extras`;
    return normalizeModelPathKey(store.path).replace(/\//g, "\\") === expected.replace(/\//g, "\\");
  }, [defaultEntry, store?.path]);

  if (loading) {
    return (
      <div className="flex-1 flex items-center justify-center">
        <span className="type-body font-mono cfg-mut animate-pulse">LOADING PATHS...</span>
      </div>
    );
  }

  const defaultUsage = defaultEntry ? getUsage(defaultEntry.path) : undefined;

  return (
    <ConfigTabShell
      kicker="MODEL PATHS"
      left={
        <>
          <div className={configShellStyles.pills}>
            <span className={`${configShellStyles.pill} ${paths.length > 0 ? configShellStyles.pillOk : configShellStyles.pillWarn}`}>
              {paths.length === 0 ? "NO LIBRARIES" : `${paths.length} ${paths.length === 1 ? "LIBRARY" : "LIBRARIES"}`}
            </span>
            {store && (
              <span className={configShellStyles.pill}>
                SWAP {storeFollowsDefault ? "AUTO" : "CUSTOM"}
              </span>
            )}
          </div>
          <span className={configShellStyles.hint}>
            Unlinking a folder only removes it from Blackwell OPS — your GGUF files on disk are never modified or deleted.
          </span>
        </>
      }
      actions={
        <>
          <button
            type="button"
            onClick={verifyPairings}
            disabled={pairBusy}
            title="Ask the Hub about each pairing the catalog derived from folder names"
            className={configShellStyles.btn}
          >
            {pairBusy ? "CHECKING…" : "VERIFY HUB PAIRINGS"}
          </button>
          <button
            type="button"
            onClick={handleAddPath}
            data-onboarding="add-folder"
            className={`${configShellStyles.btn} ${configShellStyles.btnActive}`}
          >
            + ADD FOLDER
          </button>
        </>
      }
      banner={
        pairReport || pathError ? (
          <div className="flex flex-col gap-1.5 shrink-0">
            {pairReport && <div className={configShellStyles.banner}>{pairReport}</div>}
            {pathError && (
              <div className={`${configShellStyles.banner} ${configShellStyles.bannerError}`}>
                {pathError}
              </div>
            )}
          </div>
        ) : null
      }
    >
      {/* Scrollable storage body */}
      <div className="space-y-4">
        {/* Section 1: ACTIVE STORAGE — Default download library paired visually with SWAP store */}
        <section className="space-y-2">
          <div className="flex items-center justify-between">
            <span className="type-tiny font-mono tracking-widest uppercase cfg-acc">
              ACTIVE STORAGE
            </span>
            <span className="type-tiny font-mono cfg-mut">
              Primary download destination &amp; shared SWAP extras store
            </span>
          </div>

          <div className="industrial-panel-face cfg-bord--acc--a40 divide-y cfg-bord">
            {/* Default Download Library */}
            <div className="p-3.5">
              {defaultEntry ? (
                <div className="flex items-start justify-between gap-3">
                  <div className="flex-1 min-w-0">
                    <div className="flex items-center gap-2 mb-1 flex-wrap">
                      <span className="px-1.5 py-0.5 type-label font-mono cfg-fill--a15 cfg-acc border cfg-bord--acc--a60 rounded-sm">
                        DEFAULT LIBRARY
                      </span>
                      <span className="type-body font-mono cfg-text font-semibold truncate">
                        {defaultEntry.label || defaultEntry.path}
                      </span>
                      <span className="type-tiny font-mono cfg-mut">
                        — new model downloads land here
                      </span>
                    </div>
                    <div className="type-body font-mono cfg-text truncate">
                      {displayModelPath(defaultEntry.path)}
                    </div>
                    <div className="type-label font-mono cfg-mut mt-1">
                      {defaultUsage
                        ? `${defaultUsage.fileCount} ${defaultUsage.fileCount === 1 ? "model" : "models"} · ${formatBytes(defaultUsage.totalGgufBytes)}`
                        : "EMPTY"}
                    </div>
                  </div>
                  <div className="flex items-center gap-2 shrink-0">
                    <button
                      onClick={() => handleRemovePath(defaultEntry.path)}
                      title="Unlink this folder from Blackwell OPS (your files on disk are never touched or deleted)"
                      className="px-2.5 py-1 type-tiny font-mono border cfg-bord cfg-mut hover:cfg-bord--warn--a50 hover:cfg-warn transition-colors"
                    >
                      UNLINK
                    </button>
                  </div>
                </div>
              ) : (
                <div className="flex items-center justify-between gap-3">
                  <div>
                    <div className="flex items-center gap-2 mb-1">
                      <span className="px-1.5 py-0.5 type-label font-mono border cfg-bord--warn--a40 cfg-warn rounded-sm">
                        DEFAULT LIBRARY
                      </span>
                      <span className="type-label font-mono cfg-mut">Not set yet</span>
                    </div>
                    <p className="type-tiny font-mono cfg-mut">
                      Pick an existing GGUF folder or create a new empty folder to receive downloads.
                    </p>
                  </div>
                  <button
                    onClick={handleAddPath}
                    className="px-3 py-1 type-label font-mono border cfg-bord--acc--a60 cfg-acc hover:cfg-fill--a15 transition-colors shrink-0"
                  >
                    + CHOOSE FOLDER
                  </button>
                </div>
              )}
            </div>

            {/* SWAP Store — paired right under Default Library */}
            <div className="p-3.5">
              <div className="flex items-start justify-between gap-3">
                <div className="flex-1 min-w-0">
                  <div className="flex items-center gap-2 mb-1 flex-wrap">
                    <span className="px-1.5 py-0.5 type-label font-mono cfg-fill--a15 cfg-acc border cfg-bord--acc--a40 rounded-sm">
                      SWAP STORE
                    </span>
                    <span className="type-tiny font-mono cfg-mut">
                      DRAFT HEADS · MMPROJ · ENGRAM
                    </span>
                    {store?.path ? (
                      <span className="px-1.5 py-0.5 type-micro font-mono border cfg-bord cfg-mut rounded-sm">
                        {storeFollowsDefault ? "AUTO · UNDER DEFAULT" : "CUSTOM LOCATION"}
                      </span>
                    ) : null}
                  </div>
                  <div className="type-body font-mono cfg-text truncate">
                    {store?.path
                      ? displayModelPath(store.path)
                      : "Waiting for a default library — auto-creates <default>\\model_EXTRAS on first download"}
                  </div>
                  <div className="type-label font-mono cfg-mut mt-1">
                    {store && store.exists
                      ? `${store.files} FILES · ${fmtBytes(store.bytes)}`
                      : "EMPTY"}
                    <span className="opacity-70 ml-2">
                      · picking a model library or drive root lands in its model_EXTRAS
                    </span>
                  </div>
                </div>
                <div className="flex items-center gap-2 shrink-0">
                  <button
                    onClick={changeStore}
                    disabled={storeBusy}
                    className="px-3 py-1 type-label font-mono border cfg-bord--acc--a60 cfg-acc hover:cfg-fill--a15 transition-colors disabled:opacity-50"
                  >
                    CHANGE
                  </button>
                  <button
                    onClick={moveStore}
                    disabled={storeBusy || !store?.exists || store.files === 0}
                    title="Move every SWAP file to another folder and re-point the setting"
                    className="px-3 py-1 type-label font-mono border cfg-bord cfg-mut hover:cfg-fill--a15 transition-colors disabled:opacity-40"
                  >
                    {storeBusy ? "WORKING…" : "MOVE…"}
                  </button>
                </div>
              </div>
            </div>
          </div>
        </section>

        {/* Section 2: ADDITIONAL LINKED LIBRARIES */}
        {additionalPaths.length > 0 && (
          <section className="space-y-2">
            <div className="flex items-center justify-between">
              <span className="type-tiny font-mono tracking-widest uppercase cfg-mut">
                ADDITIONAL LINKED LIBRARIES ({additionalPaths.length})
              </span>
              <span className="type-tiny font-mono cfg-mut">
                Merged into catalog alongside the default library
              </span>
            </div>

            <div className="space-y-2">
              {additionalPaths.map((entry) => {
                const usage = getUsage(entry.path);
                return (
                  <div
                    key={entry.path}
                    className="industrial-panel-face p-3 cfg-bord transition-colors"
                  >
                    <div className="flex items-start justify-between gap-3">
                      <div className="flex-1 min-w-0">
                        <div className="flex items-center gap-2 mb-1">
                          <span className="type-body font-mono cfg-text truncate">
                            {entry.label || entry.path}
                          </span>
                        </div>
                        <div className="type-label font-mono cfg-mut truncate">
                          {displayModelPath(entry.path)}
                        </div>
                        {usage && (
                          <div className="flex items-center gap-3 mt-1.5">
                            <span className="type-tiny font-mono cfg-mut--a70">
                              {usage.fileCount} {usage.fileCount === 1 ? "model" : "models"} · {formatBytes(usage.totalGgufBytes)}
                            </span>
                          </div>
                        )}
                      </div>

                      <div className="flex items-center gap-1.5 shrink-0">
                        <button
                          onClick={() => handleSetDefault(entry.path)}
                          title="Make this your primary download library"
                          className="px-2 py-0.5 type-tiny font-mono border cfg-bord--warn--a30 cfg-warn--a70 hover:cfg-fill--warn--a10 transition-colors"
                        >
                          SET AS DEFAULT
                        </button>
                        <button
                          onClick={() => handleRemovePath(entry.path)}
                          title="Unlink this folder from Blackwell OPS (your files on disk are never touched or deleted)"
                          className="px-2 py-0.5 type-tiny font-mono border cfg-bord cfg-mut hover:cfg-bord--warn--a50 hover:cfg-warn transition-colors"
                        >
                          UNLINK
                        </button>
                      </div>
                    </div>
                  </div>
                );
              })}
            </div>
          </section>
        )}
      </div>

      {/* Footer hint */}
      <div className="pt-2 border-t cfg-bord type-tiny font-mono cfg-mut--a50">
        {paths.length === 0
          ? "NO MODEL LIBRARY LINKED — ADD OR CREATE A FOLDER TO ENABLE DOWNLOADS AND SCANNING"
          : `DOWNLOADS GO TO ${defaultEntry?.label || "DEFAULT LIBRARY"} · CATALOG MERGES ALL ${paths.length} ${paths.length === 1 ? "FOLDER" : "FOLDERS"} · UNLINK NEVER DELETES FILES`}
      </div>
    </ConfigTabShell>
  );
}

