# Foundry Patch & Kernel Optimization Registry (`ggml-master`)

Single authoritative reference for every vendor patch under `foundry/patches/ggml-master-*.patch`:
apply order, per-profile build policy (`EDGE` vs `EXP`), architecture notes, environment variables,
`CONFIG → RUNTIME` UI toggles, empirical Blackwell benchmarks, failure invariants, and upstream PR
readiness.

---

## 1. Apply-Order, Profile Policy & Maintenance Invariants

1. **Alphabetical plain apply only.** Foundry configure applies `foundry/patches/ggml-master-*.patch`
   in lexicographical filename order onto a single `llama.cpp` worktree. Every patch **must** apply
   via plain `git apply` (never rely on `--3way`: once an earlier patch modifies a file, 3-way merge
   against the base index fails).
2. **Line endings & encoding.** All `.patch` files and `profiles.json` are **UTF-8 LF (`CR=0`)**.
   Never commit CRLF.
3. **Per-profile patch policy ([`foundry/patches/profiles.json`](../foundry/patches/profiles.json)):**
   - **`vanilla` / `exp` (`"core"` — 13 patches):** App-mandatory contract (Fusion SSE, `/memory`,
     memory ledger, `/vitals`, lazy load progress, uncached checkpoint/prompt-save guards, Windows
     crash log, DSV4 multi-GPU HC fix, iterative meta split-state fix, structured `--fit-print json`)
     + `moe-cache-smart` + `virtual-reap`. Keeps `VANILLA` and the DIY `EXP` sandbox on pure
     upstream kernels.
   - **`blackwell` (`"none"` — tracking fork `llama.cpp-blackwell`):** Carries all 30 features
     (the 13 core hooks + all 17 Blackwell `sm_120a` fast-path / P2P / whole-graph / DFlash2 /
     DSV4.1 unified KV / CPU & SPEC scaling / 2D GPU sampling commits) directly as real git commits
     on `blackwell-exp` (`docs/FORK-WORKFLOW.md`).
   - `git_hard_sync_branch` / `git_hard_sync_commit` run `git clean -fd` after `git reset --hard`
     so untracked files never leak across builds.
4. **Health gate.** Run `npm run check:patches` after any patch edit, `profiles.json` change, or
   upstream bump — it replays **each unique profile patch set** (`vanilla/exp` and `blackwell` fork
   skip) in clean throwaway `origin/master` worktrees and requires `0 failure(s)` with no
   `PASS 3WAY` entries.
5. **DEV sync.** Copy updated patches and `profiles.json` into
   `src-tauri/target/debug/foundry/patches/` (or rebuild via Foundry, which auto-materializes them).
