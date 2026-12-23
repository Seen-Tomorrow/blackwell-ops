# Blackwell OPS — `ggml-master` (`llama.cpp`) Patch Catalog & Upstream PR Roadmap

This document catalogs every patch in `foundry/patches/ggml-master-*.patch`, how they interact, why each exists, measured impact on real Blackwell hardware (2× RTX PRO 6000 96 GiB + Ryzen 9 9950X3D + 256 GiB DDR5), and which ones are ready to split into upstream `ggml-org/llama.cpp` PRs.

> **Invariant (`AGENTS.md`):** Patches are applied in **alphabetical filename order** using plain `git apply` (no `--3way`). All 21 patches must pass `npm run check:patches` against clean `origin/master` with `CR_COUNT=0` (UTF-8 LF).

---

## Quick Inventory (Alphabetical Apply Order)

| # | Patch File | Diff Size | Files | Category | Upstream PR / Maintenance Outlook |
|---:|---|---:|---:|---|---|
| 1 | `ggml-master-allreduce-p2p.patch` | `+185 / -33` | 1 | Multi-GPU Perf | **Tier 1 — High-impact Windows/PCIe P2P PR** (direct P2P AllReduce in `allreduce.cu`) |
| 2 | `ggml-master-blackwell-core.patch` | `+608 / -0` | 3 | Blackwell Perf | **Tier 2 — Opt-in `sm_120a` fast-path core** (`bw-common.{cu,cuh}`, `ggml-cuda.cu +2`) |
| 3 | `ggml-master-blackwell-fattn.patch` | `+1153 / -0` | 3 | Blackwell Perf | **Tier 2 — Opt-in `sm_120a` MXFP8 FlashAttention** (`bw-fattn.{cu,cuh}`, `fattn.cu +4`) |
| 4 | `ggml-master-blackwell-mm.patch` | `+2316 / -0` | 6 | Blackwell Perf | **Tier 2 — Opt-in `sm_120a` NVFP4/MXFP8/FP8 GEMM** (`bw-mm*.{cu,cuh}`, `mm.cu +4`, `mmq.cu +4`) |
| 5 | `ggml-master-cuda-graph-ttl.patch` | `+28 / -13` | 1 | CUDA Perf | **Tier 1** — Idle-aware CUDA graph TTL eviction (default `300s`) |
| 6 | `ggml-master-cuda-shape-cache.patch` | `+85 / -12` | 1 | CUDA Perf | **Tier 1** — O(1) multi-shape CUDA graph cache + VRAM-floor LRU (low rebase cost) |
| 7 | `ggml-master-dsv4-hc-pre-mgpu.patch` | `+2 / -2` | 2 | Bugfix | **Tier 1 — Immediate bugfix PR** |
| 8 | `ggml-master-lazy-load-progress.patch` | `+15 / -2` | 2 | Bugfix / UX | **Tier 1 — Immediate bugfix PR** |
| 9 | `ggml-master-memory-endpoint.patch` | `+41 / -0` | 3 | Server API | App-specific (optional upstream) |
| 10 | `ggml-master-memory-ledger.patch` | `+232 / -11` | 16 | Diagnostics | App-specific (or upstream `/memory` RFC) |
| 11 | `ggml-master-meta-split-state-iterative.patch` | `+101 / -1` | 1 | Win32 Bugfix | **Tier 1 — Urgent crash bugfix PR (`0xC00000FD`)** |
| 12 | `ggml-master-moe-cache-smart.patch` | `+1050 / -2` | 2 | MoE Perf | **Tier 2 — Feature PR (MoE cache)** |
| 13 | `ggml-master-no-checkpoint-uncached.patch` | `+1 / -1` | 1 | Server Perf | **Tier 1** — Skip SWA/recurrent checkpoint creation when `cache_prompt=false` |
| 14 | `ggml-master-no-prompt-save-uncached.patch` | `+3 / -1` | 1 | Server Perf | **Tier 1** — Skip RAM prompt cache save when `cache_prompt=false` |
| 15 | `ggml-master-parallel-sampling.patch` | `+151 / -2` | 1 | Server Perf | **Tier 2 — Feature PR (parallel batching)** |
| 16 | `ggml-master-spec-pipeline-opt.patch` | `+519 / -148` | 3 | SPEC Perf | **Tier 2 — High upstream-convergence watch** (see maintenance note below) |
| 17 | `ggml-master-telemetry-sse.patch` | `+359 / -0` | 4 | Server API | App-specific (SSE metrics stream) |
| 18 | `ggml-master-tensor-split-fast-load.patch` | `+274 / -19` | 3 | Multi-GPU Perf | **Tier 1 — High-impact multi-GPU PR** |
| 19 | `ggml-master-virtual-reap.patch` | `+1156 / -92` | 7 | MoE + CUDA | **Split into 2 PRs:** `topk-moe.cu` (**Tier 1**) + Virtual REAP (**Tier 3 flagship**) |
| 20 | `ggml-master-vitals-endpoint.patch` | `+408 / -5` | 4 | Diagnostics | App-specific (`GET /vitals` + CUDA graph/P2P/sampling counters) |
| 21 | `ggml-master-win-large-pages.patch` | `+198 / -0` | 2 | Win32 Perf | **Tier 1 — High-impact Windows PR** |

---

## Upstream PR Roadmap (Recommended Submission Order)

### Tier 1 — Small, Self-Contained, Zero-Controversy PRs (Submit First!)

