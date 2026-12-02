import { lazy, Suspense, useState, useEffect, useCallback, useMemo, useRef } from "react";
import { unstable_batchedUpdates } from "react-dom";
import { invoke } from "@tauri-apps/api/core";

import Layout from "./components/Layout";
import ModelCatalog from "./components/ModelCatalog";
const StackView = lazy(() => import("./components/StackView"));
const ConfigPage = lazy(() => import("./components/ConfigPage"));
const FoundryPage = lazy(() => import("./components/FoundryPage"));
const RemotePage = lazy(() => import("./components/RemotePage"));
const ModelHub = lazy(() => import("./components/ModelHub"));
const SoftwareDownloads = lazy(() => import("./components/SoftwareDownloads"));
const LogsPanel = lazy(() => import("./components/LogsPanel"));

function TabFallback() {
  return <div className="flex-1 min-h-0" aria-hidden />;
}
import { StatusProvider } from "./context/StatusBarContext";

import { TelemetryProvider, type GpuPollTier } from "./context/TelemetryContext";
import { FusionProvider } from "./context/FusionContext";
import { ThemeProvider } from "./context/ThemeContext";
import { DisplayTextureProvider } from "./context/DisplayTextureContext";
import DisplayFaceSync from "./context/DisplayFaceSync";
import { IndustrialBezelTextureProvider } from "./context/IndustrialBezelTextureContext";
import { ToastProvider } from "./components/Toast";
import { FoundryProvider } from "./hooks/useFoundry";
import { useSetupGuide } from "./hooks/useSetupGuide";
import { useTauriListen } from "./hooks/useTauriListen";
import {
  isPowerUserActive,
  loadPowerUserState,
  saveStartupUpdatesCache,
  loadHwMonitorOpen,
  KEYS,
  subscribeStorage,
} from "./lib/storage";
import { dispatchAppEvent, EVENTS, consumePendingConfigSubTab, type NavigateConfigDetail } from "./lib/events";
import type { ConfigSubTab, FoundrySubTab, RemoteSubTab } from "./lib/appNav";
import { isDevBuild } from "./lib/build";
import { isSetupNavTabAllowed } from "./lib/setupGuide";
import { commitStagedDraftValues, discardStagedDraftValues } from "./lib/specDraft";
import { useLibrarySchedule } from "./hooks/useLibrarySchedule";
import type { ModelScanPatch } from "./lib/libraryJobs";

import { BINARY_UPDATES_ENABLED } from "./lib/foundry_constants";
import { isActiveEngineSlot, stopAllEngines } from "./lib/engineStack";
import type { ModelEntry, ExtraFileEntry, StackEntry, LogBatch, SystemEvent, ProviderConfig, UpdateOfferings, CatalogUpdateEntry, CatalogScanReport, ModelPathScan } from "./lib/types";
import {
  appendLogBatch,
  appendSystemEvent,
  releaseAllLogs,
  releaseSlotLogs,
} from "./lib/logSlotStore";

const HarnessWorkspace = lazy(() => import("./components/HarnessWorkspace"));

export type Tab = "catalog" | "stack" | "harness" | "modelhub" | "logs" | "config" | "foundry" | "remote";

