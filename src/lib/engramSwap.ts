import type { GgufFile, GgufShard } from './types';

export interface BundledEngramMatch {
  /** The shard inside the quant pack that holds the bundled Engram/PLE table. */
  shard: GgufShard;
  /** 1-based shard index inside the quant's shard list (e.g. 7 of 7, or 8 of 9). */
  shardIndex: number;
  /** Total shard count of the full quant pack. */
  shardCount: number;
  /** Repo SWAP artifact whose exact byte size matches the bundled shard. */
  matchingSwap: GgufFile;
}

export function isSwapRole(file: GgufFile): boolean {
  return file.role === 'swap';
}

/**
 * Identify which shard inside a sharded quant holds its bundled Engram/PLE table by
 * matching exact byte size against the repo's standalone `SWAP` artifacts.
 *
 * Unsloth's standalone `engram/*.gguf_file` tables differ from the bundled shard by only
 * two header `u16` values (`split.no`, `split.count`), so byte size matches 1-to-1 even
 * when the table is not the final shard (e.g. shard 8 of 9 in UD-Q4_K_XL / Q8_0 / BF16).
 */
export function detectBundledEngram(
  quant: GgufFile,
  swapFiles: GgufFile[],
): BundledEngramMatch | null {
  const shards = quant.shards;
  if (!shards || shards.length < 2 || swapFiles.length === 0) return null;

  // Map exact byte size -> swap file; drop any size shared by two swaps as ambiguous.
  const swapBySize = new Map<number, GgufFile | null>();
  for (const swap of swapFiles) {
    if (swap.size_bytes <= 0) continue;
    swapBySize.set(swap.size_bytes, swapBySize.has(swap.size_bytes) ? null : swap);
  }

  let match: BundledEngramMatch | null = null;
  for (let i = 0; i < shards.length; i += 1) {
    const shard = shards[i];
    const swap = swapBySize.get(shard.size_bytes);
    if (!swap) continue;
    if (match) return null; // More than one shard matched — refuse to guess.
    match = {
      shard,
      shardIndex: i + 1,
      shardCount: shards.length,
      matchingSwap: swap,
    };
  }
  return match;
}

/**
 * Return a copy of `quant` with its bundled Engram shard omitted so only the remaining
 * model-weight shards are queued for download.
 */
export function stripBundledEngramShard(
  quant: GgufFile,
  match: BundledEngramMatch,
): GgufFile {
  const shards = (quant.shards || []).filter(
    (s) => s.pathInRepo !== match.shard.pathInRepo,
  );
  const size_bytes = shards.reduce((sum, s) => sum + s.size_bytes, 0);
  return {
    ...quant,
    shards,
    shardCount: shards.length,
    size_bytes,
    url: shards[0]?.url ?? quant.url,
  };
}

export interface DiskPartStatus {
  allComplete: boolean;
  anyExists: boolean;
}

export interface EngramConfirmSelection {
  extraChecked: Set<string>;
  /** Omit the bundled Engram/PLE shard from every matched primary quant. */
  skipBundledEngram: boolean;
  /** True when the user explicitly toggled skip on; unchecking a SWAP preserves skip-in-full. */
  skipBundledPinned: boolean;
}

export interface PrimaryDownloadItem {
  original: GgufFile;
  effective: GgufFile;
  match?: BundledEngramMatch;
  /** True when this quant's bundled Engram shard is omitted (skipped in full or replaced). */
  skipped: boolean;
  /** True when this quant's bundled Engram shard is replaced by a single active SWAP extra. */
  replaced: boolean;
  disk?: DiskPartStatus;
}

export interface ResolvedEngramConfirm {
  checkedSwaps: GgufFile[];
  skipActive: boolean;
  activeSwap: GgufFile | null;
  skipInFull: boolean;
  /** Bytes of bundled Engram shards that are not already complete on disk. */
  bundledBytes: number;
  primaryItems: PrimaryDownloadItem[];
  confirmTotal: number;
  confirmSaved: number;
}

/**
 * Compute all bundled-Engram matches across the selected primary quants.
 */
export function mapBundledEngrams(
  primary: GgufFile[],
  extras: GgufFile[],
  keyOf: (f: GgufFile) => string,
): Map<string, BundledEngramMatch> {
  const swaps = extras.filter(isSwapRole);
  const out = new Map<string, BundledEngramMatch>();
  if (swaps.length === 0) return out;
  for (const quant of primary) {
    const match = detectBundledEngram(quant, swaps);
    if (match) out.set(keyOf(quant), match);
  }
  return out;
}

/**
 * Initial confirm-modal selection: keep the bundled Engram shard by default unless the
 * user pre-selected a SWAP alongside the quant, in which case default to replacing it.
 */
export function initEngramConfirmSelection(
  extras: GgufFile[],
  extraChecked: Set<string>,
  bundledEngram: Map<string, BundledEngramMatch>,
  keyOf: (f: GgufFile) => string,
): EngramConfirmSelection {
  const hasCheckedSwap = extras.some(
    (f) => isSwapRole(f) && extraChecked.has(keyOf(f)),
  );
  return {
    extraChecked: new Set(extraChecked),
    skipBundledEngram: bundledEngram.size > 0 && hasCheckedSwap,
    skipBundledPinned: false,
  };
}

/**
 * Explicitly toggle skipping the bundled Engram shard (with or without a SWAP selected).
 */
