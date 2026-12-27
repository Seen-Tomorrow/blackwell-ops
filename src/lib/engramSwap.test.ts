import { describe, expect, it } from 'vitest';
import type { GgufFile, GgufShard } from './types';
import {
  detectBundledEngram,
  initEngramConfirmSelection,
  mapBundledEngrams,
  resolveEngramConfirmState,
  stripBundledEngramShard,
  toggleConfirmExtra,
  toggleSkipBundledEngram,
  type DiskPartStatus,
} from './engramSwap';

function shard(name: string, size: number): GgufShard {
  return {
    fileName: name,
    pathInRepo: `UD-Q2_K_XL/${name}`,
    size_bytes: size,
    url: `https://huggingface.co/unsloth/DeepSeek-V4.1-Flash-1214-GGUF/resolve/main/UD-Q2_K_XL/${name}`,
    lfsOid: `oid-${name}`,
  };
}

function swapFile(type: string, size: number): GgufFile {
  const file = `DeepSeek-V4.1-Flash-1214-engram-${type}.gguf_file`;
  return {
    type,
    size_bytes: size,
    url: `https://huggingface.co/unsloth/DeepSeek-V4.1-Flash-1214-GGUF/resolve/main/engram/${file}`,
    lfsOid: `oid-${type}`,
    shardCount: 1,
    folder: 'engram',
    role: 'swap',
  };
}

