import { useRef, useEffect, useMemo, useState, useCallback } from "react";
import { createPortal } from "react-dom";
import type { CatalogDraftFilter } from "../lib/specDraft";
import type { CatalogUpdateEntry, DownloadTask, EngineConfig, ExtraFileEntry, HfModelInfo, ModelEntry, ModelPathScan, ProviderConfig, StackEntry } from "../lib/types";
import { invoke } from "@tauri-apps/api/core";
import EngineConfigPanel from "./EngineConfigPanel";
import ModelCard from "./ModelCard";
import ModelSearchPalette from "./ModelSearchPalette";
import CatalogQuickStrip from "./CatalogQuickStrip";

import { useModelCatalog, type SortField } from "../hooks/useModelCatalog";
import { useDownloadTasks } from "../hooks/useDownloadTasks";
import type { ModelScanPatch } from "../lib/libraryJobs";
import type { SetupGuideState } from "../hooks/useSetupGuide";
import { useCatalogSplitResize } from "../hooks/useCatalogSplitResize";
import { useWorkspaceLayout } from "../hooks/useWorkspaceLayout";
import { useGpuFitTelemetry } from "../context/TelemetryContext";
import { dispatchNavigateConfig } from "../lib/events";
import { LeftWingControls, RightWingControls } from "./WorkspaceWingControls";
import styles from "./ModelCatalog.module.css";


interface ModelCatalogProps {
  models: import("../lib/types").ModelEntry[];
  /** Attachment GGUFs (PLE/Engram tables, projectors) from extras roots. */
  extras?: ExtraFileEntry[];
  onLaunch: (config: EngineConfig) => Promise<import("../lib/types").StackEntry>;
  error: string | null;
  onReload: () => void;
  providers?: ProviderConfig[];
  committedVramMib: number;

  scanningPath: string | null;
  setScanningPath: (p: string | null) => void;
  batchScanState: { active: boolean; scanned: number; failed: number; total: number };
  setBatchScanState: React.Dispatch<React.SetStateAction<{ active: boolean; scanned: number; failed: number; total: number }>>;
  stack: StackEntry[];
  setupGuide: SetupGuideState;
  /** Publish each probed model immediately (App owns the catalog array). */
  onModelScanned?: (path: string, patch: ModelScanPatch) => void;
  /** Per-configured-path scan diagnostics — powers the empty-state explanation.
   *  `null` = report not received yet. */
  pathScans?: ModelPathScan[] | null;
  catalogHfUpdates?: CatalogUpdateEntry[];
  catalogUpdatesBusy?: boolean;
  /** Check the selected model only — one repo tree, no library sweep. */
  onCheckModelUpdate?: (path: string) => void;
  catalogCheckVerdicts?: Record<string, CatalogUpdateEntry>;
  onDismissCheckVerdict?: (path: string) => void;
  onPairModelHfRepo?: (path: string, repoId: string) => Promise<void>;
  /** False when hidden under keepOpsAlive — pauses 40 Hz fusion updates while kept mounted. */
  visible?: boolean;
}

/** Sort chips — no NAME (search covers free-text); keep one row when rail is narrow. */
const CATALOG_SORT_FIELDS = ["author", "size_str", "date"] as const satisfies readonly SortField[];
/** TYPE groups companions by role, so it only makes sense on the EXTRAS list. */
const CATALOG_SORT_FIELDS_EXTRAS = [
  "type",
  ...CATALOG_SORT_FIELDS,
] as const satisfies readonly SortField[];
const sortLabels: Record<string, string> = {
  author: "AUTHOR",
  size_str: "SIZE",
  date: "DATE",
  type: "TYPE",
};


const DRAFT_FILTER_CYCLE: CatalogDraftFilter[] = ["main", "extras", "all", "incomplete"];

const draftFilterLabels: Record<CatalogDraftFilter, string> = {
  main: "MAIN",
  extras: "EXTRAS",
  all: "ALL",
  incomplete: "INCOMPLETE",
};

