import { memo, useEffect, useState } from "react";
import type { ModelEntry, ModelMetadata, CatalogUpdateEntry, DownloadTask } from "../lib/types";
import { BAKED_MTP_BADGE, draftRoleBadge, draftRoleFromModel, hasBakedMtp, isAttachmentModel, isExternalDraftOnly } from "../lib/specDraft";
import { revealPathInExplorer } from "../lib/utils";
import { dispatchNavigateModelHub } from "../lib/events";
import { ENDPOINT_ROLE_LABEL, type EndpointRole } from "../lib/catalogQuickAccess";
import styles from "./ModelCard.module.css";

const CARD_DATE_FMT = new Intl.DateTimeFormat("en-US", {
  month: "short",
  day: "numeric",
  year: "2-digit",
});

/**
 * Compact param-count formatting with T/B/M suffix.
 * Keeps 1 decimal for values < 10 (e.g. 8.4B), rounds above (e.g. 284B).
 */
function fmtParamCount(val: number, suffix: string): string {
  const s = suffix.toUpperCase();
  if (s === "T") return `${val}T`;
  if (s === "M") return `${val}M`;
  return val >= 10 ? `${Math.round(val)}B` : `${val.toFixed(1)}B`;
}

/** Parse "284.33 B", "122.11 B", "20.91 B" → { val, suffix } or null. */
function parseParamCount(raw: string | undefined | null): { val: number; suffix: string } | null {
  if (!raw) return null;
  const m = raw.trim().match(/^([\d.]+)\s*([TMB])$/i);
  if (!m) return null;
  const val = parseFloat(m[1]);
  if (isNaN(val)) return null;
  return { val, suffix: m[2].toUpperCase() };
}

/**
 * Extract the ACTIVE param count from a size label string.
 * Handles "230B.A10B" (total.active), "122B-A10B" (dash), "256x8.4B" (experts x active).
 * Returns null if the label carries no active-params info (e.g. plain "20B").
 */
function parseActiveFromLabel(label: string): { val: number; suffix: string } | null {
  if (!label) return null;
  // TOTAL.Active / TOTAL-Active → active is after the A marker
  const taMatch = label.match(/^[\d.]+[TMB][.-]A([\d.]+)([TMB])$/i);
  if (taMatch) {
    const val = parseFloat(taMatch[1]);
    if (!isNaN(val)) return { val, suffix: taMatch[2].toUpperCase() };
  }
  // NxActive (256x8.4B) → active is the second component. The expert count is NOT a
  // param total — never derive total from it (256 × 8.4B ≠ total).
  const xMatch = label.match(/^(\d+)x([\d.]+)([TMB])$/i);
  if (xMatch) {
    const val = parseFloat(xMatch[2]);
    if (!isNaN(val)) return { val, suffix: xMatch[3].toUpperCase() };
  }
  return null;
}

/**
 * Resolve the TOTAL / ACTIVE param display for a scanned model.
 *
 * Sources (in order of authority):
 *   - total_params_str  → summed from the header's tensor table (e.g. "284.33 B")
 *   - modelTypeLabel    → `general.size_label` verbatim: "230B.A10B" | "122B-A10B" | "20B"
 *
 * The "NxX" format means "N experts, X active params". It does NOT mean X params per
 * expert, so multiplying N × X to get a total is wrong (it produced bogus 2.2T for
 * DeepSeek V4 Flash). Total must come from total_params_str; if absent we show the
 * active count alone rather than fabricating a total.
 */
function resolveParamsDisplay(meta: ModelMetadata): { paramsNum: string; archBadge: string } {
  const isMoE = meta.n_expert_used > 0;

  const label = meta.modelTypeLabel || "";

  const active = parseActiveFromLabel(label);
  // Authoritative total from print_info "model params".
  let total = parseParamCount(meta.total_params_str);
  // Fallback: leading number of TOTAL.Active / plain label (NOT the expert count of NxX).
  if (!total && label && !/^\d+x/i.test(label)) {
    const lead = label.match(/^([\d.]+)([TMB])/i);
    if (lead) total = { val: parseFloat(lead[1]), suffix: lead[2].toUpperCase() };
  }

  let paramsNum = "";
  if (total && active) {
    paramsNum = `${fmtParamCount(total.val, total.suffix)} / ${fmtParamCount(active.val, active.suffix)}`;
  } else if (total) {
    paramsNum = fmtParamCount(total.val, total.suffix);
  } else if (active) {
    paramsNum = `${fmtParamCount(active.val, active.suffix)} active`;
  }

  return { paramsNum, archBadge: isMoE ? "MOE" : "DENSE" };
}

