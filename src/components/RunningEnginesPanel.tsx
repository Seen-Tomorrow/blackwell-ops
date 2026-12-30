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
      <span className={styles.gpuBadge} title={title}>
        GPU?
      </span>
    );
  }

  const nodes: ReactNode[] = [];
  indices.forEach((id, i) => {
    if (i > 0) {
      if (split !== "none") {
        nodes.push(
          <span key={`link-${i}`} className={styles.gpuLink} aria-hidden>
            ⇄{split}⇄
          </span>,
        );
      }
    }
    nodes.push(
      <span key={`gpu-${id}-${i}`} className={styles.gpuBadge}>
        {gpuTag(id, short)}
      </span>,
    );
  });

  return (
    <span
      className={`${styles.gpuBadges}${compact ? ` ${styles.gpuBadgesCompact}` : ""}`}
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
      <div className={styles.railWrap}>
        <p className={styles.railLabel}>
          Running · {instances.length}
        </p>
        <div className={styles.railList}>
          {instances.map((item) => {
            const isThisSelected = selectedSlotIdx === item.entry.idx;
            const role = abCompare ? null : aliasRole(item.entry.alias);
            const roleClass =
              role === "brain"
                ? ` ${styles.harnessBrain}`
                : role === "worker"
                  ? ` ${styles.harnessWorker}`
                  : "";
            return (
              <div
                key={`slot-${item.entry.idx}`}
                className={`${styles.railChip}${
                  isThisSelected ? ` ${styles.railChipSelected}` : ""
                }${secondarySlotIdx === item.entry.idx ? ` ${styles.railChipSecondary}` : ""}${roleClass}`}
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
                  className={styles.railChipBtn}
                >
                  {role && (
                    <span
                      className={`${styles.roleChip} ${role === "brain" ? styles.roleChipBrain : styles.roleChipWorker}`}
                    >
                      {role === "brain" ? "1·B" : "2·W"}
                    </span>
                  )}
                  <span className={styles.railPort}>
                    :{item.entry.port}
                  </span>
                  {aliasRole(item.entry.alias) ? null : (
                    <span className={styles.railAlias} title={item.entry.alias}>
                      {item.entry.alias}
                    </span>
                  )}
                  <span
                    className={styles.railSource}
                    title={runtimeEngineSourceLabel(item.entry)}
                  >
                    {runtimeEngineSourceLabel(item.entry)}
                  </span>
                  <GpuTopoBadges
                    gpuField={item.entry.gpu}
                    splitMode={item.entry.splitMode}
                    compact
                  />
                  <span className={styles.railModel} title={item.modelName}>
                    {item.modelName}
                  </span>
                </button>
                {onHotSwap && item.entry.status === "RUNNING" && (
                  <button
                    type="button"
                    className={`${styles.hsTriggerBtn}${
                      isHotSwapStale?.(item.entry) ? ` ${styles.hsTriggerBtnHint}` : ""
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
    <div className={styles.divider}>
      <div className={`${styles.scroll} eink-scrollbar`}>
      <div
        className={`${styles.grid}${perRow === 3 ? ` ${styles.gridThree}` : ""}`}
        data-engines-per-row={perRow === 3 ? 3 : 2}
      >
        {instances.map(item => {
          const isThisSelected = selectedSlotIdx === item.entry.idx;
          const sourceLabel = runtimeEngineSourceLabel(item.entry);
          const role = abCompare ? null : aliasRole(item.entry.alias);
          const roleClass =
            role === "brain"
              ? ` ${styles.harnessBrain}`
              : role === "worker"
                ? ` ${styles.harnessWorker}`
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
              className={`${styles.card}${
                isThisSelected ? ` ${styles.cardSelected}` : ""
              }${secondarySlotIdx === item.entry.idx ? ` ${styles.cardSecondary}` : ""}${roleClass}`}
            >
              {/* Row 1: fixed-width alias → model names align across cards */}
              <div className={styles.cardRow}>
                {role && (
                  <span
                    className={`${styles.roleChip} ${role === "worker" ? styles.roleChipWorker : styles.roleChipBrain}`}
                  >
                    {role === "worker" ? "WORKER" : "BRAIN"}
                  </span>
                )}
                {aliasRole(item.entry.alias) ? null : (
                  <span
                    className={styles.alias}
                    title={item.entry.alias}
                  >
                    {item.entry.alias}
                  </span>
                )}
                <span
                  className={styles.model}
                  title={item.modelName}
                >
                  {item.modelName}
                </span>
                {item.quant && (
                  <span className={styles.quantBadge}>
                    {item.quant}
                  </span>
                )}
                {item.vramUsedGb != null && (
                  <span className={styles.vram}>
                    {item.vramUsedGb.toFixed(1)} GB
                  </span>
                )}
                <span className={styles.port}>
                  :{item.entry.port}
                </span>
                {onHotSwap && item.entry.status === "RUNNING" && (
                  <button
                    type="button"
                    className={`${styles.hsTriggerBtn}${
                      isHotSwapStale?.(item.entry) ? ` ${styles.hsTriggerBtnHint}` : ""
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
              <div className={styles.cardMeta}>
                <GpuTopoBadges
                  gpuField={item.entry.gpu}
                  splitMode={item.entry.splitMode}
                />
                <span
                  className={styles.profileLabel}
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