6. **Upstream check first.** Before rebasing a failing patch, check `origin/master` — retire patches
   whose functionality landed upstream (e.g. `single-model-load-sse` retired after PR #32398;
   `cuda-graph-instance` retired after PR #30804).

---

## 2. Alphabetical Apply-Order Master Index (30 Patches)

| # | Patch (`ggml-master-*.patch`) | Profile | Diff Size (Files) | Domain | Upstream Files Touched | Shared-File Order / Deps | PR Tier |
|---:|---|---|---:|---|---|---|---|
| 1 | `allreduce-p2p` | `EXP` | `+356/-48` (1) | Multi-GPU P2P | `allreduce.cu` | Base for `whole-graph-p2p` | Tier 1 |
| 2 | `blackwell-core` | `EXP` | `+788/-0` (3) | Blackwell Fast Path | `bw-common.{cu,cuh}`, `ggml-cuda.cu` | Base for `blackwell-fattn`, `blackwell-mm`, `vitals-endpoint` | Tier 2 |
| 3 | `blackwell-fattn` | `EXP` | `+2518/-0` (3) | Blackwell Fast Path | `bw-fattn.{cu,cuh}`, `fattn.cu` | Uses `blackwell-core` | Tier 2 |
| 4 | `blackwell-mm` | `EXP` | `+3572/-0` (7) | Blackwell Fast Path | `bw-mm*.{cu,cuh}`, `bw-moe.cuh`, `mm.cu`, `mmq.cu` | Uses `blackwell-core` | Tier 2 |
| 5 | `cuda-graph-ttl` | `EXP` | `+28/-13` (1) | CUDA Graphs | `ggml-cuda.cu` | Before `cuda-shape-cache` | Tier 1 |
| 6 | `cuda-shape-cache` | `EXP` | `+96/-15` (1) | CUDA Graphs | `ggml-cuda.cu` | After `cuda-graph-ttl` | Tier 1 |
| 7 | `dflash-tensor-split` | `EXP` | `+116/-29` (5) | Speculative / Multi-GPU | `common.cpp`, `ggml-backend-meta.cpp`, `llama-model.cpp`, `llama-context.cpp`, `dflash2.cpp` | Before `memory-ledger`, `meta-split-state-iterative`, `spec-scale-opt`, `virtual-reap`, `z-fit-print` | Tier 1 |
| 8 | `dsv4-hc-pre-mgpu` | `core` | `+2/-2` (2) | Multi-GPU Fix | `deepseek41.cpp`, `dspark.cpp` | Before `dsv4-unified-kv` | Tier 1 |
| 9 | `dsv4-unified-kv` | `EXP` | `+1000/-147` (5) | DSV4.1 Unified KV | `llama-kv-cache-dsv4.{h,cpp}`, `llama-graph.cpp`, `models.h`, `deepseek41.cpp` | After `dsv4-hc-pre-mgpu`; before `memory-ledger`, `spec-scale-opt` | Tier 2 |
| 10 | `fast-cpu-sampling` | `EXP` | `+483/-48` (1) | CPU / Concurrency | `common/sampling.cpp` | Standalone (read by `vitals-endpoint`) | Tier 2 |
| 11 | `lazy-load-progress` | `core` | `+15/-2` (2) | Model Loader | `llama-model-loader.{h,cpp}` | Before `tensor-split-fast-load`, `virtual-reap` | Tier 1 |
| 12 | `memory-endpoint` | `core` | `+41/-0` (3) | Observability | `server-context.{h,cpp}`, `server.cpp` | Before `memory-ledger` | App |
| 13 | `memory-ledger` | `core` | `+232/-11` (16) | Observability | `fit.cpp`, `llama.h`, `llama-{context,kv-cache*,memory-*,model,moe-cache}.cpp`, `server-memory-ledger.*`, `server*.cpp`, `CMakeLists.txt` | After `memory-endpoint`, `dsv4-unified-kv`; before `vitals-endpoint` | App |
| 14 | `meta-split-state-iterative` | `core` | `+109/-1` (1) | Win32 Stability | `ggml-backend-meta.cpp` | Before `tensor-split-fast-load`, `whole-graph-p2p` | Tier 1 |
| 15 | `moe-cache-smart` | `core` | `+1050/-2` (2) | MoE Offload | `llama-moe-cache-ext.h`, `llama-moe-cache.cpp` | After `memory-ledger` | Tier 2 |
| 16 | `no-checkpoint-uncached` | `core` | `+1/-1` (1) | Cache Hygiene | `server-context.cpp` | Independent hunk | Tier 1 |
| 17 | `no-prompt-save-uncached` | `core` | `+3/-1` (1) | Cache Hygiene | `server-context.cpp` | Independent hunk | Tier 1 |
| 18 | `parallel-sampling` | `EXP` | `+151/-2` (1) | CPU / Concurrency | `server-context.cpp` | Before `win-thread-affinity` | Tier 2 |
| 19 | `server-queue-mailbox` | `EXP` | `+154/-83` (2) | CPU / Concurrency | `server-queue.{h,cpp}` | Standalone | Tier 2 |
| 20 | `spec-pipeline-opt` | `EXP` | `+566/-160` (3) | Speculative Decoding | `speculative.{h,cpp}`, `server-context.cpp` | Pairs with `spec-scale-opt` | Tier 2 |
| 21 | `spec-scale-opt` | `EXP` | `+282/-69` (11) | Speculative Decoding | `common.h`, `argmax.cu`, `llama-{batch,context,graph,kv-cache,memory-*}.*` | After `dsv4-unified-kv`; pairs with `spec-pipeline-opt` | Tier 2 |
| 22 | `telemetry-sse` | `core` | `+359/-0` (4) | Observability | `server-common.h`, `server-context.cpp`, `server-http.cpp`, `server.cpp` | Before `vitals-endpoint`, `win-thread-affinity` | App |
| 23 | `tensor-split-fast-load` | `EXP` | `+274/-19` (3) | Model Loader | `ggml-backend-meta.cpp`, `ggml-cuda.cu`, `llama-model-loader.cpp` | After `meta-split-state-iterative`, `lazy-load-progress` | Tier 1 |
| 24 | `virtual-reap` | `core` | `+1156/-92` (7) | MoE Pruning | `topk-moe.cu`, `llama-{context,model,model-loader}.*`, `llama-reap.h` | After `spec-scale-opt`, `tensor-split-fast-load` | Tier 1 (`topk-moe`) + Tier 3 |
| 25 | `vitals-endpoint` | `core` | `+546/-5` (4) | Observability | `ggml-cuda.cu`, `server-context.{h,cpp}`, `server.cpp` | After `blackwell-core`, `memory-ledger`, `telemetry-sse` | App |
| 26 | `whole-graph-p2p` | `EXP` | `+773/-5` (4) | Multi-GPU P2P | `ggml-backend-meta.cpp`, `allreduce.{cu,cuh}`, `ggml-cuda.cu` | After `allreduce-p2p`, `meta-split-state-iterative`, `vitals-endpoint` | Tier 2 |
| 27 | `win-crash-log` | `core` | `+131/-1` (1) | Windows Forensics | `server.cpp` | After `vitals-endpoint` | App / Tier 1 |
| 28 | `win-large-pages` | `EXP` | `+198/-0` (2) | Windows Memory | `ggml-backend.cpp`, `ggml-cuda.cu` | After `whole-graph-p2p` | Tier 1 |
| 29 | `win-thread-affinity` | `EXP` | `+91/-1` (1) | CPU / Concurrency | `server-context.cpp`, `server-http.cpp` | After `parallel-sampling`, `telemetry-sse` | Tier 2 |
| 30 | `z-fit-print` | `core` | `+896/-48` (12) | Pre-Launch VRAM Probe | `ggml-backend.h`, `ggml-backend-meta.cpp`, `llama-{model,memory,context,ext}.*`, `common/{arg,common,fit}.*`, `tools/fit-params/fit-params.cpp` | Last (`z-*`); Meta per-GPU breakdown, `--fit-print json`, draft/MTP, `BW_FAST` repack estimator | App |

---

## 3. Detailed Registry by Domain

### A. Blackwell `sm_120a` Prefill & Compute Fast Path

All fast-path code lives in isolated `ggml/src/ggml-cuda/bw-*.{cu,cuh}` files with minimal hooks
(≤ 5 lines) in upstream files, strictly opt-in via `GGML_CUDA_BLACKWELL_FAST=1`, zero extra DLLs,
and compatible with both CUDA 13.4 (`edge`, multi-arch `sm_86;sm_89;sm_120a`) and CUDA 13.5+ (`exp`).

- **`ggml-master-blackwell-core.patch`** (`EXP`, 3 files: `bw-common.{cu,cuh}`, `ggml-cuda.cu +2`)
  - **Purpose:** Shared Blackwell `sm_120a` feature flags, CUDA-graph capture checks, per-device
    persistent cuBLASLt 32 MiB workspace & heuristic autotuner cache (`bw_lt_select_algo`), immutable
    weight VRAM repack cache (`bw_repack_*`, zero-leak eviction on buffer free via `ggml-cuda.cu`),
    non-blocking per-device `repack_stream` + event pair (`bw_ensure_repack_stream`), dynamic SMEM
    helper (`bw_ensure_dynamic_smem`), and atomic `/vitals` hit counters.
  - **Env vars:** `GGML_CUDA_BLACKWELL_FAST` (default `0`), `_MM`, `_MOE`, `_FATTN`, `_MIN_N` (`64`),
    `_STREAM_MIN_N` (`512` — gates uncached streaming dequant+repack + cuBLASLt to large prefill
    batches so uncached weights on 16–32 GiB consumer GPUs fall back to upstream fused `MMQ` during
    decode/SPEC verify `N = 64..384` instead of paying 4.7× VRAM traffic; cached weights still run
    MXFP8 Tensor Cores from `MIN_N = 64`), `_QUANT_MODE` (`mxfp8`|`nvfp4`|`nvfp4_full`|`bf16`|`off`), `_FATTN_MODE`
    (`mxfp8`|`fp16`|`off`), `_FATTN_MIN_Q` (`64`), `_FATTN_MIN_KV` (`512`), `_NVFP4_W4A8`,
    `_FP4_FASTQ` (`0`), `_REPACK_CACHE` (`1`), `_REPACK_ASYNC` (`0`), `_REPACK_FLOOR_GB`
    (`auto`: `12` GiB on `>= 64` GiB GPUs, `2` GiB on `< 64` GiB consumer GPUs such as RTX 5090
    32 GiB / RTX 5070 Ti 16 GiB; with 500 ms `repack_full_until_us` backoff avoiding WDDM
    `cudaMemGetInfo()` syscall storms), `_AUTOTUNE` (`1`), `GGML_CUDA_BW_AUTOTUNE_MIN_N`
    (`512` — gates live 3-iter cuBLASLt timing sweeps to large prefill batches so dynamic speculative
    / slot-drain shapes never stall mid-decode for 100+ ms), `_TRACE` (`0`).
  - **Invariants / gotchas:** Never `cudaMalloc`, `cudaStreamCreate`, or `cudaStreamSynchronize`
    while `bw_stream_is_capturing(stream)` is true. `bw_lt_select_algo` enforces
    `heur[i].workspaceSize <= ws_size` on both autotune and capture paths. Repack cache preserves
    ≥ `REPACK_FLOOR_GB` free VRAM per GPU automatically. **Strict LIFO pool ordering:** Every
    `ggml_cuda_pool_alloc` in `bw-*.{cu,cuh}` must be declared in exact `.alloc()` order so C++
    destructors free in reverse order — required by `ggml_cuda_pool_vmm` on WDDM / VMM consumer
    Blackwell GPUs (RTX 5090 / 5080 / 5070 Ti; TCC GPUs use legacy `ggml_cuda_pool_leg` which masks
    non-LIFO frees).

- **`ggml-master-blackwell-mm.patch`** (`EXP`, 7 files: `bw-mm.{cu,cuh}`, `bw-mm-fp4.cu`, `bw-mm-quant.cu`, `bw-moe.cuh`, `mm.cu +4`, `mmq.cu +4`)
  - **Dense GEMM (`bw-mm.cu`, `bw-mm-fp4.cu`, `bw-mm-quant.cu`):** Handles dense `MUL_MAT` and
    `ids==nullptr` `ggml_cuda_mul_mat_q` (catching fused `up+gate+SwiGLU` with zero edits to
    `fusion.cu`) via `cuBLASLt` NVFP4 W4A4 (`CUDA_R_4F_E2M1` + `VEC16_UE4M3`), NVFP4 W4A8 (`MXFP8`),
    `F8_E4M3`, and K/I/Q-quants (`MXFP8` default, `NVFP4` hybrid 2.4 PFLOPS FP4 with `lm_head` +
    `ffn_down` on MXFP8, `NVFP4 MAX` (`nvfp4_full`) all transformer layers FP4 with `-45%` repack
    cache, `BF16` optional).
  - **Dense Repack Modes (`BW REPACK` in `CONFIG → RUNTIME`: `CACHE` | `STREAM` | `ASYNC`):**
    - *Why `CACHE` uses extra VRAM:* Low-batch decode (`N < MIN_N`) still runs bandwidth-bound on the
      original quantized weights (`Q4_K` = 0.56 B/param), while high-batch prefill (`N >= MIN_N`)
      needs Blackwell MXFP8 weights (1.03 B/param). `CACHE` persists repacked dense matrices in VRAM
      alongside the original weights (~23.1 GiB on a 27B dense model vs only 1.5–4.7 GiB on MoE
      models, since MoE experts never cache).
    - *1-Pass Fused Unpack Kernels (`Q8_0`, `Q4_K`, `Q5_K`, `Q6_K` → `MXFP8`):* `k_dequant_q8_0_to_mxfp8`,
      `k_dequant_q4_k_to_mxfp8`, `k_dequant_q5_k_to_mxfp8`, and `k_dequant_q6_k_to_mxfp8` dequantize
      directly from registers into `E4M3` (`cvt.rn.satfinite.e4m3x2.f32`) + swizzled `UE8M0` scales
      (branchless bit-math `bw_q_amax_to_ue8m0`) in one pass — eliminating the intermediate BF16 VRAM
      round-trip (~3.5× less HBM traffic, sustaining ~94% of HBM3E roofline on RTX PRO 6000). Other
      quants (`Q2_K`, `Q3_K`, `IQ*`) cleanly fall back to `to_bf16 + k_quantize_bf16`.
    - *`M_pad` Non-32-Aligned Dense GEMM Unlock (`GGML_CUDA_BW_MM_MPAD`, default follows `FAST`):*
      Pads `M >= 16` matrices where `M % 32 != 0` up to `round_up(M, 16)` in MXFP8 cuBLASLt (zeroing
      padded rows, trimming via `k_apply_tok_scales_vec`), unlocking all 80 `hc_*_down_inject`
      (`M=260, K=8192, Q8_0`) layers on Qwen4 onto Tensor Cores for +175 MiB repack cache.
    - *`STREAM` (`REPACK_CACHE=0`):* 0 MiB extra VRAM; unpacks into transient pool scratch on the
      compute stream per GEMM. Automatically reflected in pre-launch `PROBED` VRAM forecasts via
      `z-fit-print`.
    - *`ASYNC` (`REPACK_CACHE=0`, `REPACK_ASYNC=1`):* 0 MiB extra VRAM; uses a capture-safe
      non-blocking side stream to overlap `src0` unpack with `src1` quantize, and in fused `up+gate`,
      launches `up` GEMM first on `main_stream` while unpacking `gate` on `repack_stream` to backfill
      idle SMs / tail waves.
  - **MoE Grouped-GEMM (`bw-moe.cuh`):** Single-launch CUDA-graph-safe fused-dequant MXFP8 MoE
    kernel (`GGML_OP_MUL_MAT_ID`, 0 bytes repack cache), gated on `avg_cols >= 8`
    (`GGML_CUDA_BW_MOE_MIN_AVG_COLS`) so empty `BN=16` tiles never fire during concurrent decode
    (`+7.1%` to `+16.9%` bit-exact `TG ×24/×64/×96`). Direct silicon MMA probe measured `s8.s8.s32`
    (`m16n8k32`) at **1,207 TOPS** vs `mxf8.e4m3.f32` (**1,198 TFLOPS**), so
    `Q4_K`/`Q5_K`/`Q6_K`/`Q8_0`/`Q3_K`/`IQ4_XS` stay on upstream INT8 MMQ (zero PP or TG
    regressions), while `bw-moe.cuh` accelerates 7 heavier-dequant formats: `Q2_K`, `IQ2_XXS`,
    `IQ2_XS`, `IQ2_S`, `IQ3_XXS`, `IQ3_S` (up to `+88.0%` lossless PP on `Qwen3.8-Flash-Next-IQ3_S`),
    and `IQ4_NL`.

- **`ggml-master-blackwell-fattn.patch`** (`EXP`, 4 files: `bw-fattn.{cu,cuh}`, `bw-tma.cuh`, `fattn.cu +4`)
  - **Purpose:** Self-contained `sm_120a` MXFP8 FlashAttention prefill kernel (`Q >= 64`, `KV >= 512`)
    supporting `D ∈ {64, 128, 256, 512}`, `F16`/`BF16`/`Q8_0`/`F8_E4M3` KV, attention `sinks`
    (`dst->src[4]`), `kv_rows` indirection (`dst->src[5]`), single-CTA **TMA (`cp.async.bulk` +
    hardware sleep-wait `mbarrier` + zero-padding `64B`/`128B`/`32B` XOR-swizzled SMEM)** for all
    dense `D ∈ {64, 128, 256, 512}` (`GGML_CUDA_BW_TMA`, default follows `FAST`, `/vitals`
    `bw_fast_tma`, `+22%–40%` kernel speedup on PRO 6000 / `+22%–50%` on RTX 5090, `+5%–9.5%`
    end-to-end long-context prefill, 100% bit-exact vs `cp.async.cg.16` fallback), `ldmatrix.m8n8.x4`,
    `nsm`-adaptive `split_kv`, and a dedicated zero-spill 2-D-warp split-D `D=512` MLA kernel
    (`DKQ=576, DV=512` / `DKQ=192, DV=128`) with per-query sparse compaction (`n_kv_max`,
    `BR=64`/`BR=32`, staying on 256-thread parallel `cp.async.cg.16` for scattered rows) for
    DeepSeek-V4.1 (+40–108% vs upstream `fattn-mma-f16`).

- **`bw-hc.cuh` / `bw-topk-rows.cuh` / `bw-l2.{cu,cuh}` / `bw-dma.{cu,cuh}` (Blackwell Fork Sidecars — `llama.cpp-blackwell` `blackwell-exp`):**
  - **Dedicated Hardware Copy Engines & Reusable Pinned State Pool (`bw-dma.{cu,cuh}`, `batch-copy.{cu,cuh}`, `ggml-cuda.cu`, `ggml-backend.cpp`, `ggml-backend-meta.cpp`, `common.{h,cpp}`, `llama-context.cpp`, `server-context.cpp`, `GGML_CUDA_BW_DMA`, default follows `FAST`):**
    - *Reusable pinned slab pool for `common_state_data`:* Dynamically resolved from the CUDA backend
      registry (`ggml_cuda_bw_dma_alloc` / `ggml_cuda_bw_dma_free`, zero CUDA link dependency in
      `common`), capped at `min(32 GiB, RAM/4)` (`GGML_CUDA_BW_DMA_POOL_MIB`, `GGML_CUDA_BW_DMA_MIN_BYTES`
      default `1 MiB`). Uses `VirtualAlloc` + `cudaHostRegister` once per slab and recycles freed
      slabs in O(1), eliminating Windows 4 KiB page-fault storms, `VirtualFree` teardown pauses, and
      repeated `cudaHostRegister`/`cudaHostUnregister` thrash on RAM prompt cache (`prompt_save` /
      `prompt_load`) and SWA/GDN checkpoints.
    - *Dedicated Copy Engine streams & persistent batch descriptors:* `batch-copy.cu` performs an
      O(log N) exact slab check (`bw_dma_lookup_pinned`) to bypass registration, dispatches D2H and
      H2D onto separate per-device `cudaStreamNonBlocking` Copy Engine streams, and reuses persistent
      per-device descriptor buffers instead of calling `cudaMalloc`/`cudaFree` per transfer.
    - *Multi-GPU parallel Copy Engine fan-out:* Fires GPU 0 + GPU 1 Copy Engines concurrently across
      `-sm layer` (`ggml_cuda_bw_dma_copy_multi`) and `-sm tensor` (parallel
      `ggml_backend_meta_buffer_get_tensor` + already-pinned bypass in `memcpy_host_to_device_staged_2d`),
      plus `synchronize()` hardening before state reads/writes.
    - *`/vitals` fields:* `bw_dma_enabled`, `bw_dma_pinned_calls`, `bw_dma_pinned_mib`,
      `bw_dma_multi_gpu_calls`, `bw_dma_pool_hits`, `bw_dma_pool_misses`, `bw_dma_pool_live_mib`,
      `bw_dma_pool_free_mib`.
    - *Verified wins (100% bit-exact `temp=0`, `0` fallbacks, `Qwen3.8-27B` 32–36K ctx `~1.8 GiB`):*
      1G PRO 6000 warm save **`2.30×`** (`179 → 78 ms`, `25.4 GiB/s`), restore **`2.18×`** (`175 → 80 ms`),
      GDN checkpoint **`1.73×` avg / `3.3×` warm** (`18.2 → 5.5 ms`); 2G PRO 6000 `-sm layer` warm save
      **`5.76×`** (`294 → 51 ms`, `38.6 GiB/s`), restore **`5.21×`** (`294 → 56 ms`), full switch
      **`4.08×`** (`578 → 142 ms`, warm `102 ms` = `5.69×`); 2G `-sm tensor` warm save **`3.89×`**,
      restore **`2.56×`**; 1G RTX 5090 WDDM warm save **`1.38×`** (wire-limited); 4-slot concurrent
      decode p99/max ITL spike **`2.12×` / `2.04×` lower** (`335 → 164 ms`), stream wall-clock **`1.22×` faster**.
  - **Vectorized Hyper-Connections (`bw-hc.cuh`, `dsv4-hc.cu +13`, `GGML_CUDA_BW_HC`, default follows `FAST`):**
    128-bit `float4` / 64-bit `bf16x4` vectorized `dsv4_hc_post` + `dsv4_hc_pre` across all `hc=4`
    streams in a single thread. Eliminates 4× redundant `x`/`residual` DRAM reads (especially on
    DeepSeek-V4.1 `has_comb=true` 60-layer HC mixes), cuts `expf()` calls 4×, and removes integer
    div/mod. 100% bit-exact (`0.000000` logprob diff).
  - **64-Aligned QSA Top-K Row Compaction (`bw-topk-rows.cuh`, `top-k-mask.cu +5`, `fattn-mma-f16.cuh +nkb_live`, `GGML_CUDA_BW_TOPK_COMPACT`, default follows `FAST`):**
    Upstream `top_k_rows_kernel` (`n_group == 1`) places `extra` tail tokens at `n_top * n_blk`
    (`1024..1026`), pinning `KV_max` to the full padded `n_res` (`1280`) even for short sequences.
    `bw-topk-rows.cuh` compacts live picks into `[0, n_live * n_blk)`, places `extra` at
    `min(round_up(n_live * n_blk, 64), n_top * n_blk)` (aligning to FlashAttention's `nbatch_fa = 64`
    tile / 16-row FP16 `VKQ_C` warp boundary so high-logit tail tokens never underflow older rows'
    `half2` weights — 100% bit-exact `0.000000` diff vs upstream), and `fattn-mma-f16.cuh` skips
    dummy `K/V` loads & MMAs on Stream-K blocks with `nkb_live == 0`.
  - **Opt-In L2 Cache Persistence (`bw-l2.{cuh,cu}`, `ggml-cuda.cu +6`, `GGML_CUDA_L2_PERSIST_MB`, default `0` = OFF):**
    CUDA-graph-safe `cudaLimitPersistingL2CacheSize` + `cudaStreamAttributeAccessPolicyWindow`
    sidecar (clamped to hardware cap: 80 MiB RTX PRO 6000 / 60 MiB RTX 5090; 0% overhead when OFF).
    A 27-point GB202 sweep proved normal 128 MiB L2 is fastest on dense (`Qwen3.8-27B`: `-4.8%/-5.1%`
    at 64 MiB) and Qwen4 MoE because `cuBLASLt` MXFP8 already saturates the full unpartitioned L2;
    kept strictly opt-in (`OFF` default) under `CONFIG → RUNTIME` for future A/B experiments.

- **Verified Blackwell Fast-Path Benchmarks (`EXP`, 2× RTX PRO 6000 Blackwell TCC + PCIe Gen5 x8 P2P):**

  *Sidecar Delta (`llama.cpp-blackwell` `d5fcb95fb` → **`8d784ce92`**, `BW_FAST=1`, `BW_MIN_N=64`, `AR_GRAPH=1`, `AR_P2P=1`, 0 hangs / 0 fallbacks):*

  | Model | Config | PP 2K | PP 8K | TG ×1 | TG ×8 | TG ×24 | Det (`temp=0`) |
  |---|---|---:|---:|---:|---:|---:|---|
  | `Qwen4-35B-A3B UD-Q4_K_XL` | 1G Plain | `15,366 → 16,317` (**+6.2%**) | `17,648 → 18,549` (**+5.1%**) | `248 → 248` (+0.1%) | `1,117 → 1,196` (**+7.1%**) | `2,126 → 2,558` (**+20.3%**) | EXACT |
  | `Qwen4-35B-A3B UD-Q4_K_XL` | 1G DFlash2 | `14,370 → 15,051` (**+4.7%**) | `16,303 → 16,976` (**+4.1%**) | `342 → 344` (+0.8%) | `1,045 → 1,379` (**+31.9%**) | `1,963 → 2,192` (**+11.7%**) | closer to FP32 |
  | `Qwen4-35B-A3B UD-Q8_K_XL` | 1G Plain | `11,009 → 11,505` (**+4.5%**) | `15,441 → 16,094` (**+4.2%**) | `198 → 204` (**+3.0%**) | `868 → 953` (**+9.8%**) | `1,778 → 2,115` (**+19.0%**) | EXACT |
  | `Qwen4-35B-A3B UD-Q8_K_XL` | 1G DFlash2 | `9,265 → 9,402` (**+1.5%**) | `14,476 → 15,020` (**+3.8%**) | `267 → 269` (+0.5%) | `884 → 1,027` (**+16.1%**) | `1,610 → 1,710` (**+6.2%**) | 72% vs plain |
  | `Qwen4-35B-A3B UD-Q8_K_XL` | 2G P2P Plain | `8,306 → 8,132` (-2.1% cold) | `10,814 → 11,126` (**+2.9%**) | `227 → 227` (+0.1%) | `936 → 977` (**+4.3%**) | `1,933 → 2,127` (**+10.0%**) | EXACT |
  | `Qwen4-35B-A3B UD-Q8_K_XL` | 2G P2P DFlash2 | `6,149 → 6,028` (-2.0% cold) | `9,579 → 9,892` (**+3.3%**) | `242 → 239` (-1.2%) | `782 → 862` (**+10.2%**) | `1,391 → 1,519` (**+9.2%**) | EXACT |
  | `DSV4.1-Flash-1214 UD-Q2_K_XL` | 2G P2P Plain | `2,992 → 3,464` (**+15.8%**) | `5,259 → 5,684` (**+8.1%**) | — | `403 → 406` (+0.8%) | `844 → 856` (**+1.5%**) | EXACT |
  | `DSV4.1-Flash-1214 UD-Q2_K_XL` | 2G P2P DSpark | `3,410 → 3,485` (**+2.2%**) | `5,345 → 5,455` (**+2.1%**) | — | `688 → 695` (**+1.0%**) | `1,267 → 1,267` (0.0%) | EXACT |
  | `Qwen3.8-Flash-Next UD-Q4_K_XL` | 2G P2P MTP | `3,144 → 3,156` (+0.4%) | `5,481 → 5,582` (**+1.8%**) | `307 → 317` (**+3.3%**) | — | `1,687 → 1,702` (**+0.9%**) | EXACT |
  | `Ornith-1.0-35B UD-Q4_K_XL` | 2G P2P Plain | `8,061 → 7,603` (cold) | `13,342 → 13,609` (**+2.0%**) | `350 → 349` (-0.5%) | — | `3,142 → 3,149` (+0.2%) | EXACT |
  | `Qwen3.8-27B Q4_K_M` | 2G P2P Plain/Spec | `4,018 → 4,002` / `3,606 → 3,577` | `6,844 → 6,792` / `6,531 → 6,503` | `148 → 147` / `324 → 328` (+1.5%) | — | `1,702 → 1,694` / `1,711 → 1,728` (+1.0%) | EXACT |

  *End-to-end Prefill (`FAST=0` → **`FAST=1`**, `-fa 1 -b 2048 -ub 2048`, t/s; all coherent + `needle_8k` HIT):*

  | Model | Config | `pp2048` | `pp8192` | `pp32768` | `pp65536` | `tg128` |
  |---|---|---:|---:|---:|---:|---:|
  | `Muse-Glimmer-1.5-30B-NVFP4` | 1G `FAST=0` → **`1`** | `9,770` → **`14,518`** (+48.6%) | `9,444` → **`13,993`** (+48.2%) | `8,551` → **`12,502`** (+46.2%) | `7,547` → **`11,025`** (+46.1%) | `107.6` → **`109.2`** |
  | `Muse-Glimmer-1.5-30B-NVFP4` | 2G P2P `0` → **`1`** | `8,889` → **`10,517`** (+18.3%) | `8,060` → **`9,384`** (+16.4%) | **`8,883`** | — | `154.7` → `150.2` |
  | `Qwen3.6-27B-Q4_K_S` | 1G `FAST=0` → **`1`** | `5,416` → **`9,238`** (+70.6%) | `5,252` → **`8,994`** (+71.3%) | `4,610` → **`7,948`** (+72.4%) | `3,938` → **`6,853`** (+74.0%) | `103.9` → **`104.9`** |
  | `Qwen3.5-4B-UD-Q4_K_XL` | 1G `FAST=0` → **`1`** | `27,102` → **`37,800`** (+39.5%) | `28,189` → **`41,073`** (+45.7%) | `24,155` → **`35,038`** (+45.1%) | `18,957` → **`28,823`** (+52.0%) | `418.8` → **`429.2`** |
  | `Ornith-1.0-35B-UD-Q4_K_XL` | 1G `FAST=0` → **`1`** | `23,632` → **`27,151`** (+14.9%) | `23,951` → **`28,068`** (+17.2%) | `20,217` → **`24,974`** (+23.5%) | `16,880` → **`21,178`** (+25.5%) | `333.9` → **`354.3`** |

  *Dense `BW REPACK` A/B (`-sm tensor`, `np=24`, `-kvu`, `-b 2048 -ub 1024`, warm steady-state, 100% bit-exact `temp=0` `8c548af4467f96b1` on Qwen3.8-27B):*

  | Model | Mode | Repack VRAM | Warm PP 2K | Warm PP 8K (9.5K tok) | TG ×1 | TG ×24 |
  |---|---|---:|---:|---:|---:|---:|
  | `Qwen3.8-27B Q4_K_M` (dense) | `BW_FAST=0` | `0.0 MiB` | `4,970` t/s | `5,339` t/s | `149` | `1,704` |
  | | `CACHE` | `23,631 MiB` | **`6,334`** (+27.4%) | **`6,669`** (+24.9%) | `150` | `1,702` |
  | | `STREAM` | **`0.0 MiB`** | **`5,694`** (+14.6%) | **`6,119`** (+14.6%) | `149` | `1,694` |
  | | `ASYNC` | **`0.0 MiB`** | `5,297` (+6.6%) | `6,049` (+13.3%) | `149` | `1,692` |
  | `Qwen3.8-27B Q6_K` (dense) | `BW_FAST=0` | `0.0 MiB` | `4,687` t/s | `4,917` t/s | `126` | `1,521` |
  | | `CACHE` | `23,631 MiB` | **`6,184`** (+31.9%) | **`6,545`** (+33.1%) | `125` | `1,530` |
  | | `STREAM` | **`0.0 MiB`** | **`5,716`** (+22.0%) | **`6,128`** (+24.6%) | `125` | `1,519` |
  | | `ASYNC` | **`0.0 MiB`** | **`5,736`** (+22.4%) | **`6,105`** (+24.1%) | `126` | **`1,532`** |
  | `Ornith-1.0-35B` (`UD-Q4_K_XL` MoE) | `CACHE` | `1,491 MiB` | — | **`13,372`** t/s | `351` | `3,286` |
  | | `STREAM` | **`0.0 MiB`** | — | **`13,338`** (-0.3%) | `350` | `3,165` |
  | | `ASYNC` | **`0.0 MiB`** | — | `13,118` (-1.9%) | `349` | `3,263` |

---

### B. Multi-GPU P2P AllReduce, Whole-Model CUDA Graphs & DeepSeek-V4.1

- **`ggml-master-allreduce-p2p.patch`** (`EXP`, Tier 1 PR)
  - **Purpose:** Direct BAR1 PCIe P2P AllReduce in `allreduce.cu` replacing host-pinned DDR5 bounce
    staging on 2-GPU P2P-capable TCC topologies (automatic fallback to host-staged on WDDM). Places
    staging + arrival flags in peer VRAM so posted PCIe writes arrive strictly ordered in L2 (`__ldcg`
    L2-coherent receive loads, `st.release.sys` / `ld.acquire.sys`, direct `cudaMemcpyPeerAsync` for
    ≥ 1 MiB prefill tensors).
  - **Env vars:** `GGML_CUDA_P2P=1`, `GGML_CUDA_AR_P2P` (inherits `GGML_CUDA_P2P`),
    `GGML_CUDA_AR_P2P_SLOTS` (`2`, L2-resident), `GGML_CUDA_AR_P2P_BLOCKS` (`0` = auto/8),
    `GGML_CUDA_AR_P2P_SPIN_NS` (`20`).
  - **Measured wins (bit-exact `temp=0`, `-sm tensor -fa 1 -b 2048 -ub 2048`):**
    `Muse-NVFP4` `pp2048` `5,609 → 8,845 t/s` (**+57.7%**), `pp8192` `5,204 → 8,034 t/s` (**+54.4%**);
    `Ornith-35B` `pp2048` `14,619 → 18,740 t/s` (**+28.2%**);
    `Qwen3.6-27B` `pp2048` `4,606 → 6,306 t/s` (**+36.9%**).

- **`ggml-master-whole-graph-p2p.patch`** (`EXP`, Tier 2 PR)
  - **Purpose:** Captures multi-layer 2-GPU `-sm tensor` decode passes including inter-subgraph P2P
    AllReduces into chunked lockstep `cudaGraphExec_t` pipelines via `ggml_backend_comm_graph_compute`
    and `ggml_cuda_ar_kernel_graph` (2-slot contiguous 4 MiB BAR1 ring + per-block device-side
    monotonic sequence counters — zero host syncs and zero host-supplied tokens on replay).
  - **Env vars:** `GGML_CUDA_AR_GRAPH` (default `1`), `GGML_CUDA_AR_GRAPH_CHUNK_NODES` (default `256`,
    `0` = unchunked), `GGML_CUDA_AR_GRAPH_CACHE_MAX` (default `128`).
  - **Arena-invariant keys & properties:** `ggml_cuda_meta_graph_key` hashes `nodes[0]->data` and
    `node_props` canonicalizes ephemeral `src`/`view_src` host pointers so meta-backend's two-arena
    `stc_compute` ping-pong shares one captured graph entry per shape instead of duplicating captures.
  - **Critical invariant (Deadlock Prevention):** Deep models (e.g. 60-layer DSV4.1 with ~5,500 ggml
    nodes / ~7,500+ CUDA kernels) **must** be partitioned into bounded chunks along subgraph boundaries
    (`GGML_CUDA_AR_GRAPH_CHUNK_NODES`, default `256`) and uploaded on **both** GPUs (`cudaGraphUpload`)
    before launching **either** GPU in lockstep (`for c: launch(c, gpu0); launch(c, gpu1)`). Launching a
    single unchunked ~7,500-kernel `cudaGraphExec_t` on GPU 0 fills GPU 0's GPFIFO / blocks inside
    `nvcuda64.dll` while GPU 0's first `ggml_cuda_ar_kernel_graph` spins at 100% waiting for GPU 1,
    preventing the host thread from ever reaching `cudaGraphLaunch(exec[1])` (AB-BA deadlock).
  - **Measured wins:** Eliminates ~120 host-synced subgraph breaks per token step; enables tensor-split
    decode to beat single-GPU across dense & MoE models.

- **`ggml-master-dsv4-hc-pre-mgpu.patch`** (`core`, Tier 1 PR)
  - **Purpose:** Fixes off-by-one layer index (`il` → `il - 1`) in `build_hc_pre(inpL, pre_prev, ...)`
    in `deepseek41.cpp` and `dspark.cpp` so hyper-connection pre-mix tensors align with the previous
    layer's split/device mapping under multi-GPU tensor split.

- **`ggml-master-dsv4-unified-kv.patch`** (`EXP`, Tier 2 PR)
  - **Purpose:** Implements true page-aligned unified KV (`--kv-unified`) for DeepSeek-V4.1 in
    `llama-kv-cache-dsv4.{h,cpp}`, `llama-graph.cpp`, `models.h`, and `deepseek41.cpp`:
    - Shares 1 unified SWA `kv_raw` stream + 1 unified `kv_csa` / `kv_hca` stream backed by
      `dsv4_unified_comp_pool` (page-aligned to `dsv41_cand_block_size` so `ggml_pool_1d` candidate
      block selection has zero cross-sequence mixing, with O(1) free-page cursor, zero-copy O(k)
      transactional prepare/undo, per-cell refcounting for O(1) `seq_cp`, per-ubatch `padded_n_kv`,
      and `dspark` rollback cleanup), while keeping rolling `csa_state` / `hca_state` per-sequence
      (~1.3 MiB total) for collision-free concurrent state & speculative rollback.
    - Enables non-contiguous active-slot batching (`split_equal(..., sequential=false)`), eliminating
      split-KV batch shattering when slots finish at staggered times or land on non-adjacent LRU IDs.
    - Caches dense rotated compressed K once per storage layer (`dense_k_of[rd]`, 38 → 4 Hadamard
      rotations) and top-k selection masks once per `(rd, topk_src)` (`dense_sel_mask_of`), caps
      unified `gather` `raw_k` repeats (`nt * n_raw <= 8192`), and passes sparse `n_kv_max` on both
      `gather` and `dense` FA paths.
  - **Measured wins (`DSV4.1-1214`, `-c 262144 -np 48`, 2× RTX PRO 6000 Blackwell):**
    - **KV VRAM:** ~575 MiB total (down from >24 GiB upstream OOM / ~2.2 GiB split) — unlocks full
      262K single-slot prompts under `-np 48` (`PP 8K = 5,586 t/s`, `PP 16K = 4,268 t/s`).
    - **Throughput (bit-exact `temp=0` `0b2f068d13d8186d`, 0 hangs / 0 fallbacks):** 3.9×–5.4× faster
      SPEC-OFF staggered/JSON waves (`×8/×16/×24`: `446/642/797` vs `101/136/197 t/s`) and 2.0×–3.0×
      faster `dspark` multi-slot (`×16`: `1,037` vs `419 t/s`; `×24`: **`1,240–1,357.7 t/s`** decode
      vs `483 t/s` split).

- **`ggml-master-meta-split-state-iterative.patch`** (`core`, Tier 1 PR)
  - **Purpose:** Adds an iterative post-order pre-warmer in `ggml_backend_meta_get_split_state`
    (`ggml-backend-meta.cpp`) so deep 48–60+ layer compute graphs do not overflow the 1 MiB Windows
    thread stack (`0xC00000FD STACK_OVERFLOW`, since each MSVC recursive frame consumes ~11.5 KiB).
  - **Critical invariant (Diamond-DAG Post-Order):** The pre-warmer **must** track completion (`done`
    set inserted only when `f.expanded` finishes), **never** push-time `queued`. On residual diamonds
    `ADD(x, ffn(x))`, skipping `x` when `ffn` depends on `x` evaluates `ffn` before `x` is cached,
    causing `_impl` to recurse across all 60 layers and hit `STACK_OVERFLOW` (especially visible when
    `GGML_CUDA_AR_GRAPH=0`).

- **`ggml-master-tensor-split-fast-load.patch`** (`EXP`, Tier 1 PR)
  - **Purpose:** Parallelizes multi-GPU meta-buffer `set_tensor` splits (`>= 1 MiB`) across worker
    threads, adds a 2×4 MiB pinned staging ring in `ggml-cuda.cu` for strided 2D H2D uploads (avoiding
    WDDM/TCC pageable `cudaMemcpy2DAsync` stalls), and double-buffers NVMe reads with GPU uploads in
    `llama-model-loader.cpp`.
  - **Measured wins (`Qwen3.8-Flash-Next Q2_0`, 55 GiB, `--load-mode dio`):** `--split-mode tensor`
    load **`24.14 s → 10.26 s`** (**2.35× faster**; REAP `-20%` DMA phase `12.33 s → 4.34 s`, **2.84×**).

---

### C. CUDA Graph Lifecycle & Stability

- **`ggml-master-cuda-graph-ttl.patch`** (`EXP`, Tier 1 PR)
  - **Purpose:** Raises CUDA graph cache eviction TTL from upstream's 10 s (which evicted graphs across
    normal agent tool-call pauses) to **300 s** (5 min), configurable via `GGML_CUDA_GRAPH_TTL_S`
    (`0` disables eviction), and shifts timestamps across idle pauses.

