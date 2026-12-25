# Foundry Patch & Runtime-Knob Registry (`ggml-master`)

Authoritative glossary of every vendor patch under `foundry/patches/ggml-master-*.patch`, its upstream
hooks, apply-order dependencies, environment variables, `CONFIG → RUNTIME` UI toggles, measured wins,
and failure invariants.

---

## 1. Apply-Order & Maintenance Invariants

1. **Alphabetical plain apply only.** Foundry configure applies `foundry/patches/ggml-master-*.patch`
   in lexicographical filename order onto a single `llama.cpp` worktree. Every patch **must** apply
   via plain `git apply` (never rely on `--3way`: once an earlier patch modifies a file, 3-way merge
   against the base index fails).
2. **Line endings & encoding.** All `.patch` files are **UTF-8 LF (`CR=0`)**. Never commit CRLF.
3. **Per-profile patch policy (`foundry/patches/profiles.json`).** Foundry reads `profiles.json`
   when resolving patches for a build profile:
   - **`stable` / `edge` (`"core"` — 13 patches):** App-mandatory contract (Fusion SSE, `/memory`,
     memory ledger, `/vitals`, lazy load progress, uncached checkpoint/prompt-save guards, Windows
     crash log, DSV4 multi-GPU HC fix, iterative meta split-state fix, structured `--fit-print json`)
     + `moe-cache-smart` + `virtual-reap`. Keeps `EDGE` a clean, comparable vanilla-kernel baseline!
   - **`exp` (`"all"` — all 29 patches):** Automatically includes every `ggml-master-*.patch` file
     (Blackwell fast path, P2P AllReduce, whole-graph P2P, DSV4.1 unified KV, CPU/SPEC scaling,
     CUDA graph caching, large pages, fast tensor load). Promoting a proven patch `EXP → EDGE` is a
     1-line addition to `tiers.core` in `profiles.json`.
   - `git_hard_sync_branch` / `git_hard_sync_commit` run `git clean -fd` after `git reset --hard`
     so untracked `EXP`-only files (`bw-*.cu`, etc.) never leak into an `EDGE` build.
4. **Health gate.** Run `npm run check:patches` after any patch edit, `profiles.json` change, or
   upstream bump — it replays **each unique profile patch set** (`stable/edge` and `exp`) in clean
   throwaway `origin/master` worktrees and requires `0 failure(s)` with no `PASS 3WAY` entries.
5. **DEV sync.** Copy updated patches and `profiles.json` into
   `src-tauri/target/debug/foundry/patches/` (or rebuild via Foundry, which auto-materializes them).
