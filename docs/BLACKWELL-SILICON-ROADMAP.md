# Blackwell (`sm_120a`) Unused Silicon & Kernel Optimization Roadmap

This document tracks hardware blocks on **GB202** (**RTX PRO 6000 Blackwell Workstation** — 188 SMs, 752 TMUs, 128 MiB L2, 96 GB GDDR7 @ 1,792 GB/s, TCC; and **RTX 5090** — 170 SMs, 680 TMUs, 96 MiB L2, 32 GB GDDR7, WDDM) that sit idle or under-utilized during standard `llama.cpp` inference, our measured results so far, and the step-by-step experimental roadmap.

All kernel work follows the **isolated sidecar** rule (`ggml/src/ggml-cuda/bw-*.{cu,cuh}` with minimal dispatch hooks) so upstream `llama.cpp` rebases remain trivial.

---

## Completed / Already Shipped (`blackwell-exp` @ `fd12d1242`)

| Track | Sidecar | Hardware / Mechanism | Verified Result (GB202) |
|---|---|---|---|
| **Vectorized Hyper-Connections** | `bw-hc.cuh` | 128-bit `float4` loads, warp-reduced fused residual/mix | Part of Qwen4 `+4.5%` to `+31.9%` gains; bit-exact |
| **1-Pass `Q5_K` / Fast `UE8M0` + `M_pad`** | `bw-mm-quant.cu` | Cached `cuBLASLt` MXFP8 for non-32-aligned dense GEMMs (`M=260, K=8192`) | Unlocks 80 Qwen4 `hc_*_down_inject` matrices; bit-exact |
| **64-Aligned QSA Top-K Compaction** | `bw-topk-rows.cuh` | Compact sparse top-k KV rows aligned to 64 + skip empty blocks in `fattn-mma-f16` | Qwen4 `TG ×24 +20.3%`, DFlash2 `TG ×8 +31.9%`, DSV4.1 `PP 2K +15.8%`; exact parity |
| **Opt-in L2 Persistence** | `bw-l2.{cuh,cu}` | `cudaAccessPropertyPersisting` (up to 80 MiB on PRO 6000 / 60 MiB on 5090) | CUDA-graph safe, default **OFF** (27-pt sweep showed dense `-4.8%`, Qwen4 flat to `-4.1%` because cuBLASLt MXFP8 already saturates full 128 MiB normal L2). Kept opt-in for further user testing. |
| **Active `BC5` TMU KV Cache** *(tested & parked)* | Microbench only | 752 TMUs hardware BC5 decompression (`3.1×–4.3×` vs F16, `1.5×–1.8×` vs `Q4_0`) | **Architecturally blocked as a `llama.cpp` sidecar:** CUDA forbids `surf2Dwrite` on block-linear `BC1–BC7` `cudaArray_t` surfaces, conflicting with in-graph GPU `k_set_rows` KV scatter. |

---

## Step-by-Step Roadmap

### Track #1 — 5th-Gen Tensor Core `FP4` (`2,407 TFLOPS`) & MoE Roofline Tuning
- **Status:** **SHIPPED**
- **Direct Silicon Roofline Measurement (RTX PRO 6000 Blackwell, `sm_120a`, 188 SMs, 1,792 GB/s GDDR7):**
  - `mxf8f6f4 e4m3 × e4m3 (k32)`: **`1,197.6 TFLOPS`** (ridge `668 FLOPs/byte`)
  - `mxf8f6f4 e2m1 × e4m3 (k32)` (`W4A8`): **`1,201.4 TFLOPS`** *(1× rate, NOT 2×)*
  - `mxf8f6f4 e3m2 × e4m3 (k32)` (`W6A8`): **`1,202.7 TFLOPS`** *(1× rate, NOT 2×)*
  - `INT8 s8 × s8 (k32)`: **`1,207.1 TOPS`**
  - `mxf4 e2m1 × e2m1 (k64, UE8M0/32)`: **`2,406.8 TFLOPS`** (**2.00×!** ridge `1,343 FLOPs/byte`)
  - `mxf4nvf4 e2m1 × e2m1 (k64, UE4M3/16)`: **`2,406.9 TFLOPS`** (**2.00×!**)
