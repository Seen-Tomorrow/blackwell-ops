import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { EVENTS } from "../lib/events";
import {
  buildEngineOverview,
  type EngineModeOverview,
  type EngineOverview,
} from "../lib/engineOverview";
import {
  DEFAULT_PROVIDER_ID,
  type BinaryUpdateInfo,
  type ProviderConfig,
  type StartupUpdateStatus,
  type UpdateOfferings,
} from "../lib/types";
import type { ToolchainInstallInfo } from "../components/SdkComponentsPanel";
import { useTauriListen } from "../hooks/useTauriListen";

export interface SoftwareUpdatesState {
  providers: ProviderConfig[];
  offerings: UpdateOfferings | null;
  binaryUpdates: BinaryUpdateInfo[];
  toolchain: ToolchainInstallInfo | null;
  overview: EngineOverview | null;
  /** True when the App update channel offers a newer release. */
  hasAppUpdate: boolean;
  /** Published modes (`edge`/`stable`) that have a newer engine pack available. */
  pendingEngineUpdates: EngineModeOverview[];
  /** Number of pending engine updates. */
  engineUpdateCount: number;
  /** True once the `engines` release channel has been fetched successfully. */
  enginesChecked: boolean;
  /** Last error from the `engines` release channel check, if any. */
  enginesError: string | null;
  /** True when any App or Engine update is available (drives header indicator + status bar). */
  hasAnyUpdate: boolean;
  refreshing: boolean;
  error: string | null;
  /**
   * Refresh app offerings, provider inventory, engine pack updates, and SDK toolchain.
   * Pass `{ force: true, manual: true }` from explicit `CHECK UPDATES` actions to bypass
   * the backend manifest TTL cache.
   */
  refresh: (opts?: { force?: boolean; manual?: boolean }) => Promise<void>;
  /** Lightweight App offerings refresh (e.g. header popover open or DEV FAKE toggle). */
  refreshOfferings: (force?: boolean) => Promise<void>;
}

const DEFAULT_STATE: SoftwareUpdatesState = {
  providers: [],
  offerings: null,
  binaryUpdates: [],
  toolchain: null,
  overview: null,
  hasAppUpdate: false,
  pendingEngineUpdates: [],
  engineUpdateCount: 0,
  enginesChecked: false,
  enginesError: null,
  hasAnyUpdate: false,
  refreshing: false,
  error: null,
  refresh: async () => {},
  refreshOfferings: async () => {},
};

const SoftwareUpdatesContext = createContext<SoftwareUpdatesState>(DEFAULT_STATE);

export function useSoftwareUpdates(): SoftwareUpdatesState {
  return useContext(SoftwareUpdatesContext);
}

interface SoftwareUpdatesProviderProps {
  providers: ProviderConfig[];
  onProvidersChange: (next: ProviderConfig[]) => void;
  children: ReactNode;
}

const PLACEHOLDER_VERSION_RE =
  /^(catalog|bundled|downloaded|foundry-artifact|disk-scanned)$/i;