#### PR #1: `ggml-master-dsv4-hc-pre-mgpu.patch` — Fix DeepSeek-V4.1 / DSpark Hyper-Connection `pre_prev` Layer Index
- **Files:** `src/models/deepseek41.cpp`, `src/models/dspark.cpp` (`+2 / -2`)
- **Bug:** `build_hc_pre(inpL, pre_prev, il)` passed current layer index `il` instead of `il - 1`, placing the pre-mix tensor on the wrong device across multi-GPU layer splits when `pre_prev` belonged to the previous layer's GPU.
- **Fix:** Pass `il - 1` in both `deepseek41.cpp` and `dspark.cpp`.
- **PR readiness:** **100% ready** — 2-line bugfix, zero API surface.

#### PR #1b: `ggml-master-meta-split-state-iterative.patch` — Fix Windows Stack Overflow (`0xC00000FD`) in `ggml_backend_meta_get_split_state`
- **File:** `ggml/src/ggml-backend-meta.cpp` (`+101 / -1`)
- **Bug:** `ggml_backend_meta_get_split_state` recursively traverses compute graph ancestors (`src[]` / `view_src`) while returning `ggml_backend_meta_split_state` (`2,128 B` each) by value across `ggml_backend_meta_get_split_state` and its `calculate_split_state` lambda. Under MSVC x64 each recursion pair consumes **11,728 bytes (~11.5 KiB)** of stack, overflowing Windows's default 1.00 MiB thread stack at just **~89 nodes** of graph depth whenever `split_state_cache` clears on a shape/ubatch transition (e.g. `Qwen3.8-Flash` 48-layer hybrid GDN/MoE with `--split-mode tensor --ubatch-size 2048`).
- **Fix:** Iteratively warm `split_state_cache` in topological post-order on an explicit heap `std::vector` stack before evaluating the requested tensor, capping recursion depth at ≤ 2 frames (~23 KiB) regardless of model depth.
- **PR readiness:** **100% ready** — urgent Windows crash fix, zero overhead on cache hits.

#### PR #2: `ggml-master-lazy-load-progress.patch` — Exclude Zero-I/O Lazy Tensors from Load Progress Bar
- **Files:** `src/llama-model-loader.h`, `src/llama-model-loader.cpp` (`+15 / -2`)
- **Bug:** Models with large lazy-mapped Engram/PLE tables (e.g., `DeepSeek-V4.1-Flash-1214` with 195 GiB `per_layer_token_embd.weight` alongside 186 GiB eager weights, or `Qwen3.8-Flash` with 26 GiB lazy PLE) report `size_done / size_data` including the un-read lazy tensor. Progress climbs linearly `0% -> 50%` over the entire eager load, then snaps instantly `50% -> 100%` when the 0 ms lazy mmap registers at the end.
- **Fix:** Track `size_done_eager` against `size_eager = size_data - (check_tensors ? 0 : lazy.n_bytes())` for intermediate `progress_callback` ticks while keeping `size_done` / `size_data` intact for end-of-load cleanup and `check_tensors` validation.
- **PR readiness:** **100% ready** — 17-line fix, benefits every PLE / Engram model immediately.

#### PR #3: `ggml-master-win-large-pages.patch` — Windows 2 MiB Large Pages for `CPU` and `CUDA_Host` Arenas
- **Files:** `ggml/src/ggml-backend.cpp`, `ggml/src/ggml-cuda/ggml-cuda.cu` (`+198 / -0`)
- **Problem:** On Windows, multi-hundred-GiB MoE/host offloads (`-cmoe`, `-ncmoe`, `-ot ...=CPU`) allocate ordinary 4 KiB pages (~55 million PTEs for 210 GiB), causing massive page-fault storms during allocation/loading and 10+ second system-stalling PTE teardowns on engine exit.
- **Mechanics:**
  1. Enables `SeLockMemoryPrivilege` once per process (`OpenProcessToken` + `AdjustTokenPrivileges`) and queries `GetLargePageMinimum()` (2 MiB on x64). Gracefully falls back to 4 KiB when privilege is not held or disabled via `GGML_NO_LARGE_PAGES=1` / `LLAMA_NO_LARGE_PAGES=1`.
  2. For allocations `>= 64 MiB`:
     - **`CPU` buffer type (`ggml-backend.cpp`):** Allocates via `VirtualAlloc(..., MEM_COMMIT | MEM_RESERVE | MEM_LARGE_PAGES, PAGE_READWRITE)` and returns 4 GiB from `get_max_size` so large host offloads allocate in 4 GiB chunks incrementally (avoiding all-or-nothing `ERROR_NO_SYSTEM_RESOURCES` 1450 when physical RAM is partially fragmented; remaining chunks fall back cleanly to 4 KiB).
     - **`CUDA_Host` pinned buffer type (`ggml-cuda.cu`):** Allocates 2 MiB large pages via `VirtualAlloc(..., MEM_LARGE_PAGES)` and pins them with `cudaHostRegister(..., cudaHostRegisterPortable | cudaHostRegisterMapped)`, unregistering + `VirtualFree` on teardown.
- **Measured Impact:**
  - Instant host allocation and near-instant teardown (10+ s exit freeze eliminated on 180–210 GiB offloads).
  - Clean incremental partial-fit fallback when contiguous 2 MiB pages run short (`109 GiB` in 2 MiB pages, remaining tail falls back to 4 KiB without crashing).
- **PR readiness:** **Ready** — clean `#ifdef _WIN32` guards, opt-out env vars, zero overhead when privilege is absent. *(Note for upstream PR: deduplicate the `ggml_win_large_page_size` helper into a shared `ggml` Win32 utility header if reviewers prefer.)*