- **What Shipped (2 Verified Wins):**
  1. **Always-On Lossless MoE Roofline Fix (`bw-moe.cuh`):**
     - Added `avg_cols >= 8` gate (`GGML_CUDA_BW_MOE_MIN_AVG_COLS`, default `8`) so `BN=16` (>80% empty tiles) no longer fires at `avg_cols = 2..3` during concurrent MoE decode (**`+7.1%` to `+16.9%` concurrent `TG ×24/×64/×96`, 100% bit-exact** on `Qwen4-35B-UD-Q8_K_XL` and `Qwen3.6-35B-UD-Q8_K_XL`).
     - Pruned `Q6_K` and `Q8_0` from `bw_moe_type_supported()` where modern upstream INT8 MMQ now wins cleanly (**`+3.1%` to `+5.3%` PP, 100% bit-exact**), while keeping `bw-moe.cuh` active on `Q2_K`/`IQ2_*`/`IQ3_*`/`IQ4_NL` where it delivers up to **`+88.0%`** lossless prefill (`Qwen3.8-Flash-Next-IQ3_S`: `4,868 → 9,150 t/s`, `dPPL -0.0568`).
  2. **Opt-In 2,407-TFLOPS Dense `NVFP4` / `NVFP4 MAX` Quant Repack (`bw-mm-quant.cu`, `bw-mm-fp4.cu`, `CONFIG → RUNTIME → BW QUANT`, FIT-aware):**
     - Dense prefill (`N = 1024–2048`, `AI = 2,048–4,096`) is 100% Tensor-Core compute-bound, unlocking GB202's full 2× FP4 tier while slashing persistent repack VRAM cache by **`-33%` to `-45.4%`** (decode stays bit-exact on MMVQ).
     - **`NVFP4` (`GGML_CUDA_BLACKWELL_FAST_QUANT_MODE=nvfp4`) — Precision-Aware Hybrid (`lm_head` + `ffn_down` on MXFP8, rest 2.4 PFLOPS NVFP4):**
       - `Qwen3.8-27B-Q4_K_M` (PRO 6000): `PP 2K` `5,296 → 9,421 (MXFP8) →` **`12,071 t/s`** (**`+28.1%` vs MXFP8**, **`2.28×` upstream**), `dPPL +0.28` vs MMQ (only `+0.18` vs MXFP8 — cutting raw FP4 PPL delta >50%!).
       - `Qwen3.8-27B-Q6_K` (PRO 6000): `PP 2K` `4,450 → 9,250 →` **`11,988 t/s`** (**`+29.6%` vs MXFP8**, **`2.69×` upstream**), `dPPL +0.38`.
       - `gemma-4-31B-it-UD-Q4_K_XL` (PRO 6000): `PP 2K` `4,358 → 8,135 →` **`10,758 t/s`** (**`+32.2%` vs MXFP8**, **`2.47×` upstream**).
       - `Qwen3.8-27B-Q4_K_M` (**RTX 5090 32 GiB WDDM**): `4,784 → 7,166 →` **`8,013 t/s`** (**`+11.8%` vs MXFP8**, **`+67.5%` vs upstream**).
     - **`NVFP4 MAX` (`GGML_CUDA_BLACKWELL_FAST_QUANT_MODE=nvfp4_full`) — All Transformer Layers NVFP4 (`lm_head` MXFP8):**
       - `Qwen3.8-27B-Q4_K_M` (PRO 6000): **`13,272 t/s`** (**`+40.9%` vs MXFP8**, **`2.51×` upstream**), repack cache **`23.08 → 12.59 GiB` (`-45.4%` / `-10.49 GiB`)**, `dPPL +0.51`.
       - `Qwen3.8-27B-Q6_K` (PRO 6000): **`13,147 t/s`** (**`+42.1%` vs MXFP8**, **`2.95×` upstream**).
       - `gemma-4-31B-it-UD-Q4_K_XL` (PRO 6000): **`11,895 t/s`** (**`+46.2%` vs MXFP8**, **`2.73×` upstream**; `12,206 t/s` w/ `FASTQ=1`).
       - `Qwen3.8-27B-Q4_K_M` (**RTX 5090 32 GiB WDDM**): **`8,967 t/s`** (**`+25.1%` vs MXFP8**, **`+87.5%` vs upstream** — 89% of repack cache fits inside 32 GiB!).
     - **Live Dual A/B (`Qwen3.8-27B Q4_K_M`, 512K ctx, `×48` + DFlash2, single PRO 6000):**
       - `NVFP4`: `TG ×48 1,289 →` **`4,439 t/s` (`+244.4%` / `3.44×`, `92.5/slot`)**, `PP 8K 4,820 →` **`10,437 t/s` (`+116.5%` / `2.17×`)**, `SPEC ACC 95.7% → 95.3%` (`-0.4 pp`), `0 fb`.
       - `NVFP4 MAX`: `TG ×48 1,319 →` **`4,653 t/s` (`+252.8%` / `3.53×`, `96.9/slot`, peak `5,940`)**, `PP 8K 4,838 →` **`11,329 t/s` (`+134.2%` / `2.34×`)**, `SPEC ACC 95.7% → 95.2%` (`-0.5 pp`), `0 fb`.
     - Plain-English user & perplexity guide: [`docs/BW-QUANT-GUIDE.md`](BW-QUANT-GUIDE.md).
- **Disproven Track #1 Prototypes (Evaluated & Dropped Cleanly):**
  - *`bw-moe-fp4.cuh` (`mxf4`/`nvf4` MoE grouped-GEMM on non-FP4 quants):* 256-expert MoEs at `ub=2048` sit at `AI = 114–228` (GDDR7 bandwidth-bound), yielding only `+1%–6%` PP at `dPPL +0.12–0.84`. Dropped (revisit only when native `GGML_TYPE_MXFP4` MoE models are in scope).
  - *`RHT16` 16-point Bent-Hadamard rotation on NVFP4:* Orthogonal `Q = (1/4) H_16 D_bent` was slower and degraded `PPL` across all 3 dense models (`11.35` vs `11.18` on `Qwen3.8-27B-Q4_K_M`, `+24%` vs `+2.7%` on `gemma-4-31B`) because NVFP4 already uses fine-grained 16-element UE4M3 scales. Dropped.
  - *2-buffer double-buffered MoE SMEM:* `-15%` slower than 1-buffer due to 4 → 2 CTAs/SM occupancy drop.

---