interface ModelCardProps {
  model: ModelEntry;
  isSelected: boolean;
  onSelect: (model: ModelEntry) => void;
  variant?: "row" | "card";
  hfUpdateKind?: "header" | "full" | "current" | null;
  hfUpdateBusy?: boolean;
  onApplyHfUpdate?: (modelPath: string) => void;
  pinned?: boolean;
  onTogglePin?: (model: ModelEntry) => void;
  endpointRole?: EndpointRole | null;
  /** Transient result of the most recent update check — renders a fading bubble. */
  checkVerdict?: CatalogUpdateEntry | null;
  /** Click-to-dismiss the verdict-only bubble (UP TO DATE / NOT PAIRED). */
  onBubbleDismiss?: (modelPath: string) => void;
  /** Per-card Hub check — replaces the old catalog-wide CHECK UPDATE chip. */
  onCheckUpdate?: (modelPath: string) => void;
  /** This card's check is running (spinner). */
  checkBusy?: boolean;
  /** Another card's check is running — keep the action disabled, no spinner. */
  checkDisabled?: boolean;
  /** Manually pair an unpaired model with an HF owner/repo ID. */
  onPairHfRepo?: (modelPath: string, repoId: string) => Promise<void>;
  /** Live active download/Xet update for this model (renders mini progress widget). */
  activeDownload?: DownloadTask | null;
}

