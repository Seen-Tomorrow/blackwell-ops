import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type { StackEntry } from "../lib/types";
import {
  buildExternalClientPreset,
  EXTERNAL_CLIENT_IDS,
  type ExternalClientId,
} from "../lib/externalClientPresets";
import styles from "./ConnectClientPresets.module.css";

interface ConnectClientPresetsProps {
  /** Live engines (RUNNING or LOADING with an assigned port). */
  engines: StackEntry[];
  /** Optional pre-selected slot index. */
  initialSlotIdx?: number | null;
  /** Compact mode when embedded inside an existing dialog. */
  compact?: boolean;
}

const CLIENT_LABELS: Record<ExternalClientId, string> = {
  codex: "Codex",
  "claude-code": "Claude Code",
  cline: "Cline",
  "roo-code": "Roo Code",
  opencode: "OpenCode",
  "open-webui": "Open WebUI",
  continue: "Continue",
};

export function ConnectClientPresets({
  engines,
  initialSlotIdx = null,
  compact = false,
}: ConnectClientPresetsProps) {
  const usable = useMemo(
    () => engines.filter((e) => e.port > 0 && (e.status === "RUNNING" || e.status === "LOADING")),
    [engines],
  );
  const [client, setClient] = useState<ExternalClientId>("codex");
  const [slotIdx, setSlotIdx] = useState<number>(() => {
    if (initialSlotIdx != null && usable.some((e) => e.idx === initialSlotIdx)) {
      return initialSlotIdx;
    }
    return usable[0]?.idx ?? -1;
  });
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const timerRef = useRef<number | null>(null);

  useEffect(() => {
    if (initialSlotIdx != null && usable.some((e) => e.idx === initialSlotIdx)) {
      setSlotIdx(initialSlotIdx);
      return;
    }
    if (!usable.some((e) => e.idx === slotIdx)) {
      setSlotIdx(usable[0]?.idx ?? -1);
    }
  }, [usable, initialSlotIdx, slotIdx]);

  useEffect(
    () => () => {
      if (timerRef.current != null) window.clearTimeout(timerRef.current);
    },
    [],
  );

  const copyText = useCallback((key: string, text: string) => {
    void navigator.clipboard?.writeText(text).catch(() => {});
    setCopiedKey(key);
    if (timerRef.current != null) window.clearTimeout(timerRef.current);
    timerRef.current = window.setTimeout(() => setCopiedKey(null), 1600);
  }, []);

  const activeEngine = usable.find((e) => e.idx === slotIdx) ?? usable[0] ?? null;
  const preset = useMemo(() => {
    if (!activeEngine) return null;
    return buildExternalClientPreset(client, {
      port: activeEngine.port,
      modelId: activeEngine.alias || activeEngine.model_name || `engine-${activeEngine.idx + 1}`,
      nCtx: activeEngine.n_ctx,
    });
  }, [activeEngine, client]);

  if (!activeEngine || !preset) {
    return (
      <p className={styles.empty}>
        Start an engine first to generate ready-to-paste client configs.
      </p>
    );
  }

  const baseUrl = `http://127.0.0.1:${activeEngine.port}/v1`;
  const modelId = activeEngine.alias || activeEngine.model_name || `engine-${activeEngine.idx + 1}`;

  return (
    <div className={styles.root} data-connect-client-presets>
      {!compact && (
        <div className={styles.header}>
          <span className={styles.kicker}>1-CLICK CLIENT PRESETS</span>
          {usable.length > 1 && (
            <div className={styles.slotRow} role="group" aria-label="Target engine slot">
              {usable.map((eng) => {
                const label = eng.alias || eng.model_name || `SLOT ${eng.idx + 1}`;
                const active = eng.idx === activeEngine.idx;
                return (
                  <button
                    key={eng.idx}
                    type="button"
                    className={`${styles.pill}${active ? ` ${styles.pillActive}` : ""}`}
                    onClick={() => setSlotIdx(eng.idx)}
                  >
                    {label} :{eng.port}
                  </button>
                );
              })}
            </div>
          )}
        </div>
      )}

      {compact && usable.length > 1 && (
        <div className={styles.slotRow} role="group" aria-label="Target engine slot">
          <span className={styles.kicker}>SLOT</span>
          {usable.map((eng) => {
            const label = eng.alias || eng.model_name || `SLOT ${eng.idx + 1}`;
            const active = eng.idx === activeEngine.idx;
            return (
              <button
                key={eng.idx}
                type="button"
                className={`${styles.pill}${active ? ` ${styles.pillActive}` : ""}`}
                onClick={() => setSlotIdx(eng.idx)}
              >
                {label} :{eng.port}
              </button>
            );
          })}
        </div>
      )}

      <div className={styles.pills} role="tablist" aria-label="External AI client">
        {EXTERNAL_CLIENT_IDS.map((id) => {
          const active = id === client;
          return (
            <button
              key={id}
              type="button"
              role="tab"
              aria-selected={active}
              className={`${styles.pill}${active ? ` ${styles.pillActive}` : ""}`}
              onClick={() => setClient(id)}
            >
              {CLIENT_LABELS[id]}
            </button>
          );
        })}
      </div>

      <div className={styles.metaBar}>
        <span className={styles.hint} title={preset.targetHint}>
          {preset.targetHint}
        </span>
        <div className={styles.actions}>
          <button
            type="button"
            className={styles.actionBtn}
            onClick={() => copyText("url", baseUrl)}
          >
            {copiedKey === "url" ? "COPIED" : "URL"}
          </button>
          <button
            type="button"
            className={styles.actionBtn}
            onClick={() => copyText("model", modelId)}
          >
            {copiedKey === "model" ? "COPIED" : "MODEL"}
          </button>
          <button
            type="button"
            className={`${styles.actionBtn} ${styles.actionBtnPrimary}`}
            onClick={() => copyText(`preset-${client}`, preset.snippet)}
          >
            {copiedKey === `preset-${client}` ? "COPIED" : `COPY ${preset.label}`}
          </button>
        </div>
      </div>

      <pre className={`${styles.code} eink-scrollbar`}>
        <code>{preset.snippet}</code>
      </pre>
    </div>
  );
}

interface ConnectClientModalProps {
  open: boolean;
  engines: StackEntry[];
  initialSlotIdx?: number | null;
  onClose: () => void;
}

export function ConnectClientModal({
  open,
  engines,
  initialSlotIdx = null,
  onClose,
}: ConnectClientModalProps) {
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, onClose]);

  if (!open) return null;

  return createPortal(
    <div
      className={styles.modalBackdrop}
      role="dialog"
      aria-modal="true"
      aria-label="Connect external AI client"
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className={styles.modalCard}>
        <div className={styles.modalHead}>
          <span className={styles.modalTitle}>CONNECT EXTERNAL CLIENT</span>
          <button type="button" className={styles.actionBtn} onClick={onClose}>
            CLOSE
          </button>
        </div>
        <ConnectClientPresets engines={engines} initialSlotIdx={initialSlotIdx} />
      </div>
    </div>,
    document.body,
  );
}