### Track #2 — Dedicated Hardware Copy Engines (Async DMA, Reusable Pinned Pool & Multi-GPU Fan-Out)
- **Status:** **SHIPPED**
- **Direct Silicon Copy Engine Measurement (GB202):**
  - **RTX PRO 6000 Blackwell (GPU 0 & GPU 1, TCC, PCIe Gen5 x8):** `asyncEngineCount = 2` (simultaneous full-duplex H2D + D2H), `28.86 GB/s` pinned H2D, `28.65 GB/s` pinned D2H, **`43.14 GB/s`** full-duplex aggregate, **`99.4%`** compute + 2.4 GiB D2H overlap (`81.1 → 81.6 ms` compute during simultaneous `87.3 ms` D2H), vs only `9.18 GB/s` pageable D2H (`3.12×` slower).
  - **RTX 5090 (GPU 2, WDDM, chipset PCIe slot):** `asyncEngineCount = 1`, `2.60–2.70 GiB/s` wire cap.
- **Root Causes Uncovered & Fixed (`bw-dma.{cu,cuh}` sidecar, `GGML_CUDA_BW_DMA`, follows `FAST`):**
  1. **Reusable Pinned Host Pool (`bw-dma.{cu,cuh}`, `common.{h,cpp}`):** `common_state_data` (RAM prompt cache + SWA/GDN checkpoints) previously allocated fresh pageable RAM and freed it on every save/restore/eviction — paying hundreds of ms in Windows 4 KiB page faults, `VirtualFree`, and per-transfer `cudaHostRegister`/`cudaHostUnregister` thrash (`4.0–8.6 GiB/s`). A dynamically capped (`min(32 GiB, RAM/4)`, `GGML_CUDA_BW_DMA_POOL_MIB`) reusable pinned slab pool (`VirtualAlloc` + `cudaHostRegister` once, recycled in O(1)) keeps prompt switches and checkpoints at full wire speed (`~25–26.8 GiB/s` 1G, `~36–39 GiB/s` 2G).
  2. **Already-Pinned Fast Path + Persistent Descriptors + Dedicated Copy Engine Streams (`batch-copy.{cu,cuh}`):** O(log N) exact slab lookup skips `cudaHostRegister`/`cudaHostUnregister` on already-pinned spans, routes D2H and H2D onto separate `cudaStreamNonBlocking` Copy Engine streams, and replaces per-call `cudaMalloc`/`cudaFree` + `cudaMallocHost`/`cudaFreeHost` descriptor buffers (which triggered implicit device-wide syncs) with persistent per-device descriptor buffers.
  3. **Multi-GPU Parallel Copy Engine Fan-Out (`ggml-cuda.cu`, `ggml-backend.cpp`, `ggml-backend-meta.cpp`):** Launches GPU 0 + GPU 1 Copy Engines concurrently across both `-sm layer` (`ggml_cuda_bw_dma_copy_multi`) and `-sm tensor` (parallel `ggml_backend_meta_buffer_get_tensor` + already-pinned bypass in `memcpy_host_to_device_staged_2d`).
  4. **Async Prefill Sync Hardening (`llama-context.cpp`, `server-context.cpp`):** Ensures `synchronize()` runs before state DMA reads/writes (`state_seq_get_data` / `state_seq_set_data` / `create_checkpoint`), closing a latent upstream race where async prefill ubatches (`has_output == false`) could race with non-blocking checkpoint DMA reads.
- **Verified End-to-End A-B-A Results (`Qwen3.8-27B Q4_K_M`, 32–36K ctx `~1,802 MiB` state on PRO 6000 / 12K `~751 MiB` on 5090, 100% bit-exact `temp=0`, `0` CUDA graph fallbacks):**
  - **1G RTX PRO 6000 (TCC):** Warm `prompt_save` `179.0 →` **`78.0 ms` (`2.30×`, down to `70.9 ms` = `25.4 GiB/s`)**, `prompt_load` `175.0 →` **`80.4 ms` (`2.18×`)**, full switch `346.1 →` **`180.7 ms` (`1.92×`, warm `155 ms` / `2.23×`)**, GDN checkpoint (`149.6 MiB`) `18.2 →` **`10.5 ms` avg (`1.73×`, warm `5.5 ms` = `3.3×`)**.
  - **2G RTX PRO 6000 (`-sm layer`):** Cold save `314.1 →` **`172.2 ms` (`1.82×`)**, warm `prompt_save` `293.8 →` **`51.0 ms` (`5.76×`, down to `46.6 ms` = `38.6 GiB/s`)**, `prompt_load` `293.5 →` **`56.3 ms` (`5.21×`, down to `49.5 ms`)**, full switch `577.5 →` **`141.6 ms` (`4.08×`, warm `101.5 ms` = `5.69×`)**, GDN checkpoint `23.5 →` **`10.6 ms` (`2.21×`)**.
  - **2G RTX PRO 6000 (`-sm tensor`):** Cold save `334.4 →` **`206.6 ms` (`1.62×`)**, warm `prompt_save` `326.3 →` **`83.8 ms` (`3.89×`)**, `prompt_load` `186.7 →` **`73.0 ms` (`2.56×`, down to `65.1 ms`)**, full switch `496.2 →` **`191.1 ms` (`2.60×`, warm `152 ms` = `3.26×`)**, GDN checkpoint `33.6 →` **`19.8 ms` (`1.70×`)**.
  - **1G RTX 5090 (WDDM):** Warm `prompt_save` `404.3 →` **`292.7 ms` (`1.38×`, at 2.6 GiB/s physical slot cap)**, `prompt_load` `373.8 →` **`317.4 ms` (`1.18×`)**, full switch `763.9 →` **`627.7 ms` (`1.22×`)**, GDN checkpoint `76.3 →` **`68.2 ms` (`1.12×`)**.
  - **4-Slot Concurrent Decode (`-np 4`, `--kv-unified`, 3 streaming workers + 24K prompt switches on PRO 6000):** Stream wall-clock `3,269 →` **`2,672 ms` (`1.22×` faster)**, p99 ITL stutter `334.1 →` **`157.8 ms` (`2.12×` lower)**, MAX ITL spike `335.4 →` **`164.1 ms` (`2.04×` lower)**.
  - **12-Cycle Tight-Cap Eviction Stress (`4,096 MiB` cap):** `100%` bit-exact across evictions, live + free pinned memory strictly bounded `<= 4,096 MiB`, `0` fallbacks.