6. **Upstream check first.** Before rebasing a failing patch, check `origin/master` — retire patches
   whose functionality landed upstream (e.g. `single-model-load-sse` retired after PR #32398;
   `cuda-graph-instance` retired after PR #30804).

---

## 2. Alphabetical Apply-Order Master Index (29 Patches)

| # | Patch (`ggml-master-*.patch`) | Domain | Upstream Files Touched | Shared-File Order / Deps |
|---:|---|---|---|---|
| 1 | `allreduce-p2p` | Multi-GPU P2P | `allreduce.cu` | Base for `whole-graph-p2p` |
| 2 | `blackwell-core` | Blackwell Fast Path | `bw-common.{cu,cuh}`, `ggml-cuda.cu` | Base for `blackwell-fattn`, `blackwell-mm`, `vitals-endpoint` |
| 3 | `blackwell-fattn` | Blackwell Fast Path | `bw-fattn.{cu,cuh}`, `fattn.cu` | Uses `blackwell-core` |
| 4 | `blackwell-mm` | Blackwell Fast Path | `bw-mm*.{cu,cuh}`, `bw-moe.cuh`, `mm.cu`, `mmq.cu` | Uses `blackwell-core` |
| 5 | `cuda-graph-ttl` | CUDA Graphs | `ggml-cuda.cu` | Before `cuda-shape-cache` (edits `cuda_graph()`) |
| 6 | `cuda-shape-cache` | CUDA Graphs | `ggml-cuda.cu` | After `cuda-graph-ttl` |
| 7 | `dsv4-hc-pre-mgpu` | Multi-GPU Fix | `deepseek41.cpp`, `dspark.cpp` | Before `dsv4-unified-kv` |
| 8 | `dsv4-unified-kv` | DSV4.1 Unified KV | `llama-kv-cache-dsv4.{h,cpp}`, `llama-graph.cpp`, `models.h`, `deepseek41.cpp` | After `dsv4-hc-pre-mgpu`; before `memory-ledger`, `spec-scale-opt` |
| 9 | `fast-cpu-sampling` | CPU / Concurrency | `common/sampling.cpp` | Standalone (read by `vitals-endpoint` env view) |
| 10 | `lazy-load-progress` | Model Loader | `llama-model-loader.{h,cpp}` | Before `tensor-split-fast-load`, `virtual-reap` |
| 11 | `memory-endpoint` | Observability | `server-context.{h,cpp}`, `server.cpp` | Before `memory-ledger` |
| 12 | `memory-ledger` | Observability | `fit.cpp`, `llama.h`, `llama-{context,kv-cache*,memory-*,model,moe-cache}.cpp`, `server-memory-ledger.*`, `server*.cpp`, `CMakeLists.txt` | After `memory-endpoint`, `dsv4-unified-kv`; before `vitals-endpoint` |
| 13 | `meta-split-state-iterative` | Multi-GPU Stability | `ggml-backend-meta.cpp` | Before `tensor-split-fast-load`, `whole-graph-p2p` |
| 14 | `moe-cache-smart` | MoE Offload | `llama-moe-cache-ext.h`, `llama-moe-cache.cpp` | After `memory-ledger` (`llama-moe-cache.cpp`) |
| 15 | `no-checkpoint-uncached` | Cache Hygiene | `server-context.cpp` | Independent hunk |
| 16 | `no-prompt-save-uncached` | Cache Hygiene | `server-context.cpp` | Independent hunk |
| 17 | `parallel-sampling` | CPU / Concurrency | `server-context.cpp` | Before `win-thread-affinity` (pins worker pool) |
| 18 | `server-queue-mailbox` | CPU / Concurrency | `server-queue.{h,cpp}` | Standalone |
| 19 | `spec-pipeline-opt` | Speculative Decoding | `speculative.{h,cpp}`, `server-context.cpp` | Pairs with `spec-scale-opt` |
| 20 | `spec-scale-opt` | Speculative Decoding | `common.h`, `argmax.cu`, `llama-{batch,context,graph,kv-cache,memory-*}.*` | After `dsv4-unified-kv`; pairs with `spec-pipeline-opt` |
| 21 | `telemetry-sse` | Observability | `server-common.h`, `server-context.cpp`, `server-http.cpp`, `server.cpp` | Before `vitals-endpoint`, `win-thread-affinity` |
| 22 | `tensor-split-fast-load` | Model Loader | `ggml-backend-meta.cpp`, `ggml-cuda.cu`, `llama-model-loader.cpp` | After `meta-split-state-iterative`, `lazy-load-progress` |
| 23 | `virtual-reap` | MoE Pruning | `topk-moe.cu`, `llama-{context,model,model-loader}.*`, `llama-reap.h` | After `spec-scale-opt`, `tensor-split-fast-load` |
| 24 | `vitals-endpoint` | Observability | `ggml-cuda.cu`, `server-context.{h,cpp}`, `server.cpp` | After `blackwell-core`, `memory-ledger`, `telemetry-sse` |
| 25 | `whole-graph-p2p` | Multi-GPU P2P | `ggml-backend-meta.cpp`, `allreduce.{cu,cuh}`, `ggml-cuda.cu` | After `allreduce-p2p`, `meta-split-state-iterative`, `vitals-endpoint` |
| 26 | `win-crash-log` | Windows Forensics | `server.cpp` | After `vitals-endpoint` |
| 27 | `win-large-pages` | Windows Memory | `ggml-backend.cpp`, `ggml-cuda.cu` | After `whole-graph-p2p` |
| 28 | `win-thread-affinity` | CPU / Concurrency | `server-context.cpp`, `server-http.cpp` | After `parallel-sampling`, `telemetry-sse` |
| 29 | `z-fit-print` | Pre-Launch VRAM Probe | `ggml-backend.h`, `ggml-backend-meta.cpp`, `llama-{model,memory,context,ext}.*`, `common/{arg,common,fit}.*`, `tools/fit-params/fit-params.cpp` | Last (`z-*`); expands Meta per-GPU breakdown, `--fit-print json`, draft/MTP + `layer_inp_dev`/`h_nextn_dev`, `BW_FAST` repack estimator, CLI parity |

---

## 3. Detailed Registry by Domain

### A. Blackwell `sm_120a` Prefill & Compute Fast Path

All fast-path code lives in isolated `ggml/src/ggml-cuda/bw-*.{cu,cuh}` files with minimal hooks
(≤ 5 lines) in upstream files, strictly opt-in via `GGML_CUDA_BLACKWELL_FAST=1`, compatible with both
CUDA 13.4 (`edge`) and CUDA 13.5+ (`exp`).

- **`ggml-master-blackwell-core.patch`**
  - **Purpose:** Shared Blackwell `sm_120a` feature flags, CUDA-graph capture checks, per-device
    persistent cuBLASLt 32 MiB workspace & heuristic autotuner cache (`bw_lt_select_algo`), immutable
    weight VRAM repack cache (`bw_repack_*`, evicted on buffer free via `ggml-cuda.cu` hook), dynamic
    SMEM helper (`bw_ensure_dynamic_smem`), and atomic `/vitals` hit counters.
  - **Env vars:** `GGML_CUDA_BLACKWELL_FAST` (default `0`), `GGML_CUDA_BLACKWELL_FAST_MM`,
    `GGML_CUDA_BLACKWELL_FAST_MOE`, `GGML_CUDA_BLACKWELL_FAST_FATTN`,
    `GGML_CUDA_BLACKWELL_FAST_MIN_N` (default `64`; app sets `32` or `64`),
    `GGML_CUDA_BLACKWELL_FAST_QUANT_MODE` (`mxfp8`|`bf16`|`off`),
    `GGML_CUDA_BLACKWELL_FAST_FATTN_MODE` (`mxfp8`|`fp16`|`off`),
    `GGML_CUDA_BLACKWELL_FAST_FATTN_MIN_Q` (`64`), `GGML_CUDA_BLACKWELL_FAST_FATTN_MIN_KV` (`512`),
    `GGML_CUDA_BLACKWELL_FAST_NVFP4_W4A8`, `GGML_CUDA_BLACKWELL_FAST_FP4_FASTQ`,
    `GGML_CUDA_BLACKWELL_FAST_REPACK_CACHE` (`1`), `GGML_CUDA_BLACKWELL_FAST_REPACK_ASYNC` (`0`),
    `GGML_CUDA_BLACKWELL_FAST_REPACK_FLOOR_GB` (`12`),
    `GGML_CUDA_BLACKWELL_FAST_AUTOTUNE` (`1`), `GGML_CUDA_BLACKWELL_FAST_TRACE` (`0`).
  - **Invariants / gotchas:** Never `cudaMalloc` or `cudaStreamSynchronize` while
    `bw_stream_is_capturing(stream)` is true. `bw_lt_select_algo` enforces `heur[i].workspaceSize <= ws_size`
    on both autotune and non-autotune/capture paths. Repack cache keeps ≥ `REPACK_FLOOR_GB` VRAM free.

- **`ggml-master-blackwell-mm.patch`**
  - **Purpose:** `sm_120a` dense GEMM (`bw-mm.cu`, `bw-mm-fp4.cu`, `bw-mm-quant.cu` via cuBLASLt
    block-scaled NVFP4/MXFP8 with persistent repacked weight cache or zero-VRAM streaming via
    1-pass fused `Q8_0`/`Q4_K`/`Q6_K` → MXFP8 kernels + optional `REPACK_ASYNC=1` side-stream
    overlap) and fused-dequant MXFP8 MoE grouped-GEMM v4 (`bw-moe.cuh` for `Q2_K`, `Q6_K`, `Q8_0`,
    `IQ2_XXS`, `IQ2_XS`, `IQ2_S`, `IQ3_XXS`, `IQ3_S`, `IQ4_NL`, with `Q4_K`/`Q5_K` staying on
    upstream MMQ where INT8 MMQ is faster).
  - **Hooks:** `mm.cu` (dense `MUL_MAT`) and `mmq.cu` (MoE `MUL_MAT_ID` + fused GLU).
  - **Measured wins:** +40–100% prefill on Q4_K / Q8_0 / IQ2 / IQ3 / Q2_K dense & MoE models on
    RTX PRO 6000 Blackwell; 1.77× gap vs NVFP4 largely closed on `Qwen3.8-27B`.

- **`ggml-master-blackwell-fattn.patch`**
  - **Purpose:** `sm_120a` MXFP8 FlashAttention prefill kernel (`bw-fattn.cu`, `bw-fattn.cuh`) hooked
    into `fattn.cu`, supporting standard MHA/GQA (`D=64/128/256`) and split-D MLA attention
    (DeepSeek-V4.1 `DKQ=576, DV=512` / `DKQ=192, DV=128`) for long-context prefill (`Q >= 64`, `KV >= 512`).
  - **Measured wins:** Accelerates long-context prefill (`8K–100K`) across quantized & unquantized KV caches.

---

### B. Multi-GPU P2P AllReduce & Whole-Model CUDA Graphs

- **`ggml-master-allreduce-p2p.patch`**
  - **Purpose:** Direct BAR1 PCIe P2P AllReduce in `allreduce.cu` replacing host-pinned bounce staging
    on 2-GPU P2P-capable TCC topologies. Places staging + arrival flags in peer VRAM so posted PCIe
    writes arrive strictly ordered in L2 (`__ldcg` L2-coherent receive loads, `st.release.sys` /
    `ld.acquire.sys` signaling, P2P copy-engine path for >1 MiB prefill tensors).
  - **Env vars:** `GGML_CUDA_P2P=1`, `GGML_CUDA_AR_P2P` (inherits `GGML_CUDA_P2P`),
    `GGML_CUDA_AR_P2P_SLOTS` (default `2`, L2-resident), `GGML_CUDA_AR_P2P_BLOCKS` (default `0` = auto/8),
    `GGML_CUDA_AR_P2P_SPIN_NS` (default `20`).
  - **Measured wins:** +24–58% `-sm tensor` prefill and major decode latency drop, bit-exact.

- **`ggml-master-whole-graph-p2p.patch`**
  - **Purpose:** Captures multi-layer 2-GPU `-sm tensor` decode passes including inter-subgraph P2P
    AllReduces into chunked lockstep `cudaGraphExec_t` pipelines via `ggml_backend_comm_graph_compute`
    and `ggml_cuda_ar_kernel_graph` (2-slot contiguous 4 MiB BAR1 ring + per-block device-side
    monotonic sequence counters — zero host syncs and zero host-supplied tokens on replay).
  - **Env vars:** `GGML_CUDA_AR_GRAPH` (default `1`), `GGML_CUDA_AR_GRAPH_CHUNK_NODES` (default `256`,
    `0` = unchunked), `GGML_CUDA_AR_GRAPH_CACHE_MAX` (default `32`).
  - **Critical invariant (Deadlock Prevention):** Deep models (e.g. 60-layer DSV4.1 with ~5,500 ggml
    nodes / ~7,500+ CUDA kernels) **must** be partitioned into bounded chunks along subgraph boundaries
    (`GGML_CUDA_AR_GRAPH_CHUNK_NODES`, default `256`) and uploaded on **both** GPUs (`cudaGraphUpload`)
    before launching **either** GPU in lockstep (`for c: launch(c, gpu0); launch(c, gpu1)`). Launching a
    single unchunked ~7,500-kernel `cudaGraphExec_t` on GPU 0 fills GPU 0's GPFIFO / blocks inside
    `nvcuda64.dll` while GPU 0's first `ggml_cuda_ar_kernel_graph` spins at 100% waiting for GPU 1,
    preventing the host thread from ever reaching `cudaGraphLaunch(exec[1])` (AB-BA deadlock).
  - **Measured wins:** Eliminates ~120 host-synced subgraph breaks per token step; enables tensor-split
    decode to beat single-GPU across dense & MoE models.

- **`ggml-master-dsv4-hc-pre-mgpu.patch`**
  - **Purpose:** Fixes off-by-one layer index (`il` → `il - 1`) in `build_hc_pre(inpL, pre_prev, ...)`
    in `deepseek41.cpp` and `dspark.cpp` so hyper-connection pre-mix tensors align with the previous
    layer's split/device mapping under multi-GPU tensor split.

- **`ggml-master-dsv4-unified-kv.patch`**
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
      faster `dspark` multi-slot (`×16`: `1,037` vs `419 t/s`; `×24`: **`1,240 t/s`** decode /
      **`1,006 t/s`** wall vs `483 t/s` split).

- **`ggml-master-meta-split-state-iterative.patch`**
  - **Purpose:** Adds an iterative post-order pre-warmer in `ggml_backend_meta_get_split_state`
    (`ggml-backend-meta.cpp`) so deep 48–60+ layer compute graphs do not overflow the 1 MiB Windows
    thread stack (`0xC00000FD STACK_OVERFLOW`, since each recursive frame uses ~11–16 KiB).
  - **Critical invariant (Diamond-DAG Post-Order):** The pre-warmer **must** track completion (`done`
    set inserted only when `f.expanded` finishes), **never** push-time `queued`. On residual diamonds
    `ADD(x, ffn(x))`, skipping `x` when `ffn` depends on `x` evaluates `ffn` before `x` is cached,
    causing `_impl` to recurse across all 60 layers and hit `STACK_OVERFLOW` (especially visible when
    `GGML_CUDA_AR_GRAPH=0`).

- **`ggml-master-tensor-split-fast-load.patch`**
  - **Purpose:** Parallelizes multi-GPU meta-buffer `set_tensor` splits across worker threads and adds
    a 2×4 MiB pinned ring buffer on `cudaStreamPerThread` for strided 2D H2D uploads in `ggml-cuda.cu`,
    avoiding Windows WDDM/TCC pageable `cudaMemcpy2DAsync` single-thread bounce stalls during
    `--split-mode tensor` loads.

---

### C. CUDA Graph Lifecycle & Stability

- **`ggml-master-cuda-graph-ttl.patch`**
  - **Purpose:** Raises CUDA graph cache eviction TTL from upstream's 10 s (which evicted graphs across
    normal agent tool-call pauses) to **300 s** (5 min), configurable via `GGML_CUDA_GRAPH_TTL_S`
    (`0` disables eviction).

