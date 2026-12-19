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