- **`ggml-master-cuda-shape-cache.patch`** (`EXP`, Tier 1 PR)
  - **Purpose:** Keys `cuda_graphs` by a full-graph collision-free FNV-1a shape signature hashing
    endpoint device pointers, `n_nodes`, every node's op/type/dims, and `FLASH_ATTN_EXT`/`MUL_MAT_ID`/
    `GET_ROWS`/`CPY` source dims encoded as `const void *` (preserving `common-context.cuh` ABI and
    preventing `n_kv`/`kv_rows`/`kq_mask` hash collisions that triggered warmup resets + ungraphed
    WDDM passes + `cudaGraphExecUpdate` failures), canonicalizes ephemeral `src`/`view_src` host
    pointers across meta-backend's `stc_compute` ping-pong arenas, caps entries via
    `GGML_CUDA_GRAPH_CACHE_MAX` (`4096`), and throttles `cudaMemGetInfo()` VRAM checks to 250 ms
    intervals before LRU-evicting below 4 GiB free VRAM (eliminating WDDM `D3DKMTQueryVideoMemoryInfo`
    overhead).

---

### D. Speculative Decoding & Concurrency Scaling

- **`ggml-master-dflash-tensor-split.patch`** (`EXP`, Tier 1 PR)
  - **Purpose:** Fixes the upstream `GGML_ASSERT(src_ss[0].axis != GGML_BACKEND_SPLIT_AXIS_0)` crash
    when running `DFlash` / `DFlash2` under `--split-mode tensor`, skips wasted anchor compute, and
    unlocks GPU `--backend-sampling` on tensor-split launches:
    - *Auto-mirrored output head (`llama-model.cpp`, `common.cpp`):* Mirrors `output.weight` and
      `output.bias` (`GGML_BACKEND_SPLIT_AXIS_MIRRORED`) when `arch == LLM_ARCH_DFLASH` or when
      `LLAMA_META_MIRROR_OUTPUT=1` (automatically set by `common_model_params_to_llama` under
      `SPLIT_MODE_TENSOR` when a draft model, MTP draft backend sampling, or `--backend-sampling` is
      configured; SPEC-OFF launches without `--backend-sampling` keep `output.weight` split with zero
      extra VRAM; `llama-fit-params --fit-print json` reflects the exact mirrored VRAM automatically).
    - *GPU `--backend-sampling` unlock + zero-element `GGML_OP_PAD` + GPU-0-only sampling (`llama-context.cpp`, `ggml-backend-meta.cpp`, `llama-graph.cpp`):*
      Allows `set_sampler()` on `SPLIT_MODE_TENSOR` whenever `model.output` is `MIRRORED`; fixes
      the `GGML_ASSERT(src_ss[i].axis != GGML_BACKEND_SPLIT_AXIS_UNKNOWN)` crash on `n_outputs == 0`
      prefill/checkpoint batches (where `ggml_pad(res->t_logits, 0, 1, 0, 0)` pads a 0-element
      `t_logits` tensor to keep sampling graph topology invariant); pins `"sampling_logits_pad"` to
      `GGML_BACKEND_SPLIT_AXIS_NONE {1, 0, ...}` (GPU 0 only, with `GGML_OP_CPY` self-ref `ggml_cast`
      guard) so peer GPUs don't duplicate sampler chains; and isolates large trailing non-AR subgraphs
      (`> 256` nodes) in `whole-graph-p2p` so per-step active-slot flips never invalidate the captured
      transformer body. Bit-exact on greedy, `temp=0.7`, and `repeat_penalty`.
    - *DFlash2 anchor skip (`src/models/dflash2.cpp`):* When `n_outputs == 0` and `block_size > 1`,
      slices out the unused anchor row (`pos = 0`) before `build_logits`, `ggml_top_k`, and
      `dflash_selector_hidden`, cutting draft `lm_head` + `top_k` work by 12.5% (`n_max=7`) to 25%
      (`n_max=3`), 100% bit-exact.

