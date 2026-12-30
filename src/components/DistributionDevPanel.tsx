/**
 * DEV-only DISTRIBUTION — release dashboard + plan runner.
 *
 * Artifact state comes from get_distribution_state (staged vs published); every pack/ship
 * action is a ReleasePlan executed by the detached runner, never an ad-hoc action string.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { isDevBuild } from "@/lib/build";
import { useDistributionSplitResize } from "@/hooks/useCatalogSplitResize";
import ConfigTabShell, { configShellStyles } from "./ConfigTabShell";
import styles from "./DistributionDevPanel.module.css";

const STATE_CLASS: Record<string, string> = {
  published: styles.statePublished,
  packed: styles.statePacked,
  "needs-pack": styles.stateNeedsPack,
  "needs-ship": styles.stateNeedsShip,
  absent: styles.stateAbsent,
};

const STEP_CLASS: Record<string, string> = {
  ok: styles.stepOk,
  running: styles.stepRunning,
  failed: styles.stepFailed,
};

type Tab = "app" | "engines";

interface ArtifactStatus {
  id: string;
  kind: string;
  channel: string;
  label: string;
  version: string;
  build: string;
  staged: boolean;
  stagedBytes: number;
  stagedSha256: string;
  published: boolean;
  publishedVersion: string;
  publishedBuild: string;
  packedVersion: string;
  packedBuild: string;
  state: string;
  notes: string[];
}

interface Preflight {
  shipUnlocked: boolean;
  releaseExe: boolean;
  foundryReady: string[];
  foundryMissing: string[];
}

interface ChannelStatus {
  tag: string;
  title: string;
  latestVersion: string;
  latestBuild: string;
}

interface JobStepStatus {
  id: string;
  label: string;
  state: string;
}

interface JobStatus {
  state: string;
  chain: string;
  message: string;
  updatedAt: string;
  providerId: string;
  profileId: string;
  logTail: string[];
  steps: JobStepStatus[];
  running: boolean;
}

interface JobSummary {
  id: string;
  startedAt: string;
  endedAt: string;
  result: string;
  summary: string;
}

interface DistributionState {
  appVersion: string;
  policyPath: string;
  artifacts: ArtifactStatus[];
  preflight: Preflight;
  channels: ChannelStatus[];
  job: JobStatus;
  history: JobSummary[];
}

interface PlannedJob {
  id: string;
  version: string;
  summary: string;
  steps: { id: string; label: string }[];
}

type Phase = "pack" | "ship";

interface ReleasePlan {
  artifacts: string[];
  phases: Phase[];
  bump: "none" | "patch";
  dryRun: boolean;
  allowRepair: boolean;
  skipTests?: boolean;
  releaseNotes?: string;
}

function formatMb(bytes: number): string {
  return bytes > 0 ? `${Math.round(bytes / (1024 * 1024))} MB` : "—";
}

function stateLabel(state: string): string {
  switch (state) {
    case "published":
      return "published";
    case "needs-pack":
      return "needs pack";
    case "needs-ship":
      return "needs ship";
    case "packed":
      return "staged";
    default:
      return "not packed";
  }
}

function Chip({ ok, label, title }: { ok: boolean; label: string; title?: string }) {
  return (
    <span className={`${styles.chip} ${ok ? styles.chipOk : styles.chipBad}`} title={title}>
      {ok ? "✓" : "✕"} {label}
    </span>
  );
}

function ArtifactRow({
  artifact,
  checked,
  onToggle,
  children,
}: {
  artifact: ArtifactStatus;
  checked: boolean;
  onToggle: () => void;
  children?: React.ReactNode;
}) {
  const meta = [
    artifact.version || null,
    artifact.build || null,
    artifact.staged ? formatMb(artifact.stagedBytes) : null,
  ].filter(Boolean) as string[];
  const packed = artifact.packedBuild
    ? `packed ${[artifact.packedVersion, artifact.packedBuild].filter(Boolean).join(" ")}`
    : "";
  return (
    <div className={`${styles.artifact}${artifact.state === "published" ? ` ${styles.artifactPublished}` : ""}`}>
      <label className={styles.artifactCheck}>
        <input type="checkbox" checked={checked} onChange={onToggle} />
      </label>
      <div className={styles.artifactBody}>
        <div className={styles.artifactTitleRow}>
          <span className={styles.artifactLabel}>{artifact.label}</span>
          <span className={`${styles.state} ${STATE_CLASS[artifact.state] ?? styles.stateAbsent}`}>
            {stateLabel(artifact.state)}
          </span>
          <span className={styles.artifactMeta}>{meta.join(" · ")}</span>
        </div>
        <div className={styles.artifactSub}>
          {artifact.published
            ? `channel: ${artifact.publishedVersion || "?"}${artifact.publishedBuild ? ` (${artifact.publishedBuild})` : ""}`
            : "channel: not published"}
          {packed ? ` · ${packed}` : ""}
          {artifact.notes.length > 0 ? ` — ${artifact.notes[0]}` : ""}
        </div>
      </div>
      {children && <div className={styles.artifactActions}>{children}</div>}
    </div>
  );
}

export default function DistributionDevPanel() {
  const [dash, setDash] = useState<DistributionState | null>(null);
  const [tab, setTab] = useState<Tab>("app");
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [bump, setBump] = useState(true);
  const [dryRun, setDryRun] = useState(false);
  const [skipTests, setSkipTests] = useState(false);
  const [releaseNotes, setReleaseNotes] = useState("");
  const [draftingNotes, setDraftingNotes] = useState(false);
  const [controlBusy, setControlBusy] = useState(false);
  const [controlNotice, setControlNotice] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  /** True only after run_release_plan returned — polling earlier reads the *previous* job
   *  and can stop on "idle" while the new plan is still being built. */
  const [pollJob, setPollJob] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [planned, setPlanned] = useState<PlannedJob | null>(null);
  /** Server-computed plan for the current selection (same validation as the run). */
  const [preview, setPreview] = useState<PlannedJob | null>(null);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const logRef = useRef<HTMLPreElement>(null);
  const { containerRef, panelWidth, isDragging, startDrag, resetWidth } =
    useDistributionSplitResize();

  const job = dash?.job ?? null;

  const refresh = useCallback(async (force = false) => {
    if (!isDevBuild()) return;
    try {
      const next = await invoke<DistributionState>("get_distribution_state", { force });
      setDash(next);
      setError(null);
    } catch (e) {
      setError(typeof e === "string" ? e : String(e));
    }
  }, []);

  useEffect(() => {
    void refresh(false);
  }, [refresh]);

  const idlePollsRef = useRef(0);

  // Poll the job only after the plan has been spawned; refresh the dashboard when it ends.
  useEffect(() => {
    if (!pollJob) return;
    let cancelled = false;
    const tick = async () => {
      if (cancelled) return;
      try {
        const j = await invoke<JobStatus>("get_dev_release_job_status");
        if (cancelled) return;
        // A single "idle" read can be a status file being replaced; only a terminal state, or
        // three consecutive idle polls, may stop polling (that used to freeze a live job).
        if (j.running || j.state === "running") {
          idlePollsRef.current = 0;
          setDash((prev) => (prev ? { ...prev, job: j } : prev));
          return;
        }
        if (j.state !== "ok" && j.state !== "failed") {
          idlePollsRef.current += 1;
          if (idlePollsRef.current < 3) return;
        }
        setDash((prev) => (prev ? { ...prev, job: j } : prev));
        setPollJob(false);
        setBusy(false);
        await refresh(false);
      } catch {
        /* keep polling */
      }
    };
    void tick();
    const id = window.setInterval(() => {
      void tick();
    }, 1500);
    return () => {
      cancelled = true;
      window.clearInterval(id);
    };
  }, [pollJob, refresh]);

  // A job may already be running when the panel mounts (started before a reload).
  useEffect(() => {
    if (job?.running && !pollJob) {
      idlePollsRef.current = 0;
      setPollJob(true);
      setBusy(true);
    }
  }, [job?.running, pollJob]);

  const logLines = useMemo(
    () => (job?.logTail ?? []).filter((line) => !line.includes("@@STEP")),
    [job?.logTail],
  );

  useEffect(() => {
    const el = logRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [logLines.length]);

  const runPlan = useCallback(
    async (plan: ReleasePlan) => {
      setBusy(true);
      setPollJob(false);
      idlePollsRef.current = 0;
      setError(null);
      setPlanned(null);
      try {
        const plannedJob = await invoke<PlannedJob>("run_release_plan", { plan });
        setPlanned(plannedJob);
        // Seed the job immediately so the step strip appears before the first poll.
        setDash((prev) =>
          prev
            ? {
                ...prev,
                job: {
                  ...prev.job,
                  state: "running",
                  running: true,
                  message: plannedJob.summary,
                  steps: plannedJob.steps.map((s) => ({ ...s, state: "pending" })),
                },
              }
            : prev,
        );
        // Only now may polling start: before the spawn, get_dev_release_job_status still
        // describes the previous job and would report "idle", stopping the poller.
        setPollJob(true);
      } catch (e) {
        setError(typeof e === "string" ? e : String(e));
        setPollJob(false);
        setBusy(false);
      }
    },
    [],
  );

  const refreshLocalRel = useCallback(async () => {
    setBusy(true);
    setPollJob(false);
    idlePollsRef.current = 0;
    setError(null);
    setPlanned(null);
    try {
      const p = await invoke<PlannedJob>("run_local_rel_refresh");
      setPlanned(p);
      setDash((prev) =>
        prev
          ? {
              ...prev,
              job: {
                ...prev.job,
                state: "running",
                running: true,
                message: p.summary,
                steps: p.steps.map((s) => ({ ...s, state: "pending" })),
              },
            }
          : prev,
      );
      setPollJob(true);
    } catch (e) {
      setError(typeof e === "string" ? e : String(e));
      setPollJob(false);
      setBusy(false);
    }
  }, []);

  const runInline = useCallback(
    async (action: string) => {
      setBusy(true);
      setError(null);
      try {
        await invoke("run_dev_release_action", { action: { action } });
        await refresh(false);
      } catch (e) {
        setError(typeof e === "string" ? e : String(e));
      } finally {
        setBusy(false);
      }
    },
    [refresh],
  );

  const toggle = useCallback((id: string) => {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }, []);

  const artifactsByKind = useCallback(
    (kinds: string[]): ArtifactStatus[] =>
      (dash?.artifacts ?? []).filter((a) => kinds.includes(a.kind)),
    [dash],
  );

  const selectedArtifacts = useMemo(
    () => (dash?.artifacts ?? []).filter((a) => selected.has(a.id)),
    [dash, selected],
  );

  // Preview uses the server's own planner, so the shown steps/version guard cannot drift from
  // what run_release_plan will accept. Phases are "pack+ship"; a run with fewer phases re-checks.
  useEffect(() => {
    if (!dash || busy) return;
    const ids = selectedArtifacts.map((a) => a.id);
    if (ids.length === 0) {
      setPreview(null);
      setPreviewError(null);
      return;
    }
    const bumpMode: "none" | "patch" =
      bump && ids.some((id) => id === "app" || id === "full") ? "patch" : "none";
    let cancelled = false;
    const timer = window.setTimeout(() => {
      void invoke<PlannedJob>("preview_release_plan", {
        plan: {
          artifacts: ids,
          phases: ["pack", "ship"],
          bump: bumpMode,
          dryRun,
          allowRepair: false,
          skipTests,
        },
      })
        .then((p) => {
          if (cancelled) return;
          setPreview(p);
          setPreviewError(null);
        })
        .catch((e) => {
          if (cancelled) return;
          setPreview(null);
          setPreviewError(typeof e === "string" ? e : String(e));
        });
    }, 350);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [dash, busy, selectedArtifacts, bump, dryRun, skipTests]);

  const planText = useMemo(() => {
    if (!dash) return "";
    if (busy && job?.message) return "";
    if (previewError) return previewError;
    if (preview) return preview.summary;
    const ids = selectedArtifacts.map((a) => a.id);
    if (ids.length === 0) return "Select artifacts to pack or ship.";
    return `${ids.length} artifact(s) selected`;
  }, [dash, busy, job?.message, preview, previewError, selectedArtifacts]);

  const draftNotes = useCallback(async () => {
    if (!isDevBuild()) return;
    setDraftingNotes(true);
    try {
      const drafted = await invoke<string>("draft_release_notes", {
        version: dash?.appVersion ?? null,
      });
      setReleaseNotes(drafted);
    } catch (e) {
      setError(typeof e === "string" ? e : String(e));
    } finally {
      setDraftingNotes(false);
    }
  }, [dash?.appVersion]);

  const launchControlRoom = useCallback(async () => {
    if (!isDevBuild()) return;
    setControlBusy(true);
    setError(null);
    setControlNotice(null);
    try {
      const msg = await invoke<string>("open_oym_control_room");
      setControlNotice(msg);
    } catch (e) {
      setError(typeof e === "string" ? e : String(e));
    } finally {
      setControlBusy(false);
    }
  }, []);

  const actionsFor = useCallback(
    (phases: Phase[]) => {
      const ids = selectedArtifacts.map((a) => a.id);
      if (ids.length === 0) return;
      const bumpMode: "none" | "patch" =
        bump && ids.some((id) => id === "app" || id === "full") ? "patch" : "none";
      void runPlan({
        artifacts: ids,
        phases,
        bump: bumpMode,
        dryRun,
        allowRepair: false,
        skipTests,
        releaseNotes: releaseNotes.trim() || undefined,
      });
    },
    [selectedArtifacts, bump, dryRun, skipTests, releaseNotes, runPlan],
  );

  const runPreset = useCallback(
    (kind: "app" | "full") => {
      void runPlan({
        artifacts: [kind],
        phases: ["pack", "ship"],
        bump: "patch",
        dryRun,
        allowRepair: false,
        skipTests,
        releaseNotes: releaseNotes.trim() || undefined,
      });
    },
    [dryRun, skipTests, releaseNotes, runPlan],
  );

  const runEngine = useCallback(
    (ids: string[], phases: Phase[]) => {
      if (ids.length === 0) return;
      void runPlan({ artifacts: ids, phases, bump: "none", dryRun, allowRepair: false });
    },
    [dryRun, runPlan],
  );

  if (!isDevBuild()) {
    return (
      <div className={styles.devOnly}>
        Distribution tools are DEV-only.
      </div>
    );
  }

  const preflight = dash?.preflight;
  const engineRows = artifactsByKind(["engine"]);
  const selectedEngineIds = engineRows.filter((a) => selected.has(a.id)).map((a) => a.id);

  return (
    <ConfigTabShell
      kicker="DISTRIBUTION"
      layout="flex"
      className={styles.panel}
      left={
        <div className={configShellStyles.pills}>
          <span className={`${configShellStyles.pill} ${configShellStyles.pillOk}`}>
            v{dash?.appVersion ?? "…"}
          </span>
          {(dash?.channels ?? []).map((c) => (
            <span key={c.tag} className={configShellStyles.pill} title={c.title}>
              {c.tag} {c.latestVersion}
              {c.latestBuild ? ` · ${c.latestBuild}` : ""}
            </span>
          ))}
        </div>
      }
      actions={
        <>
          <button
            type="button"
            disabled={busy}
            onClick={() => void refresh(true)}
            className={configShellStyles.btn}
            title="Re-read staged files and channel manifests"
          >
            REFRESH
          </button>
          <button
            type="button"
            disabled={busy}
            onClick={() => void runInline("check_full")}
            className={`${configShellStyles.btn} ${configShellStyles.btnActive}`}
            title="Run the full release check (foundry artifacts, pi pin)"
          >
            CHECK
          </button>
          <button
            type="button"
            disabled={busy}
            onClick={() => void runInline("bump")}
            className={`${configShellStyles.btn} ${configShellStyles.btnActive}`}
            title="Bump patch version only"
          >
            BUMP
          </button>
          <button
            type="button"
            disabled={controlBusy}
            onClick={() => void launchControlRoom()}
            className={configShellStyles.btn}
            title="Start standalone OYM Control Room (127.0.0.1:7444) or open it if already running"
          >
            {controlBusy ? "OPENING…" : "CONTROL ROOM"}
          </button>
        </>
      }
      subRow={
        preflight ? (
          <div className={styles.preflight}>
            <Chip ok={preflight.shipUnlocked} label="ship unlock" />
            <Chip ok={preflight.releaseExe} label="REL exe" />
            <Chip
              ok={preflight.foundryMissing.length === 0}
              label={
                preflight.foundryMissing.length === 0
                  ? `foundry ${preflight.foundryReady.length}/${preflight.foundryReady.length}`
                  : `foundry missing ${preflight.foundryMissing.join(", ")}`
              }
              title={`Ready: ${preflight.foundryReady.join(", ") || "none"}`}
            />
          </div>
        ) : undefined
      }
      banner={
        error ? (
          <div className={`${configShellStyles.banner} ${configShellStyles.bannerError}`}>
            {error}
          </div>
        ) : controlNotice ? (
          <div className={configShellStyles.banner}>
            {controlNotice}
          </div>
        ) : null
      }
    >
      <div ref={containerRef} className={styles.workspace}>
        <div className={styles.controls} style={{ width: panelWidth }}>
          <nav className={styles.tabs}>
            {(
              [
                ["app", "MAIN APP"],
                ["engines", "ENGINES"],
              ] as [Tab, string][]
            ).map(([id, label]) => (
              <button
                key={id}
                type="button"
                onClick={() => {
                  setTab(id);
                  setSelected(new Set());
                }}
                className={`${styles.tab}${tab === id ? ` ${styles.tabActive}` : ""}`}
              >
                {label}
              </button>
            ))}
          </nav>

          <div className={`${styles.scrollList} eink-scrollbar`}>
            {tab === "app" && (
              <>
                <div className={styles.presets}>
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => runPreset("app")}
                    className={styles.preset}
                  >
                    <span className={styles.presetTitle}>
                      App update
                    </span>
                    <span className={styles.presetSub}>
                      bump → pack App .7z → ship app channel
                    </span>
                  </button>
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => runPreset("full")}
                    className={styles.preset}
                  >
                    <span className={styles.presetTitle}>
                      Full release
                    </span>
                    <span className={styles.presetSub}>
                      bump → engines → app + NSIS → ship app/full/engines
                    </span>
                  </button>
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => void refreshLocalRel()}
                    className={`${styles.preset} ${styles.presetLocal}`}
                    title="Build a REL exe and sync it + all built Foundry profiles (BLACKWELL/VANILLA/EXP) + full foundry/patches + factory template + learned cache into the local portable install. No release is published."
                  >
                    <span className={styles.presetTitle}>
                      Refresh local REL
                    </span>
                    <span className={styles.presetSub}>
                      build REL → sync exe + BLACKWELL/VANILLA/EXP + foundry patches + template + learned cache to the portable test install · no release
                    </span>
                  </button>
                </div>
                {artifactsByKind(["app", "full"]).map((a) => (
                  <ArtifactRow
                    key={a.id}
                    artifact={a}
                    checked={selected.has(a.id)}
                    onToggle={() => toggle(a.id)}
                  />
                ))}
                <div className={styles.notes}>
                  <div className={styles.notesHead}>
                    <span className={styles.notesLabel}>
                      What's new (release notes)
                    </span>
                    <div className={styles.notesBtns}>
                      <button
                        type="button"
                        disabled={busy || draftingNotes}
                        onClick={() => void draftNotes()}
                        className={styles.rowBtn}
                        title="Load from CHANGELOG.md or categorize git commits since the last tag"
                      >
                        {draftingNotes ? "Drafting…" : "Draft"}
                      </button>
                      {releaseNotes.trim() && (
                        <button
                          type="button"
                          disabled={busy}
                          onClick={() => setReleaseNotes("")}
                          className={styles.rowBtn}
                          title="Clear override (ship will fall back to CHANGELOG.md / git log)"
                        >
                          Clear
                        </button>
                      )}
                    </div>
                  </div>
                  <textarea
                    value={releaseNotes}
                    onChange={(e) => setReleaseNotes(e.target.value)}
                    disabled={busy}
                    rows={5}
                    placeholder="Leave blank to auto-pull from CHANGELOG.md or git commits since last release…"
                    className={`${styles.notesTextarea} eink-scrollbar`}
                  />
                </div>
              </>
            )}

            {tab === "engines" && (
              <>
                <div className={styles.btnRow}>
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => runEngine(engineRows.map((a) => a.id), ["pack"])}
                    className={`${styles.devBtn} ${styles.devBtnGhost}`}
                  >
                    Pack all
                  </button>
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => runEngine(engineRows.map((a) => a.id), ["pack", "ship"])}
                    className={`${styles.devBtn} ${styles.devBtnAccent}`}
                  >
                    Pack+Ship all
                  </button>
                  <button
                    type="button"
                    disabled={busy || selectedEngineIds.length === 0}
                    onClick={() => runEngine(selectedEngineIds, ["pack", "ship"])}
                    className={`${styles.devBtn} ${styles.devBtnWarn}`}
                  >
                    Pack+Ship selected
                  </button>
                </div>
                {engineRows.map((a) => (
                  <ArtifactRow
                    key={a.id}
                    artifact={a}
                    checked={selected.has(a.id)}
                    onToggle={() => toggle(a.id)}
                  >
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => runEngine([a.id], ["pack"])}
                      className={styles.rowBtn}
                    >
                      Pack
                    </button>
                    <button
                      type="button"
                      disabled={busy || !a.staged || a.state === "published"}
                      onClick={() => runEngine([a.id], ["ship"])}
                      className={styles.rowBtn}
                      title={a.staged ? "Publish the staged pack" : "Nothing staged — pack first"}
                    >
                      Ship
                    </button>
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => runEngine([a.id], ["pack", "ship"])}
                      className={`${styles.rowBtn} ${styles.rowBtnAccent}`}
                    >
                      Pack+Ship
                    </button>
                  </ArtifactRow>
                ))}
                {engineRows.length === 0 && (
                  <p className={styles.emptyNote}>
                    No engine packs declared in this build's engines.json.
                  </p>
                )}
              </>
            )}
          </div>

          <div className={styles.actionbar}>
            <div className={styles.actionTop}>
              <span className={`${styles.plan}${previewError ? ` ${styles.planError}` : ""}`}>
                {planText}
              </span>
              <div className={styles.opts}>
                <label className={styles.opt}>
                  <input
                    type="checkbox"
                    checked={bump}
                    onChange={(e) => setBump(e.target.checked)}
                  />{" "}
                  bump
                </label>
                <label className={styles.opt}>
                  <input
                    type="checkbox"
                    checked={dryRun}
                    onChange={(e) => setDryRun(e.target.checked)}
                  />{" "}
                  dry run
                </label>
                <label
                  className={styles.opt}
                  title="Skip vitest + cargo test gate (use when you already ran npm run check)"
                >
                  <input
                    type="checkbox"
                    checked={skipTests}
                    onChange={(e) => setSkipTests(e.target.checked)}
                  />{" "}
                  skip tests
                </label>
              </div>
            </div>
            <div className={styles.btnRow}>
              <button
                type="button"
                disabled={busy || selected.size === 0}
                onClick={() => actionsFor(["pack"])}
                className={`${styles.devBtn} ${styles.devBtnGhost}`}
              >
                Pack
              </button>
              <button
                type="button"
                disabled={busy || selected.size === 0}
                onClick={() => actionsFor(["ship"])}
                className={`${styles.devBtn} ${styles.devBtnGhost}`}
              >
                Ship
              </button>
              <button
                type="button"
                disabled={busy || selected.size === 0}
                onClick={() => actionsFor(["pack", "ship"])}
                className={`${styles.devBtn} ${styles.devBtnAccent}`}
              >
                Pack+Ship
              </button>
            </div>
          </div>
        </div>

        <div
          className={`catalog-split-handle${isDragging ? " is-dragging" : ""}`}
          onMouseDown={startDrag}
          onDoubleClick={resetWidth}
          role="separator"
          aria-orientation="vertical"
          title="Drag to resize · double-click to reset"
        />

        <section className={styles.output}>
          <div className={styles.jobbar}>
            <span className={styles.jobTitle}>
              Job · {job?.state ?? "idle"}
              {job?.running ? ` · ${job.message}` : planned ? ` · ${planned.summary}` : ""}
            </span>
            <span className={styles.muted}>
              {job?.updatedAt ? new Date(job.updatedAt).toLocaleTimeString() : ""}
            </span>
          </div>

          {(job?.steps?.length ?? 0) > 0 && (
            <div className={styles.steps}>
              {job?.steps.map((s) => (
                <span key={s.id} className={`${styles.step} ${STEP_CLASS[s.state] ?? ""}`} title={s.label}>
                  {s.state === "ok" ? "✓" : s.state === "failed" ? "✕" : s.state === "running" ? "●" : "○"}{" "}
                  {s.label}
                </span>
              ))}
            </div>
          )}

          <pre ref={logRef} className={`${styles.log} eink-scrollbar`}>
            {logLines.length > 0 ? logLines.join("\n") : "(no job output yet)"}
          </pre>

          <div className={styles.history}>
            <div className={styles.historyTitle}>
              Recent
            </div>
            <div className={styles.historyList}>
              {(dash?.history ?? []).slice(0, 5).map((h) => (
                <div key={h.id} className={styles.historyRow}>
                  <span className={`${styles.hist} ${h.result === "ok" ? styles.histOk : styles.histFailed}`}>
                    {h.result}
                  </span>
                  <span className={styles.histSummary}>{h.summary || h.id}</span>
                </div>
              ))}
              {(dash?.history?.length ?? 0) === 0 && (
                <span className={styles.muted}>no jobs yet</span>
              )}
            </div>
          </div>
        </section>
      </div>
    </ConfigTabShell>
  );
}