function App() {
  const [activeTab, setActiveTab] = useState<Tab>("catalog");
  const [harnessMounted, setHarnessMounted] = useState(false);
  useEffect(() => {
    if (activeTab === "harness") setHarnessMounted(true);
  }, [activeTab]);
  const [configSubTab, setConfigSubTab] = useState<ConfigSubTab>(
    () => consumePendingConfigSubTab() ?? "providers",
  );
  const [foundrySubTab, setFoundrySubTab] = useState<FoundrySubTab>("build");
  const [remoteSubTab, setRemoteSubTab] = useState<RemoteSubTab>("status");

  const [models, setModels] = useState<ModelEntry[]>([]);
  // Attachment GGUFs (PLE/Engram tables, projectors) — shown by the catalog's EXTRAS kind.
  const [extras, setExtras] = useState<ExtraFileEntry[]>([]);
  // Per-path scan diagnostics — drives the catalog's "why is this empty" state.
  // `null` = no report yet, so the catalog never blames a path before it has one.
  const [pathScans, setPathScans] = useState<ModelPathScan[] | null>(null);
  const [catalogLoaded, setCatalogLoaded] = useState(false);
  const [stack, setStack] = useState<StackEntry[]>([]);
  const stackRef = useRef<StackEntry[]>([]);
  // Engine logs live in `logSlotStore`, not in App state. They used to be held here,
  // which meant every 25 ms `engine-log-batch` created a new Map, re-rendered App, and
  // reconciled the entire mounted tree — with the LOGS tab closed. See logSlotStore.ts.

  const [catalogError, setCatalogError] = useState<string | null>(null);
  const [catalogUpdatesBusy, setCatalogUpdatesBusy] = useState(false);
  // Per-path result of the model's last check — a persistent card chip, cleared only
  // when the update is applied or dismissed. (It used to expire after 6 s.)
  const [catalogCheckVerdicts, setCatalogCheckVerdicts] = useState<Record<string, CatalogUpdateEntry>>({});
  /** UPDATES filter + count derive from the verdicts — one source of truth. */
  const catalogHfUpdates = useMemo(
    () => Object.values(catalogCheckVerdicts).filter((v) => v.hasUpdate),
    [catalogCheckVerdicts],
  );
  const [providers, setProviders] = useState<ProviderConfig[]>([]);
  const [scanningPath, setScanningPath] = useState<string | null>(null);
  const [batchScanState, setBatchScanState] = useState<{active: boolean; scanned: number; failed: number; total: number}>({ active: false, scanned: 0, failed: 0, total: 0 });

  const releaseSlotLogCaches = useCallback((slot?: number) => {
    if (slot === undefined) releaseAllLogs();
    else releaseSlotLogs(slot);
  }, []);
  const [totalParams, setTotalParams] = useState(0);
  const [hiddenCount, setHiddenCount] = useState(0);
  const [isPowerUser, setIsPowerUser] = useState(() => isPowerUserActive(loadPowerUserState()));
  const [hwMonitorOpen, setHwMonitorOpen] = useState(() => loadHwMonitorOpen());

  useEffect(() => {
    return subscribeStorage(KEYS.hwMonitorOpen, () => {
      setHwMonitorOpen(loadHwMonitorOpen());
    });
  }, []);
  const setupGuide = useSetupGuide({ models, catalogLoaded });
  const setupActiveRef = useRef(setupGuide.active);
  setupActiveRef.current = setupGuide.active;

  // ENGINE "BUILD latest in FOUNDRY" → the page owns the flow now. The provider
  // stores the target; this only routes the app to FOUNDRY/BUILD. FOUNDRY is
  // locked during first-run setup, same as the nav segment.
  useEffect(() => {
    const onNavigateFoundry = () => {
      if (setupActiveRef.current) return;
      setFoundrySubTab("build");
      setActiveTab("foundry");
    };
    window.addEventListener(EVENTS.navigateFoundry, onNavigateFoundry);
    return () => window.removeEventListener(EVENTS.navigateFoundry, onNavigateFoundry);
  }, []);

  const handleTabChange = useCallback((tab: Tab) => {
    if (setupActiveRef.current && !isSetupNavTabAllowed(tab)) return;
    setActiveTab(tab);
  }, []);

  // Bounce off locked tabs if setup becomes active (or is already active).
  useEffect(() => {
    if (setupGuide.active && !isSetupNavTabAllowed(activeTab)) {
      setActiveTab("catalog");
    }
  }, [setupGuide.active, activeTab]);

  useEffect(() => {
    const handler = () => setIsPowerUser(isPowerUserActive(loadPowerUserState()));
    const navHandler = () => {
      if (setupActiveRef.current) return;
      setActiveTab("stack");
    };
    const catalogNavHandler = () => setActiveTab("catalog");
    const modelHubNavHandler = () => setActiveTab("modelhub");
    const harnessNavHandler = () => {
      if (setupActiveRef.current) return;
      setActiveTab("harness");
    };
    const unsubPowerUser = subscribeStorage(KEYS.powerUser, () => requestAnimationFrame(handler));
    window.addEventListener(EVENTS.navigateStack, navHandler);
    window.addEventListener(EVENTS.navigateCatalog, catalogNavHandler);
    window.addEventListener(EVENTS.navigateModelHub, modelHubNavHandler);
    window.addEventListener(EVENTS.navigateHarness, harnessNavHandler);
    return () => {
      unsubPowerUser();
      window.removeEventListener(EVENTS.navigateStack, navHandler);
      window.removeEventListener(EVENTS.navigateCatalog, catalogNavHandler);
      window.removeEventListener(EVENTS.navigateModelHub, modelHubNavHandler);
      window.removeEventListener(EVENTS.navigateHarness, harnessNavHandler);
    };
  }, []);

  const handleShowAll = useCallback(() => {
    dispatchAppEvent(EVENTS.showAllHiddenParams);
  }, []);

  useEffect(() => {
    let pending = false;
    const handler = (e: Event) => {
      const detail = (e as CustomEvent).detail;
      if (detail && typeof detail.totalParams === "number") {
        setTotalParams(detail.totalParams);
        setHiddenCount(detail.hiddenCount || 0);
      }
      // Throttle re-fetch to once per tick
      if (!pending) {
        pending = true;
        requestAnimationFrame(() => {
          invoke<ProviderConfig[]>("list_providers")
            .then((data) => setProviders(data))
            .catch(() => {});
          pending = false;
        });
      }
    };
    window.addEventListener(EVENTS.paramConfigChanged, handler);
    return () => window.removeEventListener(EVENTS.paramConfigChanged, handler);
  }, []);

  useEffect(() => {
    let cancelled = false;
    invoke<ProviderConfig[]>("list_providers")
      .then((data) => {
        if (!cancelled) setProviders(data);
      })
      .catch(console.error);
    return () => {
      cancelled = true;
    };
  }, []);

  // ── Startup update check (app + binary updates) ──────────────────────
  const [updateOfferings, setUpdateOfferings] = useState<UpdateOfferings | null>(null);
  const [hasBinaryUpdates, setHasBinaryUpdates] = useState(false);
  /** DOWNLOADS: model browser vs software installs/updates. */
  const [downloadsSubTab, setDownloadsSubTab] = useState<"models" | "software">("models");

  const refreshUpdateOfferings = useCallback(async () => {
    if (!BINARY_UPDATES_ENABLED) return;
    try {
      const data = await invoke<UpdateOfferings>("get_update_offerings", { force: false });
      // Always keep catalog (not only when anyAvailable) so header UPDATE stays usable
      setUpdateOfferings(data);
    } catch {
      /* offline / rate limit */
    }
  }, []);

  useEffect(() => {
    const handler = () => { void refreshUpdateOfferings(); };
    window.addEventListener(EVENTS.updateOfferingsRefresh, handler);
    return () => window.removeEventListener(EVENTS.updateOfferingsRefresh, handler);
  }, [refreshUpdateOfferings]);

  useEffect(() => {
    if (!BINARY_UPDATES_ENABLED) return;
    invoke<import("./lib/types").StartupUpdateStatus>("get_startup_updates")
      .then((data) => {
        if (data.updateOfferings) {
          setUpdateOfferings(data.updateOfferings);
        }
        const binaryPending = (data.binaryUpdates || []).some((bu) =>
          (bu.updates || []).some((u) => u.available),
        );
        setHasBinaryUpdates(binaryPending || !!data.updateOfferings?.anyAvailable);
      })
      .catch(() => {});
  }, []);

  // Config/list only — do NOT re-run --version on every app reload (Providers page owns that).
  const reloadProviders = useCallback(async () => {
    try {
      const data = await invoke<ProviderConfig[]>("list_providers");
      setProviders(data);
    } catch (err) { console.error("Failed to reload providers:", err); }
  }, []);

  useEffect(() => {
    const handler = () => { void reloadProviders(); };
    window.addEventListener(EVENTS.reloadProviders, handler);
    return () => window.removeEventListener(EVENTS.reloadProviders, handler);
  }, [reloadProviders]);

  // Sole owner: foundry terminal outcome → refresh_build_info (probe + inventory). Do not
  // also refresh from Layout/EngineConfig — duplicate callers race list_providers.
  // Failed is included because build-both may activate the first profile and then fail
  // on the queued one; without this the freshly published binary would stay invisible.
  useTauriListen<{ phase: string; provider_id?: string }>("foundry-progress", (payload) => {
    if ((payload.phase !== "Complete" && payload.phase !== "Failed") || !payload.provider_id) return;
    void (async () => {
      try {
        const updated = await invoke<ProviderConfig[]>("refresh_build_info", {
          providerId: payload.provider_id,
        });
        if (updated.length > 0) setProviders(updated);
      } catch (err) {
        console.error("Failed to refresh build info after foundry:", err);
      }
    })();
  });

  useTauriListen<{ providerId?: string }>("binary-update:download-complete", (payload) => {
    void (async () => {
      try {
        const updated = await invoke<ProviderConfig[]>("refresh_build_info", {
          providerId: payload.providerId || "ggml-master",
        });
        if (updated.length > 0) {
          setProviders(updated);
          window.dispatchEvent(new CustomEvent(EVENTS.reloadProviders));
        }
      } catch (err) {
        console.error("Failed to refresh build info after pack download:", err);
      }
    })();
  });

  /**
   * Check ONE selected model against the Hub.
   *
   * The old sweep walked the whole library and fetched a tree per repo — HTTP cost
   * scaled with library size, which is why it was unusable. The pairing is cached at
   * download time, so a per-model check is one tree fetch + one OID comparison.
   *
   * The verdict is persistent (a card chip), not a 6 s bubble: a check you cannot
   * re-read afterwards is a check you have to re-run.
   */
  const checkModelHfUpdate = useCallback(async (path: string) => {
    setCatalogUpdatesBusy(true);
    try {
      const entry = await invoke<CatalogUpdateEntry>("check_model_hf_update", {
        localPath: path,
      });
      setCatalogCheckVerdicts((prev) => ({ ...prev, [path]: entry }));
    } catch (err) {
      const msg = typeof err === "string" ? err : JSON.stringify(err);
      console.error("Model HF update check failed:", msg);
      void invoke("emit_to_blackwell_console", {
        category: "utils",
        content: `[hf-update] ${path} → ${msg}`,
        style: "Warning",
      });
    } finally {
      setCatalogUpdatesBusy(false);
    }
  }, []);

  const dismissCatalogCheckVerdict = useCallback((path: string) => {
    setCatalogCheckVerdicts((cur) => {
      if (!cur[path]) return cur;
      const cleared = { ...cur };
      delete cleared[path];
      return cleared;
    });
  }, []);

  const pairModelHfRepo = useCallback(async (path: string, repoId: string) => {
    try {
      const entry = await invoke<CatalogUpdateEntry>("pair_model_hf_repo", {
        modelPath: path,
        repoId,
      });
      setCatalogCheckVerdicts((prev) => ({ ...prev, [path]: entry }));
      setModels((prev) =>
        prev.map((m) => (m.path === path ? { ...m, hfModelId: entry.hfModelId || repoId } : m)),
      );
    } catch (err) {
      const msg = typeof err === "string" ? err : JSON.stringify(err);
      console.error("Model HF manual pairing failed:", msg);
      void invoke("emit_to_blackwell_console", {
        category: "utils",
        content: `[hf-update] pair ${path} (${repoId}) → ${msg}`,
        style: "Warning",
      });
      throw new Error(msg);
    }
  }, []);

  const reloadModels = useCallback(async () => {
    try {
      setCatalogError(null);
      const report = await invoke<CatalogScanReport>("list_models");
      setModels(report.models);
      setExtras(report.extras ?? []);
      setPathScans(report.paths);
    } catch (err) {
      const msg = typeof err === "string" ? err : JSON.stringify(err);
      console.error("Failed to reload models:", msg);
      setCatalogError(msg);
    } finally {
      setCatalogLoaded(true);
    }
  }, []);

  useEffect(() => {
    void reloadModels();
  }, [reloadModels]);

  useEffect(() => {
    const handler = () => { void reloadModels(); };
    window.addEventListener(EVENTS.downloadCompleted, handler);
    window.addEventListener(EVENTS.modelPathsChanged, handler);
    return () => {
      window.removeEventListener(EVENTS.downloadCompleted, handler);
      window.removeEventListener(EVENTS.modelPathsChanged, handler);
    };
  }, [reloadModels]);

  // Onboarding exit — refresh catalog + binary probes (Config tab is often skipped on first run).
  useEffect(() => {
    const handler = (e: Event) => {
      const detail = (e as CustomEvent<{ active?: boolean }>).detail;
      if (detail?.active !== false) return;
      void reloadModels();
      void reloadProviders();
    };
    window.addEventListener(EVENTS.setupGuideChanged, handler);
    return () => window.removeEventListener(EVENTS.setupGuideChanged, handler);
  }, [reloadModels, reloadProviders]);

  // Background library passes — scheduled here, executed by `lib/libraryJobs`.
  // Metadata may start as soon as the toolchain exists (even mid-wizard); the
  // GPU fit waits for setup to end and for an idle machine.
  const patchScannedModel = useCallback((path: string, patch: ModelScanPatch) => {
    const key = (p: string) => p.replace(/\//g, "\\").toLowerCase();
    const target = key(path);
    setModels((prev) => {
      let changed = false;
      const next = prev.map((m) => {
        if (key(m.path) !== target) return m;
        changed = true;
        return { ...m, ...patch };
      });
      return changed ? next : prev;
    });
  }, []);

  useLibrarySchedule({
    models,
    runtimeReady: setupGuide.runtimeReady,
    onCatalogChanged: reloadModels,
    onModelScanned: patchScannedModel,
  });

  useEffect(() => {
    const handler = (e: Event) => {
      const detail = (e as CustomEvent<NavigateConfigDetail>).detail;
      const pending = consumePendingConfigSubTab();
      const sub = detail?.subTab ?? pending;
      // Software installs live in DOWNLOADS -> SOFTWARE updates.
      if (detail?.downloadsView) {
        setActiveTab("modelhub");
        setDownloadsSubTab(detail.downloadsView);
        return;
      }
      setActiveTab("config");
      if (sub) setConfigSubTab(sub);
    };
    window.addEventListener(EVENTS.navigateConfig, handler);
    return () => window.removeEventListener(EVENTS.navigateConfig, handler);
  }, []);

  // Both handlers write straight to the store — no setState here, so a log burst
  // never re-renders the shell. LogsPanel (and the stack row's log tail) subscribe per slot.
  useTauriListen<LogBatch>("engine-log-batch", (payload) => {
    if (payload?.slot !== undefined && payload.entries?.length > 0) {
      appendLogBatch(payload.slot, payload.entries);
    }
  });

  useTauriListen<SystemEvent>("engine-system", (payload) => {
    if (payload?.slot !== undefined && payload.text) {
      appendSystemEvent(payload.slot, payload);
    }
  });

  useTauriListen<{
    slot?: number;
    alias?: string;
    modelPath?: string;
    reason?: string;
    faultCode?: string;
    headline?: string;
    hint?: string;
    kind?: string;
  }>("engine-load-failed", (payload) => {
    if (payload?.reason || payload?.headline) {
      const raw = (payload.reason ?? payload.headline ?? "").replace(/\s+/g, " ").trim();
      const faultCode = payload.faultCode;
      const isOom =
        faultCode === "oom_vram" ||
        faultCode === "oom_ram" ||
        (!faultCode && /out of memory|cudamalloc failed|cuda error|failed to allocate/i.test(raw));
      const isActionableFault =
        isOom ||
        faultCode === "draft_incompatible" ||
        faultCode === "draft_spec_mismatch" ||
        faultCode === "missing_dll";
      const alias = payload.alias ? `[${payload.alias}] ` : "";
      const message = `${alias}${raw.slice(0, 320)}`;
      dispatchAppEvent(EVENTS.launchError, {
        message,
        durationMs: isActionableFault ? 14000 : undefined,
      });
    }
    // A failed load must not leave the attempted manual head glued to the model.
    const failedPath =
      payload?.modelPath
      ?? (payload?.slot !== undefined
        ? stackRef.current.find((s) => s.idx === payload.slot)?.model_path
        : undefined);
    if (failedPath && discardStagedDraftValues(failedPath)) {
      dispatchAppEvent(EVENTS.paramConfigChanged);
    }
    if (payload?.slot !== undefined) {
      dispatchAppEvent(EVENTS.slotCleared, { slot: payload.slot });
    }
  });

  // CloseRequested → backend teardowns engines (can take several seconds on large models).
  const [shuttingDown, setShuttingDown] = useState(false);
  const [shutdownMessage, setShutdownMessage] = useState(
    "Shutting down — stopping engines and releasing GPU memory…",
  );
  useTauriListen<{ message?: string }>("app-shutting-down", (payload) => {
    setShuttingDown(true);
    if (payload?.message) setShutdownMessage(payload.message);
  });

  useTauriListen<{ slot: number }>("slot-cleared", (payload) => {
    unstable_batchedUpdates(() => {
      try {
        if (payload?.slot !== undefined) {
          releaseSlotLogCaches(payload.slot);
          dispatchAppEvent(EVENTS.slotCleared, payload);
          void invoke("emit_to_blackwell_console", {
            category: "engines",
            content: `[SLOT-CLEARED] Slot ${payload.slot}`,
            style: "Warning",
          });
        }
      } catch {}
    });
  }, [releaseSlotLogCaches]);

  useTauriListen<{ scanned: number; failed: number }>("gguf-scan-progress", (payload) => {
    setBatchScanState((s) => ({ ...s, scanned: payload.scanned, failed: payload.failed }));
    void invoke("emit_to_blackwell_console", {
      category: "utils",
      content: `[GGUF-SCAN] Progress: ${payload.scanned} scanned, ${payload.failed} failed`,
      style: "Normal",
    });
  });

  useTauriListen<{ scanned: number; failed: number; total?: number }>("gguf-scan-complete", (payload) => {
    setBatchScanState((s) => ({
      ...s,
      active: false,
      scanned: payload.scanned,
      failed: payload.failed,
      total: payload.total ?? s.total ?? payload.scanned + payload.failed,
    }));
    invoke<CatalogScanReport>("list_models")
      .then((report) => { setModels(report.models); setExtras(report.extras ?? []); setPathScans(report.paths); })
      .catch(() => {});
  });

  useTauriListen<StackEntry[]>("stack-changed", (payload) => {
    // A staged manual draft head sticks only when its engine actually reaches RUNNING.
    const prevById = new Map(stackRef.current.map((s) => [s.idx, s]));
    for (const entry of payload) {
      if (
        entry.status === "RUNNING"
        && entry.model_path
        && prevById.get(entry.idx)?.status !== "RUNNING"
      ) {
        commitStagedDraftValues(entry.model_path);
      }
    }
    stackRef.current = payload;
    setStack(payload);
  });

  useEffect(() => {
    invoke<StackEntry[]>("get_stack_status")
      .then((data) => {
        stackRef.current = data;
        setStack(data);
      })
      .catch(() => {});
  }, []);

  const handleLaunchEngine = useCallback(
    async (config: import("./lib/types").EngineConfig) => {
      try {
        const result = await invoke<import("./lib/types").StackEntry>("launch_engine", { config });
        // Dispatch event for catalog to pick up the launched slot index + model path.
        // Stack update comes via push event from Rust — no manual setStack needed.
        dispatchAppEvent(EVENTS.engineLaunched, {
          slotIdx: result.idx,
          modelPath: result.model_path,
        });
        return result;
      } catch (err) {
        // A rejected launch (spawn/validation) never confirmed the staged head.
        if (config?.model_path && discardStagedDraftValues(config.model_path)) {
          dispatchAppEvent(EVENTS.paramConfigChanged);
        }
        console.error("Launch failed:", err);
        throw err;
      }
    },
    []
  );

  const handleStopEngine = useCallback(async (slotIdx: number) => {
    try {
      await invoke("stop_engine_slot", { slotIdx });
      // slot-cleared from Rust also clears this slot; stack-changed via push event.
    } catch (err) {
      console.error("Stop failed:", err);
    }
  }, []);

  const handleStopAll = useCallback(async () => {
    try {
      await stopAllEngines();
      releaseSlotLogCaches();
    } catch (err) {
      console.error("Stop all failed:", err);
    }
  }, [releaseSlotLogCaches]);

  const committedVramMib = useMemo(() => {
    return stack.reduce((sum, s) => {
      if (s.status === "RUNNING" && s.vram_mib) {
        return sum + s.vram_mib;
      }
      return sum;
    }, 0);
  }, [stack]);

  const hasLiveEngines = useMemo(
    () => stack.some(isActiveEngineSlot),
    [stack],
  );
  /** Fusion overlay + VramBadge stay mounted across tab switches while an engine is up. */
  const keepOpsAlive = useMemo(
    () => stack.some((s) => s.status === "RUNNING" || s.status === "LOADING"),
    [stack],
  );


  const gpuPollTier = useMemo((): GpuPollTier => {
    if (hwMonitorOpen) return "fast";
    if (activeTab === "catalog" || hasLiveEngines) return "normal";
    return "idle";
  }, [activeTab, hasLiveEngines, hwMonitorOpen]);

  // Stable context value: a fresh object literal here re-rendered every useTelemetry()
  // / status-bar consumer on each App render, twice a second from the CPU poll alone.
  const statusValue = useMemo(
    () => ({ totalParams, hiddenCount, onShowAll: handleShowAll }),
    [totalParams, hiddenCount, handleShowAll],
  );

  return (
    <FusionProvider stack={stack}>
    <ToastProvider>
      {shuttingDown && (
        <div
          className="fixed inset-0 z-[99999] flex flex-col items-center justify-center gap-4"
          style={{
            background: "color-mix(in srgb, #000 78%, transparent)",
            pointerEvents: "all",
          }}
          role="alertdialog"
          aria-live="assertive"
          aria-busy="true"
        >
          <p className="shell-shutdown-title font-mono font-bold tracking-widest uppercase text-center px-6">
            {shutdownMessage}
          </p>
          <p className="shell-shutdown-sub type-sm font-mono tracking-wider text-center px-6 max-w-md">
            Large models can take several seconds to release VRAM. Please wait — do not force-kill.
          </p>
          <div className="shell-shutdown-track w-48 h-1 rounded-full overflow-hidden">
            <div className="shell-shutdown-fill h-full w-1/3 animate-pulse" style={{ animationDuration: "1.2s" }} />
          </div>
        </div>
      )}
      <ThemeProvider>
        <DisplayTextureProvider>
        <DisplayFaceSync>
        <IndustrialBezelTextureProvider>
        <FoundryProvider>
          <TelemetryProvider pollingActive={hwMonitorOpen || activeTab === "catalog" || hasLiveEngines} cpuPollingActive={hwMonitorOpen} gpuPollTier={gpuPollTier}>
            <StatusProvider value={statusValue}>
            <Layout
              activeTab={activeTab}
              onTabChange={handleTabChange}
              providers={providers}
              updateOfferings={updateOfferings}
              onRefreshUpdateOfferings={refreshUpdateOfferings}
              hasBinaryUpdates={hasBinaryUpdates}
              hasLiveEngines={hasLiveEngines}
              setupGuideActive={setupGuide.active}
              setupGuidePhase={setupGuide.phase}
              configSubTab={configSubTab}
              downloadsSubTab={downloadsSubTab}
              onDownloadsSubTabChange={setDownloadsSubTab}
              onConfigSubTabChange={setConfigSubTab}
              remoteSubTab={remoteSubTab}
              onRemoteSubTabChange={setRemoteSubTab}
              foundrySubTab={foundrySubTab}
              onFoundrySubTabChange={setFoundrySubTab}
            >
        {(activeTab === "catalog" || keepOpsAlive) && (
          <div
            className={activeTab === "catalog" ? "h-full min-h-0" : "hidden"}
            aria-hidden={activeTab !== "catalog"}
            inert={activeTab !== "catalog" ? true : undefined}
          >
            <ModelCatalog models={models} extras={extras} onLaunch={handleLaunchEngine} error={catalogError} onReload={reloadModels} providers={providers} committedVramMib={committedVramMib} scanningPath={scanningPath} setScanningPath={setScanningPath} batchScanState={batchScanState} setBatchScanState={setBatchScanState} stack={stack} setupGuide={setupGuide} onModelScanned={patchScannedModel} pathScans={pathScans} catalogHfUpdates={catalogHfUpdates} catalogUpdatesBusy={catalogUpdatesBusy} onCheckModelUpdate={checkModelHfUpdate} catalogCheckVerdicts={catalogCheckVerdicts} onDismissCheckVerdict={dismissCatalogCheckVerdict} onPairModelHfRepo={pairModelHfRepo} />
          </div>
        )}

        {harnessMounted && (
          <div
            className={activeTab === "harness" ? "h-full min-h-0" : "hidden"}
            aria-hidden={activeTab !== "harness"}
            inert={activeTab !== "harness" ? true : undefined}
          >
            <Suspense fallback={<TabFallback />}>
              <HarnessWorkspace stack={stack} visible={activeTab === "harness"} />
            </Suspense>
          </div>
        )}

        {activeTab === "config" && (
          <Suspense fallback={<TabFallback />}>
            <ConfigPage
              providers={providers}
              setupGuide={setupGuide}
              subTab={configSubTab}
              onSubTabChange={setConfigSubTab}
            />
          </Suspense>
        )}
        {activeTab === "remote" && isDevBuild() && (
          <Suspense fallback={<TabFallback />}>
            <RemotePage subTab={remoteSubTab} />
          </Suspense>
        )}
        {activeTab === "foundry" && (
          <Suspense fallback={<TabFallback />}>
            <FoundryPage
              providers={providers}
              subTab={foundrySubTab}
              onSubTabChange={setFoundrySubTab}
              onOpenEngine={() => {
                setConfigSubTab("providers");
                setActiveTab("config");
              }}
            />
          </Suspense>
        )}
        {activeTab === "stack" && (
          <Suspense fallback={<TabFallback />}>
            <StackView stack={stack} onStop={handleStopEngine} onStopAll={handleStopAll} />
          </Suspense>
        )}
        {activeTab === "modelhub" && (
          <div className="h-full flex flex-col overflow-hidden">
            <div className="flex-1 min-h-0 overflow-hidden">
              <Suspense fallback={<TabFallback />}>
                {downloadsSubTab === "models" ? <ModelHub /> : <SoftwareDownloads />}
              </Suspense>
            </div>
          </div>
        )}
        {activeTab === "logs" && (
          <Suspense fallback={<TabFallback />}>
            <LogsPanel stack={stack} />
          </Suspense>
        )}

            </Layout>
          </StatusProvider>
        </TelemetryProvider>
      </FoundryProvider>
        </IndustrialBezelTextureProvider>
        </DisplayFaceSync>
        </DisplayTextureProvider>
    </ThemeProvider>
    </ToastProvider>
    </FusionProvider>
  );
}

export default App;