- **Evaluated & Dropped Track #2 Sub-Targets (Measure-First Discipline):**
  - *`--moe-cache` `CUDA_CACHE_FILL_BLOCKS` tuning (`internal-ops.cu`):* Upstream 3-stream `blocks=2` already hits **`25.99 GB/s`** vs `26.41 GB/s` hardware DMA (98.4% of PCIe ceiling) — left untouched.
  - *`-ncmoe` dedicated Copy Engine #2 `ggml_backend_sched_prefetch_inputs`:* Fired `0` times on `Qwen3.6-35B-A3B -ncmoe 20` and `Qwen3.8-Flash-Next -ncmoe 16` (`ffn_shexp` lives in the same split as `ffn_norm`, and `-ncmoe` decode is DDR5 weight-read bound, not PCIe activation-transfer bound). Dropped cleanly (zero dead code).
  - *Single-threaded 2×4 MiB pinned bounce ring for pageable D2H:* Measured `10.23 GB/s` (CPU single-core `memcpy` bound, slower than `cudaHostRegister`); replaced by true reusable pre-pinned slabs (`26.7 GiB/s`).

---

### Track #3 — Single-CTA TMA (`cp.async.bulk` + `mbarrier`) in `bw-fattn` (Zero-Padding XOR-Swizzled SMEM)
- **Status:** **SHIPPED**
- **Idle Silicon Activated:** Per-SM Blackwell **Tensor Memory Accelerator (TMA)** (`cp.async.bulk.shared::cta.global.mbarrier::complete_tx::bytes`) + hardware asynchronous transaction barriers (`mbarrier.init` / `arrive.expect_tx` / sleep-wait `try_wait.parity` with `10 ms` hardware suspend hint). Header-only inline PTX in `bw-tma.cuh` — zero `CUtensorMap` / `cuda.lib` driver dependency and **100% CUDA-graph capture safe**.
- **Design (`bw-tma.cuh`, `bw-fattn.cu`, `bw-common.cuh`, `ggml-cuda.cu`, `GGML_CUDA_BW_TMA`, default follows `FAST`):**
  - **Pre-swizzled ephemeral Stage-1 buffers (1 XOR, 0 extra memory traffic):** Stage 1A (`k_bw_fattn_quant_k*`) XOR-swizzles `K_fp8` stores in-place (`64B` swizzle `((kv >> 1) & 3)` for `D=64`, `128B` swizzle `(kv & 7)` for `D=128/256/512`) and Stage 1B (`k_bw_fattn_quant_v*`) applies `32B` XOR swizzle `((d_glob >> 2) & 1)` across `F16`/`BF16`/`Q8_0`/`F8_E4M3` KV caches.
  - **Zero-padding SMEM & 4-instruction bulk issue:** Eliminates all bank-conflict padding (`K_STRIDE: D+16 → D`, `V_STRIDE: 48 → 32` / `-33%` V SMEM, cutting total SMEM `-19%` to `-26%` across `D=64/128/256/512`), replaces `1,056–1,536` per-thread `cp.async.cg.16` calls per KV block with **4 single-thread (`tid == 0`) `cp.async.bulk` calls**, cuts per-block `__syncthreads()` from `2 → 1`, overlaps block-0 TMA with `Q` load/quantization, and drops register usage by `10–12` regs on `D=64/128` (`0` spills across all dense head dims; `D=128` uses `MIN_BLKS=1` while sustaining 2 CTAs/SM at `198` regs / `33.1 KB`).
  - **Hardware sleep-wait `mbarrier` (`10000000` ns hint):** Suspends waiting warps in hardware instead of busy-spinning, freeing SM warp-scheduler slots for sibling CTAs and avoiding TDP power throttling on long sweeps.
  - **`/vitals`:** Exposes `bw_fast_tma: true|false`.