#### PR #4 (Split out of `ggml-master-virtual-reap.patch`): Generic Fused CUDA `topk_moe` for Arbitrary `n_expert <= 576`
- **File:** `ggml/src/ggml-cuda/topk-moe.cu` (`+58 / -89`, net **-31 lines**!)
- **Problem:** `ggml_cuda_should_use_topk_moe` hardcoded powers of two up to 512 plus `{288, 384, 576}` and instantiated 13 separate template specializations (`1, 2, 4, 8, 16, 32, 64, 128, 256, 288, 384, 512, 576`). Any new MoE architecture or pruned model with a non-hardcoded expert count (e.g. `461`, `410`, `358`, `346`, `326`, `307`) fell back to the unfused 6-kernel router (`-8.6%` decode TG penalty on `Qwen3.8-Flash`).
- **Fix:** Template `topk_moe_cuda<max_experts, has_bias>` on 7 compile-time register buckets (`32, 64, 128, 256, 384, 512, 576`) and pass runtime `const int n_experts` (activating the existing `use_limit = true` guards in `softmax_warp_inplace`, `sigmoid_warp_inplace`, `sqrt_softplus_warp_inplace`, and adding runtime bounds to `group_mask_warp_inplace`).
- **Measured Impact:**
  - Reduces CUDA binary instantiations (13 → 7 buckets, -31 LOC).
  - Restores full fused router performance for **every** `n_expert` in `1..576` (`Qwen3.8-Flash` pruned TG jumped from `139.7 t/s` unfused → `151.7–153.1 t/s` fused, beating unpruned `148.7 t/s`!).
- **PR readiness:** **100% ready** — standalone, smaller binary, faster for future non-pow2 MoE architectures and any pruned GGUF.

#### PR #4b: `ggml-master-tensor-split-fast-load.patch` — Fast `--split-mode tensor` Loading (Pinned Staged 2D CUDA H2D, Parallel Meta-Buffer Upload & Double-Buffered Loader)
- **Files:** `ggml/src/ggml-cuda/ggml-cuda.cu`, `ggml/src/ggml-backend-meta.cpp`, `src/llama-model-loader.cpp` (`+289 / -33`)
- **Problem:** `--split-mode tensor` loaded models ~3× slower than `--split-mode layer` on multi-GPU CUDA systems because:
  1. `ggml-backend-meta` disables async `host_buffer`, forcing synchronous single-tensor loads without NVMe/DMA overlap.
  2. `ggml_backend_cuda_buffer_set_tensor_2d` issued pageable strided `cudaMemcpy2DAsync` directly (e.g. ~1M × 256 B rows on `ffn_down_exps`), stalling Windows WDDM at ~2.5 GB/s.
  3. `ggml_backend_meta_buffer_set_tensor` uploaded to each GPU serially with a full `cudaStreamSynchronize` between GPUs.
  4. `llama-model-loader.cpp` freed/reallocated `read_buf` on every 2× size drop and blocked NVMe reads during GPU uploads.
- **Fix:**
  1. **CUDA 2×4 MiB pinned staging ring (`ggml-cuda.cu`):** Packs strided 2D host rows (and large pageable 1D transfers) into a lazy per-buffer pinned ring with 2 `cudaEvent_t`s, issuing contiguous 1D `cudaMemcpyAsync` when `stride_dst == row_size` (zero HIP impact; respects `ggml_cuda_pinned_memory_disabled()`).
  2. **Parallel multi-GPU uploads (`ggml-backend-meta.cpp`):** Uploads split (`AXIS_0/1/2`) and `MIRRORED` tensors `>= 1 MiB` concurrently across all GPUs.
  3. **Double-buffered loader (`llama-model-loader.cpp`):** Overlaps NVMe read of tensor $N+1$ with GPU upload of tensor $N$ (with automatic low-RAM fallback to slot 0 and RAII join guard).