- **`ggml-master-fast-cpu-sampling.patch`** (`EXP`, Tier 2 PR)
  - **Purpose:** SSE2 read-only fast CPU sampling path in `common/sampling.cpp` (enabled by default;
    disable via `LLAMA_FAST_CPU_SAMPLING=0`). Eliminates the ~3 MiB/slot `cur[n_vocab]` candidate array
    allocation/write on 248K-vocab models, slashing L3 thrash on consumer dual-CCD CPUs (e.g. Ryzen 9
    9950X3D with 3600 MT/s 4×64 GB DDR5).

- **`ggml-master-parallel-sampling.patch`** (`EXP`, Tier 2 PR)
  - **Purpose:** Persistent worker thread pool in `server-context.cpp` that parallelizes per-slot CPU
    sampling across active slots when `parallel > 1`, preventing the main server thread from
    serializing 24–64× full-vocab sampling passes.

- **`ggml-master-server-queue-mailbox.patch`** (`EXP`, Tier 2 PR)
  - **Purpose:** Replaces the single contended `queue_results` vector + linear scan in `server-queue`
    with per-task lock-scoped `task_mailbox` queues, eliminating O(N²) mutex contention across 24–64
    concurrent HTTP/SSE clients.

- **`ggml-master-spec-pipeline-opt.patch`** (`EXP`, Tier 2 PR — full A/B in [`SPEC-PIPELINE-OPTIMIZATION.md`](./SPEC-PIPELINE-OPTIMIZATION.md))
  - **Purpose:** Optimizes multi-slot speculative decoding (`DFlash`/`DFlash2`/`DSpark`/`Eagle3`/`MTP`)
    in `common/speculative.{h,cpp}` and `server-context.cpp`:
    - *Core (~170 LOC, ~85–90% of multi-slot wins):* Forces `kv_unified=true` on `ctx_dft`, chunks
      DFlash/DSpark/DFlash2/LiliCorr `draft()` calls on whole-block boundaries (`<= n_ubatch_dft`)
      so unified `split_simple()` never bisects a noise block at high concurrency (`×48+` / odd
      `n_max`), packs all active sequences into shared `batch_inject` ubatches bounded by `n_ubatch`,
      skips redundant `common_sampler_clone` / `spec_prompt` copies, auto-pins standalone MTP to
      `main_gpu`, and pins tiny block drafters (`DFlash`/`DFlash2`/`DSpark`/`LiliCorr`) to
      `llama_model_dev_output(model_tgt)` under `--split-mode layer` when `free_mem >= 4 GiB` and no
      explicit draft devices are specified (cutting `2× PRO 6000 layer ×1` captures from `104C → 5C`
      and doubling `Qwen4-35B-A3B DFlash2 ×96` throughput `1,617 → 3,216 t/s` sum / `3,756 t/s` wave).
    - *Deep half (~400 LOC):* Post-verify `keep_rows` filtering, `MTP` `pos0` KV retention
      (`dur(accept)` `33.4 → 0.61 ms`), and CPU-gated parallel SPEC verification.
  - **Upstream-convergence note:** If a future upstream bump conflicts with the deep half (e.g.
    `[TAG_SPEC_AVOID_DRAFT_REEVAL]`), drop the deep half first and retain the ~120-line core.