- **Direct Full-Kernel Silicon Probe (Random Non-Constant Inputs, `diff = 0.0e+00 / 0` Bit-Exact on All Dims):**
  - **RTX PRO 6000 Blackwell (188 SMs, TCC):**
    - `D= 64, BC=64 (8K)`: `0.386 →` **`0.290 ms`** (**`+33.5%`**, `356 → 473 TF`, SMEM `22.5 → 16.6 KB`)
    - `D=128, BC=64 (8K / 32K)`: `0.596 →` **`0.486 ms`** (**`+22.6%`**) | `2.377 →` **`1.918 ms`** (**`+23.9%`**, `463 → 573 TF`, SMEM `43.0 → 33.1 KB`)
    - `D=256, BC=32 (8K / 32K)`: `1.050 →` **`0.748 ms`** (**`+40.4%`**) | `4.081 →` **`2.987 ms`** (**`+36.6%`**, `404 → 552 TF`, SMEM `42.0 → 33.1 KB`)
    - `D=512, BC=32 (8K / 16K)`: `1.440 →` **`1.179 ms`** (**`+22.1%`**) | `2.810 →` **`2.296 ms`** (**`+22.4%`**, `391 → 479 TF`, SMEM `91.0 → 74.1 KB`)
  - **RTX 5090 (170 SMs, WDDM):**
    - `D= 64 (8K)`: **`+31.9%`** (`276 → 364 TF`) | `D=128 (8K / 32K)`: **`+27.5%` / `+23.2%`** (`367 → 452 TF`)
    - `D=256 (8K / 32K)`: **`+49.5%` / `+43.3%`** (`351 → 503 TF`) | `D=512 (8K / 16K)`: **`+22.5%` / `+22.4%`** (`275 → 337 TF`)
- **Verified End-to-End A-B-A Model Speedups (`GGML_CUDA_BW_TMA=0` vs `1`, 100% Bit-Exact `temp=0`, `0` FA/Graph Fallbacks across `D=64/128/256/512`, `F16`/`BF16`/`Q8_0` KV, TCC & WDDM):**
  - **`gemma-4-31B-it-UD-Q4_K_XL` (`D=256` sliding + `D=512` global dense, NVFP4 MAX, PRO 6000):** fresh `pp16K` **`+4.67%`**, agentic depth `pp2048 @ d=16K` **`+6.31%` to `+7.94%`** (`8,351 → 8,878` / `8,465 → 9,137 t/s`), `pp2048 @ d=32K` **`+7.29%` to `+9.47%`** (`6,371 → 6,835` / `6,512 → 7,129 t/s`).
  - **`Qwen2.5-0.5B-Q8_0` (`D=64` dense, PRO 6000):** `pp2048 @ d=16K` **`+7.04%`** (`62,992 → 67,426 t/s`), `d=32K` **`+6.99%`** (`45,167 → 48,323 t/s`).
  - **`Ornith-1.0-35B-UD-Q4_K_XL` (`D=128` full attn MoE, PRO 6000):** `pp2048 @ d=16K` **`+2.35%` to `+3.70%`**, `d=32K` **`+6.26%`** (`18,260 → 19,403 t/s`).
  - **`Qwen3.8-27B-Q4_K_M` (`D=256` hybrid — 25% full-attn layers, NVFP4 MAX, PRO 6000):** `pp2048 @ d=16K` **`+3.20%`–`+3.29%`**, `d=64K` **`+3.12%` to `+7.82%`** (`6,240 → 6,728 t/s`).
  - **`Qwen3.5-4B-UD-Q4_K_XL` (`D=256` hybrid, NVFP4 MAX):** PRO 6000 fresh `pp8K` `+2.25%`, `pp16K` `+3.48%`, `pp32K` **`+5.29%`** (`41,838 → 44,053 t/s`); **RTX 5090 WDDM** `pp2048 @ d=16K` **`+2.90%`**, `d=64K` **`+3.32%`** (`8,936 → 9,232 t/s`).
- **Evaluated & Dropped Track #3 Sub-Targets (GB202 Silicon Law Discovered):**
  - *`bw-moe.cuh` `sB` gather (`32–64` threads issuing `256 B` scattered TMA rows) & `bw-fattn.cu` `SPARSE D=512` `K` gather (`32` threads issuing `512 B + 16 B` scattered TMA rows):* Measured **`-52.0%` slower** in isolated sparse `D=512` gather (`0.071 → 0.148 ms` PRO 6000, `-49.4%` 5090) and flat **`-1.2%` to `+0.4%`** on `Qwen3.6-35B-IQ4_NL` / `Qwen3.8-Flash-Next-IQ3_S` MoEs. On GB202, TMA shines when **1 thread** issues 1–4 large contiguous tiles (`>= 4–16 KB`); multi-thread scattered TMA serializes in the TMA descriptor issue queue and loses to 256-thread parallel `cp.async.cg.16`. Both dropped cleanly (`bw-moe.cuh` untouched; `SPARSE D=512` stays on `cp.async.cg.16`).
- **Hardware Constraint:** `sm_120a` (GB202) supports single-CTA TMA, **not** datacenter B200 (`sm_100a`) multi-CTA TMA multicast or `tcgen05` TMEM.

---

