import { describe, expect, it } from 'vitest';
import type { GgufFile, GgufShard } from './types';
import {
  detectBundledEngram,
  mapBundledEngrams,
  stripBundledEngramShard,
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
});