- **`ggml-master-spec-scale-opt.patch`** (`EXP`, Tier 2 PR)
  - **Purpose:** Fixes high-concurrency speculative & GPU backend-sampling scaling bottlenecks across:
    - *Batched 2D GPU `--backend-sampling` (`llama-sampler.{h,cpp}`, `llama-graph.{h,cpp}`,
      `llama-context.{h,cpp}`):* Collapses homogeneous backend-sampling chains (`empty`, disabled
      `penalties`, `logit_bias`/`ignore_eos`, `top_k`, `top_p`/`min_p` with `min_keep<=1`,
      `temp`/`temp_ext` with `delta<=0`, `greedy`/`dist`) from `N_seq × N_out × ~35` serial 1-row
      kernels (`2,240–14,592` kernels + `64–576` sync H2D + `256–1,536` D2H + `1.14 GiB` host
      staging) into **1 parallel 2D pass + 1 coalesced `ggml_backend_tensor_set_n` H2D + 1–4 tiny
      packed top-k D2H copies (`< 25 KB`) + `90 KB` host buffer** (also coalesces per-row fallback
      uniform uploads via `ggml_backend_tensor_set_n`). 100% bit-exact parity across greedy,
      `ignore_eos`, `dist`, `n_probs`, and `repeat_penalty` fallback (`LFM2.5 ×64` on RTX 5090
      WDDM/TB3: `5,365 → 18,464 t/s` sum / `21,279` wave, **3.44×**; RTX PRO 6000 TCC:
      `9,673 → 24,311 t/s` sum / `26,945` wave, **2.51×**).
    - *KV/QSA graph stability & deterministic argmax (`argmax.cu`, `llama-batch.cpp`, `common.h`,
      `llama-kv-cache.cpp`, `llama-memory-hybrid-idx.cpp`, `llama-memory-recurrent.*`):*
      Deterministic lowest-index `argmax` tie-breaking, balanced `split_equal` multi-sequence
      packing, `need_n_rs_seq` coverage for n-gram + draft modes, coarser unified KV padding
      (`min 1024` for `n_seq_max > 1`), and `kpool_pad` minimum quantum `256` (eliminating early
      `64→128→192→256` Qwen4 target-graph rebuilds).

