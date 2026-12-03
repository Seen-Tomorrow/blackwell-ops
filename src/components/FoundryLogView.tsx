import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useFoundry } from "../hooks/useFoundry";
import { ENV_META, normalizeBinaryProfile } from "../lib/foundry_constants";
import { phaseKey, phaseLabel } from "../lib/foundryPhases";
import styles from "./FoundryLogView.module.css";

type LogFilter = "all" | "errors" | "warnings" | "configure" | "build";
type LineSeverity = "error" | "warn" | "milestone" | "normal";

const ERROR_RE =
  /\b(fatal error|cmake error|error\s+[a-z]+\d+|error:|failed:|unresolved external|ninja: build stopped|traceback|panic)\b/i;
const WARN_RE = /\b(warning\s+[a-z]*\d*:|cmake warning|warning:|deprecated)\b/i;
const MILESTONE_RE = /^(\[\d+\/\d+\]|--\s|==|\+\s|✓|✔|Configuring|Generating|Build files|Built target)/;

function classifyLine(step: string, text: string): LineSeverity {
  const s = step.toLowerCase();
  if (s.includes("error") || s.includes("fail") || ERROR_RE.test(text)) return "error";
  if (WARN_RE.test(text)) return "warn";
  if (MILESTONE_RE.test(text.trim())) return "milestone";
  return "normal";
}

function isConfigureStep(step: string): boolean {
  const s = step.toLowerCase();
  return s.includes("config") || s.includes("git") || s.includes("patch") || s.includes("init") || s.includes("cmake");
}

function isBuildStep(step: string): boolean {
  const s = step.toLowerCase();
  return s.includes("build") || s.includes("compil") || s.includes("valid") || s.includes("publish");
}

/* Monochrome inline SVGs — inherit currentColor across all themes */
function IconTerminal() {
  return (
    <svg width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <rect x="1.8" y="2.5" width="12.4" height="11" rx="1.6" />
      <path d="M4.5 6.2 7 8.4l-2.5 2.2M8.4 10.6h3.1" />
    </svg>
  );
}

function IconSearch() {
  return (
    <svg width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <circle cx="7" cy="7" r="4.6" />
      <path d="m10.5 10.5 3.4 3.4" />
    </svg>
  );
}

function IconCopy() {
  return (
    <svg width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <rect x="5.2" y="5.2" width="8.5" height="8.5" rx="1.4" />
      <path d="M10.8 5.2V3.6A1.4 1.4 0 0 0 9.4 2.2H3.6A1.4 1.4 0 0 0 2.2 3.6v5.8a1.4 1.4 0 0 0 1.4 1.4h1.6" />
    </svg>
  );
}

function IconFollow() {
  return (
    <svg width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M8 2.8v8.4M4.8 8.2 8 11.4l3.2-3.2M3.2 13.5h9.6" />
    </svg>
  );
}

function IconWrap() {
  return (
    <svg width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M2.5 4h11M2.5 8h8.5a2 2 0 1 1 0 4H8.5M10 10.4 8.2 12 10 13.6M2.5 12h3.5" />
    </svg>
  );
}

/**
 * FOUNDRY → LOG — enriched, theme-native capture of configure + compile output.
 *
 * Opens at the top (configure first) with FOLLOW off by default so inspecting the
 * beginning never gets pulled away while a build is still writing.
 */
