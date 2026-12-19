import { useState, useCallback, useMemo, useEffect, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { join } from '@tauri-apps/api/path';
import { open } from '@tauri-apps/plugin-shell';
import type { DownloadTargetCheck, DiskCheckResult, GgufFile, GgufRole, GgufShard, HfModel, HfModelInfo, HfSearchResponse, HfRepoUpdateStatus } from '@/lib/types';
import {
  isSwapRole,
  mapBundledEngrams,
  stripBundledEngramShard,
  type BundledEngramMatch,
} from '@/lib/engramSwap';
import { useModelHubSplitResize } from '../hooks/useCatalogSplitResize';
import QuantBadge from './QuantBadge';
import ModelStatsRow from './ModelStatsRow';
import { IconClock, IconDownload, IconRefresh, IconSearch, IconStar, IconTrending } from './UiIcons';
import hubStyles from './ModelHub.module.css';

function hfModelUrl(modelId: string): string {
  return `https://huggingface.co/${modelId}`;
}

function parseHfRepoParts(modelId: string): { hfAuthor: string; repoName: string } {
  const slashIdx = modelId.indexOf('/');
  if (slashIdx <= 0 || slashIdx >= modelId.length - 1) {
    return { hfAuthor: 'unknown', repoName: modelId };
  }
  return {
    hfAuthor: modelId.slice(0, slashIdx),
    repoName: modelId.slice(slashIdx + 1),
  };
}

function shardCount(file: GgufFile): number {
  return file.shardCount ?? file.shards?.length ?? 1;
}

function getDownloadParts(file: GgufFile): GgufShard[] {
  if (file.shards?.length) return file.shards;
  const pathInRepo = file.url.split('/resolve/main/')[1] || `${file.type}.gguf`;
  const fileName = pathInRepo.split('/').pop() || `${file.type}.gguf`;
  return [{
    fileName,
    pathInRepo,
    size_bytes: file.size_bytes,
    url: file.url,
    lfsOid: file.lfsOid,
  }];
}

function collectGgufRepoPaths(files: GgufFile[]): string[] {
  const paths: string[] = [];
  for (const file of files) {
    for (const part of getDownloadParts(file)) {
      if (part.pathInRepo) paths.push(part.pathInRepo);
    }
  }
  return paths;
}

/** Stable row identity — labels repeat across folders, repo paths do not. */
function fileKey(file: GgufFile): string {
  const first = getDownloadParts(file)[0];
  return first?.pathInRepo || file.url || `${file.type}:${file.size_bytes}`;
}

function roleOf(file: GgufFile): GgufRole {
  return file.role ?? 'quant';
}

function isQuantRole(file: GgufFile): boolean {
  return roleOf(file) === 'quant';
}

const ROLE_BADGE: Record<GgufRole, string> = {
  quant: 'MAIN',
  draft: 'DRAFT',
  swap: 'SWAP',
  aux: 'SIDECAR',
  extra: 'EXTRA',
};

/** Sidecars we can name precisely — llama.cpp vocabulary, not a repo folder list. */
function roleBadgeText(file: GgufFile): string {
  if (roleOf(file) === 'aux') {
    const label = (file.type || '').toLowerCase();
    if (label.startsWith('mmproj')) return 'VISION';
    if (label.includes('imatrix')) return 'IMATRIX';
  }
  return ROLE_BADGE[roleOf(file)];
}

function roleHint(file: GgufFile): string {
  const label = (file.type || '').toLowerCase();
  switch (roleOf(file)) {
    case 'quant':
      return 'Model weights — one launchable quantization set';
    case 'draft':
      return 'Speculative draft head — pairs with a main model, never launched alone';
    case 'swap':
      return 'Swappable Engram/PLE table — stored in the SWAP store and attached automatically via --ple';
    case 'aux':
      if (label.startsWith('mmproj')) {
        return 'Vision projector (mmproj) — enables image input for the model beside it';
      }
      if (label.includes('imatrix')) {
        return 'Importance matrix — quantization calibration data, never loaded at inference';
      }
      return 'llama.cpp sidecar — never launched directly';
    default:
      return file.folder ? `Extra file in ${file.folder}/` : 'Extra file shipped by this repo';
  }
}

/**
 * Show the repo folder only when it says something the label does not.
 * `UD-Q4_K_XL` holding `Q4_K_XL` is noise; `engram/` holding `Q6_K` is the point.
 */
function folderAddsInfo(file: GgufFile): boolean {
  if (!file.folder) return false;
  const compact = (s: string) => s.toUpperCase().replace(/[^A-Z0-9]/g, '');
  return !compact(file.folder).endsWith(compact(file.type));
}

/**
 * Dates arrive keyed by repo path; a sharded quant takes its latest part.
 * Keying by quant label instead would alias `engram/Q6_K` onto `UD-Q6_K/Q6_K`.
 */
function applyQuantDates(info: HfModelInfo, dates: Record<string, string>): HfModelInfo {
  if (!dates || Object.keys(dates).length === 0) return info;
  return {
    ...info,
    gguf_files: info.gguf_files.map((file) => {
      let latest = '';
      for (const part of getDownloadParts(file)) {
        const date = part.pathInRepo ? dates[part.pathInRepo] : undefined;
        if (date && date > latest) latest = date;
      }
      return { ...file, lastModified: latest || file.lastModified };
    }),
  };
}

async function buildDownloadDestPathWithRoot(
  defaultPath: string,
  modelId: string,
  pathInRepo: string,
): Promise<string> {
  if (!defaultPath || !defaultPath.trim()) return '';
  const { hfAuthor, repoName } = parseHfRepoParts(modelId);
  const segments = pathInRepo.split('/').filter(Boolean);
  return join(defaultPath, hfAuthor, repoName, ...segments);
}

async function buildDownloadDestPath(modelId: string, pathInRepo: string): Promise<string> {
  const defaultPath = await invoke<string>('get_default_download_path');
  return buildDownloadDestPathWithRoot(defaultPath, modelId, pathInRepo);
}

async function buildSwapDestPathWithRoot(
  swapStorePath: string,
  modelId: string,
  fileName: string,
): Promise<string> {
  if (!swapStorePath || !swapStorePath.trim()) return '';
  const { hfAuthor, repoName } = parseHfRepoParts(modelId);
  return join(swapStorePath, 'engram', `${hfAuthor}__${repoName}__${fileName}`);
}

async function checkQuantPartsOnDisk(
  modelId: string,
  file: GgufFile,
  defaultPath: string,
  swapStorePath = '',
): Promise<{ allComplete: boolean; anyExists: boolean }> {
  const isSwap = isSwapRole(file);
  if (isSwap && (!swapStorePath || !swapStorePath.trim())) {
    return { allComplete: false, anyExists: false };
  }
  if (!isSwap && (!defaultPath || !defaultPath.trim())) {
    return { allComplete: false, anyExists: false };
  }
  const parts = getDownloadParts(file);
  const checks = await Promise.all(
    parts.map(async (part) => {
      const destPath = isSwap
        ? await buildSwapDestPathWithRoot(swapStorePath, modelId, part.fileName)
        : await buildDownloadDestPathWithRoot(defaultPath, modelId, part.pathInRepo);
      if (!destPath) return null;
      return invoke<DownloadTargetCheck>('check_download_target', {
        destPath,
        lfsOid: part.lfsOid || '',
      });
    }),
  );
  let allComplete = true;
  let anyExists = false;
  for (const check of checks) {
    if (!check) return { allComplete: false, anyExists: false };
    if (check.exists) anyExists = true;
    if (!check.exists || !check.lfsMatch) allComplete = false;
  }
  return { allComplete, anyExists };
}

function downloadToastLabel(files: GgufFile[]): string {
  if (files.length === 1) {
    const n = shardCount(files[0]);
    return `DOWNLOADING ${files[0].type}${n > 1 ? ` (${n} shards)` : ''}…`;
  }
  const shards = files.reduce((sum, f) => sum + shardCount(f), 0);
  return `QUEUED ${files.length} FILES (${shards} PARTS)…`;
}

type HubSortKey = 'trending' | 'downloads' | 'likes' | 'lastModified';
const SORT_OPTIONS: { key: HubSortKey; label: string }[] = [
  { key: 'trending', label: 'Trending' },
  { key: 'downloads', label: 'Downloads' },
  { key: 'likes', label: 'Likes' },
  { key: 'lastModified', label: 'Recent' },
];
const TRENDING_LIMIT = 15;
const TRENDING_CACHE_TTL_MS = 10 * 60 * 1000;

/** Session cache so switching tabs doesn't re-hit Hugging Face on every visit. */
let trendingCache: { models: HfModel[]; fetchedAt: number } | null = null;

function SortIcon({ sortKey }: { sortKey: HubSortKey }) {
  switch (sortKey) {
    case 'trending': return <IconTrending />;
    case 'downloads': return <IconDownload />;
    case 'likes': return <IconStar />;
    case 'lastModified': return <IconClock />;
  }
}

function formatNum(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}K`;
  return String(n);
}

/** SI decimal GB/MB — matches Hugging Face's website byte-for-byte (1000³ vs 1024³). */
function formatSize(bytes: number): string {
  const gb = bytes / 1e9;
  if (gb >= 1) return `${gb.toFixed(1)} GB`;
  const mb = bytes / 1e6;
  return `${mb.toFixed(0)} MB`;
}

function formatQuantDate(iso?: string): string {
  if (!iso) return '';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '';
  return d.toLocaleDateString(undefined, { year: 'numeric', month: 'short', day: 'numeric' });
}

interface FileRowProps {
  file: GgufFile;
  loadingDates: boolean;
  diskCheck: DiskCheckResult | null;
  updated: boolean;
  selected: boolean;
  onToggle: () => void;
  onDownload: () => void;
  onPatch: () => void;
}

function HubFileRow({
  file,
  loadingDates,
  diskCheck,
  updated,
  selected,
  onToggle,
  onDownload,
  onPatch,
}: FileRowProps) {
  const role = roleOf(file);
  const quant = role === 'quant';
  const shards = shardCount(file);
  const matchType = diskCheck?.matchType ?? 'none';

  return (
    <div
      className={`hub-file theme-surface-row flex items-center justify-between py-2 px-2.5 mb-1 rounded-sm transition-colors hub-file-enter${
        selected ? ' hub-file--selected' : ''
      }`}
    >
      <div className="flex items-center gap-2.5 min-w-0">
        <input
          type="checkbox"
          className="hub-file-check"
          checked={selected}
          onChange={onToggle}
          aria-label={`Select ${file.type}`}
        />
        <span className={`hub-role hub-role--${role}`} title={roleHint(file)}>
          {roleBadgeText(file)}
        </span>
        <QuantBadge type={file.type} />
        {folderAddsInfo(file) && (
          <span className="hub-file-folder" title={`Repo folder ${file.folder}/`}>
            {file.folder}/
          </span>
        )}
        <span className="hub-file-size font-mono flex-shrink-0">{formatSize(file.size_bytes)}</span>
        {file.lastModified ? (
          <span className="hub-file-date shrink-0 font-mono" title={file.lastModified}>
            {formatQuantDate(file.lastModified)}
          </span>
        ) : loadingDates ? (
          <span className="hub-file-datespend shrink-0 font-mono">…</span>
        ) : null}
        {shards > 1 && (
          <span className="hub-file-shards shrink-0 rounded-sm border px-1 py-0.5 font-mono">
            {shards} SHARDS
          </span>
        )}
        {updated && (
          <span className="hub-file-updated shrink-0 font-mono flex items-center gap-1">⚠ UPDATED</span>
        )}
      </div>

      {quant && matchType === 'lfs' ? (
        <span className="hub-file-match shrink-0 px-2 py-1 font-mono tracking-wider border rounded-sm">
          ✓ IDENTICAL
        </span>
      ) : quant && matchType === 'size' ? (
        <div className="flex items-center gap-1.5 shrink-0">
          <span className="hub-file-disk px-2 py-1 font-mono tracking-wider border rounded-sm">✓ ON DISK</span>
          <button
            onClick={onPatch}
            className="hub-file-patch px-2 py-1 font-mono tracking-wider border rounded-sm transition-colors"
            title="Verify against HF Xet and delta-update any changed chunks"
          >
            UPDATE
          </button>
        </div>
      ) : quant && matchType === 'mismatch' ? (
        <button
          onClick={onPatch}
          className="hub-file-update shrink-0 px-3 py-1 font-mono tracking-wider border rounded-sm transition-colors"
          title="Delta-update via HF Xet (falls back to full download if needed)"
        >
          UPDATE
        </button>
      ) : (
        <button
          onClick={onDownload}
          className={`${quant ? 'hub-file-download' : 'hub-file-extra'} shrink-0 px-3 py-1 font-mono tracking-wider border rounded-sm transition-colors`}
        >
          DOWNLOAD
        </button>
      )}
    </div>
  );
}

interface ConfirmPlan {
  primary: GgufFile[];
  extras: GgufFile[];
  extraChecked: Set<string>;
  bundledEngram: Map<string, BundledEngramMatch>;
  replaceBundledEngram: boolean;
  disk: Map<string, { allComplete: boolean; anyExists: boolean }>;
  diskStripped: Map<string, { allComplete: boolean; anyExists: boolean }>;
  defaultPath: string;
  swapStorePath: string;
}

export default function ModelHubSearch() {
  const { containerRef: splitContainerRef, panelWidth, isDragging, startDrag, resetWidth } =
    useModelHubSplitResize();
  const [query, setQuery] = useState('');
  const [results, setResults] = useState<HfModel[]>(() => trendingCache?.models ?? []);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [detailInfo, setDetailInfo] = useState<HfModelInfo | null>(null);
  const [loadingDetail, setLoadingDetail] = useState(false);
  const [sortBy, setSortBy] = useState<HubSortKey>('trending');
  const [resultsMode, setResultsMode] = useState<'trending' | 'search'>('trending');
  const [loading, setLoading] = useState(false);
  const [toast, setToast] = useState<string | null>(null);
  const [showExtras, setShowExtras] = useState(false);
  const [selectedFiles, setSelectedFiles] = useState<Set<string>>(new Set());
  const [confirmPlan, setConfirmPlan] = useState<ConfirmPlan | null>(null);
  const [confirmBusy, setConfirmBusy] = useState(false);
  const [diskChecks, setDiskChecks] = useState<Map<string, DiskCheckResult> | null>(null);
  const [hfUpdates, setHfUpdates] = useState<HfRepoUpdateStatus | null>(null);
  const [checkingUpdates, setCheckingUpdates] = useState(false);
  const [loadingQuantDates, setLoadingQuantDates] = useState(false);
  const toastTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

  const showToast = useCallback((msg: string) => {
    if (toastTimer.current) clearTimeout(toastTimer.current);
    setToast(msg);
    toastTimer.current = setTimeout(() => setToast(null), 3000);
  }, []);

  useEffect(() => {
    return () => { if (toastTimer.current) clearTimeout(toastTimer.current); };
  }, []);

  useEffect(() => {
    if (!selectedId) {
      setDetailInfo(null);
      setDiskChecks(null);
      setHfUpdates(null);
      setLoadingQuantDates(false);
      return;
    }
    let cancelled = false;
    setLoadingDetail(true);
    setLoadingQuantDates(false);
    setSelectedFiles(new Set());
    setShowExtras(false);
    (async () => {
      try {
        const info = await invoke<HfModelInfo>('get_hf_model_info', {
          modelId: selectedId,
        });
        if (cancelled) return;

        setDetailInfo(info);
        setLoadingDetail(false);

        if (info.gguf_files?.length) {
          const paths = collectGgufRepoPaths(info.gguf_files);
          if (paths.length > 0) {
            setLoadingQuantDates(true);
            invoke<Record<string, string>>('get_hf_quant_dates', {
              modelId: selectedId,
              paths,
            })
              .then((dates) => {
                if (!cancelled) {
                  setDetailInfo((prev) => (prev ? applyQuantDates(prev, dates) : prev));
                }
              })
              .catch((e) => console.error('Quant date fetch failed:', e))
              .finally(() => {
                if (!cancelled) setLoadingQuantDates(false);
              });
          }

          invoke<DiskCheckResult[]>('check_hf_files_against_disk', {
            ggufFiles: info.gguf_files,
            hfModelId: info.id,
          })
            .then((results) => {
              if (cancelled) return;
              const map = new Map<string, DiskCheckResult>();
              for (const r of results) {
                map.set(r.pathInRepo || r.quantType, r);
              }
              setDiskChecks(map);
            })
            .catch((e) => console.error('Disk check failed:', e));
        }
      } catch (e) {
        console.error('Failed to load model info:', e);
        if (!cancelled) {
          showToast(`FAILED TO LOAD MODEL: ${typeof e === 'string' ? e : 'unknown error'}`);
          setLoadingDetail(false);
        }
      }
    })();
    return () => { cancelled = true; };
  }, [selectedId, showToast]);

  const checkUpdates = useCallback(async () => {
    if (!selectedId) return;
    setCheckingUpdates(true);
    try {
      const status = await invoke<HfRepoUpdateStatus>('check_hf_repo_updates', {
        modelId: selectedId,
      });
      setHfUpdates(status);
      if (status.localCopyCount === 0) {
        showToast('NO LOCAL COPIES OF THIS REPO — DOWNLOAD A QUANT FIRST');
      } else if (status.updateCount > 0) {
        showToast(`⚠ ${status.updateCount} LOCAL QUANT${status.updateCount > 1 ? 'S' : ''} OUT OF DATE ON HF`);
      } else {
        showToast(`✓ ALL ${status.localCopyCount} LOCAL QUANT${status.localCopyCount > 1 ? 'S' : ''} UP TO DATE`);
      }
    } catch (e) {
      console.error('Update check failed:', e);
      showToast(`UPDATE CHECK FAILED: ${typeof e === 'string' ? e : 'unknown'}`);
    } finally {
      setCheckingUpdates(false);
    }
  }, [selectedId, showToast]);

  const loadTrending = useCallback(async (force = false) => {
    setResultsMode('trending');
    if (
      !force
      && trendingCache
      && Date.now() - trendingCache.fetchedAt < TRENDING_CACHE_TTL_MS
      && trendingCache.models.length > 0
    ) {
      setResults(trendingCache.models);
      return;
    }
    setLoading(true);
    try {
      const resp = await invoke<HfSearchResponse>('search_hf_models', {
        query: '',
        sort: 'trending',
        limit: TRENDING_LIMIT,
      });
      trendingCache = { models: resp.models, fetchedAt: Date.now() };
      setResults(resp.models);
    } catch (e) {
      console.error('Trending fetch failed:', e);
    } finally {
      setLoading(false);
    }
  }, []);

  // Load HF trending GGUF models (cached for 10 min) on open or when query is cleared.
  useEffect(() => {
    if (query.trim()) return;
    void loadTrending(false);
  }, [loadTrending, query]);

  const doSearch = useCallback(async (overrideSort?: HubSortKey) => {
    const trimmed = query.trim();
    const activeSort = overrideSort ?? sortBy;
    if (!trimmed) {
      await loadTrending(false);
      return;
    }
    setLoading(true);
    setSelectedId(null);
    setResultsMode('search');
    try {
      const resp = await invoke<HfSearchResponse>('search_hf_models', {
        query: trimmed,
        sort: activeSort,
        limit: 50,
      });
      let models = resp.models;
      if (activeSort === 'lastModified') {
        models = [...models].sort((a, b) => (b.lastModified || '').localeCompare(a.lastModified || ''));
      }
      setResults(models);
    } catch (e) {
      console.error('Search failed:', e);
      showToast(`SEARCH FAILED: ${typeof e === 'string' ? e : 'unknown error'}`);
    } finally {
      setLoading(false);
    }
  }, [query, sortBy, showToast, loadTrending]);

  const handleOpenHfPage = useCallback(async (modelId: string) => {
    try {
      await open(hfModelUrl(modelId));
    } catch (e) {
      console.error('Failed to open HF page:', e);
      showToast('FAILED TO OPEN HUGGING FACE PAGE');
    }
  }, [showToast]);

  const handleXetUpdate = useCallback(async (modelId: string, file: GgufFile) => {
    const primary = getDownloadParts(file)[0];
    if (!primary) return;
    showToast(`CHECKING XET DELTA FOR ${file.type}…`);
    try {
      // Backend `xet_update_model_file` resolves the repo tree and updates all shards in one pass.
      const localPath = await buildDownloadDestPath(modelId, primary.pathInRepo);
      const report = await invoke<{
        status: string;
        bytesDownloaded: number;
        bytesReused: number;
        totalBytes: number;
        sha256Verified: boolean;
        reason?: string;
      }>('xet_update_model_file', {
        localPath,
        remoteUrl: primary.url,
        expectedSha256: primary.lfsOid || null,
      });
      if (report.status === 'fallback_full') {
        showToast(`${file.type}: ${report.reason ?? 'using standard download'}`);
        await invoke<string[]>('start_quant_download', {
          hfModelId: modelId,
          hfAuthor: modelId.split('/')[0] || 'unknown',
          quantType: file.type,
          ggufFile: file,
        });
        return;
      }
      if (report.status === 'updated') {
        const total = report.bytesDownloaded + report.bytesReused;
        const pct = total > 0 ? ((report.bytesReused / total) * 100).toFixed(1) : '0.0';
        showToast(
          `UPDATED ${file.type} · ${formatSize(report.bytesDownloaded)} DL / ${formatSize(report.bytesReused)} REUSED (${pct}%)`,
        );
      } else if (report.status === 'already_current') {
        showToast(`${file.type} ALREADY UP TO DATE`);
      } else {
        showToast(`${file.type} UPDATE FINISHED`);
      }
    } catch (e) {
      console.error('Xet update failed:', e);
      const msg = typeof e === 'string' ? e : 'update failed';
      showToast(`UPDATE FAILED: ${msg}`);
    }
  }, [showToast]);

  const toggleSelect = useCallback((file: GgufFile) => {
    const key = fileKey(file);
    setSelectedFiles((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }, []);

  /**
   * Step 2 of the flow: whatever the user picked, the repo's remaining artifacts are
   * offered as an optional add-on. Nothing extra is ever queued without this confirm.
   */
  const openConfirm = useCallback(async (files: GgufFile[], modelId: string) => {
    if (files.length === 0) return;
    const primary = files.filter(isQuantRole);
    const extras = (detailInfo?.gguf_files || []).filter((f) => !isQuantRole(f));
    const extraChecked = new Set(files.filter((f) => !isQuantRole(f)).map(fileKey));
    const bundledEngram = mapBundledEngrams(primary, extras, fileKey);

    const [defaultPath, swapStore] = await Promise.all([
      invoke<string>('get_default_download_path').catch(() => ''),
      invoke<{ path: string }>('swap_store_info').catch(() => ({ path: '' })),
    ]);
    const swapStorePath = swapStore?.path || '';
    const swapExtras = extras.filter(isSwapRole);

    const [primaryEntries, swapEntries, strippedEntries] = await Promise.all([
      Promise.all(
        primary.map(async (file) => [
          fileKey(file),
          await checkQuantPartsOnDisk(modelId, file, defaultPath, swapStorePath),
        ] as const),
      ),
      Promise.all(
        swapExtras.map(async (file) => [
          fileKey(file),
          await checkQuantPartsOnDisk(modelId, file, defaultPath, swapStorePath),
        ] as const),
      ),
      Promise.all(
        primary
          .map((file) => {
            const match = bundledEngram.get(fileKey(file));
            if (!match) return null;
            return { file, stripped: stripBundledEngramShard(file, match) };
          })
          .filter((item): item is { file: GgufFile; stripped: GgufFile } => item !== null)
          .map(async ({ file, stripped }) => [
            fileKey(file),
            await checkQuantPartsOnDisk(modelId, stripped, defaultPath, swapStorePath),
          ] as const),
      ),
    ]);
    const disk = new Map<string, { allComplete: boolean; anyExists: boolean }>([
      ...primaryEntries,
      ...swapEntries,
    ]);
    const diskStripped = new Map<string, { allComplete: boolean; anyExists: boolean }>(strippedEntries);
    setConfirmPlan({
      primary,
      extras,
      extraChecked,
      bundledEngram,
      replaceBundledEngram: true,
      disk,
      diskStripped,
      defaultPath,
      swapStorePath,
    });
  }, [detailInfo]);

  const toggleExtra = useCallback((key: string) => {
    setConfirmPlan((prev) => {
      if (!prev) return prev;
      const target = prev.extras.find((f) => fileKey(f) === key);
      const next = new Set(prev.extraChecked);

      // When downloading a quant that bundles an Engram shard, SWAP rows act as a
      // single-choice replacement by default so users never accidentally queue two
      // 200 GB tables or re-download the precision already inside the quant.
      if (target && isSwapRole(target) && prev.bundledEngram.size > 0 && prev.replaceBundledEngram) {
        if (next.has(key)) {
          next.delete(key);
          return { ...prev, extraChecked: next };
        }
        const swapOnDisk = prev.disk.get(key)?.allComplete ?? false;
        const alreadyBundledEverywhere =
          prev.primary.length > 0
          && prev.primary.every((q) => {
            const m = prev.bundledEngram.get(fileKey(q));
            return m && fileKey(m.matchingSwap) === key;
          });
        // Clear any previously selected SWAP so only one replacement is active.
        for (const extra of prev.extras) {
          if (isSwapRole(extra)) next.delete(fileKey(extra));
        }
        // Picking the precision already bundled in the quant (and not already on disk
        // in the SWAP store) simply reverts to keeping the bundled shard.
        if (!alreadyBundledEverywhere || swapOnDisk) {
          next.add(key);
        }
        return { ...prev, extraChecked: next };
      }

      if (next.has(key)) next.delete(key);
      else next.add(key);
      return { ...prev, extraChecked: next };
    });
  }, []);

  const toggleReplaceBundledEngram = useCallback(() => {
    setConfirmPlan((prev) => (prev ? { ...prev, replaceBundledEngram: !prev.replaceBundledEngram } : prev));
  }, []);

  const activeSwap = useMemo(() => {
    if (!confirmPlan || !confirmPlan.replaceBundledEngram || confirmPlan.bundledEngram.size === 0) {
      return null;
    }
    const checkedSwaps = confirmPlan.extras.filter(
      (f) => isSwapRole(f) && confirmPlan.extraChecked.has(fileKey(f)),
    );
    return checkedSwaps.length === 1 ? checkedSwaps[0] : null;
  }, [confirmPlan]);

  const runDownload = useCallback(async () => {
    if (!confirmPlan || !selectedId) return;
    const { hfAuthor } = parseHfRepoParts(selectedId);
    const checkedExtras = confirmPlan.extras.filter((f) => confirmPlan.extraChecked.has(fileKey(f)));

    // Build effective primary payloads (stripping the bundled Engram shard when replacing).
    const primaryPlan = confirmPlan.primary.map((file) => {
      const key = fileKey(file);
      const match = activeSwap ? confirmPlan.bundledEngram.get(key) : undefined;
      const effective = match ? stripBundledEngramShard(file, match) : file;
      const disk = match ? confirmPlan.diskStripped.get(key) : confirmPlan.disk.get(key);
      return { original: file, effective, replaced: Boolean(match), disk };
    });

    if (primaryPlan.length === 0 && checkedExtras.length === 0) {
      setConfirmPlan(null);
      return;
    }
    setConfirmBusy(true);
    let queued = 0;
    let skipped = 0;
    let pinned = 0;
    const queuedFiles: GgufFile[] = [];
    try {
      for (const item of primaryPlan) {
        if (item.disk?.allComplete) {
          skipped += 1;
          continue;
        }
        await invoke<string[]>('start_quant_download', {
          hfModelId: selectedId,
          hfAuthor,
          quantType: item.effective.type,
          ggufFile: item.effective,
        });
        queued += 1;
        queuedFiles.push(item.effective);
      }

      for (const extra of checkedExtras) {
        const disk = confirmPlan.disk.get(fileKey(extra));
        if (disk?.allComplete) {
          skipped += 1;
          continue;
        }
        try {
          await invoke<string[]>('start_quant_download', {
            hfModelId: selectedId,
            hfAuthor,
            quantType: extra.type,
            ggufFile: extra,
          });
          queued += 1;
          queuedFiles.push(extra);
        } catch (err) {
          // If the chosen SWAP is already queued/downloading for another quant, treat it
          // as satisfied so we still pin it to the newly queued quant(s) below.
          const msg = typeof err === 'string' ? err : '';
          if (msg.startsWith('All parts already downloaded')) {
            skipped += 1;
          } else {
            throw err;
          }
        }
      }

      // Pin the chosen SWAP Engram to each replaced quant so launch + FIT use `--ple`
      // as soon as the SWAP file is on disk (including when it was already downloaded).
      if (activeSwap && confirmPlan.defaultPath && confirmPlan.swapStorePath) {
        const swapPart = getDownloadParts(activeSwap)[0];
        if (swapPart) {
          const swapDest = await buildSwapDestPathWithRoot(
            confirmPlan.swapStorePath,
            selectedId,
            swapPart.fileName,
          );
          if (swapDest) {
            for (const item of primaryPlan) {
              if (!item.replaced) continue;
              const firstPart = getDownloadParts(item.effective)[0];
              if (!firstPart) continue;
              const modelPath = await buildDownloadDestPathWithRoot(
                confirmPlan.defaultPath,
                selectedId,
                firstPart.pathInRepo,
              );
              if (modelPath) {
                await invoke('set_companion_pin', {
                  modelPath,
                  role: 'engram',
                  path: swapDest,
                });
                pinned += 1;
              }
            }
          }
        }
      }

      if (queued === 0) {
        showToast(
          pinned > 0
            ? `✓ ALREADY ON DISK · PINNED ${activeSwap?.type ?? 'ENGRAM'} SWAP`
            : skipped > 0
              ? '✓ ALREADY DOWNLOADED'
              : 'NOTHING TO DOWNLOAD',
        );
      } else {
        showToast(downloadToastLabel(queuedFiles));
      }
      setSelectedFiles(new Set());
      setConfirmPlan(null);
    } catch (e) {
      console.error('Download failed:', e);
      showToast(`DOWNLOAD FAILED: ${typeof e === 'string' ? e : 'unknown error'}`);
    } finally {
      setConfirmBusy(false);
    }
  }, [confirmPlan, activeSwap, selectedId, showToast]);

  const allFiles = useMemo(() => {
    if (!detailInfo) return [] as GgufFile[];
    return [...(detailInfo.gguf_files || [])].sort((a, b) => a.size_bytes - b.size_bytes);
  }, [detailInfo]);

  const quantFiles = useMemo(() => allFiles.filter(isQuantRole), [allFiles]);
  const extraFiles = useMemo(() => allFiles.filter((f) => !isQuantRole(f)), [allFiles]);
  const repoBytes = useMemo(() => allFiles.reduce((sum, f) => sum + f.size_bytes, 0), [allFiles]);

  const selectedList = useMemo(
    () => allFiles.filter((f) => selectedFiles.has(fileKey(f))),
    [allFiles, selectedFiles],
  );
  const selectedBytes = useMemo(
    () => selectedList.reduce((sum, f) => sum + f.size_bytes, 0),
    [selectedList],
  );

  const selectedSearchModel = useMemo(() => results.find(m => m.id === selectedId), [results, selectedId]);

  const { confirmTotal, confirmSaved } = useMemo(() => {
    if (!confirmPlan) return { confirmTotal: 0, confirmSaved: 0 };
    let total = 0;
    let saved = 0;
    for (const file of confirmPlan.primary) {
      const key = fileKey(file);
      const match = activeSwap ? confirmPlan.bundledEngram.get(key) : undefined;
      const effective = match ? stripBundledEngramShard(file, match) : file;
      const disk = match ? confirmPlan.diskStripped.get(key) : confirmPlan.disk.get(key);
      if (!disk?.allComplete) total += effective.size_bytes;
      if (match) saved += match.shard.size_bytes;
    }
    for (const extra of confirmPlan.extras) {
      const key = fileKey(extra);
      if (!confirmPlan.extraChecked.has(key)) continue;
      if (!confirmPlan.disk.get(key)?.allComplete) {
        total += extra.size_bytes;
      }
    }
    return { confirmTotal: total, confirmSaved: saved };
  }, [confirmPlan, activeSwap]);

  const checkedSwapCount = useMemo(() => {
    if (!confirmPlan) return 0;
    return confirmPlan.extras.filter(
      (f) => isSwapRole(f) && confirmPlan.extraChecked.has(fileKey(f)),
    ).length;
  }, [confirmPlan]);

  return (
    <div className="flex flex-col h-full">
      {toast && (
        <div className="hub-toast absolute top-4 right-4 z-50 px-3 py-1.5 font-mono tracking-wider rounded-sm toast-enter">
          {toast}
        </div>
      )}

      {confirmPlan && (
        <div className="absolute inset-0 z-50 flex items-center justify-center bg-black/60 fade-in">
          <div className="hub-confirm gunmetal-card p-5 max-w-xl w-full mx-4 border rounded-sm flex flex-col max-h-[80%]">
            <div className="hub-confirm-title font-mono tracking-wider uppercase mb-2">
              ⬇ DOWNLOAD FROM THIS REPO
            </div>

            <div className="overflow-y-auto eink-scrollbar min-h-0 flex-1 pr-1">
              {confirmPlan.primary.length > 0 && (
                <div className="hub-confirm-sect font-mono tracking-wider uppercase">MODEL WEIGHTS</div>
              )}
              {confirmPlan.primary.map((file) => {
                const key = fileKey(file);
                const match = confirmPlan.bundledEngram.get(key);
                const replaced = Boolean(activeSwap && match);
                const effective = replaced && match ? stripBundledEngramShard(file, match) : file;
                const disk = replaced ? confirmPlan.diskStripped.get(key) : confirmPlan.disk.get(key);
                const status = disk?.allComplete
                  ? 'ON DISK — SKIPPED'
                  : replaced && match && activeSwap
                    ? `SKIP SHARD ${match.shardIndex} (${match.matchingSwap.type} → ${activeSwap.type})`
                    : disk?.anyExists
                      ? 'REPLACES EXISTING PARTS'
                      : '';
                const totalShards = shardCount(file);
                const keptShards = shardCount(effective);
                return (
                  <div key={key} className="hub-confirm-row flex items-center justify-between gap-2 py-1">
                    <div className="flex items-center gap-2 min-w-0">
                      <QuantBadge type={file.type} />
                      <span className="hub-confirm-fallback font-mono truncate">{formatSize(effective.size_bytes)}</span>
                      {totalShards > 1 && (
                        <span className="hub-file-shards shrink-0 rounded-sm border px-1 py-0.5 font-mono">
                          {replaced ? `${keptShards} OF ${totalShards} SHARDS` : `${totalShards} SHARDS`}
                        </span>
                      )}
                    </div>
                    {status && (
                      <span
                        className={`${replaced ? 'hub-confirm-swap-note' : 'hub-confirm-status'} font-mono shrink-0`}
                      >
                        {status}
                      </span>
                    )}
                  </div>
                );
              })}

              {confirmPlan.bundledEngram.size > 0 && checkedSwapCount > 0 && (
                <label className="hub-confirm-swap-toggle flex items-center gap-2 py-1.5 mt-1 cursor-pointer font-mono">
                  <input
                    type="checkbox"
                    className="hub-file-check"
                    checked={confirmPlan.replaceBundledEngram}
                    onChange={toggleReplaceBundledEngram}
                  />
                  <span>
                    {activeSwap
                      ? `REPLACE BUNDLED ENGRAM SHARD WITH ${activeSwap.type} (ATTACH VIA --PLE)`
                      : 'REPLACE BUNDLED ENGRAM SHARD (PICK ONE SWAP BELOW)'}
                  </span>
                </label>
              )}

              {confirmPlan.extras.length > 0 && (
                <>
                  <div className="hub-confirm-sect hub-confirm-sect--extras font-mono tracking-wider uppercase mt-3">
                    ALSO IN THIS REPO ({confirmPlan.extras.length})
                  </div>
                  <p className="hub-confirm-note font-mono py-1">
                    {confirmPlan.bundledEngram.size > 0
                      ? 'OPTIONAL — PICK A SWAP BELOW TO REPLACE THE PACK\u2019S BUNDLED ENGRAM SHARD'
                      : 'OPTIONAL — NOTHING HERE IS NEEDED TO RUN A QUANT'}
                  </p>
                  {confirmPlan.extras.map((file) => {
                    const key = fileKey(file);
                    const role = roleOf(file);
                    const checked = confirmPlan.extraChecked.has(key);
                    const onDisk = confirmPlan.disk.get(key)?.allComplete ?? false;
                    const isBundledForAll =
                      isSwapRole(file)
                      && confirmPlan.primary.length > 0
                      && confirmPlan.primary.every((q) => {
                        const m = confirmPlan.bundledEngram.get(fileKey(q));
                        return m && fileKey(m.matchingSwap) === key;
                      });
                    const isActiveReplacement = Boolean(activeSwap && fileKey(activeSwap) === key);
                    const rowTag = isActiveReplacement
                      ? onDisk
                        ? 'REPLACES · ON DISK'
                        : 'REPLACES'
                      : onDisk
                        ? 'ON DISK'
                        : isBundledForAll && !activeSwap
                          ? 'BUNDLED'
                          : '';
                    return (
                      <label
                        key={key}
                        className={`hub-confirm-row hub-confirm-row--extra flex items-center gap-2 py-1 cursor-pointer${
                          isActiveReplacement ? ' hub-confirm-row--swap-active' : ''
                        }`}
                      >
                        <input
                          type="checkbox"
                          className="hub-file-check"
                          checked={checked}
                          onChange={() => toggleExtra(key)}
                        />
                        <span className={`hub-role hub-role--${role}`} title={roleHint(file)}>
                          {roleBadgeText(file)}
                        </span>
                        <QuantBadge type={file.type} />
                        {folderAddsInfo(file) && <span className="hub-file-folder">{file.folder}/</span>}
                        {rowTag && (
                          <span
                            className={`${
                              isActiveReplacement ? 'hub-confirm-swap-tag' : 'hub-confirm-status'
                            } font-mono shrink-0`}
                          >
                            {rowTag}
                          </span>
                        )}
                        <span className="hub-confirm-fallback font-mono ml-auto">{formatSize(file.size_bytes)}</span>
                      </label>
                    );
                  })}
                </>
              )}
            </div>

            <div className="hub-confirm-total font-mono tracking-wider mt-2 pt-2 flex items-center justify-between gap-2">
              <span>TOTAL {formatSize(confirmTotal)}</span>
              {confirmSaved > 0 && (
                <span className="hub-confirm-saved">SAVED {formatSize(confirmSaved)}</span>
              )}
            </div>

            <div className="flex items-center gap-2 justify-end mt-2">
              <button
                type="button"
                onClick={() => setConfirmPlan(null)}
                className="hub-confirm-cancel px-3 py-1.5 font-mono tracking-wider border rounded-sm transition-colors"
              >
                CANCEL
              </button>
              <button
                type="button"
                onClick={runDownload}
                disabled={confirmBusy}
                className="hub-confirm-go px-3 py-1.5 font-mono tracking-wider border rounded-sm transition-colors disabled:opacity-40"
              >
                {confirmBusy ? 'QUEUEING...' : 'DOWNLOAD'}
              </button>
            </div>
          </div>
        </div>
      )}

      <div className={hubStyles.searchBar}>
        <div className={hubStyles.searchInputWrap}>
          <span className={hubStyles.searchIcon}><IconSearch /></span>
          <input
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => e.key === 'Enter' && void doSearch()}
            placeholder="Search Hugging Face GGUF models…"
            className={`theme-input ${hubStyles.searchInput}`}
          />
        </div>
        <button
          type="button"
          onClick={() => void doSearch()}
          disabled={loading || !query.trim()}
          className="hub-searchbar-btn px-3.5 py-1.5 tracking-wider border rounded-sm transition-colors disabled:opacity-40 disabled:cursor-not-allowed whitespace-nowrap type-tiny font-semibold"
        >
          {loading && resultsMode === 'search' ? 'SEARCHING…' : 'SEARCH'}
        </button>

        <div className={hubStyles.sortGroup}>
          {SORT_OPTIONS.map((opt) => (
            <button
              key={opt.key}
              type="button"
              onClick={() => {
                setSortBy(opt.key);
                if (query.trim()) void doSearch(opt.key);
              }}
              className={`${hubStyles.sortBtn} transition-colors ${
                sortBy === opt.key ? 'value-chip-active' : 'value-chip'
              }`}
              title={`Sort by ${opt.label}`}
            >
              <SortIcon sortKey={opt.key} />
              <span>{opt.label}</span>
            </button>
          ))}
        </div>
      </div>

      <div ref={splitContainerRef} className="flex flex-1 overflow-hidden min-h-0">
        <div
          className="flex flex-col eink-panel-wrapper flex-shrink-0 min-h-0"
          style={{ width: panelWidth }}
        >
          <div className="hub-results-head px-3 py-1.5 border-b flex items-center justify-between flex-shrink-0">
            <span className="hub-results-count tracking-wider uppercase">
              {resultsMode === 'trending' ? `TRENDING ON HF (${results.length})` : `RESULTS (${results.length})`}
            </span>
            {resultsMode === 'trending' && (
              <button
                type="button"
                onClick={() => void loadTrending(true)}
                disabled={loading}
                className={hubStyles.refreshBtn}
                title="Refresh trending GGUF models from Hugging Face"
                aria-label="Refresh trending models"
              >
                <IconRefresh />
              </button>
            )}
          </div>

          <div className={`${hubStyles.resultList} eink-scrollbar`}>
            {!loading && results.length === 0 && (
              <div className="hub-empty flex items-center justify-center h-full">
                <p className="hub-empty-text italic text-center py-8 px-4">
                  {query ? 'NO RESULTS FOUND' : 'NO TRENDING GGUF MODELS AVAILABLE'}
                </p>
              </div>
            )}

            {loading && (
              <div className="flex items-center justify-center h-full">
                <span className="hub-busy hub-search-pulse">
                  {resultsMode === 'trending' ? 'LOADING TRENDING…' : 'SEARCHING…'}
                </span>
              </div>
            )}

            {results.map((model) => {
              const files = model.gguf_files || [];
              const quants = files.filter(isQuantRole);
              const extras = files.length - quants.length;
              const { repoName } = parseHfRepoParts(model.id);
              const isSelected = selectedId === model.id;
              return (
                <button
                  key={model.id}
                  type="button"
                  onClick={() => setSelectedId(model.id)}
                  className={`${hubStyles.resultRow} ${isSelected ? hubStyles.resultRowSelected : ''} hub-result-enter`}
                  title={model.id}
                >
                  <div className={hubStyles.resultTop}>
                    <span className={hubStyles.resultName}>{repoName}</span>
                    {quants.length > 0 && (
                      <span className={hubStyles.resultQuantPill}>
                        {quants.length}Q
                      </span>
                    )}
                  </div>

                  <div className={hubStyles.resultSub}>
                    <span className={hubStyles.resultAuthor}>{model.author}</span>
                    <span className={hubStyles.resultStat}>
                      <IconDownload />
                      {formatNum(model.downloads)}
                    </span>
                    <span className={hubStyles.resultStat}>
                      <IconStar />
                      {formatNum(model.likes_count)}
                    </span>
                  </div>

                  {quants.length > 0 && (
                    <div className={hubStyles.resultBadges}>
                      {quants.slice(0, 3).map((gf, i) => (
                        <QuantBadge key={`${gf.type}-${i}`} type={gf.type} />
                      ))}
                      {quants.length > 3 && (
                        <span className={hubStyles.resultOverflow}>+{quants.length - 3}</span>
                      )}
                      {extras > 0 && (
                        <span className={hubStyles.resultOverflow}>· +{extras} ext</span>
                      )}
                    </div>
                  )}
                </button>
              );
            })}
          </div>
        </div>

        <div
          role="separator"
          aria-orientation="vertical"
          aria-valuenow={panelWidth}
          aria-label="Resize search results and quant list panels"
          className={`catalog-split-handle${isDragging ? ' is-dragging' : ''}`}
          onMouseDown={(e) => {
            e.preventDefault();
            startDrag();
          }}
          onDoubleClick={resetWidth}
          title="Drag to resize · double-click to reset"
        />

        <div className="flex-1 min-w-0 min-h-0 flex flex-col">
          <div className="flex-1 min-h-0 eink-panel-wrapper overflow-hidden flex flex-col">
            {loadingDetail ? (
              <div key="loading-detail" className="flex items-center justify-center h-full fade-in">
                <span className="hub-busy font-mono hub-search-pulse">
                  LOADING MODEL INFO...
                </span>
              </div>
            ) : detailInfo ? (
              <div key={detailInfo.id} className={`${hubStyles.detailWrap} fade-in`}>
                <div className={`${hubStyles.detailHeaderCard} industrial-panel-face`}>
                  <div className="hub-detail-head flex items-start justify-between gap-3 mb-2 pb-2 border-b shrink-0">
                    <div className="min-w-0">
                      <h2 className={hubStyles.detailTitle}>{detailInfo.id}</h2>
                      <span className="hub-detail-author">{detailInfo.author}</span>
                    </div>
                    <div className="flex items-center gap-2 shrink-0">
                      <button
                        type="button"
                        onClick={checkUpdates}
                        disabled={checkingUpdates}
                        className="hub-detail-check rounded-sm border px-2 py-1 font-mono transition-colors whitespace-nowrap disabled:opacity-40 disabled:cursor-not-allowed"
                      >
                        {checkingUpdates ? 'CHECKING...' : 'CHECK UPDATES'}
                      </button>
                      <button
                        type="button"
                        onClick={() => handleOpenHfPage(detailInfo.id)}
                        className="hub-detail-hf rounded-sm border px-2 py-1 font-mono transition-colors whitespace-nowrap"
                      >
                        VIEW ON HF ↗
                      </button>
                    </div>
                  </div>
                  {hfUpdates && hfUpdates.localCopyCount > 0 && hfUpdates.updateCount > 0 && (
                    <div className="hub-detail-updates mb-2 pb-2 border-b shrink-0">
                      <div className="hub-detail-updates-text font-mono tracking-wider">
                        ⚠ {hfUpdates.updateCount} OF {hfUpdates.localCopyCount} LOCAL QUANT{hfUpdates.localCopyCount > 1 ? 'S' : ''} OUT OF DATE ON HF
                      </div>
                    </div>
                  )}

                  <div className="shrink-0">
                    <ModelStatsRow
                      downloads={detailInfo.downloads}
                      likes={detailInfo.likes_count}
                      quants={quantFiles.length}
                      extras={extraFiles.length}
                      totalBytes={repoBytes}
                    />
                  </div>
                </div>

                {detailInfo.description && (
                  <div className="hub-detail-desc mb-2 pb-2 border-b shrink-0">
                    <p className="hub-detail-desc-text font-mono leading-relaxed line-clamp-3">
                      {detailInfo.description.slice(0, 500)}{detailInfo.description.length > 500 ? '...' : ''}
                    </p>
                  </div>
                )}

                <h3 className="hub-quant-head font-mono tracking-wider uppercase mb-2 flex items-center gap-2 shrink-0">
                  <span>QUANTS ({quantFiles.length})</span>
                  {loadingQuantDates && (
                    <span className="hub-quant-dates normal-case tracking-normal">dates…</span>
                  )}
                  {extraFiles.length > 0 && (
                    <button
                      type="button"
                      onClick={() => setShowExtras((prev) => !prev)}
                      className={`hub-extras-toggle font-mono ml-auto rounded-sm border transition-colors ${
                        showExtras ? 'hub-extras-toggle--on' : ''
                      }`}
                      title="Draft heads, swap pieces and sidecars this repo also ships"
                      aria-expanded={showExtras}
                    >
                      {showExtras ? '▾' : '▸'} EXTRAS ({extraFiles.length})
                    </button>
                  )}
                </h3>

                <div className={`${hubStyles.detailScroll} eink-scrollbar`}>
                  {quantFiles.map((file) => {
                    const diskCheck = diskChecks?.get(fileKey(file)) ?? null;
                    const matchType = diskCheck?.matchType ?? 'none';
                    const hfUpdate = (matchType !== 'none')
                      ? (hfUpdates?.files.find(f => f.quantType === file.type) ?? null)
                      : null;
                    return (
                      <HubFileRow
                        key={fileKey(file)}
                        file={file}
                        loadingDates={loadingQuantDates}
                        diskCheck={diskCheck}
                        updated={Boolean(hfUpdate?.hasUpdate)}
                        selected={selectedFiles.has(fileKey(file))}
                        onToggle={() => toggleSelect(file)}
                        onDownload={() => { void openConfirm([file], detailInfo.id); }}
                        onPatch={() => { void handleXetUpdate(detailInfo.id, file); }}
                      />
                    );
                  })}

                  {quantFiles.length === 0 && (
                    <p className="hub-file-empty font-mono italic py-4 text-center">
                      NO LAUNCHABLE QUANT IN THIS REPO
                    </p>
                  )}

                  {showExtras && extraFiles.length > 0 && (
                    <div className="hub-extras mt-3">
                      <h4 className="hub-extras-head font-mono tracking-wider uppercase mb-1">
                        EXTRAS ({extraFiles.length}) · NOT MODEL WEIGHTS
                      </h4>
                      {extraFiles.map((file) => (
                        <HubFileRow
                          key={fileKey(file)}
                          file={file}
                          loadingDates={loadingQuantDates}
                          diskCheck={null}
                          updated={false}
                          selected={selectedFiles.has(fileKey(file))}
                          onToggle={() => toggleSelect(file)}
                          onDownload={() => { void openConfirm([file], detailInfo.id); }}
                          onPatch={() => {}}
                        />
                      ))}
                    </div>
                  )}
                </div>
              </div>
            ) : selectedSearchModel ? (
              <div key="placeholder-detail" className="hub-detail-empty flex items-center justify-center h-full fade-in">
                <p className="hub-detail-empty-text font-mono italic">CLICK A MODEL TO LOAD DETAILS</p>
              </div>
            ) : (
              <div key="empty-detail" className="hub-detail-empty flex items-center justify-center h-full fade-in">
                <p className="hub-detail-empty-text font-mono italic">SELECT A MODEL TO VIEW DETAILS</p>
              </div>
            )}
          </div>

          {detailInfo && selectedList.length > 0 && (
            <div className="hub-selection-bar flex items-center gap-2 px-4 py-2 border-t flex-shrink-0">
              <span className="hub-selection-count font-mono tracking-wider">
                {selectedList.length} SELECTED · {formatSize(selectedBytes)}
              </span>
              <div className="flex-1" />
              <button
                type="button"
                onClick={() => setSelectedFiles(new Set())}
                className="hub-selection-clear px-2 py-1 font-mono tracking-wider border rounded-sm transition-colors"
              >
                CLEAR
              </button>
              <button
                type="button"
                onClick={() => { if (detailInfo) void openConfirm(selectedList, detailInfo.id); }}
                className="hub-selection-download px-3 py-1 font-mono tracking-wider border rounded-sm transition-colors"
              >
                ⬇ DOWNLOAD SELECTED
              </button>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