- **`ggml-master-cuda-shape-cache.patch`**
  - **Purpose:** Keys `cuda_graphs` by an O(1) FNV-1a shape signature (arena ptr + `n_nodes` + strided
    op/dim samples) instead of raw `cgraph->nodes[0]` alone, caps entries via
    `GGML_CUDA_GRAPH_CACHE_MAX` (default `4096`), and LRU-evicts when free VRAM drops below 4 GiB.
    Prevents constant graph re-capture/thrashing when concurrent batch sizes vary across decode steps.

---

### D. Speculative Decoding & Concurrency Scaling

- **`ggml-master-fast-cpu-sampling.patch`**
  - **Purpose:** SSE2 read-only fast CPU sampling path in `common/sampling.cpp` (enabled by default;
    disable via `LLAMA_FAST_CPU_SAMPLING=0`). Eliminates the ~3 MiB/slot `cur[n_vocab]` candidate array
    allocation/write on 248K-vocab models, slashing L3 thrash on consumer dual-CCD CPUs (e.g. Ryzen 9
    9950X3D with 3600 MT/s 4×64 GB DDR5).

- **`ggml-master-parallel-sampling.patch`**
  - **Purpose:** Persistent worker thread pool in `server-context.cpp` that parallelizes per-slot CPU
    sampling across active slots when `parallel > 1`, preventing the main server thread from
    serializing 24–64× full-vocab sampling passes.