export default function FoundryLogView() {
  const { buildLog, buildProgress } = useFoundry();
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<LogFilter>("all");
  const [follow, setFollow] = useState(false);
  const [wrap, setWrap] = useState(true);
  const [copied, setCopied] = useState(false);
  const viewportRef = useRef<HTMLDivElement | null>(null);

  const annotated = useMemo(
    () =>
      buildLog.map((entry, idx) => ({
        idx: idx + 1,
        entry,
        severity: classifyLine(entry.step, entry.text),
      })),
    [buildLog],
  );

  const counts = useMemo(() => {
    let errors = 0;
    let warnings = 0;
    for (const row of annotated) {
      if (row.severity === "error") errors += 1;
      else if (row.severity === "warn") warnings += 1;
    }
    return { errors, warnings };
  }, [annotated]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return annotated.filter(({ entry, severity }) => {
      if (filter === "errors" && severity !== "error") return false;
      if (filter === "warnings" && severity !== "warn") return false;
      if (filter === "configure" && !isConfigureStep(entry.step)) return false;
      if (filter === "build" && !isBuildStep(entry.step)) return false;
      if (q && !entry.text.toLowerCase().includes(q) && !entry.step.toLowerCase().includes(q)) {
        return false;
      }
      return true;
    });
  }, [annotated, filter, query]);

  useEffect(() => {
    if (!follow || !viewportRef.current) return;
    viewportRef.current.scrollTop = viewportRef.current.scrollHeight;
  }, [follow, filtered.length]);

  const handleCopy = useCallback(async () => {
    const text = filtered
      .map(({ entry }) => `[${entry.timestamp}] ${entry.step.padEnd(10)} ${entry.text}`)
      .join("\n");
    if (!text) return;
    try {
      await navigator.clipboard.writeText(text);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1400);
    } catch {
      // Clipboard may be unavailable in restricted contexts; ignore silently.
    }
  }, [filtered]);

  const env = buildProgress
    ? ENV_META[normalizeBinaryProfile(buildProgress.environment)].label
    : "";
  const phase = buildProgress ? phaseLabel(buildProgress.step) : "";
  const key = buildProgress ? phaseKey(buildProgress.step) : "idle";
  const phaseTone =
    key === "complete"
      ? styles.pillOk
      : key === "error"
        ? styles.pillDanger
        : buildProgress
          ? styles.pillWarn
          : "";

  const isFiltered = filter !== "all" || query.trim().length > 0;

  return (
    <section className={styles.root}>
      <header className={`${styles.toolbar} industrial-panel-face`}>
        <div className={styles.toolbarRow}>
          <div className={styles.leftGroup}>
            <span className={styles.kicker}>
              <span className={styles.kickerIcon}><IconTerminal /></span>
              BUILD LOG
            </span>

            <div className={styles.pills}>
              {buildProgress ? (
                <>
                  <span className={`${styles.pill} ${phaseTone}`}>
                    {env} · {phase}
                  </span>
                  {buildProgress.buildId && (
                    <span className={styles.pill}>BUILD {buildProgress.buildId}</span>
                  )}
                </>
              ) : (
                <span className={styles.pill}>NO BUILD</span>
              )}

              <span className={styles.pill}>
                {isFiltered
                  ? `${filtered.length} / ${buildLog.length} LINES`
                  : `${buildLog.length} LINES`}
              </span>

              {counts.errors > 0 && (
                <button
                  type="button"
                  onClick={() => setFilter((f) => (f === "errors" ? "all" : "errors"))}
                  className={`${styles.pill} ${styles.pillBtn} ${styles.pillDanger}`}
                  title="Filter error lines"
                >
                  {counts.errors} {counts.errors === 1 ? "ERROR" : "ERRORS"}
                </button>
              )}

              {counts.warnings > 0 && (
                <button
                  type="button"
                  onClick={() => setFilter((f) => (f === "warnings" ? "all" : "warnings"))}
                  className={`${styles.pill} ${styles.pillBtn} ${styles.pillWarn}`}
                  title="Filter warning lines"
                >
                  {counts.warnings} {counts.warnings === 1 ? "WARN" : "WARNS"}
                </button>
              )}
            </div>
          </div>

          <div className={styles.controls}>
            <div className={styles.searchWrap}>
              <span className={styles.searchIcon}><IconSearch /></span>
              <input
                type="text"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder="Filter log…"
                aria-label="Filter build log"
                className={styles.searchInput}
              />
              {query && (
                <button
                  type="button"
                  onClick={() => setQuery("")}
                  className={styles.clearBtn}
                  aria-label="Clear search"
                >
                  ×
                </button>
              )}
            </div>

            <div className={styles.filterGroup} role="group" aria-label="Log filter">
              {(
                [
                  ["all", "ALL"],
                  ["errors", "ERR"],
                  ["warnings", "WARN"],
                  ["configure", "CFG"],
                  ["build", "BUILD"],
                ] as [LogFilter, string][]
              ).map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  onClick={() => setFilter(id)}
                  aria-pressed={filter === id}
                  className={`${styles.filterBtn} ${filter === id ? styles.filterBtnActive : ""}`}
                >
                  {label}
                </button>
              ))}
            </div>

            <button
              type="button"
              onClick={() => setFollow((prev) => !prev)}
              aria-pressed={follow}
              className={`${styles.actionBtn} ${follow ? styles.actionBtnActive : ""}`}
              title={follow ? "Following live output — click to stop" : "Auto-scroll to newest log lines"}
            >
              <IconFollow />
              <span>FOLLOW</span>
            </button>

            <button
              type="button"
              onClick={() => setWrap((prev) => !prev)}
              aria-pressed={wrap}
              className={`${styles.actionBtn} ${wrap ? styles.actionBtnActive : ""}`}
              title={wrap ? "Soft-wrapping long lines" : "Horizontal scroll for long lines"}
            >
              <IconWrap />
              <span>WRAP</span>
            </button>

            <button
              type="button"
              onClick={() => void handleCopy()}
              disabled={filtered.length === 0}
              className={`${styles.actionBtn} ${copied ? styles.actionBtnActive : ""}`}
              title={isFiltered ? "Copy filtered lines to clipboard" : "Copy full build log to clipboard"}
            >
              <IconCopy />
              <span>{copied ? "COPIED" : "COPY"}</span>
            </button>
          </div>
        </div>
      </header>

      {buildLog.length === 0 ? (
        <div className={styles.emptyState}>
          <span className={styles.emptyIcon}>
            <svg width="26" height="26" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
              <rect x="1.8" y="2.5" width="12.4" height="11" rx="1.6" />
              <path d="M4.5 6.2 7 8.4l-2.5 2.2M8.4 10.6h3.1" />
            </svg>
          </span>
          <p className={styles.emptyTitle}>
            {buildProgress ? "Waiting for build output…" : "No build log captured yet"}
          </p>
          <p className={styles.emptySub}>
            {buildProgress
              ? "Configure and compile lines stream here live as soon as the toolchain starts emitting output."
              : "Start a build from the BUILD tab — full CMake configure, NVCC compile, and validation output will be captured here."}
          </p>
        </div>
      ) : filtered.length === 0 ? (
        <div className={styles.emptyState}>
          <p className={styles.emptyTitle}>No matching lines</p>
          <p className={styles.emptySub}>
            None of the {buildLog.length} captured lines match the current filter.
          </p>
          <button
            type="button"
            onClick={() => {
              setQuery("");
              setFilter("all");
            }}
            className={`${styles.actionBtn} ${styles.actionBtnActive}`}
          >
            RESET FILTERS
          </button>
        </div>
      ) : (
        <div
          ref={viewportRef}
          className={`${styles.viewport} eink-scrollbar`}
          role="log"
          aria-live={follow ? "polite" : "off"}
        >
          {filtered.map(({ idx, entry, severity }) => {
            const rowClass =
              severity === "error"
                ? styles.lineError
                : severity === "warn"
                  ? styles.lineWarn
                  : severity === "milestone"
                    ? styles.lineMilestone
                    : "";
            const stepClass =
              severity === "error"
                ? styles.lineStepError
                : isBuildStep(entry.step)
                  ? styles.lineStepBuild
                  : "";
            return (
              <div key={idx} className={`${styles.line} ${rowClass}`}>
                <span className={styles.lineNum}>{idx}</span>
                <span className={styles.lineTime}>[{entry.timestamp}]</span>
                <span className={`${styles.lineStep} ${stepClass}`}>{entry.step}</span>
                <span className={`${styles.lineText} ${wrap ? styles.wrapOn : styles.wrapOff}`}>
                  {entry.text}
                </span>
              </div>
            );
          })}
        </div>
      )}
    </section>
  );
}