### Track #4 — 752 TMUs for Read-Only `BC6H` / `BC4` / `BC5` Weights
- **Status:** **EVALUATED & RULED OUT (Gate Failed on Both Accuracy and Speed — Zero Engine Code Added)**
- **Idle Silicon Tested:** 752 TMUs on RTX PRO 6000 Blackwell (`2,008 GB/s` measured raw GDDR7, 128 MiB L2, TCC) and 680 TMUs on RTX 5090 (`1,671 GB/s` measured raw GDDR7, 96 MiB L2, WDDM) via `cudaChannelFormatKindSignedBlockCompressed4`, `...5`, and `...6H` (`cudaArray_t` + `tex2Dgather<float4>` / `tex2D<float4>`). `BC6H_SF16` Mode 11 hardware decode verified working out of the box on CUDA 13.4 / `sm_120a`.
- **Gate Experiment 1 — Pure-DRAM (`315–540 MB`, `M=61440 × K=16384` = `1.007B` weights, 0 L2 carryover) `N=1` Decode GEMV (`__dp4a` SM INT8 vs Hardware TMU):**
  - `Q4_K __dp4a` (`4.50 bpw`): **`2,018 GB/s` (`3,588 Gw/s`)** PRO 6000 | **`1,674 GB/s` (`2,976 Gw/s`)** RTX 5090 (**100% of raw GDDR7!**)
  - `Q3_K __dp4a` (`3.44 bpw`): **`1,940 GB/s` (`4,514 Gw/s`)** PRO 6000 | **`1,594 GB/s` (`3,710 Gw/s`)** RTX 5090 (**95–97% of raw GDDR7!**)
  - `Q2_K __dp4a` (`2.63 bpw`): **`2,006 GB/s` (`6,113 Gw/s`)** PRO 6000 | **`1,638 GB/s` (`4,991 Gw/s`)** RTX 5090 (**98–100% of raw GDDR7!**)
  - `TMU BC5_SNORM gather` (`4.00 bpw`): `1,904 GB/s` (`3,808 Gw/s`, **`+6.1%`** vs `Q4_K`, **`-15.6%`** vs `Q3_K`) PRO 6000 | `1,576 GB/s` (`3,151 Gw/s`, **`+5.9%`** vs `Q4_K`) RTX 5090.
  - `TMU BC6H_SF16 tex2D` (`2.67 bpw`): `1,958 GB/s` (`5,874 Gw/s`, **`-3.9%` SLOWER than `Q2_K`**) PRO 6000 | `1,597 GB/s` (`4,790 Gw/s`, **`-4.0%` SLOWER than `Q2_K`**) RTX 5090.
  - At `N=4..8` (multi-slot/spec verify), `Q4_K __dp4a` holds `1,994 GB/s` (`N=4`) and hands off to `mmq` INT8 Tensor Cores (`1,207 TOPS`), while TMU FP32 outputs cannot feed INT8 `__dp4a` / `mmq`.
- **Gate Experiment 2 — Real LLM Weight Accuracy (`Qwen3.5-9B-Q8_0.gguf` across `blk.0.ffn_down`, `blk.15.ffn_up`, `blk.15.attn_q`, `blk.30.ffn_down`):**
  - `Q4_K` (`4.50 bpw`): **`7.93–8.00%` Rel-RMSE (`22.0 dB` SQNR, `cos=0.9969`)**
  - `Q4_0` (`4.50 bpw`): **`9.66–9.80%` Rel-RMSE (`20.2 dB` SQNR, `cos=0.9953`)**
  - `TMU BC4/BC5_SNORM` (`4.00 bpw`, `1x16` row-scale or `4x4 + Hadamard64`): **`14.04–14.15%` Rel-RMSE (`17.0 dB` SQNR, `cos=0.9903`)** — beats `Q3_K` (`18.8–19.0%`, `14.5 dB`) by `+2.5 dB`, but loses `-5.0 dB` vs `Q4_K`.
  - `Q2_K` (`2.63 bpw`): **`33.06–33.26%` Rel-RMSE (`9.6 dB` SQNR, `cos=0.9505`)**
  - **`TMU BC6H_SF16` (`2.67 bpw`, optimistic FP32-endpoint upper bound):** **`64.0–67.0%` Rel-RMSE (`3.5–3.9 dB`)** 1-subset Mode 11; **`47.4–50.3%` Rel-RMSE (`6.0–6.5 dB`)** even with all 32 hardware 2-subset partitions + greedy global correlation pairing!
- **Why Both Formats Failed the Gate:**
  1. **`BC6H` (`2.67 bpw`) fails catastrophically on accuracy AND loses on speed:** All 3 `(R, G, B)` channels share one 1D interpolation line in 3D space. Real LLM weight rows are nearly orthogonal (`median |cos_sim| = 0.006–0.019`), so rank-1 3D line projection discards ~50% of signal energy (`50%` Rel-RMSE vs `33%` for `Q2_K` at the same bit rate) while also running `4%` slower than `Q2_K __dp4a`.
  2. **`BC4/BC5` (`4.00 bpw`) fails the `>15%` speed gate:** On GB202 (188/170 SMs), SM `__dp4a` dequant ALU is **0% bottleneck** (`Q4_K`/`Q3_K`/`Q2_K` already saturate `95–100%` of raw GDDR7). `BC5` delivers only `+6%` over `Q4_K` (half of the `12.5%` bit-size ratio eaten by `5%` TEX-path overhead) while losing `-5.0 dB` SQNR, breaking flat-pointer `ggml` views/`mmap`, and running `-15.6%` slower than `Q3_K`.
