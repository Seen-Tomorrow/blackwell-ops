import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import type { ModelEntry, StackEntry } from "../lib/types";
import styles from "./RunningEnginesPanel.module.css";
import { DEFAULT_BINARY_PROFILE, ENV_META, type Env } from "../lib/foundry_constants";
import { aliasRole } from "../lib/harnessBinding";
import { EVENTS } from "../lib/events";
import { loadCatalogEndpointsAbCompare } from "../lib/storage";

function runtimeProfileLabel(binaryProfile?: string): string {
  const key = (binaryProfile || DEFAULT_BINARY_PROFILE).toLowerCase() as Env;
  return ENV_META[key]?.label ?? key.toUpperCase();
}

function runtimeProviderLabel(entry: StackEntry): string {
  const name = (entry.provider_name || entry.provider_type || "").trim();
  return name;
}

/** e.g. "GGML master | BLACKWELL" — provider + runtime profile for mixed stacks */
function runtimeEngineSourceLabel(entry: StackEntry): string {
  const profile = runtimeProfileLabel(entry.binaryProfile);
  const provider = runtimeProviderLabel(entry);
  return provider ? `${provider} | ${profile}` : profile;
}

function runtimeSplitMode(splitMode?: string): string {
  const raw = String(splitMode ?? "none").trim().toLowerCase();
  return raw.length > 0 ? raw : "none";
}

function parseGpuIndices(gpuField: string): string[] {
  return String(gpuField ?? "")
    .split(",")
    .map((g) => g.trim().replace(/^GPU-/i, ""))
    .filter((g) => g.length > 0);
}

/** ≤8: GPU0 · >8: G0 (fits dense multi-GPU). */
function gpuTag(id: string, short: boolean): string {
  return short ? `G${id}` : `GPU${id}`;
}

function runtimeGpuTitle(gpuField: string, splitMode?: string): string {
  const indices = parseGpuIndices(gpuField);
  const split = runtimeSplitMode(splitMode);
  const list = indices.length > 0 ? indices.map((id) => `GPU${id}`).join(", ") : "—";
  return split !== "none" ? `${list} · split ${split}` : list;
}

/**
 * Individual GPU badges; active split sits between chips with bidirectional arrows.
 * e.g. [GPU0] ⇄layer⇄ [GPU1] ⇄layer⇄ [GPU2]
 */
function GpuTopoBadges({
  gpuField,
  splitMode,
  compact = false,
}: {
  gpuField: string;
  splitMode?: string;
  /** Rail chips — slightly tighter. */
  compact?: boolean;
}) {
  const indices = parseGpuIndices(gpuField);
  const short = indices.length > 8;
  const split = runtimeSplitMode(splitMode);
  const title = runtimeGpuTitle(gpuField, splitMode);

  if (indices.length === 0) {
    return (
      <span className="running-engine-gpu-badge" title={title}>
        GPU?
      </span>
    );
  }

  const nodes: ReactNode[] = [];
  indices.forEach((id, i) => {
    if (i > 0) {
      if (split !== "none") {
        nodes.push(
          <span key={`link-${i}`} className="running-engine-gpu-link" aria-hidden>
            ⇄{split}⇄
          </span>,
        );
      }
    }
    nodes.push(
      <span key={`gpu-${id}-${i}`} className="running-engine-gpu-badge">
        {gpuTag(id, short)}
      </span>,
    );
  });

  return (
    <span
      className={`running-engine-gpu-badges${compact ? " running-engine-gpu-badges--compact" : ""}`}
      title={title}
    >
      {nodes}
    </span>
  );
}

interface RunningEnginesPanelProps {
  stack: StackEntry[];
  models: ModelEntry[];
  selectedSlotIdx: number | null;
  onSelectEngine: (slotIdx: number) => void;
  /** Dual fusion secondary pane pin. */
  secondarySlotIdx?: number | null;
  onPinSecondary?: (slotIdx: number) => void;
  /** Same-port hot-swap: panel model/config + optional parallel. */
  onHotSwap?: (entry: StackEntry) => void;
  /** True when panel model/CTX/parallel differs from this live seat — HS hint animation. */
  isHotSwapStale?: (entry: StackEntry) => boolean;
  /** Compact vertical chips for launch rail. */
  variant?: "default" | "rail";
  /** Below-display cards per row (2 | 3). Ignored for rail. */
  perRow?: 2 | 3;
}

