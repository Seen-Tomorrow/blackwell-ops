// Live llama-server --help catalog search modal.
// Fetches fresh --help output on open, allows searching and adding params.

import React, { useState, useCallback, useEffect, useMemo, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { RawCatalogEntry } from "../lib/catalog";
import {
  isCatalogEntryAlreadyActive,
  searchCatalog,
  type CatalogIdentityParam,
} from "../lib/catalog";
import { CATALOG_BLOCKED_PARAM_KEYS } from "../lib/paramSurface";
import styles from "./ParamCatalogSearch.module.css";

interface ParamCatalogSearchProps {
  providerId: string;
  existingKeys: string[];
  /** Full identity for alias/flag/reorder match (preferred over existingKeys alone). */
  existingParams?: CatalogIdentityParam[];
  /**
   * Keys that must never be added (SYSTEM chrome, cockpit-owned, etc.).
   * Shown as SYSTEM / blocked rather than ADD.
   */
  blockedKeys?: string[];
  /** When true (editor unlocked), show unfiltered --help catalog. */
  editorUnlocked?: boolean;
  onAdd: (entry: RawCatalogEntry) => void;
  onClose: () => void;
}

function defaultBlockedKeys(): Set<string> {
  return new Set(CATALOG_BLOCKED_PARAM_KEYS);
}

export default function ParamCatalogSearch({
  providerId,
  existingKeys,
  existingParams,
  blockedKeys,
  editorUnlocked = false,
  onAdd,
  onClose,
}: ParamCatalogSearchProps) {
  const [entries, setEntries] = useState<RawCatalogEntry[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const inputRef = useRef<HTMLInputElement>(null);

  const identityParams = useMemo<CatalogIdentityParam[]>(() => {
    if (existingParams && existingParams.length > 0) return existingParams;
    return existingKeys.map((key) => ({ key }));
  }, [existingParams, existingKeys]);

  const blocked = useMemo(() => {
    const s = defaultBlockedKeys();
    for (const k of blockedKeys ?? []) s.add(k);
    return s;
  }, [blockedKeys]);

  useEffect(() => {
    setLoading(true);
    setError(null);
    invoke<RawCatalogEntry[]>("get_llama_catalog", {
      providerId,
      includeAll: editorUnlocked,
    })
      .then((data) => {
        setEntries(data);
        setLoading(false);
      })
      .catch((err) => {
        setError(typeof err === "string" ? err : String(err));
        setLoading(false);
      });
  }, [providerId, editorUnlocked]);

  useEffect(() => {
    if (!loading && inputRef.current) {
      inputRef.current.focus();
    }
  }, [loading]);

  useEffect(() => {
    const handler = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", handler);
    return () => window.removeEventListener("keydown", handler);
  }, [onClose]);

  const filtered = useMemo(() => searchCatalog(entries, query), [entries, query]);

  const entryStatus = useCallback(
    (entry: RawCatalogEntry): "active" | "system" | "free" => {
      if (blocked.has(entry.key) || blocked.has(entry.key.toLowerCase())) return "system";
      // Block alias hits against system/cockpit keys
      if (isCatalogEntryAlreadyActive(entry, [...blocked].map((key) => ({ key })))) {
        // only if that match is against blocked, not all existing — check blocked identity
        for (const k of blocked) {
          if (isCatalogEntryAlreadyActive(entry, [{ key: k }])) return "system";
        }
      }
      if (isCatalogEntryAlreadyActive(entry, identityParams)) return "active";
      return "free";
    },
    [blocked, identityParams],
  );

  const handleAdd = useCallback(
    (entry: RawCatalogEntry) => {
      if (entryStatus(entry) !== "free") return;
      onAdd(entry);
    },
    [onAdd, entryStatus],
  );

  return (
    <div
      className={styles.backdrop}
      onClick={onClose}
    >
      <div
        className={styles.modal}
        onClick={(e) => e.stopPropagation()}
      >
        <div className={styles.bar}>
          <div className={styles.headLeft}>
            <h2 className={styles.title}>PARAMETER CATALOG</h2>
            <span className={styles.count}>
              {loading ? "LOADING..." : `${entries.length} params`}
            </span>
            {!loading && (
              <span className={`${styles.badge}${editorUnlocked ? ` ${styles.badgeUnfiltered}` : ""}`}>
                {editorUnlocked
                  ? "UNFILTERED list — be reasonable with what you add!"
                  : "FILTERED"}
              </span>
            )}
          </div>
          <button
            onClick={onClose}
            className={styles.closeBtn}
          >
            ✕
          </button>
        </div>

        <div className={styles.barSearch}>
          <input
            ref={inputRef}
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Search by flag, label, description..."
            className={styles.input}
          />
        </div>

        <div className={`${styles.results} eink-scrollbar`}>
          {loading && (
            <div className={styles.stateLoading}>
              RUNNING {providerId.toUpperCase()} --help...
            </div>
          )}

          {error && (
            <div className={styles.stateError}>
              <div>
                <div className={styles.stateErrorTitle}>CATALOG PARSE FAILED</div>
                <div className={styles.stateErrorSub}>{error}</div>
              </div>
            </div>
          )}

          {!loading && !error && filtered.length === 0 && (
            <div className={styles.stateEmpty}>
              {query ? "NO MATCHES" : "NO PARAMETERS AVAILABLE"}
            </div>
          )}

          {!loading && !error && filtered.map((entry, idx) => {
            const status = entryStatus(entry);
            const rowKey = entry.key ? `${entry.key}-${entry.flag}-${idx}` : `catalog-row-${idx}`;
            const defaultText =
              entry.default_display?.trim() ||
              (entry.default_value !== undefined && entry.default_value !== null && String(entry.default_value).trim() !== ""
                ? String(entry.default_value)
                : null);
            return (
              <div
                key={rowKey}
                className={`${styles.card}${status !== "free" ? ` ${styles.cardDimmed}` : ""}`}
              >
                <div className={styles.cardTop}>
                  <span className={styles.cardLabel}>
                    {entry.label}
                  </span>
                  <div className={styles.spacer} />
                  {status === "active" ? (
                    <span className={`value-chip-active ${styles.chipActive}`}>
                      ACTIVE
                    </span>
                  ) : status === "system" ? (
                    <span
                      className={styles.chipSystem}
                      title="SYSTEM / cockpit chrome — not addable"
                    >
                      SYSTEM
                    </span>
                  ) : (
                    <button
                      type="button"
                      onClick={() => handleAdd(entry)}
                      className={`value-chip-active ${styles.btnAdd}`}
                    >
                      ADD
                    </button>
                  )}
                </div>

                <div className={styles.cardMeta}>
                  <span className={styles.flag}>
                    {entry.flag}
                    {entry.short && (
                      <span className={styles.shortFlag}>{entry.short}</span>
                    )}
                    {entry.alternates && entry.alternates.length > 0 && (
                      <span className={styles.altFlags}>
                        {entry.alternates.join(" ")}
                      </span>
                    )}
                  </span>

                  {defaultText && (
                    <span className={styles.defPill}>
                      default: {defaultText}
                    </span>
                  )}

                  {entry.env_var && (
                    <span className={styles.envPill}>
                      {entry.env_var}
                    </span>
                  )}
                </div>

                {entry.description && (
                  <div className={styles.cardDesc}>
                    {entry.description}
                  </div>
                )}
              </div>
            );
          })}
        </div>

        <div className={styles.barFooter}>
          <span className={styles.footerMeta}>
            {filtered.length} of {entries.length} shown
          </span>
          <span className={styles.footerHint}>
            ESC to close
          </span>
        </div>
      </div>
    </div>
  );
}