- **`ggml-master-server-queue-mailbox.patch`**
  - **Purpose:** Replaces the single contended `queue_results` vector + linear scan in `server-queue`
    with per-task lock-scoped `task_mailbox` queues, eliminating O(N²) mutex contention across 24–64
    concurrent HTTP/SSE clients.

- **`ggml-master-spec-pipeline-opt.patch`**
  - **Purpose:** Optimizes multi-slot speculative decoding (`DFlash`/`DFlash2`/`DSpark`/`Eagle3`/`MTP`)
    in `common/speculative.cpp` and `server-context.cpp`: uses greedy draft sampler when `p_min <= 0`,
    packs multiple sequences into shared `batch_inject` decodes bounded by `n_ubatch` instead of
    issuing per-slot micro-batches, and supports `process_keep_rows` / `can_keep_draft_pos0` to trim
    redundant draft recomputation.

- **`ggml-master-spec-scale-opt.patch`**
  - **Purpose:** Fixes high-concurrency speculative scaling bottlenecks across `argmax.cu` (deterministic
    lowest-index tie-breaking), `llama-batch.cpp` (`split_equal` balanced multi-sequence packing),
    `common.h` (`need_n_rs_seq` coverage for n-gram + draft modes), and KV/hybrid/recurrent memory cells.

