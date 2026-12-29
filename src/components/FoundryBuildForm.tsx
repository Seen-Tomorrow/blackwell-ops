import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { ExpVersionCatalog, FoundryChangelog, FoundryCommitChangelog, FoundryFlagDefaults, FoundrySourcePreview, ProviderConfig } from "../lib/types";
import { profileEnvLookup } from "../lib/types";
import { useGpuFitTelemetry } from "../context/TelemetryContext";
import { ENV_META, type Env } from "../lib/foundry_constants";
import { dispatchAppEvent, EVENTS } from "../lib/events";
import { engineVersionParts } from "../lib/engineOverview";
import { useFoundryActions } from "../hooks/useFoundry";
import { useDownloadTasks } from "../hooks/useDownloadTasks";
import { useTauriListen } from "../hooks/useTauriListen";
import SdkComponentsPanel, { type ToolchainInstallInfo } from "./SdkComponentsPanel";
import FoundryCachePanel from "./FoundryCachePanel";
import FoundryChangelogPane, { FoundryCommitChangelogPane } from "./FoundryChangelog";
import FoundryEnginePicker from "./FoundryEnginePicker";
import {
  CUDA_ARCH_BUILD_OPTIONS,
  DEFAULT_CUDA_ARCH_CODES,
  formatCudaArchitecturesCmakeLine,
  mergeBuildProfileWithArchitectures,
  orderCudaArchCodes,
  resolveSelectedCudaArchitectures,
  stripCudaArchitecturesFromCmake,
} from "../lib/cudaArchUtils";

export type FoundryMode = "blackwell" | "vanilla" | "exp" | "both";

interface FoundryBuildFormProps {
  providers: ProviderConfig[];
  provider: ProviderConfig;
  mode: FoundryMode;
  onProviderChange: (id: string) => void;
  onModeChange: (mode: FoundryMode) => void;
  onManageCache: () => void;
}

interface StackEngineStatus {
  alias: string;
  provider_type: string;
  provider_name?: string;
  status: string;
  gpu?: string;
  binaryProfile?: string;
}

interface Verdict {
  tone: "green" | "amber" | "cyan" | "muted" | "red";
  badge: string;
  line: string;
}

function splitProfile(raw: string): { base: string; archCodes: string[] } {
  const trimmed = raw.trim();
  return {
    base: stripCudaArchitecturesFromCmake(trimmed),
    archCodes: resolveSelectedCudaArchitectures(trimmed),
  };
}

/** Human verdict for the backend's source-preview status. */
function sourceVerdict(
  preview: FoundrySourcePreview | null,
  loading: boolean,
  env: Env,
  releaseTag?: string | null,
): Verdict {
  const envLabel = ENV_META[env].label;
  if (loading) {
    return { tone: "muted", badge: "CHECKING", line: "Checking source and installed engine…" };
  }
  if (!preview) {
    return { tone: "muted", badge: "UNKNOWN", line: "Couldn’t check source right now." };
  }
  switch (preview.status) {
    case "pinned": {
      const pin = preview.pinned_commit ? preview.pinned_commit.slice(0, 8) : "";
      const ahead =
        preview.remote_commit && pin && preview.remote_commit.slice(0, 8) !== pin
          ? ` Origin is at ${preview.remote_commit.slice(0, 8)} (ignored while frozen).`
          : "";
      return {
        tone: "amber",
        badge: pin ? `FROZEN · ${pin}` : "FROZEN",
        line: `${envLabel} is pinned to ${pin || "this commit"} — builds skip origin pulls until unfrozen.${ahead}`,
      };
    }
    case "pinned_stale": {
      const pin = preview.pinned_commit ? preview.pinned_commit.slice(0, 8) : "";
      return {
        tone: "amber",
        badge: pin ? `FROZEN · REBUILD` : "FROZEN",
        line: `${envLabel} is pinned to ${pin || "this commit"} — rebuild to match the frozen commit.`,
      };
    }
    case "up_to_date":
      return {
        tone: "green",
        badge: "UP TO DATE",
        line: `The installed ${envLabel} engine is built from this source.`,
      };
    case "binary_present_unknown_rev":
      return {
        tone: "muted",
        badge: "INSTALLED",
        line: `Engine installed; its source revision isn't recorded yet. A rebuild records it.`,
      };
    case "update_available":
      return {
        tone: "amber",
        badge: releaseTag ? `NEW CHANGES IN ${releaseTag}` : "NEW CHANGES",
        line: "Origin is ahead — rebuild to pick it up.",
      };
    case "binary_stale":
      return {
        tone: "amber",
        badge: "NEWER",
        line: "Source is newer than the installed engine — rebuild recommended.",
      };
    case "no_binary":
      return {
        tone: "amber",
        badge: "NO ENGINE",
        line: `No ${envLabel} engine built for this profile yet.`,
      };
    case "first_clone":
      return {
        tone: "cyan",
        badge: "FIRST BUILD",
        line: "First build downloads llama.cpp. Slow internet can take a while.",
      };
    case "offline":
      return {
        tone: "muted",
        badge: "CHECK FAILED",
        line: "Origin couldn’t be checked; the local source can still build.",
      };
    default:
      return {
        tone: "muted",
        badge: "UNKNOWN",
        line: "Couldn’t compare source and engine.",
      };
  }
}

/**
 * The one build surface: target, source verdict, architecture, cache summary,
 * advanced flags/PR/threads, and a single BUILD button.
 */