- **Measured Impact (`Qwen3.8-Flash-Next-GSQ-RCO-Q2_0`, 55 GiB, 2× RTX PRO 6000, `--load-mode dio`):**
  - `--split-mode tensor`: **`24.14 s` → `10.26 s`** (**2.35× faster**, within ~2 s of `--split-mode layer`'s `8.06 s`).
  - `--split-mode tensor` + Virtual REAP (`-20%`): **`25.5 s` → `16.31 s`** (DMA phase `12.33 s` → `4.34 s`, **2.84× faster**).
- **PR readiness:** **100% ready** — zero REAP/app dependencies, huge quality-of-life win for every multi-GPU `--split-mode tensor` user.

#### PR #4c: `ggml-master-cuda-graph-ttl.patch` & `ggml-master-cuda-shape-cache.patch` — Idle-Aware CUDA Graph TTL & Multi-Shape CUDA Graph Cache
- **File:** `ggml/src/ggml-cuda/ggml-cuda.cu` (`+28 / -13` and `+85 / -12`; zero `.cuh` header ABI changes)
- **Problems:**
  1. Default CUDA graph TTL evicted warm graphs on short idle windows; `cuda-graph-ttl.patch` raises default TTL to `300s` (`GGML_CUDA_GRAPH_TTL_S`) and shifts timestamps across idle pauses.
  2. Upstream keyed `cuda_graphs` solely by `cgraph->nodes[0]`, so speculative decoding's variable batch/slot shapes constantly reset `warmup_complete` and dropped to ungraphed execution (`×32` MTP ran 83% ungraphed).
- **Fix (`cuda-shape-cache.patch`):** Keys `cuda_graphs` by an O(1) 32-node shape signature encoded as `const void *` (preserving `common-context.cuh` ABI so incremental CUDA rebuilds stay ~15 s), adds a VRAM-headroom-aware LRU cap (`GGML_CUDA_GRAPH_CACHE_MAX`, default `4096`, evicts early if `cudaMemGetInfo` free VRAM drops below `4 GiB`), guards `cudaGraphExecDestroy` with `ggml_cuda_set_device(device)`, and returns early in `ggml_backend_cuda_graph_optimize` when `GGML_CUDA_GRAPH_OPT != 1`.
- **Rebase cost:** **Low** — self-contained inside 3 functions in `ggml-cuda.cu`.

#### PR #4d: `ggml-master-no-checkpoint-uncached.patch` & `ggml-master-no-prompt-save-uncached.patch` — Skip Checkpoint & Prompt-Cache Saves When `cache_prompt=false`
- **File:** `tools/server/server-context.cpp` (`+1 / -1` and `+3 / -1`)
- **Problem:** Requests with `cache_prompt: false` (e.g. Fusion PP/TG benchmarks) still created recurrent/SWA checkpoints and RAM prompt saves, causing micro-stutters and skewed PP measurements.
- **Fix:** Gate both paths on `slot.task->params.cache_prompt`. Tiny 1–3 line fixes, trivial to rebase.

#### PR #4e: `ggml-master-allreduce-p2p.patch` — Direct GPU-to-GPU P2P Path in Internal 2-GPU AllReduce
- **File:** `ggml/src/ggml-cuda/allreduce.cu` (`+185 / -33`)
- **Problem:** On Windows (where NCCL is unavailable), `--split-mode tensor` defaults to `GGML_CUDA_ALLREDUCE=internal` (`allreduce.cu`), which always stages every reduction through pinned host DDR5 (`D2H → DDR5 → H2D` on the copy-engine path and mapped host memory on the small-tensor kernel path) even when TCC P2P (`GGML_CUDA_P2P=1`) is enabled. At `ubatch=2048`, prefill pushes 5–13 GiB of DDR5 round-trips per ubatch, making 2-GPU `--split-mode tensor` slower than 1 GPU on DDR5-limited boards.
- **Fix:** When `GGML_CUDA_P2P=1` (override with `GGML_CUDA_AR_P2P=0|1`) and `cudaDeviceCanAccessPeer` + `cudaDeviceEnablePeerAccess` succeed bidirectionally:
  1. **Copy-engine path (`>= 1 MiB`, prefill):** replaces the 2-hop host staging with a single full-duplex `cudaMemcpyPeerAsync` directly into peer's `dev_tmp` in BF16 (synchronizing the compute stream on both peer's push and its own outbound push before freeing `bf16_tmp`).
  2. **Chunked-kernel path (`< 1 MiB`, decode TG):** allocates both the staging ring (`p2p_buf`) and per-block arrival flags (`p2p_arrival`) in peer-accessible VRAM on the same PCIe BAR1 endpoint (preserving strict PCIe posted-write ordering and keeping arrival polling local to VRAM).
- **Measured Impact (2× RTX PRO 6000 Blackwell TCC + PCIe Gen5 x8 P2P, `--split-mode tensor -fa 1 -b 2048 -ub 2048`, 100% bit-exact vs host-staged `temperature=0, seed=42`):**
  - `Muse-Glimmer-1.5-30B NVFP4` (dense): `pp2048` `5,609 → 8,845 t/s` (**+57.7%**), `pp8192` `5,204 → 8,034 t/s` (**+54.4%**), `tg128` `150.4 → 154.6 t/s` (**+2.8%**).
  - `Ornith-1.0-35B Q4_K` (`qwen35moe 35B.A3B`): `pp2048` `14,619 → 18,740 t/s` (**+28.2%**), `pp8192` `13,008 → 16,076 t/s` (**+23.6%**), `tg128` `297.6 → 308.6 t/s` (**+3.7%**).
  - `Qwen3.6-27B Q4_K_S` (dense): `pp2048` `4,606 → 6,306 t/s` (**+36.9%**), `pp8192` `4,393 → 5,894 t/s` (**+34.2%**).
- **PR readiness:** **100% ready** — single file, clean P2P auto-detection with fallback to existing host-staged path when P2P is unavailable (e.g. WDDM).

---

### Tier 2 — MoE, Speculative Decoding & Server Performance Feature PRs