- **`ggml-master-win-thread-affinity.patch`**
  - **Purpose:** Per-role Windows thread affinity pinning: pins server main loop and parallel sampling
    workers to `LLAMA_SERVER_MAIN_CPU_MASK` (V-Cache CCD0 on 9950X3D) while offloading HTTP/SSE I/O
    worker threads to `LLAMA_SERVER_HTTP_CPU_MASK` (compute CCD1), keeping sampling hot in 96 MiB 3D
    V-Cache without HTTP traffic evicting L3 lines.

---

### E. Memory, MoE Offload & Pruning

- **`ggml-master-moe-cache-smart.patch`**
  - **Purpose:** Smart VRAM MoE expert cache (`src/llama-moe-cache.cpp`, `llama-moe-cache-ext.h`):
    persists per-model hot-expert routing profiles (`MCP1`), bulk-DMA pre-warms hot experts on boot
    (`LLAMA_MOE_CACHE_PREWARM`), and performs async Direct-I/O NVMe cross-layer prefetching
    (`LLAMA_MOE_CACHE_PREFETCH`, `LLAMA_MOE_CACHE_PREFETCH_K`, `LLAMA_MOE_CACHE_PROFILE`).

- **`ggml-master-virtual-reap.patch`**
  - **Purpose:** Virtual REAP expert pruning (`llama-reap.h`, `topk-moe.cu`, loader/context/model):
    collects expert activation statistics (`LLAMA_REAP_COLLECT`, `LLAMA_REAP_METRIC`) and virtually
    prunes cold MoE experts (`LLAMA_REAP_PROFILE`, `LLAMA_REAP_PRUNE_PCT`, `LLAMA_REAP_DEBUG`) without
    rewriting GGUF files on disk.