describe('engramSwap', () => {
  const swaps = [
    swapFile('IQ4_NL', 110_595_290_592),
    swapFile('Q5_K', 135_172_021_792),
    swapFile('Q6_K', 161_284_798_692),
    swapFile('MXFP8', 202_758_032_592),
    swapFile('Q8_0', 208_902_215_392),
    swapFile('BF16', 393_227_699_392),
  ];

  it('detects the final bundled Engram shard on 2-bit quants (7 of 7)', () => {
    const shards = [
      shard('model-00001-of-00007.gguf', 5_782_365),
      shard('model-00002-of-00007.gguf', 48_556_572_320),
      shard('model-00003-of-00007.gguf', 49_676_109_472),
      shard('model-00004-of-00007.gguf', 49_739_174_048),
      shard('model-00005-of-00007.gguf', 49_896_202_912),
      shard('model-00006-of-00007.gguf', 1_747_692_448),
      shard('model-00007-of-00007.gguf', 135_172_021_792),
    ];
    const quant: GgufFile = {
      type: 'Q2_K_XL',
      size_bytes: shards.reduce((s, p) => s + p.size_bytes, 0),
      url: shards[0].url,
      shards,
      shardCount: shards.length,
      role: 'quant',
    };

    const match = detectBundledEngram(quant, swaps);
    expect(match).not.toBeNull();
    expect(match!.shardIndex).toBe(7);
    expect(match!.shardCount).toBe(7);
    expect(match!.matchingSwap.type).toBe('Q5_K');

    const stripped = stripBundledEngramShard(quant, match!);
    expect(stripped.shardCount).toBe(6);
    expect(stripped.shards).toHaveLength(6);
    expect(stripped.size_bytes).toBe(quant.size_bytes - 135_172_021_792);
    expect(stripped.shards!.some((s) => s.fileName.includes('00007-of-'))).toBe(false);
  });

  it('detects a middle bundled Engram shard on 4-bit/Q8/BF16 quants (8 of 9)', () => {
    const shards = [
      shard('q4-00001-of-00009.gguf', 5_782_086),
      shard('q4-00002-of-00009.gguf', 48_129_640_000),
      shard('q4-00003-of-00009.gguf', 48_129_640_000),
      shard('q4-00004-of-00009.gguf', 48_129_640_000),
      shard('q4-00005-of-00009.gguf', 48_129_640_000),
      shard('q4-00006-of-00009.gguf', 48_129_640_000),
      shard('q4-00007-of-00009.gguf', 48_129_640_000),
      shard('q4-00008-of-00009.gguf', 208_902_215_392),
      shard('q4-00009-of-00009.gguf', 9_165_923_392),
    ];
    const quant: GgufFile = {
      type: 'Q4_K_XL',
      size_bytes: shards.reduce((s, p) => s + p.size_bytes, 0),
      url: shards[0].url,
      shards,
      shardCount: shards.length,
      role: 'quant',
    };

    const match = detectBundledEngram(quant, swaps);
    expect(match).not.toBeNull();
    expect(match!.shardIndex).toBe(8);
    expect(match!.shardCount).toBe(9);
    expect(match!.matchingSwap.type).toBe('Q8_0');

    const stripped = stripBundledEngramShard(quant, match!);
    expect(stripped.shardCount).toBe(8);
    expect(stripped.shards!.map((s) => s.fileName)).toContain('q4-00009-of-00009.gguf');
    expect(stripped.shards!.map((s) => s.fileName)).not.toContain('q4-00008-of-00009.gguf');
  });

  it('returns null for normal sharded models with no matching swap size', () => {
    const shards = [
      shard('plain-00001-of-00002.gguf', 40_000_000_000),
      shard('plain-00002-of-00002.gguf', 35_000_000_000),
    ];
    const quant: GgufFile = {
      type: 'Q4_K_M',
      size_bytes: 75_000_000_000,
      url: shards[0].url,
      shards,
      shardCount: 2,
      role: 'quant',
    };

    expect(detectBundledEngram(quant, swaps)).toBeNull();
    expect(mapBundledEngrams([quant], swaps, (f) => f.type).size).toBe(0);
  });

  it('refuses to guess if two shards match swap sizes', () => {
    const shards = [
      shard('dup-00001-of-00002.gguf', 135_172_021_792),
      shard('dup-00002-of-00002.gguf', 208_902_215_392),
    ];
    const quant: GgufFile = {
      type: 'WEIRD',
      size_bytes: 344_074_237_184,
      url: shards[0].url,
      shards,
      shardCount: 2,
      role: 'quant',
    };

    expect(detectBundledEngram(quant, swaps)).toBeNull();
  });

  describe('confirm modal selection (skip in full vs SWAP replacement)', () => {
    const keyOf = (f: GgufFile) => f.shards?.[0]?.pathInRepo || f.url;

    const q2Shards = [
      shard('model-00001-of-00007.gguf', 5_782_365),
      shard('model-00002-of-00007.gguf', 48_556_572_320),
      shard('model-00003-of-00007.gguf', 49_676_109_472),
      shard('model-00004-of-00007.gguf', 49_739_174_048),
      shard('model-00005-of-00007.gguf', 49_896_202_912),
      shard('model-00006-of-00007.gguf', 1_747_692_448),
      shard('model-00007-of-00007.gguf', 135_172_021_792),
    ];
    const q2WeightsBytes = q2Shards.slice(0, 6).reduce((s, p) => s + p.size_bytes, 0);
    const q2Quant: GgufFile = {
      type: 'Q2_K_XL',
      size_bytes: q2WeightsBytes + 135_172_021_792,
      url: q2Shards[0].url,
      shards: q2Shards,
      shardCount: 7,
      role: 'quant',
    };
    const draftExtra: GgufFile = {
      type: 'BF16',
      size_bytes: 1_500_000_000,
      url: 'https://huggingface.co/unsloth/DeepSeek-V4.1-Flash-1214-GGUF/resolve/main/dspark/draft-BF16.gguf',
      lfsOid: 'oid-draft',
      shardCount: 1,
      folder: 'dspark',
      role: 'draft',
    };
    const extras = [...swaps, draftExtra];
    const bundled = mapBundledEngrams([q2Quant], extras, keyOf);
    const emptyDisk = new Map<string, DiskPartStatus>();

    it('defaults to keeping the bundled shard, and lets users skip it in full without selecting a SWAP', () => {
      const init = initEngramConfirmSelection(extras, new Set(), bundled, keyOf);
      expect(init.skipBundledEngram).toBe(false);

      const initialResolved = resolveEngramConfirmState({
        primary: [q2Quant],
        extras,
        extraChecked: init.extraChecked,
        bundledEngram: bundled,
        skipBundledEngram: init.skipBundledEngram,
        disk: emptyDisk,
        diskStripped: emptyDisk,
        keyOf,
      });
      expect(initialResolved.skipActive).toBe(false);
      expect(initialResolved.skipInFull).toBe(false);
      expect(initialResolved.activeSwap).toBeNull();
      expect(initialResolved.confirmTotal).toBe(q2Quant.size_bytes);
      expect(initialResolved.confirmSaved).toBe(0);
      expect(initialResolved.primaryItems[0].effective.shardCount).toBe(7);

      const skipped = toggleSkipBundledEngram(init);
      expect(skipped.skipBundledEngram).toBe(true);
      expect(skipped.skipBundledPinned).toBe(true);
      expect(skipped.extraChecked.size).toBe(0);

      const skippedResolved = resolveEngramConfirmState({
        primary: [q2Quant],
        extras,
        extraChecked: skipped.extraChecked,
        bundledEngram: bundled,
        skipBundledEngram: skipped.skipBundledEngram,
        disk: emptyDisk,
        diskStripped: emptyDisk,
        keyOf,
      });
      expect(skippedResolved.skipActive).toBe(true);
      expect(skippedResolved.skipInFull).toBe(true);
      expect(skippedResolved.activeSwap).toBeNull();
      expect(skippedResolved.primaryItems[0].skipped).toBe(true);
      expect(skippedResolved.primaryItems[0].replaced).toBe(false);
      expect(skippedResolved.primaryItems[0].effective.shardCount).toBe(6);
      expect(skippedResolved.confirmTotal).toBe(q2WeightsBytes);
      expect(skippedResolved.confirmSaved).toBe(135_172_021_792);
    });

    it('auto-enables replace when picking a SWAP and cleanly reverts on uncheck unless skip was pinned', () => {
      const iq4Key = keyOf(swaps[0]);
      const init = initEngramConfirmSelection(extras, new Set(), bundled, keyOf);

      const withSwap = toggleConfirmExtra(init, {
        key: iq4Key,
        primary: [q2Quant],
        extras,
        bundledEngram: bundled,
        disk: emptyDisk,
        keyOf,
      });
      expect(withSwap.skipBundledEngram).toBe(true);
      expect(withSwap.skipBundledPinned).toBe(false);
      expect(withSwap.extraChecked.has(iq4Key)).toBe(true);

      const resolved = resolveEngramConfirmState({
        primary: [q2Quant],
        extras,
        extraChecked: withSwap.extraChecked,
        bundledEngram: bundled,
        skipBundledEngram: withSwap.skipBundledEngram,
        disk: emptyDisk,
        diskStripped: emptyDisk,
        keyOf,
      });
      expect(resolved.activeSwap?.type).toBe('IQ4_NL');
      expect(resolved.skipInFull).toBe(false);
      expect(resolved.primaryItems[0].replaced).toBe(true);
      expect(resolved.confirmTotal).toBe(q2WeightsBytes + swaps[0].size_bytes);
      expect(resolved.confirmSaved).toBe(135_172_021_792);

      // Unchecking when skip wasn't manually pinned reverts to full bundled download.
      const undone = toggleConfirmExtra(withSwap, {
        key: iq4Key,
        primary: [q2Quant],
        extras,
        bundledEngram: bundled,
        disk: emptyDisk,
        keyOf,
      });
      expect(undone.extraChecked.size).toBe(0);
      expect(undone.skipBundledEngram).toBe(false);

      // Explicitly pinning skip first, then picking and unchecking a SWAP, preserves skip-in-full.
      const pinned = toggleSkipBundledEngram(init);
      const pinnedWithSwap = toggleConfirmExtra(pinned, {
        key: iq4Key,
        primary: [q2Quant],
        extras,
        bundledEngram: bundled,
        disk: emptyDisk,
        keyOf,
      });
      const pinnedCleared = toggleConfirmExtra(pinnedWithSwap, {
        key: iq4Key,
        primary: [q2Quant],
        extras,
        bundledEngram: bundled,
        disk: emptyDisk,
        keyOf,
      });
      expect(pinnedCleared.extraChecked.size).toBe(0);
      expect(pinnedCleared.skipBundledEngram).toBe(true);
      expect(pinnedCleared.skipBundledPinned).toBe(true);
    });

    it('lets non-SWAP extras toggle independently and respects already-downloaded stripped weights', () => {
      const draftKey = keyOf(draftExtra);
      const init = initEngramConfirmSelection(extras, new Set(), bundled, keyOf);
      const skipped = toggleSkipBundledEngram(init);
      const withDraft = toggleConfirmExtra(skipped, {
        key: draftKey,
        primary: [q2Quant],
        extras,
        bundledEngram: bundled,
        disk: emptyDisk,
        keyOf,
      });
      expect(withDraft.skipBundledEngram).toBe(true);
      expect(withDraft.extraChecked.has(draftKey)).toBe(true);

      const diskStripped = new Map<string, DiskPartStatus>([
        [keyOf(q2Quant), { allComplete: true, anyExists: true }],
      ]);
      const resolved = resolveEngramConfirmState({
        primary: [q2Quant],
        extras,
        extraChecked: withDraft.extraChecked,
        bundledEngram: bundled,
        skipBundledEngram: withDraft.skipBundledEngram,
        disk: emptyDisk,
        diskStripped,
        keyOf,
      });
      expect(resolved.skipInFull).toBe(true);
      expect(resolved.primaryItems[0].disk?.allComplete).toBe(true);
      expect(resolved.confirmTotal).toBe(draftExtra.size_bytes);
      expect(resolved.confirmSaved).toBe(135_172_021_792);
    });

    it('reverts to bundled when clicking the bundled precision not on disk, but uses it when on disk', () => {
      const q5Key = keyOf(swaps[1]); // matches q2Quant's bundled shard
      const iq4Key = keyOf(swaps[0]);
      const init = initEngramConfirmSelection(extras, new Set(), bundled, keyOf);
      const withIq4 = toggleConfirmExtra(init, {
        key: iq4Key,
        primary: [q2Quant],
        extras,
        bundledEngram: bundled,
        disk: emptyDisk,
        keyOf,
      });

      const clickedBundledOffDisk = toggleConfirmExtra(withIq4, {
        key: q5Key,
        primary: [q2Quant],
        extras,
        bundledEngram: bundled,
        disk: emptyDisk,
        keyOf,
      });
      expect(clickedBundledOffDisk.extraChecked.size).toBe(0);
      expect(clickedBundledOffDisk.skipBundledEngram).toBe(false);

      const diskWithQ5 = new Map<string, DiskPartStatus>([
        [q5Key, { allComplete: true, anyExists: true }],
      ]);
      const clickedBundledOnDisk = toggleConfirmExtra(init, {
        key: q5Key,
        primary: [q2Quant],
        extras,
        bundledEngram: bundled,
        disk: diskWithQ5,
        keyOf,
      });
      expect(clickedBundledOnDisk.extraChecked.has(q5Key)).toBe(true);
      expect(clickedBundledOnDisk.skipBundledEngram).toBe(true);
    });
  });
});