#### Blackwell `sm_120a` Prefill Fast-Path (`ggml-master-blackwell-{core,fattn,mm}.patch`)
- **Patches & Minimal Upstream Hooks (all ≤ 5 lines per upstream file, zero extra DLLs, CUDA 13.4 + 13.5+ compatible):**
  1. `ggml-master-blackwell-core.patch` (3 files): `bw-common.{cu,cuh}` + `ggml-cuda.cu (+2)` — env toggles, `sm_120a` / CUDA-graph-capture guards, single process-wide per-device `cublasLt` workspace & algo cache, VRAM-budgeted immutable-weight repack cache (`12 GiB` floor guard), live `MM`/`MOE`/`FA` vitals counters, and `bw_repack_evict_buffer` on buffer free (verified zero-leak eviction: `entries=411 freed=15211.8MB` on `Muse-NVFP4` shutdown).
  2. `ggml-master-blackwell-fattn.patch` (3 files): `bw-fattn.{cu,cuh}` + `fattn.cu (+4)` — self-contained `sm_120a` MXFP8 FlashAttention supporting `D ∈ {64, 128, 256, 512}`, `F16`/`BF16`/`Q8_0` KV, attention `sinks` (`dst->src[4]`), `kv_rows` indirection (`dst->src[5]`), 2-stage `cp.async.cg.16` double-buffering, `ldmatrix.m8n8.x4`, coalesced `uint4` mask bounds, warp skip-rescale, `nsm`-adaptive `split_kv`, and a dedicated zero-spill 2-D-warp `D=512` kernel with per-query sparse compaction (`n_kv_max`, `BR=64`/`BR=32`) for DeepSeek-V4.1 MLA (+40–108% vs upstream `fattn-mma-f16`).
  3. `ggml-master-blackwell-mm.patch` (7 files): `bw-mm.{cu,cuh}`, `bw-mm-fp4.cu`, `bw-mm-quant.cu`, `bw-moe.cuh` + `mm.cu (+4)`, `mmq.cu (+4)` — dense `MUL_MAT` and `ids==nullptr` `ggml_cuda_mul_mat_q` (catching fused gate+up+SwiGLU with zero edits to `fusion.cu`) via `cuBLASLt` NVFP4 W4A4 (`CUDA_R_4F_E2M1` + `VEC16_UE4M3`), NVFP4 W4A8 (`MXFP8`), `F8_E4M3`, and K/I/Q-quants (`MXFP8` default, `BF16` optional), plus `bw-moe.cuh` single-launch CUDA-graph-safe MXFP8 MoE grouped-GEMM (`GGML_OP_MUL_MAT_ID`) for 9 verified-faster quant types (`IQ3_XXS` +46.6%, `IQ3_S` +35.1%, `IQ2_S` +28.4%, `IQ2_XS` +25.8%, `Q8_0` +23.3%, `Q2_K` +17.9%, `IQ2_XXS` +16.1%, `IQ4_NL` +15.0%, `Q6_K` +11.7%; `Q4_K`/`Q5_K`/`Q3_K`/`IQ4_XS` stay on upstream INT8 MMQ for zero regressions).
- **Env Contract (default-off; safe fallback to upstream when unset/`0`/unsupported):**
  - Master switch: `GGML_CUDA_BLACKWELL_FAST=1`
  - Sub-toggles: `_MM`, `_FATTN`, `_MOE` (default on with master switch), `_NVFP4_W4A8`, `_REPACK_CACHE` (default `1`), `_REPACK_FLOOR_GB` (default `12`), `_FP4_FASTQ` (default `0`), `_QUANT_MODE` (`mxfp8`|`bf16`|`off`), `_FATTN_MODE` (`mxfp8`|`off`), `_FATTN_MIN_Q` (`64`), `_FATTN_MIN_KV` (`512`), `_MIN_N` (`64`), `_AUTOTUNE` (`1`), `_TRACE` (`0`).
- **Build & Compatibility:** Zero warnings on both **EXP** (CUDA 13.5.1, MSVC 14.53, `sm_120a`) and **CUDA 13.4 multi-arch** (MSVC 14.51, `sm_86;sm_89;sm_120a`). `FAST=0` matches upstream within noise (`Muse` `9,656` vs `9,770`, `Ornith` `23,632` vs `23,632`).
- **Verified EXP Benchmarks (`-fa 1 -b 2048 -ub 2048 -r 2`, t/s; 2× RTX PRO 6000 Blackwell TCC + Gen5 x8 P2P):**

  | Model | Config | `pp2048` | `pp8192` | `pp32768` | `pp65536` | `tg128` |
  |---|---|---:|---:|---:|---:|---:|
  | `Muse-Glimmer-1.5-30B-NVFP4` | 1G `FAST=0` → **`FAST=1`** | `9,770` → **`14,518`** (+48.6%) | `9,444` → **`13,993`** (+48.2%) | `8,551` → **`12,502`** (+46.2%) | `7,547` → **`11,025`** (+46.1%) | `107.6` → **`109.2`** |
  | `Muse-Glimmer-1.5-30B-NVFP4` | 2G P2P `FAST=0` → **`FAST=1`** | `8,889` → **`10,517`** (+18.3%) | `8,060` → **`9,384`** (+16.4%) | **`8,883`** | — | `154.7` → `150.2` |
  | `Qwen3.6-27B-Q4_K_S` | 1G `FAST=0` → **`FAST=1`** | `5,416` → **`9,238`** (+70.6%) | `5,252` → **`8,994`** (+71.3%) | `4,610` → **`7,948`** (+72.4%) | `3,938` → **`6,853`** (+74.0%) | `103.9` → **`104.9`** |
  | `Qwen3.5-4B-UD-Q4_K_XL` | 1G `FAST=0` → **`FAST=1`** | `27,102` → **`37,800`** (+39.5%) | `28,189` → **`41,073`** (+45.7%) | `24,155` → **`35,038`** (+45.1%) | `18,957` → **`28,823`** (+52.0%) | `418.8` → **`429.2`** |
  | `Qwen3.6-27B-UD-IQ2_XXS` | 1G W2 `MXFP8` (pre-FA) | `6,166` → **`9,047`** (+46.7%) | `6,044` → **`8,803`** (+45.6%) | — | — | `141.1` |
  | `Ornith-1.0-35B-UD-Q4_K_XL` | 1G `FAST=0` → **`FAST=1`** | `23,632` → **`27,151`** (+14.9%) | `23,951` → **`28,068`** (+17.2%) | `20,217` → **`24,974`** (+23.5%) | `16,880` → **`21,178`** (+25.5%) | `333.9` → **`354.3`** |
  | `Ornith-1.0-35B-UD-Q4_K_XL` | 2G P2P `FAST=0` → **`FAST=1`** | `18,624` → **`19,918`** (+6.9%) | `16,019` → **`17,002`** (+6.1%) | **`15,814`** | — | `317.9` → `296.2` |