- **`ggml-master-win-large-pages.patch`**
  - **Purpose:** Allocates ≥ 64 MiB host CPU buffers (and CUDA pinned host buffers) using 2 MiB Windows
    large pages when `SeLockMemoryPrivilege` is held, reducing TLB misses on large CPU-offloaded tensors.
    Disabled by `GGML_NO_LARGE_PAGES=1` (or `LLAMA_NO_LARGE_PAGES=1`).

- **`ggml-master-lazy-load-progress.patch`**
  - **Purpose:** Excludes lazy-mapped (zero-I/O) tensors from intermediate load progress calculation in
    `llama-model-loader.cpp` so loading progress bars reflect real I/O instead of jumping prematurely.

---

### F. Server Observability, Cache Hygiene & Crash Forensics

- **`ggml-master-memory-endpoint.patch`**
  - **Purpose:** Adds `GET /memory` endpoint exposing structured VRAM/RAM breakdown to the app's Memory
    Log and VRAM forecast calibration.

- **`ggml-master-memory-ledger.patch`**
  - **Purpose:** Tracks exact per-subsystem buffer allocations (`weights`, `kv`, `compute`, `moe_cache`,
    `recurrent`, `dsv4`) inside `llama-memory-record` and `server-memory-ledger`, feeding `/memory`,
    `/vitals` (`kv_vram_total_mib`), and `llama-fit-params`.

- **`ggml-master-telemetry-sse.patch`**
  - **Purpose:** Adds `GET /events/sse` streaming live per-slot decode/prefill/speculative telemetry to
    Blackwell OPS's single `SseBrain` per engine (replacing legacy `/slots` + `/metrics` polling).

