import { useEffect, useMemo, useState } from "react";
import type { ProviderConfig } from "../lib/types";
import type { FoundrySubTab } from "../lib/appNav";
import TabPageHeader from "./TabPageHeader";
import FoundryBuildForm, { type FoundryMode } from "./FoundryBuildForm";
import FoundryBuildView from "./FoundryBuildView";
import FoundryCachePanel from "./FoundryCachePanel";
import FoundryEnginePicker from "./FoundryEnginePicker";
import FoundryLogView from "./FoundryLogView";
import { useFoundry } from "../hooks/useFoundry";
import { ENV_META, ENV_ORDER, normalizeBinaryProfile, type Env } from "../lib/foundry_constants";
import { loadFoundryMode, saveFoundryMode } from "../lib/storage";
import { phaseKey, phaseLabel } from "../lib/foundryPhases";
import styles from "./FoundryPage.module.css";

interface FoundryPageProps {
  providers: ProviderConfig[];
  subTab: FoundrySubTab;
  onSubTabChange: (tab: FoundrySubTab) => void;
  /** CONFIG → ENGINE, where provider/profile selection also lives. */
  onOpenEngine: () => void;
}

/**
 * FOUNDRY is the build flow now: one BUILD surface for setup/progress/result plus a
 * CACHE tab for the retained tree + sccache. No modal; leaving the page is background.
 */