- **Parity (`temp=0`, 5 prompts incl. `needle_8k` `COBALT-9418`):** `Muse-NVFP4`, `Qwen3.6-27B-Q4_K_S`, `Qwen3.5-4B-UD-Q4_K_XL`, and `Ornith-35B-MoE` all coherent with **`COBALT-9418` HIT** (`Qwen3.6-27B-UD-IQ2_XXS` 5/5 exact match vs `FAST=0`).
- **Track B3 (MoE `MUL_MAT_ID` — `bw-moe.cuh`):** Direct silicon MMA probe measured `s8.s8.s32` (`m16n8k32`) at **1,163.1 TOPS** vs `mxf8.e4m3.f32` (**1,129.2 TFLOPS**), so `Q4_K`/`Q5_K`/`Q3_K`/`IQ4_XS` stay on upstream INT8 MMQ (zero regressions), while `bw-moe.cuh` accelerates the 9 heavier-dequant / wider quant formats (`IQ3_XXS` +46.6%, `IQ3_S` +35.1%, `IQ2_S` +28.4%, `IQ2_XS` +25.8%, `Q8_0` +23.3%, `Q2_K` +17.9%, `IQ2_XXS` +16.1%, `IQ4_NL` +15.0%, `Q6_K` +11.7%; 18/18 accuracy checks `rel_l2 = 0.0020–0.0097`). Covers 113/120 routed expert tensors on `DeepSeek-V4.1-Flash-1214-UD-Q2_K_XL` alongside `bw-fattn` `D=512` sparse MLA (+9.1% end-to-end PP 8K, `5,437 → 5,929 t/s`).

#### PR #6b: `ggml-master-spec-pipeline-opt.patch` — Speculative Decoding Pipeline Optimization (Batched DFlash/DSpark Inject, Unified Draft KV, Post-Verify Filtering, MTP `pos0` Retention & Auto Single-GPU Standalone MTP)
- **Files:** `common/speculative.h`, `common/speculative.cpp`, `tools/server/server-context.cpp` (`+519 / -148`)
- **Summary of changes** (full A/B data in `docs/SPEC-PIPELINE-OPTIMIZATION.md`):
  1. **Core (~120 LOC — drives ~85% of multi-slot gains):**
     - Force `result.kv_unified = true` on `ctx_dft` for block drafters (`DFlash`/`DFlash2`/`DSpark`/`LiliCorr`) and standalone `MTP`, preventing `causal_attn=false` (`embd_all=true`) from falling back to `split_seq()` (1 sequence per ubatch).
     - Pack all active sequences into shared `batch_inject` ubatches in `dflash::process()` + batched Markov `store_context_features()` (`dspark`/`lilicorr`).
     - Skip `common_sampler_clone` unless `use_ckpt_tgt` and skip `slot.spec_prompt` copy for non-ngram drafters.
     - Auto-pin standalone `MTP` to `main_gpu` (`LLAMA_SPLIT_MODE_NONE`) when target uses `SPLIT_MODE_TENSOR` and user didn't pass `-devd`.
  2. **Deep half (~400 LOC — `×1`, `MTP`, & low-acceptance tail filtering):**
     - Defer `common_speculative_process()` into `post_decode()` with per-seq `keep_rows` (`1 + n_accepted`, `0` on rollback) so rejected draft tails are never injected/encoded.
     - Single-head non-shared-memory `MTP` keeps `pos0` in `ctx_dft` KV (`seq_rm` from `pos_max + 2`), skips `pos0` re-eval (`[TAG_SPEC_AVOID_DRAFT_REEVAL]`), and fetches the exact accepted `pending_h` row once (`dur(accept)` `33.4 → 0.61 ms`).
     - CPU-gated parallel SPEC verification via `server_sample_pool::run_indexed()` (engages only when target sampling runs on CPU, e.g. `SPLIT_MODE_TENSOR`).
- **Measured Impact:**
  - `DeepSeek-V4.1-Flash-1214 (REAP 25%) + DSpark` (1024-tok code, 2× RTX PRO 6000 TCC + P2P): `×1` **265–285 tok/s**, `×4` **558 tok/s** (139/slot @ 12% CPU), `×8` **800–850 tok/s**, `×16` **1,050 tok/s**, `×24` **1,152–1,200+ tok/s** (eliminated multi-slot GPU thrashing).
  - `Qwen3.8-27B + DFlash2` (`1GPU`): `×4` **+21% to +46%**, `×8` **+36% to +37%** (`dur(draft)` **2.7× faster**).
  - `Qwen3.8-Flash-Next + MTP`: `1GPU ×32` **+29% to +38%**; `2GPU TENSOR` **+18% `×1` / +56% `×4/×8` / +17% `×32`** (`dur(draft)` **3.2× faster**).