export default function ModelCatalog(props: ModelCatalogProps) {
  const { models, extras = [], onLaunch, error, onReload, providers: externalProviders, committedVramMib, scanningPath, setScanningPath, batchScanState, setBatchScanState, stack, setupGuide, onModelScanned, catalogHfUpdates, catalogUpdatesBusy, onCheckModelUpdate, catalogCheckVerdicts, onDismissCheckVerdict, onPairModelHfRepo, pathScans, visible = true } = props;
  const [updatesOnly, setUpdatesOnly] = useState(false);
  const [fullConfirm, setFullConfirm] = useState<CatalogUpdateEntry | null>(null);
  const [updateBusyPath, setUpdateBusyPath] = useState<string | null>(null);
  const [checkingPath, setCheckingPath] = useState<string | null>(null);
  const liveDownloads = useDownloadTasks();

  const activeDownloadForModel = useMemo(() => {
    const norm = (p: string) => p.replace(/\\/g, "/").toLowerCase();
    const shardKey = (p: string): string | null => {
      const m = p.match(/^(.*)-\d{4,5}-of-\d{4,5}\.gguf$/);
      return m ? m[1] : null;
    };
    const rank = (s: string) =>
      s === "downloading" ? 0 : s === "scanning" ? 1 : s === "paused" ? 2 : s === "queued" ? 3 : 9;
    const better = (a: DownloadTask | undefined, b: DownloadTask) => {
      if (!a) return b;
      const diff = rank(b.status) - rank(a.status);
      if (diff !== 0) return diff < 0 ? b : a;
      return b.id > a.id ? b : a;
    };
    const byExact = new Map<string, DownloadTask>();
    const byShard = new Map<string, DownloadTask>();
    for (const d of liveDownloads) {
      if (
        d.status !== "downloading"
        && d.status !== "scanning"
        && d.status !== "paused"
        && d.status !== "queued"
      ) {
        continue;
      }
      if (!d.destPath) continue;
      const dest = norm(d.destPath);
      byExact.set(dest, better(byExact.get(dest), d));
      const sk = shardKey(dest);
      if (sk) {
        byShard.set(sk, better(byShard.get(sk), d));
      }
    }
    if (byExact.size === 0) return (_modelPath: string): DownloadTask | null => null;
    return (modelPath: string): DownloadTask | null => {
      const target = norm(modelPath);
      const exact = byExact.get(target);
      const sk = shardKey(target);
      const shard = sk ? byShard.get(sk) : undefined;
      if (exact && shard) return better(exact, shard);
      return exact ?? shard ?? null;
    };
  }, [liveDownloads]);

  const handleCardBubbleDismiss = useCallback(
    (modelPath: string) => {
      onDismissCheckVerdict?.(modelPath);
    },
    [onDismissCheckVerdict],
  );

  const handleCardCheckUpdate = useCallback(
    (modelPath: string) => {
      if (!onCheckModelUpdate) return;
      setCheckingPath(modelPath);
      void Promise.resolve(onCheckModelUpdate(modelPath)).finally(() => {
        setCheckingPath((cur) => (cur === modelPath ? null : cur));
      });
    },
    [onCheckModelUpdate],
  );

  const updateByPath = useMemo(() => {
    const map = new Map<string, CatalogUpdateEntry>();
    for (const row of catalogHfUpdates ?? []) {
      if (row.hasUpdate) map.set(row.path, row);
    }
    return map;
  }, [catalogHfUpdates]);
  // Coarse slice on purpose: the catalog stays mounted while an engine runs and renders
  // hundreds of cards — it must not re-render at the HW monitor's 4-10 Hz sample rate.
  const { gpus, systemInfo } = useGpuFitTelemetry();
  const [editMode, setEditMode] = useState(false);
  const [deleteConfirmOpen, setDeleteConfirmOpen] = useState(false);
  const [renameOpen, setRenameOpen] = useState(false);
  const [renameValue, setRenameValue] = useState("");
  const [fileEditBusy, setFileEditBusy] = useState(false);
  const [fileEditError, setFileEditError] = useState<string | null>(null);

  const catalog = useModelCatalog({
    models, extras, stack, providers: externalProviders, gpus, scanningPath, setScanningPath, batchScanState, setBatchScanState, onModelScanned, onReload,
  });

  const {
    containerRef: splitContainerRef,
    catalogWidth,
    catalogCollapsed,
    isDragging,
    startDrag,
    resetWidth,
    toggleCatalogCollapsed,
    expandCatalog,
  } = useCatalogSplitResize();

  const workspaceLayout = useWorkspaceLayout();
  const [headerLeftSlot, setHeaderLeftSlot] = useState<HTMLElement | null>(null);
  const [headerRightSlot, setHeaderRightSlot] = useState<HTMLElement | null>(null);
  const catalogSearchInputRef = useRef<HTMLInputElement>(null);
  /** Floating search palette — only when full list is closed. */
  const [searchPaletteOpen, setSearchPaletteOpen] = useState(false);

  useEffect(() => {
    setHeaderLeftSlot(document.getElementById("app-header-ops-left"));
    setHeaderRightSlot(document.getElementById("app-header-ops-right"));
  }, []);

  // Keyboard shortcuts for symmetric wing toggles: Ctrl+B (left) and Ctrl+Shift+B (right).
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (!e.ctrlKey || e.altKey || e.metaKey) return;
      if (e.key.toLowerCase() !== "b") return;
      e.preventDefault();
      if (e.shiftKey) workspaceLayout.toggleRightRailCollapsed();
      else toggleCatalogCollapsed();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [toggleCatalogCollapsed, workspaceLayout]);

  /** Portable CUDA runtime required for llama-server GGUF probe (backend hard gate). */
  const scanBlockedByToolchain = !setupGuide.runtimeReady;

  const applyFullUpdate = useCallback(async (row: CatalogUpdateEntry) => {
    setUpdateBusyPath(row.path);
    try {
      const info = await invoke<HfModelInfo>("get_hf_model_info", { modelId: row.hfModelId });
      const file = info.gguf_files.find(
        (f) => f.type === row.quant && (f.role ?? "quant") === "quant",
      );
      if (!file) throw new Error(`Quant ${row.quant} not on Hub`);
      const slash = row.hfModelId.indexOf("/");
      const hfAuthor = slash > 0 ? row.hfModelId.slice(0, slash) : info.author || "unknown";
      await invoke<string[]>("start_quant_download", {
        hfModelId: row.hfModelId,
        hfAuthor,
        quantType: file.type,
        ggufFile: file,
      });
      onDismissCheckVerdict?.(row.path);
      setFullConfirm(null);
    } catch (e) {
      console.error("Full update failed:", e);
    } finally {
      setUpdateBusyPath(null);
    }
  }, [onDismissCheckVerdict]);

  const applyXetUpdate = useCallback(async (row: CatalogUpdateEntry) => {
    setUpdateBusyPath(row.path);
    try {
      const report = await invoke<{ status: string }>("xet_update_model_file", {
        localPath: row.path,
        remoteUrl: row.remoteUrl ?? "",
        expectedSha256: null,
      });
      if (report.status === "fallback_full") {
        await applyFullUpdate(row);
        return;
      }
      if (onCheckModelUpdate) {
        void onCheckModelUpdate(row.path);
      } else {
        onDismissCheckVerdict?.(row.path);
      }
    } catch (e) {
      console.error("Xet delta update failed:", e);
    } finally {
      setUpdateBusyPath(null);
    }
  }, [applyFullUpdate, onCheckModelUpdate, onDismissCheckVerdict]);

  const handleCardApplyHfUpdate = useCallback(
    (modelPath: string) => {
      const row = catalogCheckVerdicts?.[modelPath] ?? updateByPath.get(modelPath);
      if (!row) return;
      if (row.kind === "full") setFullConfirm(row);
      else void applyXetUpdate(row);
    },
    [catalogCheckVerdicts, updateByPath, applyXetUpdate],
  );

  const { search, setSearch, draftFilter, setCatalogDraftFilter, catalogSelectedModel, panelActiveModel, handleSelect, handleSelectBySlot, selectedSlotIdx, sortField, sortDirection, handleSort,
    catalogModels: catalogModelsRaw, runningModelPaths,
    handleScanModel, handleScanAll, handleCancelScan,
    handleDeleteModel, handleRenameModel,
    catalogPins, catalogRecents, catalogEndpoints, activeSet,
    handleTogglePin, handleTogglePinPath,
    handleAssignEndpoint, handleAddEndpoint, handleReplaceEndpoint, handleRemoveEndpoint,
    handleSelectSet, handleSelectPath,
    isPinned, getEndpointRole } = catalog;


  const catalogModels = useMemo(
    () => {
      return updatesOnly
        ? catalogModelsRaw.filter((m) => updateByPath.has(m.path))
        : catalogModelsRaw;
    },
    [updatesOnly, catalogModelsRaw, updateByPath],
  );

  /**
   * Why the list is empty. The catalog has several distinct failure modes that
   * all rendered as the same blank panel: no path configured, a path that is
   * missing or holds no GGUFs, a path that yields GGUFs none of which cataloged,
   * and filters that hid models we did find. Name the actual one.
   */
  const emptyState = useMemo(() => {
    if (catalogModels.length > 0) return null;

    // Models were found — something hid them. Name the filter responsible.
    if (models.length > 0) {
      const active: string[] = [];
      if (search.trim()) active.push(`SEARCH "${search.trim()}"`);
      if (draftFilter !== "all") active.push(`KIND ${draftFilterLabels[draftFilter]}`);
      if (updatesOnly) active.push("UPDATES ONLY");
      return {
        kind: "filtered" as const,
        headline: `0 OF ${models.length} SHOWN`,
        detail: active.join(" · "),
      };
    }

    // Nothing found at all — a path problem, not a filter problem. Only claim a
    // cause once a scan report has actually arrived; before that, say nothing.
    const scans = pathScans;
    if (scans) {
      const dead = scans.filter((p) => p.error || !p.exists || p.ggufCount === 0);
      if (dead.length > 0) {
        return { kind: "paths" as const, headline: "NO MODELS IN YOUR LIBRARY PATH(S)", paths: dead };
      }
      if (scans.length === 0) {
        return { kind: "unconfigured" as const, headline: "NO MODEL PATH CONFIGURED" };
      }
      // Paths are readable and hold GGUFs, yet nothing cataloged.
      return { kind: "uncataloged" as const, headline: "NO MODELS FOUND" };
    }
    return { kind: "unknown" as const, headline: "NO MODELS FOUND" };
  }, [catalogModels.length, models.length, pathScans, search, draftFilter, updatesOnly]);


  const focusFullCatalogSearch = useCallback(() => {
    const el = catalogSearchInputRef.current;
    if (!el) return;
    el.focus();
    el.select();
  }, []);

  const openSearchPalette = useCallback(() => {
    setSearchPaletteOpen(true);
  }, []);

  const closeSearchPalette = useCallback(() => {
    setSearchPaletteOpen(false);
  }, []);

  const handlePaletteSelect = useCallback(
    (model: ModelEntry) => {
      handleSelect(model);
      setSearchPaletteOpen(false);
    },
    [handleSelect],
  );

  const openFullCatalogFromPalette = useCallback(() => {
    setSearchPaletteOpen(false);
    expandCatalog();
    // Focus in-panel search after layout paints the full list
    window.setTimeout(() => {
      catalogSearchInputRef.current?.focus();
    }, 50);
  }, [expandCatalog]);

  // `/` / Ctrl+K: full catalog open → focus its search box; closed → floating palette.
  // Ctrl+Shift+F: open full catalog (and focus search).
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented) return;
      const t = e.target as HTMLElement | null;
      const tag = t?.tagName;
      const typing =
        tag === "INPUT" ||
        tag === "TEXTAREA" ||
        tag === "SELECT" ||
        t?.isContentEditable;

      if ((e.key === "f" || e.key === "F") && (e.ctrlKey || e.metaKey) && e.shiftKey) {
        e.preventDefault();
        openFullCatalogFromPalette();
        return;
      }

      if (typing) return;

      const slash = e.key === "/" && !e.ctrlKey && !e.metaKey && !e.altKey;
      const ctrlK = (e.key === "k" || e.key === "K") && (e.ctrlKey || e.metaKey) && !e.altKey;
      if (!slash && !ctrlK) return;

      e.preventDefault();
      if (!catalogCollapsed) {
        // Full list visible — only focus the in-panel search, never open the modal
        focusFullCatalogSearch();
      } else {
        openSearchPalette();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [catalogCollapsed, openSearchPalette, openFullCatalogFromPalette, focusFullCatalogSearch]);

  const editTarget = panelActiveModel ?? catalogSelectedModel;
  const editTargetRunning = editTarget ? runningModelPaths.has(editTarget.path) : false;
  const editActionsDisabled = !editTarget || fileEditBusy || editTargetRunning;

  const closeEditMode = () => {
    setEditMode(false);
    setDeleteConfirmOpen(false);
    setRenameOpen(false);
    setFileEditError(null);
  };

  const openRename = () => {
    if (!editTarget) return;
    const slash = Math.max(editTarget.path.lastIndexOf("/"), editTarget.path.lastIndexOf("\\"));
    setRenameValue(slash >= 0 ? editTarget.path.slice(slash + 1) : editTarget.path);
    setRenameOpen(true);
    setDeleteConfirmOpen(false);
    setFileEditError(null);
  };

  const confirmRename = async () => {
    if (!editTarget || !renameValue.trim()) return;
    setFileEditBusy(true);
    setFileEditError(null);
    try {
      await handleRenameModel(editTarget, renameValue.trim());
      setRenameOpen(false);
      setEditMode(false);
    } catch (e) {
      setFileEditError(typeof e === "string" ? e : String(e));
    } finally {
      setFileEditBusy(false);
    }
  };

  const confirmDelete = async () => {
    if (!editTarget) return;
    setFileEditBusy(true);
    setFileEditError(null);
    try {
      await handleDeleteModel(editTarget);
      setDeleteConfirmOpen(false);
      setEditMode(false);
    } catch (e) {
      setFileEditError(typeof e === "string" ? e : String(e));
    } finally {
      setFileEditBusy(false);
    }
  };


  // Auto-scroll selected model into view — pins land at the top of the list body
  const catalogScrollRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!catalogSelectedModel || !catalogScrollRef.current) return;
    const container = catalogScrollRef.current;
    const selectedPath = catalogSelectedModel.path;
    const pinFirst = isPinned(selectedPath);
    requestAnimationFrame(() => {
      const el = container.querySelector(
        `[data-model-path="${CSS.escape(selectedPath)}"]`,
      ) as HTMLElement | null;
      if (!el) return;
      // Selected pin is sorted to index 0 — pin it to the top of the scrollport.
      el.scrollIntoView({
        block: pinFirst ? "start" : "nearest",
        behavior: "auto",
      });
    });
  }, [catalogSelectedModel?.path, isPinned, catalogModels]);




  // Determine effective engine entry from selected slot index
  const effectiveEngineEntry = useMemo(() => {
    if (selectedSlotIdx === null) return undefined;
    return stack.find(s => s.idx === selectedSlotIdx);
  }, [selectedSlotIdx, stack]);

  // Effective alias for Fusion overlay — resolved from slot entry
  const effectiveEngineAlias = effectiveEngineEntry?.alias || undefined;

  // Determine effective port for right panel
  const effectiveEnginePort = effectiveEngineEntry?.port;
  const effectiveSupportsFusion = effectiveEngineEntry?.supportsFusion ?? true;

  const renderScanMetaControl = () => {
    if (batchScanState.active) {
      return (
        <>
          <span className={styles.scanStatus}>
            {batchScanState.scanned}/{batchScanState.total}
          </span>
          <button
            onClick={handleCancelScan}
            className={`${styles.scanBtn} ${styles.scanBtnDanger}`}
            title="Stop batch scan"
          >
            STOP
          </button>
        </>
      );
    }
    // One action, no submenu: the old 4× / 8× choice dates from the engine-probe scan
    // that took minutes. Metadata is read from headers in-process now, so the parallel
    // fan-out is an implementation detail.
    return (
      <button
        onClick={() => handleScanAll(8)}
        disabled={scanningPath !== null || scanBlockedByToolchain}
        className={styles.scanBtn}
        title={
          scanBlockedByToolchain
            ? "Install the portable toolchain in setup before scanning GGUF metadata"
            : "Scan all models for metadata"
        }
      >
        SCAN META
      </button>
    );
  };

  const renderEditControl = () => {
    if (editMode) {
      return (
        <>
          <button
            type="button"
            onClick={openRename}
            disabled={editActionsDisabled}
            className={styles.scanBtn}
            title={
              editTargetRunning
                ? "Stop the engine before renaming"
                : editTarget
                  ? `Rename ${editTarget.name}.gguf on disk — catalog display name is heuristic and updates after rescan`
                  : "Select a model first"
            }
          >
            REN
          </button>
          <button
            type="button"
            onClick={() => {
              setRenameOpen(false);
              setDeleteConfirmOpen(true);
              setFileEditError(null);
            }}
            disabled={editActionsDisabled}
            className={`${styles.scanBtn} ${styles.scanBtnDanger}`}
            title={
              editTargetRunning
                ? "Stop the engine before deleting"
                : editTarget
                  ? `Move ${editTarget.name} to Recycle Bin`
                  : "Select a model first"
            }
          >
            DEL
          </button>
          {editTarget && (
            <button
              type="button"
              onClick={() => handleScanModel(editTarget)}
              disabled={scanningPath !== null}
              className={`${styles.scanBtn} ${
                scanningPath === editTarget.path
                  ? styles.scanBtnScanning
                  : styles.scanBtnRescan
              }`}
              title="Re-scan GGUF metadata — updates draft role, architecture, param count, etc."
            >
              {scanningPath === editTarget.path ? '⠋ RESCAN…' : 'RESCAN'}
            </button>
          )}
          <button
            type="button"
            onClick={closeEditMode}
            className={`${styles.scanBtn} ${styles.scanBtnTight}`}
            title="Close file edit"
          >
            ✕
          </button>
        </>
      );
    }
    return (
      <button
        type="button"
        onClick={() => {
          setEditMode(true);
          setFileEditError(null);
        }}
        disabled={fileEditBusy}
        className={styles.scanBtn}
        title="Rename or delete the selected model file"
      >
        EDIT ▾
      </button>
    );
  };

  /**
   * Kind filter as a four-stop bar above the search field: it is the most used control in
   * the catalog, so every stop is visible with its count instead of hidden behind a cycle.
   */
  // TYPE is offered on the EXTRAS list only; leaving that list must not leave the select
  // pointing at an option it no longer renders.
  useEffect(() => {
    if (draftFilter !== "extras" && sortField === "type") handleSort("author");
  }, [draftFilter, sortField, handleSort]);
  const renderKindBar = () => (
    <div className={styles.kindBar} role="tablist" aria-label="Model kind">
      {DRAFT_FILTER_CYCLE.map((kind) => (
        <button
          key={kind}
          type="button"
          role="tab"
          aria-selected={draftFilter === kind}
          data-kind={draftFilter === kind ? draftFilter : undefined}
          onClick={() => setCatalogDraftFilter(kind)}
          className={`${styles.kindStop}${draftFilter === kind ? ` ${styles.kindStopOn}` : ""}`}
          title={`${draftFilterLabels[kind]} — ${catalog.kindCounts[kind]} entr${
            catalog.kindCounts[kind] === 1 ? "y" : "ies"
          }`}
        >
          <span className={styles.kindLabel}>{draftFilterLabels[kind]}</span>
          <span className={styles.kindCount}>{catalog.kindCounts[kind]}</span>
        </button>
      ))}
    </div>
  );

  // ── List toolbar — search is contextual with the sort + library tools, so it
  // sits directly above the list instead of floating at the top of the panel. ──
  const renderSearchField = () => (
    <div className={styles.searchWrap}>
      {renderKindBar()}
      <div className={styles.searchField}>
        <input
          ref={catalogSearchInputRef}
          type="text"
          placeholder="▶  SEARCH MODELS..."
          value={search}
          onChange={(e) => setSearch(e.target.value.replace(/\//g, ""))}
          onKeyDown={(e) => {
            // `/` is the focus/open shortcut — never type into the query
            if (e.key === "/" && !e.ctrlKey && !e.metaKey && !e.altKey) {
              e.preventDefault();
            }
          }}
          autoFocus
          className={`theme-input ${styles.searchInput}`}
        />
        <div className={styles.searchRail}>
          <span
            className={styles.searchCount}
            aria-hidden="true"
            title={`${catalogModels.length} shown / ${catalog.kindCounts[draftFilter]} total`}
          >
            {catalogModels.length} / {catalog.kindCounts[draftFilter]}
          </span>

        </div>
      </div>
    </div>
  );

  // ── Sort + tools bar — one compact row above the list. Per-model checks live
  // on the cards; only library-wide actions stay here. ──
  const renderToolsBar = () => (
    <div className={styles.tools}>
      <div className={`${styles.chromeRow} ${styles.chromeRowSearch}`}>
        {renderSearchField()}
      </div>
      <div className={`${styles.chromeRow} ${styles.chromeRowFilters}`}>
        <div className={styles.sortCompact}>
          <span className={styles.sortLabel}>SORT</span>
          <select
            className={styles.sortSelect}
            value={sortField}
            onChange={(e) => handleSort(e.target.value as SortField)}
            aria-label="Sort models"
          >
            {(draftFilter === "extras" ? CATALOG_SORT_FIELDS_EXTRAS : CATALOG_SORT_FIELDS).map(
              (field) => (
                <option key={field} value={field}>
                  {sortLabels[field] ?? field}
                </option>
              ),
            )}
          </select>
          <button
            type="button"
            className={styles.sortDir}
            onClick={() => handleSort(sortField)}
            title="Flip sort direction"
            aria-label="Flip sort direction"
          >
            {sortDirection === "asc" ? "\u2191" : "\u2193"}
          </button>
        </div>
        <div className={styles.toolsRight}>
          {renderScanMetaControl()}
          {renderEditControl()}
        </div>
      </div>
    </div>
  );


  return (
    <div className={styles.root}>
      {headerLeftSlot
        ? createPortal(
            <LeftWingControls
              catalogCollapsed={catalogCollapsed}
              onToggleCatalog={toggleCatalogCollapsed}
              onOpenSearchPalette={openSearchPalette}
            />,
            headerLeftSlot,
          )
        : null}
      {headerRightSlot
        ? createPortal(<RightWingControls layout={workspaceLayout} />, headerRightSlot)
        : null}

      {/* Error banner */}
      {error && (
        <div className={styles.errorBanner}>
          <p className={styles.errorMsg}>{error}</p>
          <button
            onClick={onReload}
            className={styles.errorReload}
          >
            RELOAD
          </button>
        </div>
      )}


      {/* Split panels — drag handle resets to default on double-click */}
      <div
        ref={splitContainerRef}
        className={`${styles.workspace}${
          catalogCollapsed ? ` ${styles.workspaceCollapsed}` : ""
        }`}
      >
        {/* Left panel — model browser */}
        {!catalogCollapsed && (
        <div
          className={`catalog-list-panel ${styles.listPanel}`}
          style={{ width: catalogWidth }}
        >
          {/* Head — endpoints / favorites sit above a contextual search + sort toolbar. */}
          <div className={styles.head}>
          {/* Quick access — ENDPOINTS then FAVORITE (favorites below endpoints).
              Endpoints stay hidden through first-run setup: they need models to pair. */}
          <CatalogQuickStrip
            className={styles.quickStripHost}
            models={models}
            stack={stack}
            endpoints={catalogEndpoints}
            activeSet={activeSet}
            pins={catalogPins}
            selectedPath={catalogSelectedModel?.path ?? null}
            showEndpoints={!setupGuide.active}
            onSelectPath={handleSelectPath}
            onAssignEndpoint={(role) => handleAssignEndpoint(role)}
            onAddEndpoint={() => handleAddEndpoint()}
            onReplaceEndpoint={handleReplaceEndpoint}
            onRemoveEndpoint={handleRemoveEndpoint}
            onSelectSet={handleSelectSet}
            onTogglePinPath={handleTogglePinPath}
          />

          {(fileEditError || (renameOpen && editTarget) || fullConfirm || (deleteConfirmOpen && editTarget)) && (
          <div className={styles.alerts}>
            {fileEditError && (
              <p className={styles.alertMsg}>
                {fileEditError}
              </p>
            )}
            {renameOpen && editTarget && (
              <div
                className={`${styles.dialog} ${styles.dialogNeutral}`}
                role="dialog"
                aria-label="Rename model file"
              >
                <p className={styles.dialogTitle} title={editTarget.path}>
                  RENAME — {editTarget.name}
                </p>
                <p className={styles.dialogNote}>
                  Renames the .gguf filename on disk. The catalog label ({editTarget.name}) is heuristic and updates after rescan.
                </p>
                <input
                  type="text"
                  value={renameValue}
                  onChange={(e) => setRenameValue(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") void confirmRename();
                    if (e.key === "Escape") setRenameOpen(false);
                  }}
                  autoFocus
                  className={`theme-input ${styles.dialogInput}`}
                />
                <div className={styles.dialogActions}>
                  <button
                    type="button"
                    onClick={() => void confirmRename()}
                    disabled={fileEditBusy || !renameValue.trim()}
                    className={`value-chip-active ${styles.dialogBtn}`}
                  >
                    REN
                  </button>
                  <button
                    type="button"
                    onClick={() => setRenameOpen(false)}
                    disabled={fileEditBusy}
                    className={`value-chip ${styles.dialogBtn}`}
                  >
                    CANCEL
                  </button>
                </div>
              </div>
            )}
            {fullConfirm && (
              <div
                className={`${styles.dialog} ${styles.dialogWarn}`}
                role="alertdialog"
                aria-label="Confirm full weight re-download"
              >
                <p className={styles.dialogTxt}>
                  FULL update for <span className={styles.dialogWarnText}>{fullConfirm.quant}</span> re-downloads weights
                  ({fullConfirm.reason || "tensor data changed"}).
                </p>
                <div className={styles.dialogActions}>
                  <button
                    type="button"
                    onClick={() => void applyFullUpdate(fullConfirm)}
                    disabled={updateBusyPath === fullConfirm.path}
                    className={`value-chip-active ${styles.dialogBtn} ${styles.dialogBtnWarn}`}
                  >
                    DOWNLOAD
                  </button>
                  <button
                    type="button"
                    onClick={() => setFullConfirm(null)}
                    className={`value-chip ${styles.dialogBtn}`}
                  >
                    CANCEL
                  </button>
                </div>
              </div>
            )}
            {deleteConfirmOpen && editTarget && (
              <div
                className={`${styles.dialog} ${styles.dialogDanger}`}
                role="alertdialog"
                aria-label="Confirm delete model file"
              >
                <p className={styles.dialogTxt}>
                  Move <span className={styles.dialogDangerText}>{editTarget.name}</span> to Recycle Bin?
                </p>
                <div className={styles.dialogActions}>
                  <button
                    type="button"
                    onClick={() => void confirmDelete()}
                    disabled={fileEditBusy}
                    className={`value-chip-active ${styles.dialogBtn} ${styles.dialogBtnDanger}`}
                  >
                    YES
                  </button>
                  <button
                    type="button"
                    onClick={() => setDeleteConfirmOpen(false)}
                    disabled={fileEditBusy}
                    className={`value-chip ${styles.dialogBtn}`}
                  >
                    NO
                  </button>
                </div>
              </div>
            )}
          </div>
          )}

          {/* Contextual list toolbar — search, sort and library tools. */}
          {renderToolsBar()}
          </div>

          <div className={styles.body}>
          <div
            ref={catalogScrollRef}
            id="model-table-container"
            className={`${styles.scroll} eink-scrollbar`}
          >
            {catalogModels.length === 0 ? (
              <div className={styles.empty}>
                <p className={styles.emptyHeadline}>
                  {emptyState?.headline ?? "NO MODELS FOUND"}
                </p>

                {/* Models were found but a filter hid every one — name it, clear it. */}
                {emptyState?.kind === "filtered" && (
                  <>
                    <p className={styles.emptyDetail}>
                      {emptyState.detail || "FILTERS ACTIVE"}
                    </p>
                    <button
                      type="button"
                      onClick={() => {
                        setSearch("");
                        setCatalogDraftFilter("all");
                        setUpdatesOnly(false);
                      }}
                      className={styles.pathsBtn}
                    >
                      CLEAR FILTERS
                    </button>
                  </>
                )}

                {/* A configured path produced nothing — name it and say why. */}
                {emptyState?.kind === "paths" && (
                  <>
                    <ul className={styles.emptyPaths}>
                      {emptyState.paths.map((p) => (
                        <li key={p.resolvedPath} className={styles.emptyPathItem}>
                          {!p.exists
                            ? `FOLDER MISSING — ${p.resolvedPath}`
                            : p.error
                              ? `UNREADABLE — ${p.resolvedPath} (${p.error})`
                              : `0 GGUF FILES — ${p.resolvedPath}`}
                        </li>
                      ))}
                    </ul>
                    <button
                      type="button"
                      onClick={() => dispatchNavigateConfig({ subTab: "paths" })}
                      className={styles.pathsBtn}
                    >
                      CONFIG → PATHS
                    </button>
                  </>
                )}

                {emptyState?.kind === "unconfigured" && (
                  <>
                    <p className={`${styles.emptyDetail} ${styles.emptyDetailNarrow}`}>
                      Did you add your model path?
                    </p>
                    <button
                      type="button"
                      onClick={() => dispatchNavigateConfig({ subTab: "paths" })}
                      className={styles.pathsBtn}
                    >
                      CONFIG → PATHS
                    </button>
                  </>
                )}
              </div>
            ) : (
              <div className={styles.rows} key={draftFilter}>
                {catalogModels.map((model) => {
                  const isSelected = catalogSelectedModel?.path === model.path;
                  return (
                    <div
                      key={model.path}
                      data-model-path={model.path}
                      className={`${styles.cardWrap}${
                        isSelected ? ` ${styles.cardWrapSelected}` : ""
                      }`}
                    >
                      <ModelCard
                        model={model}
                        isSelected={isSelected}
                        onSelect={handleSelect}
                        hfUpdateBusy={updateBusyPath === model.path}
                        checkVerdict={catalogCheckVerdicts?.[model.path] ?? null}
                        onApplyHfUpdate={handleCardApplyHfUpdate}
                        onBubbleDismiss={handleCardBubbleDismiss}
                        onPairHfRepo={onPairModelHfRepo}
                        activeDownload={activeDownloadForModel(model.path)}
                        onCheckUpdate={onCheckModelUpdate ? handleCardCheckUpdate : undefined}
                        checkBusy={
                          checkingPath === model.path
                          || (catalogUpdatesBusy
                            && checkingPath === null
                            && (catalogSelectedModel?.path === model.path
                              || panelActiveModel?.path === model.path))
                        }
                        checkDisabled={
                          (checkingPath !== null && checkingPath !== model.path)
                          || (catalogUpdatesBusy
                            && checkingPath === null
                            && catalogSelectedModel?.path !== model.path
                            && panelActiveModel?.path !== model.path)
                        }
                        pinned={isPinned(model.path)}
                        onTogglePin={handleTogglePin}
                        endpointRole={getEndpointRole(model.path)}
                      />
                    </div>
                  );
                })}
              </div>
            )}
          </div>
          </div>
        </div>
        )}

        <div
          className={`${styles.splitRail}${catalogCollapsed ? ` ${styles.splitRailCollapsed}` : ""}${
            isDragging ? " is-dragging" : ""
          }`}
        >
          <div
            role="separator"
            aria-orientation="vertical"
            aria-valuenow={catalogCollapsed ? 0 : catalogWidth}
            aria-label="Resize catalog and engine config panels"
            className={`catalog-split-handle${isDragging ? " is-dragging" : ""}`}
            onMouseDown={(e) => {
              e.preventDefault();
              startDrag();
            }}
            onDoubleClick={() => {
              if (catalogCollapsed) toggleCatalogCollapsed();
              else resetWidth();
            }}
            title={
              catalogCollapsed
                ? "Drag to expand and resize · double-click to expand"
                : "Drag to resize · double-click to reset width"
            }
          />
        </div>

        {/* Right panel — config + diagnostics (height-bound; internal scroll only) */}
        <div className={`eink-panel-wrapper ${styles.rightPane}`}>
          <EngineConfigPanel
            model={panelActiveModel}
            gpus={gpus}
            providers={externalProviders}
            committedVramMib={committedVramMib}

            systemInfo={systemInfo}
            stack={stack}
            onLaunch={onLaunch}
            isModelRunning={panelActiveModel ? runningModelPaths.has(panelActiveModel.path) : false}
            activeEngineAlias={effectiveEngineAlias}
            activeEnginePort={effectiveEnginePort}
            selectedSlotIdx={selectedSlotIdx}
            supportsFusion={effectiveSupportsFusion}
            models={models}
            onSelectEngine={handleSelectBySlot}
            setupGuide={setupGuide}
            workspaceLayout={workspaceLayout}
            visible={visible}
          />
        </div>
      </div>

      <ModelSearchPalette
        open={searchPaletteOpen}
        models={catalogModels}
        search={search}
        onSearchChange={setSearch}
        selectedPath={panelActiveModel?.path ?? catalogSelectedModel?.path}
        onSelect={handlePaletteSelect}
        onClose={closeSearchPalette}
        onOpenFullCatalog={openFullCatalogFromPalette}
      />
    </div>
  );
}