export default function RunningEnginesPanel({
  stack,
  models,
  selectedSlotIdx,
  onSelectEngine,
  secondarySlotIdx = null,
  onPinSecondary,
  onHotSwap,
  isHotSwapStale,
  variant = "default",
  perRow = 2,
}: RunningEnginesPanelProps) {
  const [hsConfirm, setHsConfirm] = useState<{
    entry: StackEntry;
    top: number;
    right: number;
  } | null>(null);
  const hsPopRef = useRef<HTMLDivElement>(null);
  const [abCompare, setAbCompare] = useState<boolean>(() => loadCatalogEndpointsAbCompare());

  useEffect(() => {
    const sync = (e: Event) => {
      const detail = (e as CustomEvent<{ on?: boolean }>).detail;
      setAbCompare(typeof detail?.on === "boolean" ? detail.on : loadCatalogEndpointsAbCompare());
    };
    window.addEventListener(EVENTS.catalogEndpointsAbCompareChanged, sync);
    return () => window.removeEventListener(EVENTS.catalogEndpointsAbCompareChanged, sync);
  }, []);

  useEffect(() => {
    if (!hsConfirm) return;
    const onPointerDown = (e: MouseEvent) => {
      if (hsPopRef.current?.contains(e.target as Node)) return;
      setHsConfirm(null);
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setHsConfirm(null);
    };
    const onDismiss = () => setHsConfirm(null);
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    window.addEventListener("scroll", onDismiss, true);
    window.addEventListener("resize", onDismiss);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("scroll", onDismiss, true);
      window.removeEventListener("resize", onDismiss);
    };
  }, [hsConfirm]);

  const openHsConfirm = (entry: StackEntry, btn: HTMLButtonElement) => {
    if (hsConfirm?.entry.idx === entry.idx) {
      setHsConfirm(null);
      return;
    }
    const r = btn.getBoundingClientRect();
    setHsConfirm({
      entry,
      top: Math.min(window.innerHeight - 40, r.bottom + 4),
      right: Math.max(8, window.innerWidth - r.right),
    });
  };

  const hsPopoverNode =
    hsConfirm && onHotSwap
      ? createPortal(
          <div
            ref={hsPopRef}
            className={`${styles.hsPopover} font-mono`}
            style={{ top: `${hsConfirm.top}px`, right: `${hsConfirm.right}px` }}
            role="dialog"
            aria-label={`Confirm hot-swap for ${hsConfirm.entry.alias}`}
            onClick={(e) => e.stopPropagation()}
          >
            <span className={styles.hsLabel}>HotSwap {hsConfirm.entry.alias}?</span>
            <span className={styles.hsActions}>
              <button
                type="button"
                className={`${styles.hsBtn} ${styles.hsBtnYes} font-mono`}
                onClick={() => {
                  const target = hsConfirm.entry;
                  setHsConfirm(null);
                  onHotSwap(target);
                }}
              >
                YES
              </button>
              <button
                type="button"
                className={`${styles.hsBtn} font-mono`}
                onClick={() => setHsConfirm(null)}
              >
                NO
              </button>
            </span>
          </div>,
          document.body,
        )
      : null;

  const instances = useMemo(() => {
    const result: { entry: StackEntry; modelName: string; quant: string; sizeStr: string; vramUsedGb?: number }[] = [];
    for (const s of stack) {
      if (s.status !== "RUNNING" && s.status !== "LOADING") continue;
      const model = models.find(m => m.path === s.model_path);
      result.push({
        entry: s,
        modelName: model?.name || s.model_name || "",
        quant: model?.quant || "",
        sizeStr: model?.size_str || "",
        vramUsedGb: s.vram_mib ? s.vram_mib / 1024 : undefined,
      });
    }
    return result;
  }, [stack, models]);

  if (instances.length === 0) return null;

  const onEngineActivate = (slotIdx: number, _port: number) => {
    onSelectEngine(slotIdx);
  };


  if (variant === "rail") {
    return (
      <div className="launch-rail-engines shrink-0">
        <p className="launch-rail-engines__label type-micro font-mono uppercase tracking-wider eng-rail-label px-0.5 mb-1">
          Running · {instances.length}
        </p>
        <div className="launch-rail-engines__list flex flex-col gap-1">
          {instances.map((item) => {
            const isThisSelected = selectedSlotIdx === item.entry.idx;
            const role = abCompare ? null : aliasRole(item.entry.alias);
            const roleClass =
              role === "brain"
                ? " harness-engine--brain"
                : role === "worker"
                  ? " harness-engine--worker"
                  : "";
            return (
              <div
                key={`slot-${item.entry.idx}`}
                className={`launch-rail-engine-chip w-full rounded-sm px-2 py-1 border flex items-center gap-1 min-w-0 transition-colors ${
                  isThisSelected ? "launch-rail-engine-chip--selected" : ""
                }${secondarySlotIdx === item.entry.idx ? " launch-rail-engine-chip--secondary" : ""}${roleClass}`}
                data-engine-port={item.entry.port}
                data-engine-slot={item.entry.idx}
              >
                <button
                  type="button"
                  onClick={(e) => {
                    if ((e.altKey || e.shiftKey) && onPinSecondary) {
                      e.preventDefault();
                      onPinSecondary(item.entry.idx);
                      return;
                    }
                    onEngineActivate(item.entry.idx, item.entry.port);
                  }}
                  onContextMenu={(e) => {
                    if (!onPinSecondary) return;
                    e.preventDefault();
                    onPinSecondary(item.entry.idx);
                  }}
                  title={onPinSecondary ? "Click primary · Alt/Shift/right-click pin dual B" : undefined}
                  className="flex items-center gap-1.5 min-w-0 flex-1 text-left bg-transparent border-0 p-0 cursor-pointer"
                >
                  {role && (
                    <span
                      className={`harness-engine-role-chip harness-engine-role-chip--${role} shrink-0`}
                    >
                      {role === "brain" ? "1·B" : "2·W"}
                    </span>
                  )}
                  <span className="type-tiny font-mono eng-rail-port shrink-0 tabular-nums">
                    :{item.entry.port}
                  </span>
                  {aliasRole(item.entry.alias) ? null : (
                    <span className="type-tiny font-mono eng-rail-alias shrink-0 truncate max-w-[3.5rem]" title={item.entry.alias}>
                      {item.entry.alias}
                    </span>
                  )}
                  <span
                    className="type-hairline font-mono eng-rail-source shrink-0 truncate max-w-[5.5rem] uppercase tracking-wide"
                    title={runtimeEngineSourceLabel(item.entry)}
                  >
                    {runtimeEngineSourceLabel(item.entry)}
                  </span>
                  <GpuTopoBadges
                    gpuField={item.entry.gpu}
                    splitMode={item.entry.splitMode}
                    compact
                  />
                  <span className="type-micro font-mono eng-rail-model truncate flex-1 min-w-0" title={item.modelName}>
                    {item.modelName}
                  </span>
                </button>
                {onHotSwap && item.entry.status === "RUNNING" && (
                  <button
                    type="button"
                    className={`running-engine-hs-btn shrink-0 font-mono${
                      isHotSwapStale?.(item.entry) ? " running-engine-hs-btn--hint" : ""
                    }`}
                    title={
                      isHotSwapStale?.(item.entry)
                        ? "Panel config differs from this engine — hot-swap to apply (same port)"
                        : "Hot-swap: stop this engine and launch panel model/config on the same port"
                    }
                    onClick={(e) => {
                      e.stopPropagation();
                      openHsConfirm(item.entry, e.currentTarget);
                    }}
                  >
                    HS
                  </button>
                )}
              </div>
            );
          })}
        </div>
        {hsPopoverNode}
      </div>
    );
  }

  return (
    <div className="eng-engines-divider">
      <div className="running-engines-scroll px-3 pt-1.5 pb-2 eink-scrollbar">
      <div
        className={`grid gap-1 ${perRow === 3 ? "grid-cols-3" : "grid-cols-2"}`}
        data-engines-per-row={perRow === 3 ? 3 : 2}
      >
        {instances.map(item => {
          const isThisSelected = selectedSlotIdx === item.entry.idx;
          const isNvfp = item.quant.toLowerCase().includes("nvfp");
          const sourceLabel = runtimeEngineSourceLabel(item.entry);
          const role = abCompare ? null : aliasRole(item.entry.alias);
          const roleClass =
            role === "brain"
              ? " harness-engine--brain"
              : role === "worker"
                ? " harness-engine--worker"
                : "";
          return (
            <div
              key={`slot-${item.entry.idx}`}
              onClick={(e) => {
                if ((e.altKey || e.shiftKey) && onPinSecondary) {
                  e.preventDefault();
                  onPinSecondary(item.entry.idx);
                  return;
                }
                onEngineActivate(item.entry.idx, item.entry.port);
              }}
              onContextMenu={(e) => {
                if (!onPinSecondary) return;
                e.preventDefault();
                onPinSecondary(item.entry.idx);
              }}
              title={onPinSecondary ? "Click primary · Alt/Shift/right-click pin dual B" : undefined}
              data-engine-port={item.entry.port}
              data-engine-slot={item.entry.idx}
              className={`cursor-pointer rounded-sm px-2.5 py-1.5 border flex flex-col gap-0.5 min-w-0 running-engine-card engine-panel-enter ${
                isThisSelected
                  ? "running-engine-card-selected"
                  : ""
              }${secondarySlotIdx === item.entry.idx ? " running-engine-card-secondary" : ""}${roleClass}`}
            >
              {/* Row 1: fixed-width alias → model names align across cards */}
              <div className="flex items-center gap-2 min-w-0 w-full">
                {role && (
                  <span
                    className={`harness-engine-role-chip harness-engine-role-chip--${role} shrink-0`}
                  >
                    {role === "worker" ? "WORKER" : "BRAIN"}
                  </span>
                )}
                {aliasRole(item.entry.alias) ? null : (
                  <span
                    className="running-engine-alias font-mono type-label eng-engine-alias shrink-0 truncate"
                    title={item.entry.alias}
                  >
                    {item.entry.alias}
                  </span>
                )}
                <span
                  className={`type-body font-mono truncate flex-1 min-w-0 ${isThisSelected ? "eng-engine-model--selected" : "eng-engine-model"}`}
                  title={item.modelName}
                >
                  {item.modelName}
                </span>
                {item.quant && (
                  <span className={`type-micro font-mono px-1 py-0.5 rounded-sm shrink-0 ${isNvfp
                    ? "eng-quant-badge--nvfp"
                    : "eng-quant-badge"}`}>
                    {item.quant}
                  </span>
                )}
                {item.vramUsedGb != null && (
                  <span className="type-tiny font-mono eng-engine-vram shrink-0">
                    {item.vramUsedGb.toFixed(1)} GB
                  </span>
                )}
                <span className="running-engine-port font-mono shrink-0">
                  :{item.entry.port}
                </span>
                {onHotSwap && item.entry.status === "RUNNING" && (
                  <button
                    type="button"
                    className={`running-engine-hs-btn shrink-0 font-mono${
                      isHotSwapStale?.(item.entry) ? " running-engine-hs-btn--hint" : ""
                    }`}
                    title={
                      isHotSwapStale?.(item.entry)
                        ? "Panel config differs from this engine — hot-swap to apply (same port)"
                        : "Hot-swap: panel model/config on same port (keeps alias)"
                    }
                    onClick={(e) => {
                      e.stopPropagation();
                      openHsConfirm(item.entry, e.currentTarget);
                    }}
                  >
                    HS
                  </button>
                )}
              </div>
              {/*
                Row 2: per-GPU badges (+ split links); provider|profile hugs right.
              */}
              <div className="running-engine-card__meta flex items-center gap-1.5 min-w-0 w-full">
                <GpuTopoBadges
                  gpuField={item.entry.gpu}
                  splitMode={item.entry.splitMode}
                />
                <span
                  className="running-engine-profile-label font-mono uppercase tracking-wider shrink-0 whitespace-nowrap ml-auto"
                  title={sourceLabel}
                >
                  {sourceLabel}
                  {item.entry.parallel != null && item.entry.parallel > 0
                    ? ` · ×${item.entry.parallel}`
                    : ""}
                </span>
              </div>
            </div>
          );
        })}
      </div>
      </div>
      {hsPopoverNode}
    </div>
  );
}