- **`ggml-master-win-thread-affinity.patch`** (`EXP`, Tier 2 PR)
  - **Purpose:** Per-role Windows thread affinity pinning: pins server main loop and parallel sampling
    workers to `LLAMA_SERVER_MAIN_CPU_MASK` (V-Cache CCD0 on 9950X3D) while offloading HTTP/SSE I/O
    worker threads to `LLAMA_SERVER_HTTP_CPU_MASK` (compute CCD1), keeping sampling hot in 96 MiB 3D
    V-Cache without HTTP traffic evicting L3 lines.

---

### E. Memory, MoE Offload & Virtual REAP

- **`ggml-master-moe-cache-smart.patch`** (`core`, Tier 2 PR)
  - **Purpose:** Smart VRAM MoE expert cache (`src/llama-moe-cache-ext.h`, `src/llama-moe-cache.cpp`
    with 2-line hooks): persists per-model hot-expert routing profiles (`MCP1`, ~100 KB), bulk-DMA
    pre-warms hot experts on boot at ~22–27 GiB/s (`LLAMA_MOE_CACHE_PREWARM`), supplies per-layer
    Shannon entropy for SMART trim selection, and runs confidence-gated async Direct-I/O NVMe prefetching
    (`LLAMA_MOE_CACHE_PREFETCH`, `LLAMA_MOE_CACHE_PREFETCH_K`, `LLAMA_MOE_CACHE_PROFILE`).