- **`ggml-master-vitals-endpoint.patch`**
  - **Purpose:** Adds lock-free/non-blocking `GET /vitals` returning CUDA device/L2/P2P/PDL/graph
    counters, Blackwell Fast Path status & hit counters (`MM`/`MOE`/`FA`/repack cache MiB), sampling
    cost, checkpoint/prompt-save stats, server-vs-library prefill delta, and live KV occupancy.

- **`ggml-master-no-checkpoint-uncached.patch`**
  - **Purpose:** Skips SWA/context checkpoint creation when a request passes `cache_prompt: false`
    (prevents benchmarks and ephemeral requests from paying checkpoint copy overhead).

- **`ggml-master-no-prompt-save-uncached.patch`**
  - **Purpose:** Tracks `slot.last_cache_prompt` so `prompt_save()` skips serializing uncached prompts
    into RAM prompt cache.

- **`ggml-master-win-crash-log.patch`**
  - **Purpose:** Installs a Windows `SetUnhandledExceptionFilter` + abort handler in `server.cpp` that
    captures a 16-frame module+RVA stack trace (`module.dll+0xRVA`) directly to stderr via `WriteFile`
    on fatal exceptions (`ACCESS_VIOLATION`, `STACK_OVERFLOW`, `0xC0000409`, `0xC0000374`), ensuring
    engine crashes are never silent in BOC or session logs.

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
| `GGML_CUDA_BLACKWELL_FAST_REPACK_FLOOR_GB` | `12` | — (env) | — | `blackwell-core` |
| `GGML_CUDA_P2P` / `GGML_CUDA_AR_P2P` | `0` / inherits | `cuda_p2p` | CUDA P2P | `allreduce-p2p` |
| `GGML_CUDA_AR_P2P_SLOTS` | `2` | `cuda_ar_p2p_slots` | AR P2P Ring Slots (`2/16/32/64`) | `allreduce-p2p` |
| `GGML_CUDA_AR_P2P_BLOCKS` | `0` (auto=8) | `cuda_ar_p2p_blocks` | AR P2P Blocks (`0/1/2/4/8`) | `allreduce-p2p` |
| `GGML_CUDA_AR_P2P_SPIN_NS` | `20` | `cuda_ar_p2p_spin_ns` | AR P2P Spin ns (`0/20/100`) | `allreduce-p2p` |
| `GGML_CUDA_AR_GRAPH` | `1` (when P2P on) | `cuda_ar_graph` | Whole-Model AR Graph | `whole-graph-p2p` |
| `GGML_CUDA_AR_GRAPH_CHUNK_NODES` | `256` (`0`=unchunked) | — (env) | — | `whole-graph-p2p` |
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

# Full 4-way matrix (BW_FAST x AR_GRAPH)
python scripts/bw-bench-suite.py --models qwen38-27b --sweep ab-all --concurrencies 1,24 --out tmp/ab-all

# DSV4.1 multi-wave deadlock stress test (SPEC OFF & DSpark, code & json, x8..x48)
python scripts/bw-bench-suite.py --models dsv4-1017,dsv4-1214 --sweep dsv4-stress `
  --concurrencies 8,16,24,32,48 --styles code,json --waves 2 --timeout 120 --out tmp/dsv4-stress

# Custom knob sweep (arbitrary env vars, KVU, SPEC, chunk size)
python scripts/bw-bench-suite.py --models dsv4-1017 --sweep custom `
  --variants "chunk128:BW_FAST=1,AR_GRAPH=1,AR_CHUNK=128;chunk256:BW_FAST=1,AR_GRAPH=1,AR_CHUNK=256" `
  --concurrencies 24,48 --waves 2 --out tmp/chunk-sweep

# Full 6-model validation suite (writes .json + .md report)
python scripts/bw-bench-suite.py --models all --sweep ab-graph --out tmp/full-suite
```

Built-in sweeps: `quick`, `ab-graph`, `ab-all`, `ab-p2p`, `ab-kv`, `ab-spec`, `dsv4-stress`, `custom`.
On any stall past `--timeout`, the watchdog records `HANG`, dumps live `nvidia-smi` + `/vitals` +
stderr tail, terminates the server cleanly, and exits non-zero.