export function SoftwareUpdatesProvider({
  providers,
  onProvidersChange,
  children,
}: SoftwareUpdatesProviderProps) {
  const [offerings, setOfferings] = useState<UpdateOfferings | null>(null);
  const [binaryUpdates, setBinaryUpdates] = useState<BinaryUpdateInfo[]>([]);
  const [enginesChecked, setEnginesChecked] = useState(false);
  const [enginesError, setEnginesError] = useState<string | null>(null);
  const [toolchain, setToolchain] = useState<ToolchainInstallInfo | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const probedRef = useRef(false);
  const inFlightRef = useRef<Promise<void> | null>(null);

  const refreshToolchainOnly = useCallback(async () => {
    try {
      const tc = await invoke<ToolchainInstallInfo>("foundry_get_toolchain_install_info");
      setToolchain(tc);
    } catch {
      /* offline or unavailable */
    }
  }, []);

  const refreshOfferings = useCallback(async (force = false) => {
    try {
      const data = await invoke<UpdateOfferings>("get_update_offerings", { force });
      setOfferings(data);
      setError(null);
    } catch (e) {
      setError(typeof e === "string" ? e : "Could not check app updates");
    }
  }, []);

  const refresh = useCallback(
    async (opts?: { force?: boolean; manual?: boolean }) => {
      const force = opts?.force ?? false;
      const manual = opts?.manual ?? false;
      if (inFlightRef.current && !force) {
        return inFlightRef.current;
      }

      const work = (async () => {
        if (manual) {
          setRefreshing(true);
          setError(null);
          setEnginesError(null);
        }
        try {
          let offeringsErr: string | null = null;
          let enginesErr: string | null = null;
          const [offs, provs, ups, tc] = await Promise.all([
            invoke<UpdateOfferings>("get_update_offerings", { force }).catch((e) => {
              offeringsErr = typeof e === "string" ? e : "Could not check app updates";
              return null as UpdateOfferings | null;
            }),
            invoke<ProviderConfig[]>("list_providers").catch(() => [] as ProviderConfig[]),
            invoke<BinaryUpdateInfo[]>("check_binary_updates", {
              providerId: DEFAULT_PROVIDER_ID,
              force,
            }).catch((e) => {
              enginesErr = typeof e === "string" ? e : "Could not check engine updates";
              return null as BinaryUpdateInfo[] | null;
            }),
            invoke<ToolchainInstallInfo>("foundry_get_toolchain_install_info").catch(
              () => null as ToolchainInstallInfo | null,
            ),
          ]);

          let nextProviders = provs;
          const needsProbe = provs.some((p) =>
            Object.values(p.buildInfoPerEnv ?? {}).some((b) =>
              PLACEHOLDER_VERSION_RE.test(b.version?.trim() ?? ""),
            ),
          );
          if (needsProbe && !probedRef.current) {
            probedRef.current = true;
            nextProviders = await invoke<ProviderConfig[]>("refresh_build_info", {
              providerId: DEFAULT_PROVIDER_ID,
            }).catch(() => provs);
          }

          if (offs) {
            setOfferings(offs);
            setError(null);
          } else if (offeringsErr) {
            setError(offeringsErr);
          }
          if (nextProviders.length > 0) onProvidersChange(nextProviders);
          if (ups) {
            setBinaryUpdates(ups);
            setEnginesChecked(true);
            setEnginesError(null);
          } else if (enginesErr) {
            setEnginesError(enginesErr);
          }
          if (tc) setToolchain(tc);
        } catch (e) {
          setError(typeof e === "string" ? e : "Could not read software update state");
        } finally {
          if (manual) setRefreshing(false);
        }
      })();

      inFlightRef.current = work;
      try {
        await work;
      } finally {
        if (inFlightRef.current === work) {
          inFlightRef.current = null;
        }
      }
    },
    [onProvidersChange],
  );

  // Startup bootstrap: local SDK toolchain (no network) + startup GitHub check (REL only).
  useEffect(() => {
    void refreshToolchainOnly();
    let cancelled = false;
    invoke<StartupUpdateStatus>("get_startup_updates")
      .then((data) => {
        if (cancelled) return;
        if (data.updateOfferings) {
          setOfferings(data.updateOfferings);
        }
        const core = (data.binaryUpdates ?? []).find(
          (bu) => bu.providerId === DEFAULT_PROVIDER_ID,
        );
        if (core && core.updates.length > 0) {
          setBinaryUpdates(core.updates);
          setEnginesChecked(true);
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [refreshToolchainOnly]);

  // Periodic background check in REL (every 30 min while visible) so a long-running
  // instance picks up newly shipped releases on the header UPDATE badge without restart.
  useEffect(() => {
    if (__BUILD_MODE__ === "dev") return;
    const id = window.setInterval(() => {
      if (document.hidden) return;
      void refreshOfferings(true);
    }, 30 * 60 * 1000);
    return () => window.clearInterval(id);
  }, [refreshOfferings]);

  // Keep every consumer synced when engine packs, SDK toolchains, or Foundry builds finish.
  useTauriListen("binary-update:download-complete", () => {
    probedRef.current = false;
    void refresh({ force: false });
  });

  useTauriListen<{ type?: string; taskKind?: string }>("download-event", (payload) => {
    if (
      payload?.taskKind === "toolchain" &&
      (payload.type === "completed" || payload.type === "failed" || payload.type === "cancelled")
    ) {
      void refreshToolchainOnly();
    }
  });

  useTauriListen<{ phase: string }>("foundry-progress", (payload) => {
    if (payload.phase === "Complete" || payload.phase === "Failed") {
      void refreshToolchainOnly();
    }
  });

  useEffect(() => {
    const onReloadProviders = () => {
      void refreshToolchainOnly();
    };
    window.addEventListener(EVENTS.reloadProviders, onReloadProviders);
    return () => {
      window.removeEventListener(EVENTS.reloadProviders, onReloadProviders);
    };
  }, [refreshToolchainOnly]);

  const overview = useMemo(
    () => buildEngineOverview(providers, binaryUpdates, toolchain),
    [providers, binaryUpdates, toolchain],
  );

  const pendingEngineUpdates = useMemo(
    () => (overview?.modes ?? []).filter((m) => m.id !== "exp" && m.updateAvailable),
    [overview],
  );

  const hasAppUpdate = Boolean(offerings?.appOnly?.available);
  const engineUpdateCount = pendingEngineUpdates.length;
  const hasAnyUpdate = hasAppUpdate || engineUpdateCount > 0;

  const value = useMemo<SoftwareUpdatesState>(
    () => ({
      providers,
      offerings,
      binaryUpdates,
      toolchain,
      overview,
      hasAppUpdate,
      pendingEngineUpdates,
      engineUpdateCount,
      enginesChecked,
      enginesError,
      hasAnyUpdate,
      refreshing,
      error,
      refresh,
      refreshOfferings,
    }),
    [
      providers,
      offerings,
      binaryUpdates,
      toolchain,
      overview,
      hasAppUpdate,
      pendingEngineUpdates,
      engineUpdateCount,
      enginesChecked,
      enginesError,
      hasAnyUpdate,
      refreshing,
      error,
      refresh,
      refreshOfferings,
    ],
  );

  return (
    <SoftwareUpdatesContext.Provider value={value}>
      {children}
    </SoftwareUpdatesContext.Provider>
  );
}