export default function FoundryPage({
  providers,
  subTab,
  onSubTabChange,
  onOpenEngine,
}: FoundryPageProps) {
  const { buildProgress, foundryTarget } = useFoundry();

  const [providerId, setProviderId] = useState(() =>
    buildProgress?.providerId ?? foundryTarget?.providerId ?? providers[0]?.id ?? "",
  );
  const [mode, setMode] = useState<FoundryMode>(() => {
    const target = foundryTarget?.environment ?? buildProgress?.environment;
    if (target) return normalizeBinaryProfile(target);
    return loadFoundryMode();
  });
  const [cacheProfile, setCacheProfile] = useState<Env>(() => {
    const target = foundryTarget?.environment ?? buildProgress?.environment;
    if (target) return normalizeBinaryProfile(target);
    const saved = loadFoundryMode();
    return normalizeBinaryProfile(saved === "both" ? "blackwell" : saved);
  });

  const handleModeChange = (next: FoundryMode) => {
    setMode(next);
    saveFoundryMode(next);
  };

  const handleCacheProfileChange = (next: Env) => {
    setCacheProfile(next);
    saveFoundryMode(next);
  };

  // ENGINE shortcut: adopt its target once the event lands in the provider.
  useEffect(() => {
    if (!foundryTarget) return;
    setProviderId(foundryTarget.providerId);
    setMode(normalizeBinaryProfile(foundryTarget.environment));
    setCacheProfile(normalizeBinaryProfile(foundryTarget.environment));
  }, [foundryTarget?.providerId, foundryTarget?.environment]);

  // Queue advancing BLACKWELL → VANILLA should keep the page pointed at the live profile
  // when the user dismisses the result and returns to the form.
  useEffect(() => {
    if (!buildProgress?.providerId) return;
    setProviderId(buildProgress.providerId);
    setMode((prev) =>
      prev === "both" ? "both" : normalizeBinaryProfile(buildProgress.environment),
    );
    setCacheProfile(normalizeBinaryProfile(buildProgress.environment));
  }, [buildProgress?.providerId, buildProgress?.environment]);

  // Keep the provider selector valid as the provider list arrives/changes.
  useEffect(() => {
    if (providers.length === 0) {
      if (providerId) setProviderId("");
      return;
    }
    if (!providers.some((p) => p.id === providerId)) {
      setProviderId(providers[0].id);
    }
  }, [providers, providerId]);

  const provider = providers.find((p) => p.id === providerId) ?? providers[0];
  const primaryEnv: Env = mode === "both" ? "blackwell" : mode;
  const providerLabel = provider?.display_name || provider?.id || "";

  const meta = useMemo(() => {
    if (!buildProgress) {
      return <span className={`${styles.status} ${styles.statusIdle}`}>IDLE</span>;
    }
    const key = phaseKey(buildProgress.step);
    if (!buildProgress.buildId) {
      return <span className={`${styles.status} ${styles.statusActive}`}>STARTING</span>;
    }
    const toneClass =
      key === "complete"
        ? styles.statusComplete
        : key === "error"
          ? styles.statusError
          : styles.statusActive;
    return (
      <span className={`${styles.status} ${toneClass}`}>
        {key === "complete"
          ? "DONE"
          : key === "error"
            ? "FAILED"
            : key === "waiting-confirm"
              ? "REVIEW"
              : phaseLabel(buildProgress.step)}
      </span>
    );
  }, [buildProgress]);

  return (
    <div className={styles.page}>
      <TabPageHeader title="FOUNDRY" meta={meta} />

      <div className={subTab === "log" ? styles.logHost : `${styles.scrollHost} custom-scrollbar`}>
        <div className={subTab === "log" ? styles.logWrap : styles.scroll}>
          {subTab === "log" ? (
            <FoundryLogView />
          ) : !provider ? (
            <section className={`industrial-panel-face ${styles.card}`}>
              <p className={styles.kicker}>NO ENGINES CONFIGURED</p>
              <h3 className={styles.title}>Add an engine first.</h3>
              <p className={styles.copy}>
                Foundry builds a provider from CONFIG → ENGINE. Add one there, then come back.
              </p>
              <button type="button" className={`${styles.btn} ${styles.btnPrimary}`} onClick={onOpenEngine}>
                GO TO ENGINE
              </button>
            </section>
          ) : subTab === "cache" ? (
            <section className={`industrial-panel-face ${styles.card}`}>
              <div className={styles.target}>
                <div className={styles.field}>
                  <span className={styles.label}>ENGINE</span>
                  <FoundryEnginePicker
                    providers={providers}
                    value={provider.id}
                    onChange={setProviderId}
                    ariaLabel="Cache engine"
                  />
                </div>
                <div className={styles.field}>
                  <span className={styles.label}>PROFILE</span>
                  <div className={styles.mode} role="group" aria-label="Cache profile">
                    {ENV_ORDER.map((option) => (
                      <button
                        key={option}
                        type="button"
                        className={`${styles.modeBtn}${cacheProfile === option ? ` ${styles.modeBtnActive}` : ""}`}
                        aria-pressed={cacheProfile === option}
                        onClick={() => handleCacheProfileChange(option)}
                      >
                        {ENV_META[option].label}
                      </button>
                    ))}
                  </div>
                </div>
                <span className={styles.meta}>
                  CACHE · CUDA {ENV_META[cacheProfile].cuda}
                </span>
              </div>
              <p className={styles.copy}>
                The build tree is a retained CMake/ninja directory. sccache stores compiled
                objects by content hash. They are independent: clearing the tree keeps sccache.
              </p>
              <FoundryCachePanel
                providerId={provider.id}
                providerLabel={providerLabel}
                profile={cacheProfile}
                disabled={Boolean(
                  buildProgress?.buildId
                  && phaseKey(buildProgress.step) !== "complete"
                  && phaseKey(buildProgress.step) !== "error",
                )}
              />
            </section>
          ) : buildProgress ? (
            <section className={`industrial-panel-face ${styles.card}`}>
              <FoundryBuildView onOpenLog={() => onSubTabChange("log")} />
            </section>
          ) : (
            <section className={`industrial-panel-face ${styles.card}`}>
              <FoundryBuildForm
                providers={providers}
                provider={provider}
                mode={mode}
                onProviderChange={setProviderId}
                onModeChange={handleModeChange}
                onManageCache={() => {
                  setCacheProfile(primaryEnv);
                  onSubTabChange("cache");
                }}
              />
            </section>
          )}
        </div>
      </div>
    </div>
  );
}