export default function FoundryBuildForm({
  providers,
  provider,
  mode,
  onProviderChange,
  onModeChange,
  onManageCache,
}: FoundryBuildFormProps) {
  const { cpuTopology } = useGpuFitTelemetry();
  const { startBuild } = useFoundryActions();
  const cpuThreads = cpuTopology?.threads ?? 0;
  const cpuPhysical = cpuTopology?.cores ?? 0;

  /** Primary profile; BOTH always starts BLACKWELL and queues VANILLA. */
  const environment: Env = mode === "both" ? "blackwell" : mode;
  const envMeta = ENV_META[environment];
  const envLabel = envMeta.label;
  const providerLabel = provider.display_name || provider.id;

  const [expCatalog, setExpCatalog] = useState<ExpVersionCatalog | null>(null);
  const [expLoading, setExpLoading] = useState(false);
  const [expError, setExpError] = useState<string | null>(null);
  const [selectedExpCuda, setSelectedExpCuda] = useState<string>("");
  const [selectedExpMsvc, setSelectedExpMsvc] = useState<string>("");
  const [toolchainInfo, setToolchainInfo] = useState<ToolchainInstallInfo | null>(null);
  const [startingRt, setStartingRt] = useState<Set<string>>(() => new Set());
  const toolchainTasks = useDownloadTasks("toolchain");

  const refreshToolchainInfo = useCallback(async () => {
    try {
      const data = await invoke<ToolchainInstallInfo>("foundry_get_toolchain_install_info");
      setToolchainInfo(data);
    } catch {
      /* SdkComponentsPanel surfaces detailed SDK errors */
    }
  }, []);

  const loadExpVersions = useCallback(async (forceRefresh = false) => {
    setExpLoading(true);
    setExpError(null);
    try {
      const data = await invoke<ExpVersionCatalog>("vendor_list_exp_versions", { forceRefresh });
      setExpCatalog(data);
      setSelectedExpCuda((prev) =>
        prev && data.cuda_versions.includes(prev)
          ? prev
          : data.installed_exp_cuda && data.cuda_versions.includes(data.installed_exp_cuda)
            ? data.installed_exp_cuda
            : data.cuda_versions[0] ?? "",
      );
      setSelectedExpMsvc((prev) => {
        if (prev && data.msvc_series.some((m) => m.series === prev)) return prev;
        const instSeries = data.installed_exp_msvc?.split(".").slice(0, 2).join(".");
        if (instSeries && data.msvc_series.some((m) => m.series === instSeries)) return instSeries;
        return data.msvc_series[0]?.series ?? "";
      });
    } catch (e) {
      setExpError(typeof e === "string" ? e : "Could not load EXP versions");
    } finally {
      setExpLoading(false);
    }
  }, []);

  useEffect(() => {
    void refreshToolchainInfo();
    const timer = window.setInterval(() => {
      if (document.hidden) return;
      void refreshToolchainInfo();
    }, 8000);
    return () => window.clearInterval(timer);
  }, [refreshToolchainInfo]);

  useTauriListen<{ taskKind?: string }>(
    "download-event",
    (payload) => {
      if (!payload?.taskKind || payload.taskKind === "toolchain") {
        void refreshToolchainInfo();
        if (mode === "exp") {
          void loadExpVersions(false);
        }
      }
    },
    [refreshToolchainInfo, loadExpVersions, mode],
  );

  const startRuntimePack = useCallback(
    async (packId: string, cudaVersion?: string) => {
      setStartError(null);
      setStartingRt((prev) => {
        const next = new Set(prev);
        next.add(packId);
        return next;
      });
      try {
        await invoke("start_toolchain_download", {
          pack: packId,
          cudaVersion: cudaVersion || null,
          msvcPrefix: null,
        });
        await refreshToolchainInfo();
      } catch (e) {
        setStartError(typeof e === "string" ? e : "Runtime download failed");
      } finally {
        setStartingRt((prev) => {
          const next = new Set(prev);
          next.delete(packId);
          return next;
        });
      }
    },
    [refreshToolchainInfo],
  );

  useEffect(() => {
    if (mode === "exp" && !expCatalog && !expLoading) {
      void loadExpVersions(false);
    }
  }, [mode, expCatalog, expLoading, loadExpVersions]);

  const initial = useMemo(() => splitProfile(provider.build_profile ?? ""), [provider]);
  const [buildProfile, setBuildProfile] = useState(initial.base);
  const [selectedArchs, setSelectedArchs] = useState<string[]>(initial.archCodes);
  const [generator, setGenerator] = useState(provider.foundry_generator ?? "");
  const [prUrl, setPrUrl] = useState("");
  const [maxCores, setMaxCores] = useState<number | null>(null);
  const [includeExtraTools, setIncludeExtraTools] = useState(false);
  const [showAdvanced, setShowAdvanced] = useState(false);
  const [showFlags, setShowFlags] = useState(false);
  const [flagDefaults, setFlagDefaults] = useState<FoundryFlagDefaults | null>(null);

  // One source of truth for the default, the mode presets and the enforced flags.
  useEffect(() => {
    let cancelled = false;
    void invoke<FoundryFlagDefaults>("foundry_flag_defaults", { providerId: provider.id })
      .then((defaults) => { if (!cancelled) setFlagDefaults(defaults); })
      .catch(() => { if (!cancelled) setFlagDefaults(null); });
    return () => { cancelled = true; };
  }, [provider.id]);

  const [sourcePreview, setSourcePreview] = useState<FoundrySourcePreview | null>(null);
  const [sourceLoading, setSourceLoading] = useState(true);
  const [freezeBusy, setFreezeBusy] = useState(false);
  const [changelogOpen, setChangelogOpen] = useState(false);
  const [changelog, setChangelog] = useState<FoundryChangelog | null>(null);
  const [changelogLoading, setChangelogLoading] = useState(false);
  const [changelogError, setChangelogError] = useState<string | null>(null);
  const [commitLogOpen, setCommitLogOpen] = useState(false);
  const [commitLog, setCommitLog] = useState<FoundryCommitChangelog | null>(null);
  const [commitLogLoading, setCommitLogLoading] = useState(false);
  const [commitLogError, setCommitLogError] = useState<string | null>(null);
  const [toolchainReady, setToolchainReady] = useState(false);
  const [starting, setStarting] = useState(false);
  const [startError, setStartError] = useState<string | null>(null);
  const [engineWarning, setEngineWarning] = useState<StackEngineStatus[] | null>(null);

  // Provider change re-seeds the form (the page owns the target). Keyed on the
  // fields that actually define the saved build, so a provider-list refresh that
  // only changes object identity never wipes in-progress edits.
  const seedKeyRef = useRef("");
  useEffect(() => {
    const seedKey = `${provider.id}|${provider.build_profile ?? ""}|${provider.foundry_generator ?? ""}`;
    if (seedKeyRef.current === seedKey) return;
    seedKeyRef.current = seedKey;
    const next = splitProfile(provider.build_profile ?? "");
    setBuildProfile(next.base);
    setSelectedArchs(next.archCodes);
    setGenerator(provider.foundry_generator ?? "");
    setPrUrl("");
    setMaxCores(null);
    setIncludeExtraTools(false);
    setShowFlags(false);
    setStartError(null);
    setEngineWarning(null);
    setChangelogOpen(false);
    setChangelog(null);
    setChangelogError(null);
    setCommitLogOpen(false);
    setCommitLog(null);
    setCommitLogError(null);
  }, [provider.id, provider.build_profile, provider.foundry_generator]);

  // Reset cached commit log when the observed local/remote commits change.
  const commitRangeKey = `${provider.id}|${sourcePreview?.local_commit ?? ""}|${sourcePreview?.remote_commit ?? ""}`;
  useEffect(() => {
    setCommitLog(null);
    setCommitLogError(null);
  }, [commitRangeKey]);

  const refreshSourcePreview = useCallback(async () => {
    setSourceLoading(true);
    try {
      const preview = await invoke<FoundrySourcePreview>("foundry_preview_source", {
        providerId: provider.id,
        environment,
      });
      setSourcePreview(preview);
    } catch {
      setSourcePreview(null);
    } finally {
      setSourceLoading(false);
    }
  }, [provider.id, environment]);

  useEffect(() => {
    let cancelled = false;
    setSourceLoading(true);
    void invoke<FoundrySourcePreview>("foundry_preview_source", {
      providerId: provider.id,
      environment,
    })
      .then((preview) => { if (!cancelled) setSourcePreview(preview); })
      .catch(() => { if (!cancelled) setSourcePreview(null); })
      .finally(() => { if (!cancelled) setSourceLoading(false); });
    return () => { cancelled = true; };
  }, [provider.id, environment]);

  // Quietly prefetch the 6h-cached major release tag so the SOURCE header can show
  // e.g. "NEW CHANGES IN v1.1.0" and opening the major changelog is instant.
  useEffect(() => {
    let cancelled = false;
    void invoke<FoundryChangelog>("foundry_remote_changelog", {
      providerId: provider.id,
    })
      .then((data) => { if (!cancelled) setChangelog(data); })
      .catch(() => { /* silent — user-triggered open still surfaces any error */ });
    return () => { cancelled = true; };
  }, [provider.id]);

  const prHistory = useMemo(
    () =>
      profileEnvLookup(provider.prHistoryPerEnv, environment)?.slice(0, 3) ??
      (profileEnvLookup(provider.lastPrPerEnv, environment)
        ? [profileEnvLookup(provider.lastPrPerEnv, environment) as string]
        : []),
    [provider.prHistoryPerEnv, provider.lastPrPerEnv, environment],
  );

  const orderedArchs = orderCudaArchCodes(selectedArchs);
  const archCmakePreview = formatCudaArchitecturesCmakeLine(orderedArchs);
  const savedProfile = provider.build_profile?.trim() ?? "";
  const mergedProfile = mergeBuildProfileWithArchitectures(buildProfile, selectedArchs);
  const defaultBase = flagDefaults?.defaultProfile ?? "";
  // DEFAULT compares against the canonical default (plus the selected archs), not against
  // whatever was last saved — that comparison is what made a reset look like a custom edit.
  const factoryMerged = defaultBase ? mergeBuildProfileWithArchitectures(defaultBase, selectedArchs) : "";
  const flagsSummary = factoryMerged && mergedProfile === factoryMerged ? "DEFAULT" : "MODIFIED";
  const flagModes = flagDefaults?.modes ?? [];
  const normaliseFlags = (value: string) => value.split(/\s+/).filter(Boolean).sort().join(" ");
  const activeModeId =
    flagModes.find((mode) => normaliseFlags(mode.profile) === normaliseFlags(buildProfile))?.id ??
    null;
  const resetBuildFlags = useCallback(() => setBuildProfile(defaultBase), [defaultBase]);

  // A provider with no saved profile starts on the canonical default rather than an empty box.
  useEffect(() => {
    if (!flagDefaults) return;
    setBuildProfile((current) => (current.trim() ? current : flagDefaults.defaultProfile));
  }, [flagDefaults]);

  const releaseTag = changelog?.tag?.trim() || null;
  const verdict = sourceVerdict(sourcePreview, sourceLoading, environment, releaseTag);
  const shortCommit = (value?: string | null) => (value ? value.slice(0, 8) : "—");
  const pinnedRaw =
    sourcePreview?.pinned_commit ??
    profileEnvLookup(provider.pinnedCommitPerEnv, environment) ??
    null;
  const pinnedShort = pinnedRaw ? shortCommit(pinnedRaw) : null;
  const isFrozen = Boolean(pinnedShort);
  const freezeTargetShort = sourcePreview?.local_commit
    ? shortCommit(sourcePreview.local_commit)
    : sourcePreview?.remote_commit
      ? shortCommit(sourcePreview.remote_commit)
      : null;
  const bothFrozenEnvs = useMemo(() => {
    if (mode !== "both") return [] as string[];
    const list: string[] = [];
    for (const env of ["blackwell", "vanilla"] as const) {
      const pin = profileEnvLookup(provider.pinnedCommitPerEnv, env);
      if (pin?.trim()) list.push(`${ENV_META[env].label} ${pin.slice(0, 8)}`);
    }
    return list;
  }, [mode, provider.pinnedCommitPerEnv]);

  const toggleFreezeCommit = useCallback(async () => {
    setFreezeBusy(true);
    setStartError(null);
    try {
      await invoke<string | null>("foundry_set_pinned_commit", {
        providerId: provider.id,
        environment,
        commit: isFrozen ? null : "HEAD",
      });
      dispatchAppEvent(EVENTS.reloadProviders);
      await refreshSourcePreview();
    } catch (err) {
      setStartError(typeof err === "string" ? err : "Could not update commit freeze state.");
    } finally {
      setFreezeBusy(false);
    }
  }, [provider.id, environment, isFrozen, refreshSourcePreview]);

  const summaryLine = [
    pinnedShort ? `pinned ${pinnedShort}` : null,
    sourcePreview?.local_commit ? `local ${sourcePreview.local_commit}` : null,
    sourcePreview?.remote_commit ? `remote ${sourcePreview.remote_commit}` : null,
    sourcePreview?.installed_commit
      ? `engine ${sourcePreview.installed_commit}`
      : sourcePreview?.installed_version
        ? `engine ${sourcePreview.installed_version}`
        : null,
  ].filter(Boolean).join(" · ");
  const localShort = shortCommit(sourcePreview?.local_commit);
  const remoteShort = shortCommit(sourcePreview?.remote_commit);
  const installedInfo = profileEnvLookup(provider.buildInfoPerEnv, environment);
  const installedEngine = engineVersionParts(
    sourcePreview?.installed_version ?? installedInfo?.version,
  );
  const installedBuildDate = installedInfo?.buildDate ?? "";
  // The engine knows its version/build long before the source revision is recorded,
  // so the INSTALLED column shows whichever identity we actually have.
  const installedName = installedEngine.name || installedEngine.build || "";
  const installedCommit = sourcePreview?.installed_commit
    ? shortCommit(sourcePreview.installed_commit)
    : "";
  const installedValue = installedCommit || installedName || "NONE";
  const installedNote = installedCommit
    ? [
        installedEngine.build ? `build ${installedEngine.build}` : null,
        installedBuildDate ? `built ${installedBuildDate}` : null,
      ]
        .filter(Boolean)
        .join(" · ")
    : installedName
      ? "source revision not recorded"
      : "not built here yet";
  const relation = isFrozen
    ? "//"
    : !sourcePreview?.remote_commit
      ? "?"
      : sourcePreview.local_commit && sourcePreview.local_commit === sourcePreview.remote_commit
        ? "="
        : "→";

  const toggleChangelog = useCallback(async () => {
    if (changelogOpen) {
      setChangelogOpen(false);
      return;
    }
    setCommitLogOpen(false);
    setChangelogOpen(true);
    if (changelog || changelogLoading) return;
    setChangelogLoading(true);
    setChangelogError(null);
    try {
      const data = await invoke<FoundryChangelog>("foundry_remote_changelog", {
        providerId: provider.id,
      });
      setChangelog(data);
    } catch (err) {
      setChangelogError(
        typeof err === "string" ? err : "Could not load the upstream changelog.",
      );
    } finally {
      setChangelogLoading(false);
    }
  }, [changelogOpen, changelog, changelogLoading, provider.id]);

  const headCommitForLog = sourcePreview?.remote_commit || sourcePreview?.local_commit || "";
  const toggleCommitLog = useCallback(async () => {
    if (commitLogOpen) {
      setCommitLogOpen(false);
      return;
    }
    setChangelogOpen(false);
    setCommitLogOpen(true);
    if (commitLog || commitLogLoading || !headCommitForLog) return;
    setCommitLogLoading(true);
    setCommitLogError(null);
    try {
      const data = await invoke<FoundryCommitChangelog>("foundry_commit_changelog", {
        providerId: provider.id,
        baseCommit: pinnedShort ?? sourcePreview?.local_commit ?? null,
        headCommit: headCommitForLog,
      });
      setCommitLog(data);
    } catch (err) {
      setCommitLogError(
        typeof err === "string" ? err : "Could not load the commit changelog.",
      );
    } finally {
      setCommitLogLoading(false);
    }
  }, [
    commitLogOpen,
    commitLog,
    commitLogLoading,
    headCommitForLog,
    pinnedShort,
    provider.id,
    sourcePreview?.local_commit,
  ]);

  const toggleArch = (code: string) => {
    setSelectedArchs(prev => {
      const set = new Set(prev);
      if (set.has(code)) {
        if (set.size <= 1) return prev;
        set.delete(code);
      } else {
        set.add(code);
      }
      return orderCudaArchCodes([...set]);
    });
  };

  const matchingEngines = useCallback(async (): Promise<StackEngineStatus[]> => {
    const stack = await invoke<StackEngineStatus[]>("get_stack_status");
    const profiles = new Set<string>([environment]);
    if (mode === "both") profiles.add("vanilla");
    return stack.filter((engine) =>
      engine.provider_type === provider.id
      && engine.status !== "IDLE"
      && profiles.has((engine.binaryProfile || "blackwell").toLowerCase()),
    );
  }, [environment, mode, provider.id]);

  const doStart = useCallback(async () => {
    setStarting(true);
    setStartError(null);
    try {
      const chosenGenerator = generator.trim();
      const savedGenerator = provider.foundry_generator?.trim() ?? "";
      if (mergedProfile !== savedProfile || chosenGenerator !== savedGenerator) {
        await invoke("save_provider", {
          provider: {
            ...provider,
            build_profile: mergedProfile,
            foundry_generator: chosenGenerator,
          },
        });
        dispatchAppEvent(EVENTS.reloadProviders);
      }
      await startBuild({
        providerId: provider.id,
        environment,
        alsoEnvironment: mode === "both" ? "vanilla" : null,
        prUrl: prUrl.trim() || null,
        maxCores,
        cmakeFlags: mergedProfile || null,
        generator: chosenGenerator || null,
        includeExtraTools,
      });
    } catch (err) {
      setStartError(typeof err === "string" ? err : "Could not start the build.");
      setEngineWarning(null);
    } finally {
      setStarting(false);
    }
  }, [
    environment, generator, includeExtraTools, maxCores, mergedProfile, mode,
    prUrl, provider, savedProfile, startBuild,
  ]);

  const handleBuild = useCallback(async () => {
    setStartError(null);
    try {
      const matching = await matchingEngines();
      if (matching.length > 0) {
        setEngineWarning(matching);
        return;
      }
      await doStart();
    } catch (err) {
      setStartError(typeof err === "string" ? err : "Could not read running engines.");
    }
  }, [doStart, matchingEngines]);

  return (
    <div className="fnd-form">
      <section className="fnd-form__target">
        <div className="fnd-form__target-left">
          <div className="fnd-form__field">
            <span className="fnd-form__label">ENGINE</span>
            <FoundryEnginePicker
              providers={providers}
              value={provider.id}
              onChange={onProviderChange}
              ariaLabel="Build engine"
            />
          </div>

          <div className="fnd-form__field">
            <span className="fnd-form__label">PROFILE</span>
            <div className="fnd-mode" role="group" aria-label="Build profile">
              {(["blackwell", "vanilla", "exp", "both"] as const).map((option) => (
                <button
                  key={option}
                  type="button"
                  className={`fnd-mode__btn${mode === option ? " fnd-mode__btn--active" : ""}`}
                  aria-pressed={mode === option}
                  onClick={() => onModeChange(option)}
                >
                  {option === "both" ? "BOTH" : ENV_META[option].label}
                </button>
              ))}
            </div>
          </div>
        </div>

        <div className="fnd-form__runtimes">
          <span className="fnd-form__label">CUDA RUNTIMES</span>
          <div className="fnd-form__runtime-list">
            {(["blackwell", "exp"] as const).map((rtId) => {
              const rt = toolchainInfo?.runtime_versions.find((v) => v.id === rtId);
              const expReady = Boolean(
                rtId === "exp" &&
                  (rt?.ready || toolchainInfo?.profile_checks.some((c) => c.id === "exp" && c.ready)),
              );
              if (rtId === "exp" && mode !== "exp" && !expReady) return null;

              const cudaDisplay =
                rtId === "exp" && mode === "exp" && selectedExpCuda
                  ? selectedExpCuda
                  : rt?.cuda ?? ENV_META[rtId].cuda;
              const mm = cudaDisplay.split(".").slice(0, 2).join(".");
              const packId = `runtime-${mm}`;
              const ownTask = toolchainTasks.find(
                (t) =>
                  ["queued", "downloading", "paused", "scanning"].includes(t.status) &&
                  (t.quantType === packId || t.quantType === `toolchain:${packId}`),
              );
              const buildTask = !ownTask
                ? toolchainTasks.find(
                    (t) =>
                      ["queued", "downloading", "paused", "scanning"].includes(t.status) &&
                      (t.quantType === `build-${rtId}` ||
                        (rtId === "blackwell" &&
                          (t.quantType === "build" || t.quantType === "build-vanilla"))),
                  )
                : undefined;
              const isHighlighted =
                rtId === "blackwell"
                  ? mode === "blackwell" || mode === "vanilla" || mode === "both"
                  : mode === "exp";
              const isReady =
                rtId === "exp" && mode === "exp" && selectedExpCuda
                  ? Boolean(
                      toolchainInfo?.runtime_versions.some((v) => v.cuda === mm && v.ready),
                    )
                  : Boolean(rt?.ready);
              const startKey = rtId === "exp" ? "runtime-exp" : packId;
              const pct =
                ownTask && ownTask.totalBytes > 0
                  ? Math.min(100, Math.round((ownTask.downloadedBytes / ownTask.totalBytes) * 100))
                  : null;

              return (
                <div
                  key={rtId}
                  className={`fnd-rt-chip${isHighlighted ? " fnd-rt-chip--active" : ""}${
                    rtId === "exp" ? " fnd-rt-chip--exp" : ""
                  }`}
                >
                  <span
                    className={`fnd-rt-chip__dot${
                      isReady
                        ? " fnd-rt-chip__dot--ready"
                        : ownTask || buildTask
                          ? " fnd-rt-chip__dot--busy"
                          : ""
                    }`}
                    aria-hidden
                  />
                  <span>{rtId === "blackwell" ? "CURATED" : ENV_META[rtId].label}</span>
                  <span className="fnd-rt-chip__cuda">{cudaDisplay}</span>
                  {ownTask ? (
                    <>
                      <span className="fnd-rt-chip__state fnd-rt-chip__state--busy">
                        {pct !== null ? `${pct}%` : "DL"}
                      </span>
                      <button
                        type="button"
                        className="fnd-rt-chip__action"
                        title="Cancel runtime download"
                        onClick={() => void invoke("cancel_download", { taskId: ownTask.id })}
                      >
                        ×
                      </button>
                    </>
                  ) : buildTask ? (
                    <span className="fnd-rt-chip__state fnd-rt-chip__state--busy">IN BUILD</span>
                  ) : isReady ? (
                    <span className="fnd-rt-chip__state" aria-label="Installed">✓</span>
                  ) : (
                    <button
                      type="button"
                      className="fnd-rt-chip__action"
                      disabled={startingRt.has(startKey)}
                      title={`Install CUDA ${cudaDisplay} runtime`}
                      onClick={() =>
                        void startRuntimePack(
                          startKey,
                          rtId === "exp" && selectedExpCuda ? selectedExpCuda : undefined,
                        )
                      }
                    >
                      {startingRt.has(startKey) ? "…" : "↓"}
                    </button>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      </section>

      {mode === "exp" && (
        <section className="fnd-exp-panel">
          <div className="fnd-exp-panel__head">
            <span className="fnd-form__label">EXP TARGET</span>
            <span className="fnd-form__hint">
              Power-user CUDA (&ge; {expCatalog?.curated_floor ?? "13.4.3"}) + VS 2026 MSVC
            </span>
            <button
              type="button"
              className="fnd-form__btn"
              disabled={expLoading}
              onClick={() => void loadExpVersions(true)}
            >
              {expLoading ? "CHECKING…" : "REFRESH"}
            </button>
          </div>
          {expError ? (
            <p className="fnd-form__error">{expError}</p>
          ) : (
            <div className="fnd-exp-panel__fields">
              <div className="fnd-form__field">
                <span className="fnd-form__label">CUDA VERSION</span>
                <select
                  className="fnd-form__select"
                  aria-label="EXP CUDA version"
                  value={selectedExpCuda}
                  onChange={(e) => setSelectedExpCuda(e.target.value)}
                  disabled={expLoading || !expCatalog}
                >
                  {(expCatalog?.cuda_versions ?? []).map((v, idx) => (
                    <option key={v} value={v}>
                      CUDA {v}{idx === 0 ? " (Latest)" : ""}
                    </option>
                  ))}
                </select>
              </div>
              <div className="fnd-form__field">
                <span className="fnd-form__label">MSVC TOOLSET</span>
                <select
                  className="fnd-form__select"
                  aria-label="EXP MSVC series"
                  value={selectedExpMsvc}
                  onChange={(e) => setSelectedExpMsvc(e.target.value)}
                  disabled={expLoading || !expCatalog}
                >
                  {(expCatalog?.msvc_series ?? []).map((m, idx) => (
                    <option key={m.series} value={m.series}>
                      {m.series} ({m.full_version}){idx === 0 ? " (Latest)" : ""}
                    </option>
                  ))}
                </select>
              </div>
            </div>
          )}
        </section>
      )}

      <section className={`fnd-source fnd-source--${verdict.tone}`}>
        <div className="fnd-source__top">
          <span className="fnd-source__label">SOURCE</span>
          <span className="fnd-source__badge">{verdict.badge}</span>
          {(sourcePreview?.branch || (releaseTag && sourcePreview?.status !== "update_available")) && (
            <span className="fnd-source__branch">
              {[
                sourcePreview?.status !== "update_available" ? releaseTag : null,
                sourcePreview?.branch ?? null,
              ]
                .filter(Boolean)
                .join(" · ")}
            </span>
          )}
        </div>

        <div className="fnd-source__commits">
          <div className="fnd-source__commit">
            <span className="fnd-source__commit-label">
              {isFrozen ? "PINNED COMMIT" : "LOCAL COMMIT"}
            </span>
            <strong className="fnd-source__commit-value">
              {isFrozen ? pinnedShort : localShort}
            </strong>
            {isFrozen && sourcePreview?.local_commit && localShort !== pinnedShort && (
              <span className="fnd-source__commit-note">worktree {localShort}</span>
            )}
          </div>
          <span className="fnd-source__relation" aria-hidden>{relation}</span>
          <div className="fnd-source__commit">
            <span className="fnd-source__commit-label">REMOTE COMMIT</span>
            <strong className="fnd-source__commit-value">{remoteShort}</strong>
          </div>
          <div className="fnd-source__commit fnd-source__commit--installed">
            <span className="fnd-source__commit-label">INSTALLED · {envLabel}</span>
            <strong
              className="fnd-source__commit-value"
              title={sourcePreview?.installed_version ?? undefined}
            >
              {installedValue}
            </strong>
            <span className="fnd-source__commit-note">{installedNote}</span>
          </div>
        </div>

        <p className="fnd-source__line">{verdict.line}</p>

        <div className="fnd-source__actions">
          <button
            type="button"
            className="fnd-form__btn fnd-source__changelog-btn"
            aria-expanded={changelogOpen}
            onClick={() => void toggleChangelog()}
          >
            {changelogOpen ? "HIDE MAJOR RELEASE" : "CHANGELOG - MAJOR RELEASE"}
          </button>
          {(sourcePreview?.message || headCommitForLog) && (
            <button
              type="button"
              className="fnd-form__btn fnd-source__changelog-btn"
              aria-expanded={commitLogOpen}
              onClick={() => void toggleCommitLog()}
            >
              {commitLogOpen ? "HIDE COMMIT CHANGELOG" : "CHANGELOG FOR THIS COMMIT"}
            </button>
          )}
          {mode !== "both" ? (
            <button
              type="button"
              className={`fnd-form__btn fnd-source__changelog-btn fnd-source__freeze-btn${
                isFrozen ? " fnd-source__freeze-btn--frozen" : ""
              }`}
              aria-pressed={isFrozen}
              disabled={freezeBusy || (!isFrozen && (sourceLoading || !freezeTargetShort))}
              title={
                isFrozen
                  ? `Unfreeze ${envLabel} — next build will track origin/${sourcePreview?.branch || "master"} again`
                  : freezeTargetShort
                    ? `Freeze ${envLabel} at commit ${freezeTargetShort} — builds skip origin pulls until unfrozen`
                    : `Waiting for commit info…`
              }
              onClick={() => void toggleFreezeCommit()}
            >
              {freezeBusy
                ? isFrozen
                  ? "UNFREEZING…"
                  : "FREEZING…"
                : isFrozen
                  ? `UNFREEZE ${envLabel}`
                  : freezeTargetShort
                    ? `FREEZE ${envLabel} @ ${freezeTargetShort}`
                    : `FREEZE ${envLabel}`}
            </button>
          ) : bothFrozenEnvs.length > 0 ? (
            <span className="fnd-source__freeze-note">
              FROZEN: {bothFrozenEnvs.join(" · ")}
            </span>
          ) : null}
        </div>

        {changelogOpen && (
          <div className="fnd-source__changelog">
            {changelogLoading ? (
              <p className="fnd-source__changelog-status">LOADING UPSTREAM RELEASE…</p>
            ) : changelogError ? (
              <p className="fnd-source__changelog-error">{changelogError}</p>
            ) : changelog ? (
              <FoundryChangelogPane changelog={changelog} />
            ) : null}
          </div>
        )}

        {commitLogOpen && (
          <div className="fnd-source__changelog">
            {sourcePreview?.message && (
              <p className="fnd-source__commit-details-line">
                {sourcePreview.message}
                {summaryLine ? ` · ${summaryLine}` : ""}
              </p>
            )}
            {commitLogLoading ? (
              <p className="fnd-source__changelog-status">LOADING COMMIT CHANGELOG…</p>
            ) : commitLogError ? (
              <p className="fnd-source__changelog-error">{commitLogError}</p>
            ) : commitLog ? (
              <FoundryCommitChangelogPane changelog={commitLog} />
            ) : null}
          </div>
        )}
      </section>

      <section className="fnd-form__section">
        <div className="fnd-form__section-head">
          <span className="fnd-form__label">GPU ARCHITECTURE</span>
          <span className="fnd-form__hint">Pick only the GPUs you own — each one adds compile time.</span>
        </div>
        <div className="fnd-arch">
          {CUDA_ARCH_BUILD_OPTIONS.map((opt) => {
            const active = selectedArchs.includes(opt.code);
            return (
              <button
                key={opt.code}
                type="button"
                onClick={() => toggleArch(opt.code)}
                className={`fnd-arch__chip${active ? " fnd-arch__chip--active" : ""}`}
                title={opt.hint}
              >
                <span className="fnd-arch__name">{opt.label}</span>
                <span className="fnd-arch__sm">sm_{opt.code}</span>
              </button>
            );
          })}
          <button
            type="button"
            onClick={() => setSelectedArchs([...DEFAULT_CUDA_ARCH_CODES])}
            className={`fnd-arch__chip fnd-arch__chip--all${
              orderedArchs.length === DEFAULT_CUDA_ARCH_CODES.length ? " fnd-arch__chip--active" : ""
            }`}
          >
            ALL
          </button>
        </div>
        {archCmakePreview && <p className="fnd-form__code">{archCmakePreview}</p>}
      </section>

      <FoundryCachePanel
        variant="summary"
        providerId={provider.id}
        providerLabel={provider.display_name || provider.id}
        profile={environment}
        onManage={onManageCache}
      />

      <section className="fnd-form__section fnd-form__section--row">
        <div className="fnd-form__flags">
          <div className="fnd-form__flags-head">
            <span className="fnd-form__label">BUILD FLAGS</span>
            <span className={`fnd-form__badge fnd-form__badge--${flagsSummary === "MODIFIED" ? "warn" : "ok"}`}>
              {flagsSummary}
            </span>
            {/* The shape is a mode, not a flag edit: DEV ships (PORTABLE), REL builds for
                this PC (NATIVE). Only DEV offers more than one, so REL shows no toggle. */}
            {flagModes.length > 1 && (
              <div className="fnd-mode fnd-mode--inline" role="group" aria-label="Build flag mode">
                {flagModes.map((flagMode) => (
                  <button
                    key={flagMode.id}
                    type="button"
                    className={`fnd-mode__btn${activeModeId === flagMode.id ? " fnd-mode__btn--active" : ""}`}
                    onClick={() => setBuildProfile(flagMode.profile)}
                    aria-pressed={activeModeId === flagMode.id}
                    title={flagMode.hint}
                  >
                    {flagMode.label}
                  </button>
                ))}
              </div>
            )}
          </div>
          <p className="fnd-form__hint">
            {flagsSummary === "DEFAULT" ? "Canonical default flags." : "Flags differ from the canonical default."}
          </p>
        </div>
        <div className="flex items-center gap-2">
          <button
            type="button"
            className="fnd-form__btn"
            onClick={resetBuildFlags}
            disabled={!defaultBase || mergedProfile === factoryMerged}
            title="Restore the canonical default build flags"
          >
            RESET
          </button>
          <button
            type="button"
            className="fnd-form__btn"
            onClick={() => setShowFlags(open => !open)}
          >
            {showFlags ? "CLOSE" : "EDIT"}
          </button>
        </div>
      </section>
      {showFlags && (
        <div className="flex flex-col gap-2">
          <textarea
            rows={7}
            className="fnd-form__textarea"
            value={buildProfile}
            onChange={(event) => setBuildProfile(event.target.value)}
            spellCheck={false}
            placeholder={defaultBase}
          />
          {flagDefaults && (
            <p className="fnd-form__hint">
              ALWAYS APPLIED — {flagDefaults.mandatory}
            </p>
          )}
        </div>
      )}

      <button
        type="button"
        className="fnd-form__advanced"
        onClick={() => setShowAdvanced(open => !open)}
        aria-expanded={showAdvanced}
      >
        <span aria-hidden>{showAdvanced ? "▾" : "▸"}</span> ADVANCED
      </button>

      {showAdvanced && (
        <div className="fnd-form__advanced-body">
          <section className="fnd-form__section">
            <span className="fnd-form__label">PULL REQUEST</span>
            <input
              type="text"
              className="fnd-form__input"
              placeholder="1234, 1299 or https://github.com/owner/repo/pull/N"
              value={prUrl}
              onChange={(event) => setPrUrl(event.target.value)}
            />
            <p className="fnd-form__hint">
              Comma/space separated. Applied in order; any failure aborts the build.
            </p>
            {prHistory.length > 0 && (
              <div className="fnd-pr-history">
                <span className="fnd-pr-history__label">HISTORY</span>
                {prHistory.map((ref) => (
                  <button
                    key={ref}
                    type="button"
                    className={`fnd-pr-history__chip${prUrl.trim() === ref ? " fnd-pr-history__chip--active" : ""}`}
                    onClick={() => setPrUrl(ref)}
                    title={ref}
                  >
                    {ref}
                  </button>
                ))}
              </div>
            )}
          </section>

          <section className="fnd-form__section">
            <span className="fnd-form__label">CPU THREADS</span>
            <div className="fnd-cores">
              {[4, 6, 8, 10, 12, 14, 16].map((n) => (
                <button
                  key={n}
                  type="button"
                  className={`fnd-cores__btn${maxCores === n ? " fnd-cores__btn--active" : ""}`}
                  onClick={() => setMaxCores(n)}
                >
                  {n}
                </button>
              ))}
              <button
                type="button"
                className={`fnd-cores__btn${maxCores === null ? " fnd-cores__btn--active" : ""}`}
                onClick={() => setMaxCores(null)}
              >
                ALL{cpuThreads > 0 ? ` (${cpuThreads})` : ""}
              </button>
            </div>
            {cpuThreads > 0 && (
              <p className="fnd-form__hint">
                {cpuThreads} threads / {cpuPhysical} physical. Leave 2+ free to keep Windows responsive.
              </p>
            )}
          </section>

          <section className="fnd-form__section">
            <span className="fnd-form__label">CMAKE GENERATOR</span>
            <select
              className="fnd-form__select"
              value={generator}
              onChange={(event) => setGenerator(event.target.value)}
            >
              <option value="">AUTO — Ninja (recommended)</option>
              <option value="ninja">NINJA — fastest</option>
              <option value="visual-studio">VISUAL STUDIO — fallback</option>
            </select>
          </section>

          <label className="fnd-form__check">
            <input
              type="checkbox"
              checked={includeExtraTools}
              onChange={(event) => setIncludeExtraTools(event.target.checked)}
            />
            <span>
              <strong>Build every upstream tool</strong>
              <span className="fnd-form__hint">
                Always builds llama-server, fit-params and bench. This adds cli, quantize, tts and every other target.
              </span>
            </span>
          </label>
        </div>
      )}

      {engineWarning && (
        <section className="fnd-engine-warn" aria-label="Engines that will stop">
          <header className="fnd-engine-warn__head">
            <span className="fnd-engine-warn__icon" aria-hidden="true">!</span>
            <div className="fnd-engine-warn__heading">
              <p className="fnd-engine-warn__title">
                {mode === "both" ? "ENGINES ON BOTH PROFILES" : "RUNNING ENGINES"}
              </p>
              <p className="fnd-engine-warn__note">
                Only these engines will stop. Others keep running.
              </p>
            </div>
            <span className="fnd-engine-warn__count">
              {engineWarning.length} {engineWarning.length === 1 ? "ENGINE" : "ENGINES"}
            </span>
          </header>
          <ul className="fnd-engine-warn__list">
            {engineWarning.map((engine) => (
              <li key={`${engine.alias}|${engine.provider_type}`} className="fnd-engine-warn__row">
                <span className="fnd-engine-warn__alias">{engine.alias}</span>
                <span className="fnd-engine-warn__provider">
                  {engine.provider_name || engine.provider_type}
                </span>
                <span className="fnd-engine-warn__tag">
                  {(engine.binaryProfile || "blackwell").toUpperCase()}
                </span>
                <span className="fnd-engine-warn__gpu">GPU {engine.gpu ?? "?"}</span>
              </li>
            ))}
          </ul>
          <div className="fnd-engine-warn__actions">
            <button type="button" className="fnd-form__btn" onClick={() => setEngineWarning(null)}>
              CANCEL
            </button>
            <button
              type="button"
              className="fnd-form__btn fnd-form__btn--danger"
              onClick={() => void doStart()}
            >
              STOP ENGINES &amp; BUILD
            </button>
          </div>
        </section>
      )}

      <SdkComponentsPanel
        toolchain={toolchainInfo}
        onRefresh={() => void refreshToolchainInfo()}
        compact
        showRuntimes={false}
        requiredProfile={mode === "both" ? "both" : environment}
        expCudaVersion={mode === "exp" ? selectedExpCuda : undefined}
        expMsvcPrefix={mode === "exp" ? selectedExpMsvc : undefined}
        onReadyChange={setToolchainReady}
      />

      <div className="fnd-form__footer">
        <p className="fnd-form__note">
          Only {providerLabel} on{" "}
          {mode === "both" ? "EDGE and STABLE modes" : `${envMeta.label} mode`} will be affected —
          other engines can keep running.
          {mode === "both" ? " EDGE builds first, then STABLE." : ""}
        </p>
        <button
          type="button"
          className="fnd-form__build"
          disabled={!toolchainReady || starting}
          onClick={() => void handleBuild()}
        >
          {starting
            ? "STARTING…"
            : mode === "both"
              ? "BUILD ENGINE EDGE + STABLE"
              : `BUILD ENGINE ${envMeta.label}`}
        </button>
      </div>

      {startError && <p className="fnd-form__error" role="alert">{startError}</p>}
    </div>
  );
}