const ModelCard = memo(function ModelCard({
  model,
  isSelected,
  onSelect,
  variant = "row",
  hfUpdateKind = null,
  hfUpdateBusy = false,
  onApplyHfUpdate,
  pinned = false,
  onTogglePin,
  endpointRole = null,
  checkVerdict = null,
  onBubbleDismiss,
  onCheckUpdate,
  checkBusy = false,
  checkDisabled = false,
  onPairHfRepo,
  activeDownload = null,
}: ModelCardProps) {
  const hasMetadata = !!model.metadata;
  const draftRole = draftRoleFromModel(model);
  // An attachment is not a draft head, even when it sits next to a draft-GGUF folder: the
  // role chip (MMPROJ / ENGRAM / LORA) already names it.
  const draftBadge = isAttachmentModel(model)
    ? null
    : draftRoleBadge(draftRole, model) ?? (hasBakedMtp(model) ? BAKED_MTP_BADGE : null);
  const isDraftOnly = isExternalDraftOnly(model);
  // Attachment rows (Engram table, projector, adapter) come from the EXTRAS view.
  // They are read-only: no launch, no SCAN, and the card says what the file is.
  const attachmentKind = isAttachmentModel(model) ? (model.fileRole ?? "") : "";
  const attachmentRole =
    attachmentKind === "ple"
      ? "ENGRAM"
      : attachmentKind === "mmproj"
        ? "MMPROJ"
        : attachmentKind === "adapter"
          ? "LORA"
          : attachmentKind.toUpperCase();
  const isBlockedMain = isDraftOnly || attachmentKind.length > 0;

  const isShardNoiseQuant = (label: string) => /^\d{3,}$/.test(label.trim());
  let quantBadge: string | null = null;
  const headerQuant = model.metadata?.file_type_str?.trim() ?? "";
  const catalogQuant = model.quant?.trim() ?? "";
  const resolvedQuant =
    headerQuant && !isShardNoiseQuant(headerQuant)
      ? headerQuant
      : catalogQuant && catalogQuant !== "GGUF" && !isShardNoiseQuant(catalogQuant)
        ? catalogQuant
        : "";
  if (resolvedQuant) {
    quantBadge = resolvedQuant.toUpperCase();
  }

  let paramsNum = "";
  let archBadge = "";
  if (hasMetadata) {
    const resolved = resolveParamsDisplay(model.metadata);
    paramsNum = resolved.paramsNum;
    archBadge = resolved.archBadge;
  }

  // Vision: capability comes from the model (header/HF tags), presence comes from a
  // projector on disk. Projectors may live in the extras store, so "no mmproj beside
  // this file" no longer means "not a vision model".
  const visionCapable = model.visionCapable === true || model.vision;
  const visionProjector = model.vision
    ? `${model.mmproj ?? "mmproj"}${model.mmproj_size_mib ? ` (${Math.round(model.mmproj_size_mib)} MiB)` : ""}`
    : null;
  const visionTitle = visionProjector
    ? `Vision-capable — projector on disk: ${visionProjector}`
    : "Vision-capable — no projector paired yet (add an mmproj to an extras folder)";

  const dateLabel = model.metadata?.file_created
    ? CARD_DATE_FMT.format(model.metadata.file_created * 1000)
    : "--";

  // Update-check verdict for this card: UP TO DATE / NOT PAIRED / HEADER / FULL.
  // Persistent until applied or dismissed — a verdict that vanishes after 6 s cannot be
  // re-read, which made the check feel like it had done nothing.
  const [pairInput, setPairInput] = useState(model.hfModelId || "");
  const [pairBusy, setPairBusy] = useState(false);
  const [pairError, setPairError] = useState<string | null>(null);

  useEffect(() => {
    if (checkVerdict?.noRemote) {
      setPairInput(model.hfModelId || "");
      setPairError(null);
    }
  }, [checkVerdict?.noRemote, model.hfModelId]);

  const submitPair = async () => {
    const trimmed = pairInput.trim();
    if (!trimmed || !onPairHfRepo || pairBusy) return;
    setPairBusy(true);
    setPairError(null);
    try {
      await onPairHfRepo(model.path, trimmed);
    } catch (err) {
      setPairError(err instanceof Error ? err.message : String(err));
    } finally {
      setPairBusy(false);
    }
  };

  const checkBubble = (() => {
    if (!checkVerdict) return null;
    if (checkVerdict.kind === "full") {
      return { text: "UPDATE · FULL", variant: "full" as const, icon: "▲", actionable: true, btnLabel: hfUpdateBusy ? "QUEUING…" : "DOWNLOAD" };
    }
    if (checkVerdict.kind === "header") {
      return { text: "UPDATE · XET", variant: "header" as const, icon: "◆", actionable: true, btnLabel: hfUpdateBusy ? "UPDATING…" : "UPDATE" };
    }
    // kind === "current"
    if (checkVerdict.noRemote) {
      return { text: "NOT PAIRED", variant: "none" as const, icon: "∅", actionable: false, btnLabel: "" };
    }
    return { text: "UP TO DATE", variant: "current" as const, icon: "✓", actionable: false, btnLabel: "" };
  })();


  const HATCH_CLASS: Record<string, string> = {
    draft: styles.hatchDraft,
    ple: styles.hatchPle,
    mmproj: styles.hatchMmproj,
    adapter: styles.hatchAdapter,
  };
  const BUBBLE_VARIANT_CLASS = {
    current: styles.bubbleCurrent,
    header: styles.bubbleHeader,
    full: styles.bubbleFull,
    none: styles.bubbleNone,
  };
  const TRAY_VARIANT_CLASS = {
    header: styles.trayHeader,
    full: styles.trayFull,
    current: "",
    none: "",
  };

  return (
    <div
      onClick={() => onSelect(model)}
      className={`${styles.root} ${variant === "card" ? styles.card : styles.row}${
        isDraftOnly ? ` ${styles.draft}` : ""
      }${isSelected ? ` ${styles.selected}` : ""}`}
      title={
        isBlockedMain
          ? attachmentRole
            ? `Attachment file (${attachmentRole}) — cannot launch as a main model`
            : "Draft model — cannot launch as main (use as speculative draft)"
          : undefined
      }
    >
      {activeDownload ? (
        (() => {
          const pct =
            activeDownload.totalBytes > 0
              ? Math.max(0, Math.min(100, (activeDownload.downloadedBytes / activeDownload.totalBytes) * 100))
              : 0;
          const fmtGb = (b: number) =>
            b >= 1_073_741_824 ? `${(b / 1_073_741_824).toFixed(1)} GB` : `${Math.round(b / 1_048_576)} MB`;
          const speed =
            activeDownload.status === "downloading" && activeDownload.speedBps > 0
              ? activeDownload.speedBps >= 1_048_576
                ? `${(activeDownload.speedBps / 1_048_576).toFixed(1)} MB/s`
                : `${Math.round(activeDownload.speedBps / 1024)} KB/s`
              : activeDownload.status.toUpperCase();
          const shardHint = activeDownload.statusMessage || activeDownload.fileName;
          return (
            <div
              className={`${styles.tray} ${styles.trayProgress}`}
              role="status"
              aria-live="polite"
              onClick={(e) => e.stopPropagation()}
            >
              <div className={styles.trayRow}>
                <span className={styles.trayLabel} title={shardHint}>
                  {shardHint}
                </span>
                <span className={styles.trayMeta}>
                  {activeDownload.totalBytes > 0
                    ? `${fmtGb(activeDownload.downloadedBytes)} / ${fmtGb(activeDownload.totalBytes)}`
                    : ""}
                  {speed ? ` · ${speed}` : ""}
                </span>
                <span className={styles.trayPct}>{Math.round(pct)}%</span>
              </div>
              <div className={styles.trayRow}>
                <span
                  className={styles.trayTrack}
                  role="progressbar"
                  aria-valuemin={0}
                  aria-valuemax={100}
                  aria-valuenow={Math.round(pct)}
                >
                  <span
                    className={`${styles.trayFill}${
                      activeDownload.status === "paused" ? ` ${styles.trayFillPaused}` : ""
                    }`}
                    style={{ width: `${pct}%` }}
                  />
                </span>
                <button
                  type="button"
                  className={styles.bubbleBtn}
                  onClick={(e) => {
                    e.stopPropagation();
                    dispatchNavigateModelHub();
                  }}
                  title="Open Download Manager"
                >
                  QUEUE ↗
                </button>
              </div>
            </div>
          );
        })()
      ) : checkVerdict?.noRemote && onPairHfRepo ? (
        <div
          className={`${styles.tray} ${styles.trayPair}`}
          role="dialog"
          aria-label="Pair model with Hugging Face repository"
          onClick={(e) => e.stopPropagation()}
        >
          <div className={styles.trayRow}>
            <input
              type="text"
              className={styles.bubbleInput}
              value={pairInput}
              placeholder="owner/repo-GGUF"
              autoFocus
              disabled={pairBusy}
              onChange={(e) => {
                setPairInput(e.target.value);
                if (pairError) setPairError(null);
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault();
                  void submitPair();
                } else if (e.key === "Escape") {
                  e.preventDefault();
                  onBubbleDismiss?.(model.path);
                }
              }}
            />
            <button
              type="button"
              className={styles.bubbleBtn}
              onClick={() => void submitPair()}
              disabled={pairBusy || !pairInput.trim()}
            >
              {pairBusy ? "…" : "PAIR"}
            </button>
            <button
              type="button"
              className={styles.bubbleDismiss}
              onClick={() => onBubbleDismiss?.(model.path)}
              aria-label="Dismiss"
              title="Dismiss"
            >
              ✕
            </button>
          </div>
          <div className={styles.trayRow}>
            {pairError ? (
              <span className={styles.bubbleErr} title={pairError}>
                {pairError}
              </span>
            ) : (
              <span className={styles.trayHint}>
                Not paired — enter Hugging Face owner/repo ID
              </span>
            )}
          </div>
        </div>
      ) : checkBubble && checkBubble.actionable ? (
        <div
          className={`${styles.tray}${TRAY_VARIANT_CLASS[checkBubble.variant] ? ` ${TRAY_VARIANT_CLASS[checkBubble.variant]}` : ""}`}
          role="status"
          aria-live="polite"
          onClick={(e) => e.stopPropagation()}
        >
          <div className={styles.trayRow}>
            <span className={styles.bubbleIcon} aria-hidden>{checkBubble.icon}</span>
            <span className={styles.trayTitle}>{checkBubble.text}</span>
          </div>
          <div className={`${styles.trayRow} ${styles.trayRowSplit}`}>
            {checkVerdict?.reason && (
              <span className={`${styles.trayMeta} ${styles.trayMetaGrow}`} title={checkVerdict.reason}>
                {checkVerdict.reason}
              </span>
            )}
            <span className={styles.trayActions}>
              {onApplyHfUpdate && (
                <button
                  type="button"
                  className={styles.bubbleBtn}
                  onClick={(e) => {
                    e.stopPropagation();
                    onApplyHfUpdate(model.path);
                  }}
                  disabled={hfUpdateBusy}
                >
                  {checkBubble.btnLabel}
                </button>
              )}
              <button
                type="button"
                className={styles.bubbleDismiss}
                onClick={() => onBubbleDismiss?.(model.path)}
                aria-label="Dismiss"
                title="Dismiss"
              >
                ✕
              </button>
            </span>
          </div>
        </div>
      ) : checkBubble && (
        <div
          className={`${styles.bubble} ${BUBBLE_VARIANT_CLASS[checkBubble.variant]}`}
          role="status"
          aria-live="polite"
          title={checkVerdict?.reason || undefined}
          onClick={(e) => {
            e.stopPropagation();
            onBubbleDismiss?.(model.path);
          }}
        >
          <span className={styles.bubbleIcon} aria-hidden>{checkBubble.icon}</span>
          {checkBubble.text}
        </div>
      )}
      {isBlockedMain && (
        <div className={`${styles.hatch} ${HATCH_CLASS[attachmentKind || "draft"] ?? ""}`} aria-hidden="true" />
      )}
      {/* Name row: the name leads; endpoint role + star ride on the right. */}
      <div
        className={styles.head}
        title={`${model.sourcePathLabel ? `${model.sourcePathLabel} — ` : ""}${model.path}\nDouble-click to open in Explorer`}
        onDoubleClick={(e) => {
          e.preventDefault();
          e.stopPropagation();
          void revealPathInExplorer(model.path);
        }}
      >
        <span className={styles.name}>
          {model.name}
        </span>
        {endpointRole && (
          <span
            className={`${styles.endpoint}${endpointRole === "worker" ? ` ${styles.endpointWorker}` : ""}`}
            title={`In the active endpoint set: ${ENDPOINT_ROLE_LABEL[endpointRole]}`}
          >
            {ENDPOINT_ROLE_LABEL[endpointRole]}
          </span>
        )}
        {onTogglePin && (
          <button
            type="button"
            onClick={(e) => {
              e.stopPropagation();
              onTogglePin(model);
            }}
            className={`${styles.pin} ${pinned ? styles.pinOn : styles.pinOff}`}
            title={pinned ? "Unpin from catalog quick strip" : "Pin to catalog quick strip"}
            aria-label={pinned ? "Unpin model" : "Pin model"}
            aria-pressed={pinned}
          >
            {pinned ? "\u2605" : "\u2606"}
          </button>
        )}
      </div>

      {/* One meta line: author · params · arch · draft. Quant stays in the foot. */}
      <div className={styles.sub}>
        {model.author && <span className={styles.author}>{model.author}</span>}
        {paramsNum && <span className={styles.params}>{paramsNum}</span>}
        {archBadge && (
          <span className={styles.inkchip}>
            {archBadge}
          </span>
        )}
        {attachmentRole.length > 0 && (
          <span className={styles.inkchip}>
            {attachmentRole}
          </span>
        )}
        {draftBadge && !isDraftOnly && (
          <span className={styles.inkchip}>
            {draftBadge}
          </span>
        )}
        {visionCapable && (
          <span
            className={styles.vision}
            title={visionTitle}
          >
            VISION
          </span>
        )}
      </div>

      {/* Foot: size · date, then per-model actions + quant on the right. */}
      <div className={styles.footer}>
        <div className={styles.meta}>
          <span className={styles.size}>{model.size_str}</span>
          <span className={styles.date}>{dateLabel}</span>
        </div>
        <div className={styles.badges}>
          {onCheckUpdate && (
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation();
                onCheckUpdate(model.path);
              }}
              disabled={checkBusy || checkDisabled}
              className={`${styles.checkBtn}${checkBusy ? ` ${styles.checkBusy}` : ""}`}
              title={checkBusy ? "Checking Hugging Face…" : "Check this model against Hugging Face"}
              aria-label={`Check ${model.name} for updates`}
            >
              <span className={styles.checkGlyph} aria-hidden>{"\u21bb"}</span>
            </button>
          )}
          {hfUpdateKind === "header" && (
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation();
                onApplyHfUpdate?.(model.path);
              }}
              disabled={hfUpdateBusy}
              className={`${styles.hfChip} ${styles.hfHeader}`}
              title="Xet chunk-level delta update — downloads only changed chunks"
            >
              {hfUpdateBusy ? "UPDATING…" : "XET"}
            </button>
          )}
          {hfUpdateKind === "full" && (
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation();
                onApplyHfUpdate?.(model.path);
              }}
              disabled={hfUpdateBusy}
              className={`${styles.hfChip} ${styles.hfFull}`}
              title="Weights changed — full re-download (confirmation required)"
            >
              {hfUpdateBusy ? "QUEUING…" : "FULL"}
            </button>
          )}
          {draftBadge && isDraftOnly && (
            <span className={styles.draftBadge}>
              {draftBadge}
            </span>
          )}
          {quantBadge && (
            <span className={styles.quantBadge}>
              {quantBadge}
            </span>
          )}
        </div>
      </div>
    </div>
  );
});

export default ModelCard;