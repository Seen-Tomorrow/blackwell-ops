/**
 * Recovery panel shown for an incomplete model missing exactly 1 shard when compatible
 * local Engram/PLE tables exist on disk. Lets a user who skipped the bundled Engram shard
 * in full attach an existing table via `--ple` without re-downloading.
 */

import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { dispatchAppEvent, EVENTS } from "../lib/events";
import type { CompanionCandidate, CompanionReport } from "../lib/types";
import styles from "./IncompleteEngramAttach.module.css";

interface IncompleteEngramAttachProps {
  modelPath: string;
}

function sourceLabel(source: string): string {
  if (source === "folder") return "SAME DIR";
  if (source === "extras") return "EXTRAS";
  if (source === "library") return "LIBRARY";
  return source.toUpperCase();
}

export default function IncompleteEngramAttach({ modelPath }: IncompleteEngramAttachProps) {
  const [candidates, setCandidates] = useState<CompanionCandidate[]>([]);
  const [busyPath, setBusyPath] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setCandidates([]);
    setError(null);
    setBusyPath(null);
    void invoke<CompanionReport>("resolve_companions", { modelPath })
      .then((report) => {
        if (!cancelled) {
          setCandidates(report.engram.candidates);
        }
      })
      .catch(() => {
        if (!cancelled) setCandidates([]);
      });
    return () => {
      cancelled = true;
    };
  }, [modelPath]);

  if (candidates.length === 0) return null;

  const handleAttach = async (candidate: CompanionCandidate) => {
    setBusyPath(candidate.path);
    setError(null);
    try {
      await invoke("set_companion_pin", {
        modelPath,
        role: "engram",
        path: candidate.path,
      });
      dispatchAppEvent(EVENTS.companionsChanged, { modelPath });
      dispatchAppEvent(EVENTS.modelPathsChanged);
    } catch (e) {
      setError(typeof e === "string" ? e : "Could not attach Engram table");
      setBusyPath(null);
    }
  };

  return (
    <section className={styles.card} aria-label="Attach Engram table">
      <div className={styles.head}>
        <span className={`${styles.title} font-mono`}>ATTACH ENGRAM TABLE (--PLE)</span>
        <span className={`${styles.count} font-mono`}>
          {candidates.length} COMPATIBLE ON DISK
        </span>
      </div>
      <p className={`${styles.note} font-mono`}>
        Missing 1 shard — attach an existing Engram/PLE table to complete this set without
        re-downloading.
      </p>
      <div className={styles.rows}>
        {candidates.map((candidate) => (
          <div
            key={candidate.path}
            className={styles.row}
            title={
              candidate.reason
                ? `${candidate.path}\n${candidate.reason}`
                : candidate.path
            }
          >
            <span className={`${styles.precision} font-mono`}>
              {candidate.precision || "PLE"}
            </span>
            <span className={`${styles.size} font-mono`}>{candidate.size_str}</span>
            <span className={`${styles.name} font-mono`}>{candidate.label}</span>
            <span className={`${styles.source} font-mono`}>
              {sourceLabel(candidate.source)}
            </span>
            <button
              type="button"
              className={`${styles.attachBtn} font-mono`}
              disabled={busyPath !== null}
              onClick={() => void handleAttach(candidate)}
            >
              {busyPath === candidate.path ? "ATTACHING…" : "ATTACH"}
            </button>
          </div>
        ))}
      </div>
      {error && <div className={`${styles.error} font-mono`}>{error}</div>}
    </section>
  );
}