- **`ggml-master-virtual-reap.patch`** (`core`, split PR: `topk-moe.cu` Tier 1 + Virtual REAP Tier 3 flagship)
  - **Purpose:** On-the-fly load-time router-weighted Expert Activation Pruning (`llama-reap.h`,
    `topk-moe.cu`, loader/context/model) from stock GGUFs without rewriting files on disk:
    - *`topk-moe.cu` (standalone Tier 1 PR, `-31 LOC`):* Generic 7-bucket (`32..576`) fused CUDA router
      supporting arbitrary `n_expert <= 576` (restores full fused TG on pruned/non-pow2 expert counts).
    - *Collector (`LLAMA_REAP_COLLECT`):* Associative `REAP1` (~350 KB) accumulation of
      $\sum |g_{l,e}(x)| \cdot \|f_{l,e}(x)\|_2$ via `cb_eval`.
    - *Load Compactor (`LLAMA_REAP_PROFILE`, `LLAMA_REAP_PRUNE_PCT`):* Compacts expert tensors along
      outermost `nb[edim]` using coalesced async DMA while preserving 0-copy lazy SSD Engram mapping.
  - **Empirical wins (held-out Code PPL / tasks):**
    - `DSV4.1-1214 UD-Q2_K_XL + Engram + DSPARK`: `20%` REAP fits 100% VRAM (`0 GiB` spill vs `38.1 GiB`,
      `41.7 s` load vs `51.9 s`), `93.5 / 159.0 / 222.9 t/s` TG, **`1.8137` Code PPL (`-0.25%`)**, `6/7` tasks.
    - `Qwen3.8-Flash-Next IQ3_S`: `30%` REAP saves `14.1 GiB` VRAM, **`151.7 t/s` TG** (vs `148.7`),
      `1.9919` Code PPL (`+0.35%`), `6/7` tasks.

- **`ggml-master-win-large-pages.patch`** (`EXP`, Tier 1 PR)
  - **Purpose:** Allocates ≥ 64 MiB `CPU` host arenas (in 4 GiB incremental chunks to avoid
    fragmentation failures) and `CUDA_Host` pinned arenas using 2 MiB Windows large pages when
    `SeLockMemoryPrivilege` is held, eliminating 10+ s PTE teardown freezes on 180–210 GiB offloads.
    Disabled by `GGML_NO_LARGE_PAGES=1` / `LLAMA_NO_LARGE_PAGES=1`.

- **`ggml-master-lazy-load-progress.patch`** (`core`, Tier 1 PR)
  - **Purpose:** Excludes lazy-mapped (zero-I/O) Engram/PLE tensors from intermediate load progress
    calculation in `llama-model-loader.cpp` so loading progress bars climb smoothly 0 → 100% on eager I/O.

---

### F. Server Observability, Pre-Launch VRAM Probe, Cache Hygiene & Crash Forensics

- **`ggml-master-memory-endpoint.patch`** (`core`, App)
  - **Purpose:** Adds `GET /memory` exposing structured per-device VRAM/RAM breakdown to the app's
    Memory Log and VRAM forecast calibration.

- **`ggml-master-memory-ledger.patch`** (`core`, App)
  - **Purpose:** Tracks exact per-subsystem buffer allocations (`weights`, `kv`, `compute`, `moe_cache`,
    `recurrent`, `dsv4`) inside `llama-memory-record` and `server-memory-ledger`, feeding `/memory`,
    `/vitals` (`kv_vram_total_mib`), and `llama-fit-params`.

- **`ggml-master-telemetry-sse.patch`** (`core`, App)
  - **Purpose:** Adds `GET /events/sse` streaming live per-slot decode/prefill/speculative telemetry to
    Blackwell OPS's single `SseBrain` per engine (replacing legacy `/slots` + `/metrics` polling).

- **`ggml-master-vitals-endpoint.patch`** (`core`, App)
  - **Purpose:** Adds lock-free `GET /vitals` (with `?reset=1` delta support) returning CUDA device /
    L2 / P2P / PDL / graph counters, Blackwell Fast Path status & hit counters (`MM`/`MOE`/`FA`/repack
    cache MiB — `#ifdef GGML_CUDA_BW_COMMON_AVAILABLE`-guarded so `core`/`EDGE` compiles cleanly without
    `blackwell-*`), sampling cost, checkpoint/prompt-save stats, server-vs-lib prefill delta, and live
    KV occupancy.

- **`ggml-master-no-checkpoint-uncached.patch`** & **`ggml-master-no-prompt-save-uncached.patch`** (`core`, Tier 1 PRs)
  - **Purpose:** Gate SWA/context checkpoint creation and RAM `prompt_save()` on `cache_prompt == true`,
    preventing benchmarks and ephemeral requests from paying checkpoint/serialization overhead.

- **`ggml-master-win-crash-log.patch`** (`core`, App / Tier 1)
  - **Purpose:** Installs a zero-allocation Windows `SetUnhandledExceptionFilter` + `std::set_terminate`
    + `SIGABRT` handler in `server.cpp` that writes a 16-frame module+RVA stack trace (`module.dll+0xRVA`)
    directly to stderr via `WriteFile` on fatal exceptions (`ACCESS_VIOLATION`, `STACK_OVERFLOW`,
    `0xC0000409`, `0xC0000374`), ensuring engine crashes are never silent in BOC or session logs.

- **`ggml-master-z-fit-print.patch`** (`core`, App — ordered last `z-*`)
  - **Purpose:** Extends `llama-fit-params` with `--fit-print json`, full Meta multi-GPU per-device
    memory breakdown, draft/MTP + `layer_inp_dev` / `h_nextn_dev` accounting, launch-flag CLI parity,
    and an NVML-floor-capped `BW_FAST` dense repack estimator (honoring `GGML_CUDA_BLACKWELL_FAST`,
    `GGML_CUDA_BLACKWELL_FAST_REPACK_CACHE=0`, and `GGML_CUDA_BLACKWELL_FAST_REPACK_FLOOR_GB`) so
    pre-launch `PROBED` VRAM forecasts land within ~0.01–0.9 GiB of real post-prefill NVML usage.

---

## 4. Environment Variable & Runtime-Knob Glossary

