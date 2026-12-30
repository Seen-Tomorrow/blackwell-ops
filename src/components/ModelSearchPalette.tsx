import { useEffect, useMemo, useRef, useState } from "react";
import type { ModelEntry } from "../lib/types";
import ModelCard from "./ModelCard";
import styles from "./ModelSearchPalette.module.css";

const PALETTE_LIMIT = 5;

interface ModelSearchPaletteProps {
  open: boolean;
  models: ModelEntry[];
  search: string;
  onSearchChange: (q: string) => void;
  selectedPath?: string | null;
  onSelect: (model: ModelEntry) => void;
  onClose: () => void;
  /** Expand full left catalog list and close palette. */
  onOpenFullCatalog?: () => void;
}

/**
 * Floating model picker — does not expand the full catalog split.
 * `/` opens; arrows move; Enter commits; Esc closes; Ctrl+Shift+F → full catalog.
 */
export default function ModelSearchPalette({
  open,
  models,
  search,
  onSearchChange,
  selectedPath,
  onSelect,
  onClose,
  onOpenFullCatalog,
}: ModelSearchPaletteProps) {
  const inputRef = useRef<HTMLInputElement>(null);
  const [highlight, setHighlight] = useState(0);

  const hits = useMemo(() => models.slice(0, PALETTE_LIMIT), [models]);

  useEffect(() => {
    if (!open) return;
    setHighlight(0);
    const t = window.setTimeout(() => inputRef.current?.focus(), 0);
    return () => window.clearTimeout(t);
  }, [open]);

  useEffect(() => {
    setHighlight(0);
  }, [search]);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        onClose();
        return;
      }
      if ((e.key === "f" || e.key === "F") && (e.ctrlKey || e.metaKey) && e.shiftKey) {
        e.preventDefault();
        e.stopPropagation();
        onOpenFullCatalog?.();
        return;
      }
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setHighlight((h) => Math.min(h + 1, Math.max(0, hits.length - 1)));
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        setHighlight((h) => Math.max(h - 1, 0));
        return;
      }
      if (e.key === "Enter" && !e.ctrlKey && !e.shiftKey && !e.altKey) {
        const m = hits[highlight];
        if (m) {
          e.preventDefault();
          e.stopPropagation();
          onSelect(m);
        }
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [open, hits, highlight, onClose, onSelect, onOpenFullCatalog]);

  if (!open) return null;

  return (
    <div
      className={styles.root}
      role="dialog"
      aria-label="Search models"
    >
      <button
        type="button"
        className={styles.backdrop}
        aria-label="Close model search"
        onClick={onClose}
      />
      <div className={styles.panel}>
        <div className={styles.header}>
          <input
            ref={inputRef}
            type="text"
            value={search}
            onChange={(e) => onSearchChange(e.target.value.replace(/\//g, ""))}
            onKeyDown={(e) => {
              // `/` focuses/opens search — never insert into the query
              if (e.key === "/" && !e.ctrlKey && !e.metaKey && !e.altKey) {
                e.preventDefault();
              }
            }}
            placeholder="▶  SEARCH MODELS…"
            className={`theme-input ${styles.input}`}
            autoComplete="off"
            spellCheck={false}
          />
          <span className={styles.legend}>
            ↑↓ · ↵ · Esc
          </span>
        </div>
        <div className={styles.list}>
          {hits.length === 0 ? (
            <p className={styles.empty}>
              {search.trim() ? "NO MATCHING MODELS" : "NO MODELS IN CATALOG"}
            </p>
          ) : (
            hits.map((model, i) => {
              const isFocus = i === highlight;
              const isEngineCurrent = !!selectedPath && selectedPath === model.path;
              return (
                <div
                  key={model.path}
                  className={`${styles.item}${isFocus ? ` ${styles.itemFocus}` : ""}`}
                  data-palette-index={i}
                >
                  {/* Keyboard focus only drives ModelCard selection chrome — not last engine model */}
                  <ModelCard
                    variant="card"
                    model={model}
                    isSelected={isFocus}
                    onSelect={(m) => onSelect(m)}
                  />
                  {isEngineCurrent && !isFocus && (
                    <p className={styles.current}>
                      CURRENT ENGINE
                    </p>
                  )}
                  {isEngineCurrent && isFocus && (
                    <p className={`${styles.current} ${styles.currentFocus}`}>
                      CURRENT · ↑↓ to move · ↵ select
                    </p>
                  )}
                </div>
              );
            })
          )}
        </div>
        <div className={styles.footer}>
          <p className={styles.footerText}>
            {models.length > PALETTE_LIMIT
              ? `Showing ${hits.length} of ${models.length}`
              : `${hits.length} model${hits.length === 1 ? "" : "s"}`}
          </p>
          {onOpenFullCatalog && (
            <button
              type="button"
              onClick={onOpenFullCatalog}
              className={`value-chip ${styles.fullBtn}`}
              title="Open full model catalog (Ctrl+Shift+F)"
            >
              FULL CATALOG ↗
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