export function toggleSkipBundledEngram(
  state: EngramConfirmSelection,
): EngramConfirmSelection {
  const nextSkip = !state.skipBundledEngram;
  return {
    extraChecked: new Set(state.extraChecked),
    skipBundledEngram: nextSkip,
    skipBundledPinned: nextSkip,
  };
}

/**
 * Toggle an extra row in the confirm modal while keeping bundled-Engram skip/replace
 * semantics coherent:
 * - Non-SWAP extras toggle independently.
 * - Checking a SWAP when no SWAP was checked (or while skipping) switches to single-choice
 *   replacement and turns skip on.
 * - Unchecking the last SWAP reverts skip only if the user hadn't explicitly pinned skip on.
 * - Picking the precision already bundled everywhere (and not on disk in the SWAP store)
 *   reverts to keeping the bundled shard instead of downloading a duplicate copy.
 */
export function toggleConfirmExtra(
  state: EngramConfirmSelection,
  args: {
    key: string;
    primary: GgufFile[];
    extras: GgufFile[];
    bundledEngram: Map<string, BundledEngramMatch>;
    disk: Map<string, DiskPartStatus>;
    keyOf: (f: GgufFile) => string;
  },
): EngramConfirmSelection {
  const { key, primary, extras, bundledEngram, disk, keyOf } = args;
  const target = extras.find((f) => keyOf(f) === key);
  const next = new Set(state.extraChecked);

  if (!target || !isSwapRole(target) || bundledEngram.size === 0) {
    if (next.has(key)) next.delete(key);
    else next.add(key);
    return { ...state, extraChecked: next };
  }

  const prevCheckedSwaps = extras.filter(
    (f) => isSwapRole(f) && state.extraChecked.has(keyOf(f)),
  );

  if (next.has(key)) {
    next.delete(key);
    const remainingSwaps = prevCheckedSwaps.length - 1;
    const skipBundledEngram =
      remainingSwaps === 0 && !state.skipBundledPinned
        ? false
        : state.skipBundledEngram;
    return {
      extraChecked: next,
      skipBundledEngram,
      skipBundledPinned: state.skipBundledPinned,
    };
  }

  // User already checked a SWAP and explicitly unchecked skip to download both bundled + SWAPs.
  if (!state.skipBundledEngram && prevCheckedSwaps.length > 0) {
    next.add(key);
    return { ...state, extraChecked: next };
  }

  for (const extra of extras) {
    if (isSwapRole(extra)) next.delete(keyOf(extra));
  }

  const swapOnDisk = disk.get(key)?.allComplete ?? false;
  const alreadyBundledEverywhere =
    primary.length > 0 &&
    primary.every((q) => {
      const m = bundledEngram.get(keyOf(q));
      return Boolean(m && keyOf(m.matchingSwap) === key);
    });

  if (alreadyBundledEverywhere && !swapOnDisk) {
    return {
      extraChecked: next,
      skipBundledEngram: false,
      skipBundledPinned: false,
    };
  }

  next.add(key);
  return {
    extraChecked: next,
    skipBundledEngram: true,
    skipBundledPinned: state.skipBundledPinned,
  };
}

/**
 * Derive effective download payloads, totals, and savings from the confirm-modal state.
 * Shared by preview rendering and actual download queueing so they never drift apart.
 */
export function resolveEngramConfirmState(args: {
  primary: GgufFile[];
  extras: GgufFile[];
  extraChecked: Set<string>;
  bundledEngram: Map<string, BundledEngramMatch>;
  skipBundledEngram: boolean;
  disk: Map<string, DiskPartStatus>;
  diskStripped: Map<string, DiskPartStatus>;
  keyOf: (f: GgufFile) => string;
}): ResolvedEngramConfirm {
  const {
    primary,
    extras,
    extraChecked,
    bundledEngram,
    skipBundledEngram,
    disk,
    diskStripped,
    keyOf,
  } = args;

  const checkedSwaps = extras.filter(
    (f) => isSwapRole(f) && extraChecked.has(keyOf(f)),
  );
  const skipActive = bundledEngram.size > 0 && skipBundledEngram;
  const activeSwap = skipActive && checkedSwaps.length === 1 ? checkedSwaps[0] : null;
  const skipInFull = skipActive && checkedSwaps.length === 0;

  let bundledBytes = 0;
  let confirmTotal = 0;
  let confirmSaved = 0;

  const primaryItems: PrimaryDownloadItem[] = primary.map((file) => {
    const key = keyOf(file);
    const match = bundledEngram.get(key);
    const fullOnDisk = disk.get(key)?.allComplete ?? false;
    if (match && !fullOnDisk) bundledBytes += match.shard.size_bytes;
    const skipped = Boolean(skipActive && match);
    const replaced = Boolean(activeSwap && match);
    const effective = skipped && match ? stripBundledEngramShard(file, match) : file;
    const itemDisk = skipped ? diskStripped.get(key) : disk.get(key);
    if (!itemDisk?.allComplete) confirmTotal += effective.size_bytes;
    if (skipped && match && !fullOnDisk) confirmSaved += match.shard.size_bytes;
    return {
      original: file,
      effective,
      match,
      skipped,
      replaced,
      disk: itemDisk,
    };
  });

  for (const extra of extras) {
    const key = keyOf(extra);
    if (!extraChecked.has(key)) continue;
    if (!disk.get(key)?.allComplete) {
      confirmTotal += extra.size_bytes;
    }
  }

  return {
    checkedSwaps,
    skipActive,
    activeSwap,
    skipInFull,
    bundledBytes,
    primaryItems,
    confirmTotal,
    confirmSaved,
  };
}