- **Maintenance & Upstream-Convergence Note:**
  > **High chance upstream lands overlapping parts soon.** Upstream `llama.cpp` is actively evolving `common/speculative.cpp` and `tools/server/server-context.cpp` (including an explicit `TODO [TAG_SPEC_AVOID_DRAFT_REEVAL]` right where our post-verify deferral hooks in). Keep the full patch as-is while it applies cleanly; if a future upstream bump introduces non-trivial conflicts in `server-context.cpp` or upstream ships their own post-verify / `pos0` retention, **drop the deep half first** (or take upstream's version) and retain only the ~120-line core (`kv_unified` on `ctx_dft`, batched `dflash::process()`, sampler-clone guard, auto single-GPU MTP) — which preserves ~85–90% of real-world multi-slot DSpark/DFlash gains at minimal rebase cost.

#### PR #5: `ggml-master-moe-cache-smart.patch` — Persistent `MCP1` Routing Profiles, Lazy Boot Pre-Warm & Confidence-Gated Async Prefetch
- **Files:** `src/llama-moe-cache-ext.h` (new, self-contained), `src/llama-moe-cache.cpp` (`+1050 / -2` — only 2-line hooks in upstream file for easy rebasing!)
- **Env Contract:**
  - `LLAMA_MOE_CACHE_PROFILE=<path.mcp1>`: Persistent per-(layer, expert) exponentially-blended CRF hotness profile (`MCP1` binary format, ~100 KB), saved atomically across sessions.
  - `LLAMA_MOE_CACHE_PREWARM=1|0`: Lazy boot pre-warm of the top hot experts straight into VRAM cache on startup at full PCIe/NVMe bandwidth (~22–27 GiB/s).
  - `LLAMA_MOE_CACHE_PREFETCH=auto|on|off`: Confidence-gated async lookahead prefetch ring for SSD-paged / RAM-offloaded MoE experts.
- **Measured Impact:** Eliminates cold-cache warmup cliff on `DeepSeek-V4.1-Flash-1214` trimmed/overdrive launches; also supplies per-layer Shannon entropy $H_l$ for Blackwell OPS `SMART` trim selection.
- **Upstream PR angle:** Worth proposing as an RFC/PR once the `MCP1` persistence format and CLI flag naming (`--moe-cache-profile`, `--moe-cache-prewarm`) are aligned with `llama-server` conventions (instead of env-only).

#### PR #6: `ggml-master-parallel-sampling.patch` — Parallel Multi-Slot Sampling in `llama-server`
- **Files:** `tools/server/server-context.cpp` (`+151 / -2`)
- **Problem:** Under high concurrency (`--parallel 8..64`), CPU sampling across active slots ran serially on the server loop thread, creating a tail-latency bottleneck between GPU decode batches.
- **Fix:** Parallelizes per-slot sampling across worker threads when multiple slots finish decoding in the same batch.
- **PR readiness:** Strong upstream candidate for high-concurrency `llama-server` workloads.

---

### Tier 3 — Flagship Research / Systems Feature PR

#### PR #7: `ggml-master-virtual-reap.patch` (Core Engine) — On-the-Fly Virtual REAP (Load-Time MoE Compaction)
- **Files:** `src/llama-reap.h` (new, self-contained), minimal hooks in `src/llama-model-loader.{h,cpp}`, `src/llama-model.cpp`, `src/llama-context.{h,cpp}` *(plus `ggml/src/ggml-cuda/topk-moe.cu` listed separately as PR #4)*.
- **Concept:** Router-weighted Expert Activation Pruning (REAP) performed **entirely on the fly at model-load time** from an untouched stock GGUF on disk:
  1. **Phase 1 — Associative True-REAP Collector (`LLAMA_REAP_COLLECT=<path.reap>`):**
     - Hooks `cb_eval` (`ffn_moe_topk-<il>` including strided 2D `ggml_argsort_top_k` views, post-norm/post-scale `ffn_moe_weights*-<il>`, and `ffn_moe_down-<il>`) to accumulate exact $\sum |g_{l,e}(x)| \cdot \|f_{l,e}(x)\|_2$, hit counts, and per-layer token counts into a `REAP1` binary profile (~350 KB).
     - Associatively merges with existing on-disk profiles so users can re-feed new calibration/coding sessions anytime.
  2. **Phase 2 — On-the-Fly Load Compactor (`LLAMA_REAP_PROFILE=<path.reap>`, `LLAMA_REAP_PRUNE_PCT=<1..50>`):**
     - Selects top $M$ experts per layer (and per routing group when `n_expert_groups > 1`), sorted ascending for coalesced sequential disk reads; shrinks `hparams.n_expert = M` and compacts all expert-indexed tensors (`ffn_{gate,up,down,gate_up}_exps`, `ffn_gate_inp`, `ffn_exp_probs_b`, biases, per-expert scales) along their outermost expert dimension (`cur->nb[edim]`, zero quantization block boundary crossings).
     - Draft models (`dspark`) with different `(n_layer, n_expert)` are automatically skipped.
     - **Fast coalesced async DMA loader:** Preserves 100% zero-copy lazy SSD mapping for `per_layer_token_embd` (Engram) while coalescing kept runs across `<= 16 MiB` gaps into cacheable CPU RAM and streaming into `llama_model_loader`'s 4-buffer pinned async DMA ring — **loading faster than unpruned baseline!**
- **Headline Empirical Results (English Dev Soup Calibration, Strictly Held-Out Eval):**
  - **`DeepSeek-V4.1-Flash-1214` (`UD-Q2_K_XL` + `Q8_0` Engram + `DSPARK BF16`, 41K cal tokens):**
    - Baseline `0%` (`TRIM 10 + 8G cache + DSPARK`): `51.9s` load, `38.1 GiB` RAM spill, `54.2 / 111.2 / 124.6 t/s` (Prose / Code / JSON TG), `80–114 t/s` PP, `1.8183` unseen Code PPL, `5/7` executable coding tasks.
    - **Virtual REAP `10%` (`ZERO TRIM + DSPARK`, 100% VRAM):** `42.2s` load (`-19%`), `0 GiB` RAM spill, `88.7 / 149.9 / 229.0 t/s` TG (`93.3%` JSON accept), `162–340 t/s` PP, **`1.8185` Code PPL (`+0.01%`)**, **`6/7` coding tasks**.
    - **Virtual REAP `20%` (`ZERO TRIM + DSPARK`, 100% VRAM + 22 GiB free):** `41.7s` load (`-20%`), `0 GiB` RAM spill, **`93.5 / 159.0 / 222.9 t/s` TG**, `148–338 t/s` PP, **`1.8137` Code PPL (`-0.25%`)**, **`6/7` coding tasks** (out-of-domain humanities prose PPL `+34.9%`, confirming genuine domain specialization).
  - **`Qwen3.8-Flash-Next-GSQ-RCO-IQ3_S` (`512 E × 48 L`, 57K cal tokens):**
    - **`30%` Virtual REAP (`-14.1 GiB` VRAM saved, `53.5 → 39.0 GiB`):** `9.37s` load, **`151.7 t/s` TG** (vs `148.7` baseline), **`1.9919` unseen Code PPL (`+0.35%`)**, **`6/7` coding tasks** (out-of-domain prose PPL `+10.5%` at 30%, `+49.1%` at 50%).
- **Upstream PR angle:** High-visibility feature PR (once paired with proper CLI flags `--reap-collect`, `--reap-profile`, `--reap-prune-pct` and optional `llama-reap` calibration helper). No existing inference engine offers zero-disk-edit, load-time domain-specialized MoE compaction!

---

## Blackwell OPS App-Specific Patches (Keep Local Unless Upstream Wants Them)

### `ggml-master-memory-endpoint.patch` (`+41 / -0`, 3 files)
- **Files:** `tools/server/server-context.{h,cpp}`, `tools/server/server.cpp`
- **Purpose:** Exposes a lightweight `GET /memory` JSON endpoint on `llama-server` for live per-device buffer inspection without scraping stderr.

### `ggml-master-memory-ledger.patch` (`+232 / -11`, 16 files)
- **Files:** `src/llama-memory-record.{h,cpp}`, `tools/server/server-memory-ledger.{h,cpp}`, plus hooks in `llama-model.cpp`, `llama-context.cpp`, `llama-kv-cache*.cpp`, `llama-memory-recurrent.cpp`, `llama-moe-cache.cpp`, `common/fit.cpp`, `tools/server/server*.cpp`.
- **Purpose:** Records exact per-device, per-category (`model`, `kv`, `compute`, `rs`, `moe_cache`, `engram`) buffer allocations into a structured ledger served over `/memory` and consumed by Blackwell OPS's `vram_learn.rs` VRAM forecaster and Memory Log inspector.

### `ggml-master-telemetry-sse.patch` (`+359 / -0`, 4 files)
- **Files:** `tools/server/server-common.h`, `tools/server/server-context.cpp`, `tools/server/server-http.cpp`, `tools/server/server.cpp`
- **Purpose:** Adds a real-time Server-Sent Events (`/telemetry/stream`) endpoint streaming active slot throughput (TG/PP tok/s, cache hit rates, speculative acceptance, slot state transitions) to Blackwell OPS's Fusion dashboard with zero polling overhead.

### `ggml-master-vitals-endpoint.patch` (`+408 / -5`, 4 files)
- **Files:** `ggml/src/ggml-cuda/ggml-cuda.cu`, `tools/server/server-context.{h,cpp}`, `tools/server/server.cpp`
- **Purpose:** Exposes `GET /vitals` (with `?reset=1` delta support for per-benchmark resets) reporting live CUDA graph counters (`launch`, `cap`, `reused`, `ttl`, `reallocs`, `fallbacks`), CUDA device properties (`sm`, `SMs`, `VMM`), P2P / TCC vs WDDM driver mode, CPU sampling latency, SWA checkpoint count, RAM prompt cache saves, and large-page status for Blackwell OPS's Engine Vitals panel.

### `ggml-master-win-crash-log.patch` (`+131 / -1`, 1 file)
- **Files:** `tools/server/server.cpp`
- **Purpose:** Installs a zero-allocation Windows SEH (`SetUnhandledExceptionFilter`), `std::set_terminate`, and `SIGABRT` crash handler in `llama_server()` that writes unbuffered `[CRASH]` exception codes, faulting addresses, exact faulting module+RVA offsets, and a 16-frame stack trace to stderr before exit so silent crashes are captured in `stderr.log` and BOC.

---

## Maintenance & Rebase Checklist

1. Verify all 22 patches apply cleanly on fresh `origin/master`:
   ```powershell
   npm run check:patches
   ```
2. Verify strict UTF-8 LF (`CR_COUNT=0`) on every `.patch` file before committing.
3. Keep `src-tauri/target/debug/foundry/patches/` synced with repo `foundry/patches/` when testing DEV Foundry rebuilds.
4. When preparing an upstream PR for any patch above:
   - Cut a clean branch off upstream `ggml-org/llama.cpp` `master`.
   - Apply ONLY that single patch (for `topk-moe.cu`, extract only the `ggml/src/ggml-cuda/topk-moe.cu` hunk from `ggml-master-virtual-reap.patch`).
   - Run upstream `ctest` + CUDA/CPU smoke tests and attach the benchmark tables from this doc.