- **Verdict:** Permanently ruled out for GB202 LLM weights. (Only revisit TMU `BC5` if ever targeting ultra-low-VRAM 4-bit *KV cache* via staged `cudaMemcpy2DToArrayAsync` — unnecessary on 96–192 GiB PRO 6000 rigs where `F16`/`Q8_0` KV + Track #3 TMA FlashAttention runs at `552–580 TFLOPS`.)

---

### Track #5 — Hardware Media Engines (NVENC / NVDEC / GPU Vision Preprocess)
- **Track #5C — Built-In Zero-Overhead Benchmark & Social Video Recorder (`screen_recorder.rs`, `ScreenRecorderControl.tsx`, `REC ▾`):** **SHIPPED**
  - **Idle Silicon Activated:** 4× 9th-Gen NVENC per RTX PRO 6000 Blackwell (including TCC mode via CUDA), 3× NVENC on RTX 5090, plus zero-copy D3D11 AMD iGPU VCN `hevc_amf` when the display sits on the iGPU; strictly pinned to compute CCD1 (`0xFFFF0000` + `BelowNormal`) with zero live preview canvas.
  - **Verified Live A-B-A on `LFM2.5-1.2B-Instruct ×128` (`GPU0`, `2384×2100` window on `7680×2160` AMD iGPU monitor, baseline `31,342 → 31,484 tok/s`):**
    - Window @ 30 fps zero-copy D3D11 → iGPU `hevc_amf` (CCD1): **`31,224 tok/s` (`~0.0%` delta)**
    - Window @ 60 fps zero-copy D3D11 → iGPU `hevc_amf` (CCD1): **`30,581 tok/s` (`-2.4%`)**
    - Window @ 30 fps → idle GPU 1 PRO 6000 `h264_nvenc` (CCD1): **`30,321 tok/s` (`-3.3%`, `3.7 MB` X-ready MP4)**
    - Window @ 60 fps → idle GPU 1 PRO 6000 `h264_nvenc` (CCD1): **`29,876 tok/s` (`-4.7%`, `6.3 MB` X-ready MP4; Fusion-only crop cuts pixel rate ~2.5× further)**
    - Unpinned `gdigrab` + CPU `x264`: `29,979 tok/s` (`-4.4%`) while choking to `26.9 fps`.
  - **Shipped UX & Agent Automation:** Public bezel `REC ▾` split-chip (`FUSION` / `WINDOW`, `60` / `30` FPS, `AUTO (X H.264)` / `NVENC H.264` / `NVENC HEVC` / `NVENC AV1` / `AMF HEVC`, `AUTO-RECORD BENCH` for `TG`/`PP`/`BOTH`/`RUN A/B` with 1.5s hold, one-click `REVEAL CLIP`), graceful app-exit teardown, plus DEV automation actions (`engine-test.py rec-start` / `rec-stop` / `rec-status` / `rec-probe --json`).
- **Track #5A — Hardware Multi-Engine NVDEC Video Ingest (`mtmd-helper-video-ffmpeg.cpp`, `mtmd-helper.cpp`, badge `NVDEC`):** **SHIPPED**
  - **Idle Silicon Activated:** 4× NVDEC (RTX PRO 6000 Blackwell) & 2× NVDEC (RTX 5090) via `h264_cuvid` / `hevc_cuvid` / `av1_cuvid` / `vp9_cuvid` + built-in NVDEC hardware `-resize` + `select` frame-index pushdown (`1.42 GB → 25 MB` pipe savings) + 4× parallel segment workers (including RAII temp spill for large >=2 MiB HTTP base64 uploads) with automatic sub-720p skip (`>= 720p` & `>= 1 GPix` threshold) and zero-error CPU fallback.
  - **Key Windows TCC Driver Discovery (Logged to Avoid Rediscovery):** On Windows TCC mode (PRO 6000), single-stream NVDEC completes on a ~240 Hz driver poll cadence (`~242 fps` flat across H.264/HEVC/AV1), whereas WDDM (RTX 5090) reaches **`475–611 fps`** per stream; `bw_vision_nvdec_device_hint` auto-prefers a visible WDDM NVDEC card when multi-GPU, and uses 4 parallel NVDEC workers on PRO 6000 TCC to light up all 4 physical NVDEC engines simultaneously.
  - **Verified End-to-End (`llama-mtmd-cli` `Qwen3.5-0.8B` + `mmproj-F32`, 30s 4K60 = 60 frames / 11,969 tokens, including model load + ViT + LLM):**
    - `4K60 H.264 (15 Mbps)`: `8,721 →` **`5,637 ms` (PRO 6000) / `5,549 ms` (5090)** (`1.55×–1.57×`, `-3.17 s` saved)
    - `4K60 HEVC (15 Mbps)`: `8,900 →` **`5,596 ms` (PRO 6000) / `5,860 ms` (5090)** (`1.59×`, `-3.30 s` saved)
    - `4K60 AV1 (15 Mbps)`: `9,474 →` **`5,641 ms` (PRO 6000) / `6,061 ms` (5090)** (`1.68×`, `-3.83 s` saved)
    - `4K60 HEVC (73 Mbps)`: `11,268 →` **`6,517 ms` (PRO 6000) / `6,868 ms` (5090)** (`1.73×`, `-4.75 s` saved)
    - HTTP base64 `llama-server` 30s 4K60 H.264 upload: **`4,931 ms`**, `/vitals` reports `bw_nvdec_calls=1, bw_nvdec_frames=60`; sub-720p `test-3.mp4` (`854×352`) auto-skips NVDEC spawn tax (`2,408 ms`).
  - **Multi-Turn Tokenized-Media LRU Cache & Explicit FPS Control (`server-common.cpp`, `mtmd.cpp`):**
    - Thread-safe SHA-256 LRU cache (`LLAMA_BW_MEDIA_CACHE_MIB`, auto-sized `clamp(RAM/16, 512 MiB, 2048 MiB)`, `0` disables) intercepts before `load_mtmd_bitmaps()` so stateless OpenAI multi-turn follow-ups skip redundant `ffprobe` / `NVDEC` / Lanczos decode and go straight to KV prefix match — **100% bit-exact**:
      - `Qwen3.5-0.8B` (21.4 MB 20s 4K60): Turn 2 follow-up `3,547.7 →` **`557.2 ms` (`6.37×`)**; Turn 3 adding a 2nd clip `4,662.6 →` **`2,760.4 ms`** (`HIT 1/2`).
      - `Muse-Glimmer-1.5-30B-NVFP4` (same 21.4 MB 20s 4K60): Turn 2 follow-up `11,827.3 →` **`975.6 ms` (`12.12×`)** @ 2 fps, and `43,016.9 →` **`1,067.0 ms` (`40.3×`)** @ `--video-fps 4` (`80` frames); Turn 3 adding a 2nd clip `13,035.3 →` **`3,364.9 ms`** (`3.87×`).
    - Explicit `--video-fps N` (or `MTMD_BW_VIDEO_FPS=N`) now overrides the hardcoded `2.0` fps default on native video models (`Qwen3VL`, `Muse-Glimmer`, `LFM3`) while preserving `2.0` fps when unset and honoring each model's `max_frames` safety cap.
- **Track #5B — CUDA GPU Vision Preprocessing & Parallel Multi-Image Decode (`bw-vision.{cuh,cu}`, `mtmd-image.cpp`, `server-common.cpp`, badge `VIS`):** **SHIPPED**
  - **Design:** Isolated `ggml-cuda` sidecar (`GGML_CUDA_BW_VISION`, follows `FAST`) resolved dynamically via `ggml_backend_reg_get_proc_address` (zero `mtmd -> ggml-cuda` link dependency). Persistent reusable pinned host + VRAM scratch pool on non-blocking stream.
  - **Direct Silicon Kernel Parity & Speed (`3840×2160 → 1952×1120`):**
    - `bw_vision_resize_pillow`: **`0 / 6,558,720` diffs (`max_abs_diff = 0`, 100% bit-exact!)** — `31.45 →` **`3.55 ms` (`8.9×`)** on PRO 6000 TCC, `31.13 →` **`13.93 ms` (`2.2×`)** on RTX 5090 WDDM.
    - `bw_vision_resize_bicubic_opencv`: **`3.58e-7` (`1 ULP` exact)** — `30.55 →` **`5.91 ms` (`5.2×`)** on PRO 6000 TCC, `30.35 →` **`22.54 ms` (`1.3×`)** on RTX 5090.
  - **Verified End-to-End (`llama-server` `Qwen3.5-4B` + `mmproj-F32`, `temp=0`, 100% `exact_text = True`):**
    - `8× 4K JPEGs` (parallel Wuffs + CUDA resize): preprocess **`758.2 ms` upstream → `331.4 ms` (`2.29×` faster, `-427 ms` saved)**, total wall `+11.8%` vs parallel-CPU alone on PRO 6000.
    - Single `4K JPEG` / `4K PNG`: **`+7.2%` / `+9.3%`** wall on PRO 6000, **`+12.6%` / `+14.4%`** wall on RTX 5090.
- **Harness / Client Wire Contract (`llama-server` Multimodal Ingest):**
  - **Capability Probe:** `GET /props` exposes `modalities.{vision, video, audio}`; any vision `mmproj` reports `video: true` when `ffmpeg` is in `PATH` (Omni `mmproj` is only needed for video audio tracks).
  - **Images:** Send raw originals as `{ "type": "image_url", "image_url": { "url": "data:image/<mime>;base64,..." } }` packed in one `content` array per turn. Do **not** pre-resize on CPU in the harness — `server-common.cpp` parallelizes multi-image Wuffs decode (up to 8 threads) and `bw-vision.cu` runs bit-exact CUDA resize at model-native patch geometry.
  - **Video:** Send the raw compressed clip as `{ "type": "video_url", "video_url": { "url": "data:video/mp4;base64,..." } }` (`"type": "input_video"` with `url`/`data` also accepted). Do **not** extract frames into separate `image_url` parts client-side — that bypasses 4× NVDEC, `select` pushdown, and native temporal frame-pair merging (e.g. Qwen3.5/Qwen3-VL 2 fps).
  - **Transport Notes:** Use `data:<mime>;base64,...` (`file://` is rejected unless `--media-path` is set); allow large request bodies (~70–80 MB base64 for 30s 4K60) and ~5–10s first-byte time for NVDEC + ViT prefill; attach tool-captured media in `role: "user"` if a model's Jinja template flattens `role: "tool"` content arrays. Engine VITALS automatically surfaces `VIS` / `NVDEC` badges and counters.

---

## Explicitly Ruled Out on GB202 (`sm_120a`)

- **RT Cores (188 / 170):** Fixed-function 3D BVH intersection loses recall vs a 10 µs Tensor Core dot-product (`Q @ K^T`) on 128D–256D KV keys.
- **ROPs / Rasterizers / Optical Flow Accelerator (OFA):** Fixed-function graphics/motion hardware; no LLM inference payoff.
- **TMEM (`tcgen05`) & Multi-CTA Clusters / Distributed SMEM:** Present on datacenter Blackwell (`sm_100a`, B200/GB200), **absent on workstation/consumer GB202 (`sm_120a`)**.
- **Previously Disproven Prototypes (do not repeat):** `bw-gdn.cuh` v1/v2 (`-1.2%` to `-2.3%`, FP32 register-bound), `bw-moe.cuh` MXFP8 on `Q4_K`/`Q5_K` (`-0.6%` to `-9.2%`), `k_bw_fattn_mxfp8_d256_qsa` (`-3.4%` to `-5.0%`, memory-bound `P@V`).