| Env Variable | Default | `runtime_settings.rs` Field | UI Toggle (`CONFIG → RUNTIME`) | Patch Owner |
|---|---|---|---|---|
| `GGML_CUDA_BLACKWELL_FAST` | `0` (opt-in) | `cuda_blackwell_fast` | Blackwell Fast Path | `blackwell-core` |
| `GGML_CUDA_BLACKWELL_FAST_MIN_N` | `64` | `cuda_bw_min_n` | BW Min Batch N (`16/24/32/64`) | `blackwell-core` |
| `GGML_CUDA_BLACKWELL_FAST_MOE` | inherits `FAST` | `cuda_bw_moe` | BW MXFP8 MoE | `blackwell-core` / `blackwell-mm` |
| `GGML_CUDA_BLACKWELL_FAST_FATTN` | inherits `FAST` | `cuda_bw_fattn` | BW MXFP8 FlashAttn | `blackwell-core` / `blackwell-fattn` |
| `GGML_CUDA_BLACKWELL_FAST_REPACK_CACHE` | `1` (`0` for `stream`/`async`) | `cuda_bw_repack` | BW Repack (`CACHE`/`STREAM`/`ASYNC`) | `blackwell-core` / `blackwell-mm` |
| `GGML_CUDA_BLACKWELL_FAST_REPACK_ASYNC` | `0` (`1` for `async`) | `cuda_bw_repack` | BW Repack (`ASYNC`) | `blackwell-core` / `blackwell-mm` |
| `GGML_CUDA_BLACKWELL_FAST_QUANT_MODE` | `mxfp8` | `cuda_bw_quant_mode` | BW Quant (`MXFP8`/`NVFP4`/`NVFP4 MAX`) | `blackwell` fork (`bw-mm-quant.cu`) |
| `GGML_CUDA_BW_MOE_MIN_AVG_COLS` | `8` | — (env) | — | `blackwell` fork (`bw-moe.cuh`) |
| `GGML_CUDA_BW_NVFP4_PROTECT` | `5` (`nvfp4`) / `1` (`nvfp4_full`) | — (env) | — | `blackwell` fork (`bw-mm-quant.cu`) |
| `GGML_CUDA_BW_HC` | inherits `FAST` | `cuda_bw_hc` | BW Sub-Tracks (`HC`) | `blackwell` fork (`bw-hc.cuh`) |
| `GGML_CUDA_BW_TOPK_COMPACT` | inherits `FAST` | `cuda_bw_topk` | BW Sub-Tracks (`TOPK`) | `blackwell` fork (`bw-topk-rows.cuh`) |
| `GGML_CUDA_BW_MM_MPAD` | inherits `FAST` | `cuda_bw_mpad` | BW Sub-Tracks (`M-PAD`) | `blackwell` fork (`bw-mm-quant.cu`) |
| `GGML_CUDA_L2_PERSIST_MB` | `0` (OFF) | `cuda_bw_l2_persist_mb` | L2 Persist MiB (`OFF/16M/32M/48M/64M`) | `blackwell` fork (`bw-l2`) |
| `GGML_CUDA_BLACKWELL_FAST_REPACK_FLOOR_GB` | auto (`12` on `>=64G`, `2` on `<64G`) | — (env) | — | `blackwell-core` / `z-fit-print` |
| `GGML_CUDA_BLACKWELL_FAST_STREAM_MIN_N` | `512` | — (env) | — | `blackwell-core` / `blackwell-mm` |
| `GGML_CUDA_BW_AUTOTUNE_MIN_N` | `512` | — (env) | — | `blackwell-core` |
| `GGML_CUDA_P2P` / `GGML_CUDA_AR_P2P` | `0` / inherits | `cuda_p2p` | CUDA P2P | `allreduce-p2p` |
| `GGML_CUDA_AR_P2P_SLOTS` | `2` | `cuda_ar_p2p_slots` | AR P2P Ring Slots (`2/16/32/64`) | `allreduce-p2p` |
| `GGML_CUDA_AR_P2P_BLOCKS` | `0` (auto=8) | `cuda_ar_p2p_blocks` | AR P2P Blocks (`0/1/2/4/8`) | `allreduce-p2p` |
| `GGML_CUDA_AR_P2P_SPIN_NS` | `20` | `cuda_ar_p2p_spin_ns` | AR P2P Spin ns (`0/20/100`) | `allreduce-p2p` |
| `GGML_CUDA_AR_GRAPH` | `1` (when P2P on) | `cuda_ar_graph` | Whole-Model AR Graph | `whole-graph-p2p` |
| `GGML_CUDA_AR_GRAPH_CHUNK_NODES` | `256` (`0`=unchunked) | — (env) | — | `whole-graph-p2p` |
| `GGML_CUDA_AR_GRAPH_CACHE_MAX` | `128` | — (env) | — | `whole-graph-p2p` |
| `LLAMA_META_MIRROR_OUTPUT` | auto (`1` for draft/MTP/`--backend-sampling` on tensor) | — (env) | — | `dflash-tensor-split` |
| `GGML_CUDA_PDL` | `1` | `cuda_pdl` | CUDA PDL | upstream + `vitals-endpoint` |
| `GGML_CUDA_GRAPH_DEBUG` | `0` | `cuda_graph_debug` | CUDA Graph Debug | upstream + `vitals-endpoint` |
| `GGML_CUDA_GRAPH_TTL_S` | `300` | — (env) | — | `cuda-graph-ttl` |
| `GGML_CUDA_GRAPH_CACHE_MAX` | `4096` | — (env) | — | `cuda-shape-cache` |
| `LLAMA_FAST_CPU_SAMPLING` | `1` | `cpu_fast_sampling` | Fast CPU Sampling | `fast-cpu-sampling` |
| `LLAMA_SERVER_MAIN_CPU_MASK` / `HTTP_CPU_MASK` | unset | `cpu_affinity` + `cpu_http_split_ccd` | CPU Affinity + Split CCD | `win-thread-affinity` |
| `GGML_NO_LARGE_PAGES` | `0` (LP on) | `large_pages` | Windows Large Pages | `win-large-pages` |
| `LLAMA_MOE_CACHE_PREWARM` | `1` | `moe_cache_prewarm` | MoE Cache Prewarm | `moe-cache-smart` |
| `LLAMA_MOE_CACHE_PREFETCH` | `auto` | `moe_cache_prefetch` | MoE NVMe Prefetch | `moe-cache-smart` |

> **CLI Note on `--kv-unified`:** Enabled by default in the factory template (`unified_kv = "on"`,
> emitting `--kv-unified` or `--no-kv-unified`). With `ggml-master-dsv4-unified-kv.patch`, DeepSeek-V4.1
> natively runs true unified KV even at `-c 262144 -np 48` (~575 MiB KV + ~3.1 GiB compute buffer,
> down from >24 GiB upstream OOM). Only disable (`--no-kv-unified`) if a 256K DSV4.1 launch is within
> ~2 GiB of total VRAM exhaustion (where split's smaller per-slot compute reserve saves ~2.3 GiB).

---

## 5. Reusable Fast-Iteration Bench & Validation Harness

Use [`scripts/bw-bench-suite.py`](../scripts/bw-bench-suite.py) (zero external Python deps) for
fast kernel/scheduler A/B sweeps, hang watchdog verification, `/vitals` auditing, and `temp=0`
determinism validation against a scrubbed portable CUDA runtime on an isolated port (`18899`):

```powershell
# List built-in model presets & verify GGUF/draft paths on disk
python scripts/bw-bench-suite.py --list-models

# A/B Whole-Model AR Graph (bit-exact determinism + PP/TG speedup)
python scripts/bw-bench-suite.py --models qwen38-27b,ornith-35b --sweep ab-graph --out tmp/ab-graph

# Dense BW REPACK A/B (CACHE vs STREAM vs ASYNC vs BW_FAST=0, warm PP 2K/8K)
python scripts/bw-bench-suite.py --models qwen38-27b --sweep custom `
  --variants "cache:BW_FAST=1,GGML_CUDA_BLACKWELL_FAST_REPACK_CACHE=1;stream:BW_FAST=1,GGML_CUDA_BLACKWELL_FAST_REPACK_CACHE=0;async:BW_FAST=1,GGML_CUDA_BLACKWELL_FAST_REPACK_CACHE=0,GGML_CUDA_BLACKWELL_FAST_REPACK_ASYNC=1;bw_off:BW_FAST=0" `
  --concurrencies 1,24 --pp-tokens 2048,2048,8192 --out tmp/bw-repack-ab

# DSV4.1 multi-wave deadlock stress test (SPEC OFF & DSpark, code & json, x8..x48)
python scripts/bw-bench-suite.py --models dsv4-1017,dsv4-1214 --sweep dsv4-stress `
  --concurrencies 8,16,24,32,48 --styles code,json --waves 2 --timeout 120 --out tmp/dsv4-stress

# Full 6-model validation suite (writes .json + .md report)
python scripts/bw-bench-suite.py --models all --sweep ab-graph --out tmp/full-suite
```

Built-in sweeps: `quick`, `ab-graph`, `ab-all`, `ab-p2p`, `ab-kv`, `ab-spec`, `dsv4-stress`, `custom`.
On any stall past `--timeout`, the watchdog records `HANG`, dumps live `nvidia-smi` + `/vitals` +
stderr tail, terminates the server cleanly, and exits non-zero.

---

## 6. Upstream PR Submission Checklist

When extracting a **Tier 1 / Tier 2 / Tier 3** patch for an upstream `ggml-org/llama.cpp` PR:
1. Cut a clean branch off upstream `origin/master` and apply **only** that single patch (for
   `topk-moe.cu`, extract only the `ggml/src/ggml-cuda/topk-moe.cu` hunk from `virtual-reap.patch`).
2. Verify `npm run check:patches` passes (`0 failure(s)` across `vanilla/exp`) and
   all `.patch` files stay UTF-8 LF (`CR=0`).
3. Run upstream `ctest` + deterministic `temp=0` smoke check and attach the empirical benchmark table
   from Section 3 above.
