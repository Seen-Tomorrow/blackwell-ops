# Speculative Decoding Pipeline Optimization — Research & Experiment Log

> **Hardware:** 2× NVIDIA RTX PRO 6000 Blackwell Workstation Edition (`sm_120`, 188 SMs, 96 GB each, TCC + P2P OK), AMD Ryzen 9 9950X3D (16C/32T), 256 GB DDR5-3600.  
> **Upstream base:** `llama.cpp` `origin/master` @ `91723fcb9` + Blackwell OPS Foundry patch stack (15 baseline patches → 17 shipped patches).  
> **Priority order:** **`×1` latency (primary user UX)** > **`×4 / ×8` (Rust harness swarms)** > **`×24 / ×32` (throughput ceiling)**.

---

## 1. Root-Cause Audit of Upstream `llama.cpp` Speculative Paths

Every speculative decoding step executes four serialized stages:
`Draft (ctx_dft)` → `Target Verify Decode (ctx_tgt)` → `Draft State Catch-Up / Inject (ctx_dft::process)` → `Verification Sampling & Rollback (CPU / GPU)`.

Source audit + `-lv 5` (`GGML_CUDA_GRAPH_DEBUG=1`) + `process_ubatch` microsecond profiling uncovered **seven candidate bottlenecks** in upstream `origin/master`:

| ID | Area | File & Lines (upstream `origin/master`) | Mechanism | Final Verdict |
|----|------|-----------------------------------------|-----------|---------------|
| **P1** | DFlash / DFlash2 / DSpark `process()` + Draft KV mode | `common/speculative.cpp:1245–1326, 3270–3290` | (a) Loops `for (seq_id)` and calls `llama_process(ctx_dft, DECODE, batch_inject)` once per slot (8–24 tiny serial decodes/step) despite `build_inject` being 100% token-wise. (b) `causal_attn=false` sets `embd_all=true`, forcing `llama_kv_cache` to fall back to `split_seq()` (1 seq per ubatch!) whenever `kv_unified=false`, silently tearing BOTH `draft()` and `process()` back into N serial decodes. | **KEPT** (`spec-pipeline-opt.patch`) — **2.2×–2.8× faster `dur(draft)`**, **+20% to +55%** on `×4/×8` |
| **P2** | Server & verification sampling overhead | `tools/server/server-context.cpp:4205, 5336–5373` | (a) Unconditional `common_sampler_clone()` allocates & copies `cur` (`n_vocab × 12 B ≈ 1.5–3.0 MB`/slot) every step even when `use_ckpt_tgt == false`. (b) `slot.spec_prompt = slot.prompt.tokens.get_text_tokens()` copies full prompt history every step even for non-ngram drafters. (c) Speculative CPU verification (`SPLIT_MODE_TENSOR`, no GPU backend sampling) ran serially on 1 thread. | **KEPT** (`spec-pipeline-opt.patch`) — **+3.9% `×1`** on 1GPU MTP, **+9.2% `×1` / +16% `×4`** on DS-1214 TENSOR |
| **P3** | CUDA host-sync stalls between `ctx_tgt` ↔ `ctx_dft` | `src/llama-context.cpp:2696–2719` | `ev_layer_inp_written` / `ev_h_nextn_written` call `ggml_backend_event_synchronize`. However, `server-context.cpp` already calls `llama_synchronize(ctx_tgt)` before verification/process whenever `has_output == true`, so the event is already signaled. | **DROPPED** (no-op on decode path) |
| **P4** | On-GPU MTP `pending_h` in `draft()` step 0 | `common/speculative.cpp:2196–2485` | Keeping `pending_h` strictly in VRAM for `draft()` step 0 would force distinct graph topologies between step 0 (`has_state_row=true`) and step 1 (`false`), breaking graph reuse. Once **P7b** skips `pos0` re-eval and fetches the exact accepted row once, total `dur(accept)` drops `33.4 ms → 0.61 ms` (**55× faster**; single 10 KB transfer ≈ 2 µs). | **DROPPED** (subsumed by P7b) |
| **P5a** | `ctx_dft` GGML graph rebuild (`process()` ↔ `draft()`) | `src/llama-context.cpp:2158–2212` | Microsecond profiling on `×1` (`LLAMA_SPEC_PROFILE`) measured `build + alloc = 96–144 µs/call` (`~250 µs/step` out of `10,100–16,300 µs/step` = **1.6–2.4%**, partly overlapped with async GPU work). Also confirmed `LLAMA_SHARE_COMPUTE_BUFFERS=0` yields 0% gain on `×1` (`ctx_tgt` already reuses 95–98% of graphs). A dual-scheduler patch would cost 0.5–2 GB VRAM for <1.5% gain. | **DROPPED** (poor ROI / high VRAM & rebase cost) |
| **P5b** | CUDA graph single-slot cache thrashing | `ggml/src/ggml-cuda/ggml-cuda.cu:949, 2811` | `ggml-cuda` keyed `cuda_graphs` solely by `cgraph->nodes[0]`, so variable active-slot / accepted-token shapes reset warmup and fell back to ungraphed execution (`×32` MTP was 83% ungraphed). Keying by an O(1) 32-node shape signature (`const void *` encoded — zero `.cuh` ABI change!) with VRAM-headroom-aware LRU (`4096` max, `>= 4 GiB` free VRAM floor) preserves graphs across shapes safely. | **KEPT** (`cuda-shape-cache.patch`) — **+29% to +38%** on `×32` MTP, **+15% to +20%** additional on `×8` DFlash2 |
| **P6** | `--backend-sampling` on `SPLIT_MODE_TENSOR` | `src/llama-context.cpp:2049` | Tested unlocking GPU sampling when `output.weight` is `MIRRORED` (`DeepSeek-V4.1-Flash-1214`). `build_sampling()` instantiates `n_seq_max × (n_draft + 1)` (= 144) separate Meta-duplicated sampling chains, regressing throughput **-8% (`×1`) to -22% (`×8`)** and destabilizing `×24`. Upstream's `SPLIT_MODE_TENSOR` guard is correct. | **DROPPED** (measured regression) |
| **P7** | Post-verify `process()`, MTP skip `pos0` re-eval, & standalone MTP placement | `tools/server/server-context.cpp`; `common/speculative.{h,cpp}` | (a) Defer `common_speculative_process()` to `post_decode()` with per-slot `keep_rows` (`1 + n_accepted`, `0` on rollback) so DFlash/DSpark/MTP never encode rejected draft tails. (b) Single-head non-shared-memory MTP keeps `pos0` in `ctx_dft` KV (`seq_rm` from `pos_max + 2`), skips `pos0` re-eval (`llama_process` skipped entirely on 0 accepts!), eliminates H2D `pending_h` uploads, and fetches exact accepted `pending_h` once. (c) Unified KV on `ctx_dft` for standalone MTP packs variable-length catch-up into 1 ubatch. (d) Auto-pin standalone MTP to `main_gpu` (`SPLIT_MODE_NONE`) when target uses `SPLIT_MODE_TENSOR` and user didn't pass `-devd` (eliminates Meta AllReduce on 1-layer MTP & unlocks GPU backend sampling on `ctx_dft`). | **KEPT** (`spec-pipeline-opt.patch`) — **+17.8% `×1` / +55.5% `×4` / +55.7% `×8` / +17.1% `×32`** on 2GPU TENSOR MTP; **55× faster** `dur(accept)` |

---

## 2. Benchmark Suite & Methodology

All benchmarks ran via `tmp/spec_bench.py` with identical flags across baseline and final runs:
- Deterministic prompts (`seed=100+i`), `cache_prompt=false`, `--no-warmup`, `--no-cache-idle-slots`, `--fit off`, `--load-mode dio`, `-fa on`, `-ctk f16 -ctv f16`, `--backend-sampling`, `--reasoning off`, `GGML_CUDA_P2P=1`, TCC mode on both RTX PRO 6000 Blackwells.
- 1 warmup request before timed waves; 2 repeats per concurrency (`×1`, `×4`, `×8`, plus `×24` or `×32`); `max_tokens=384` (all 1GPU models + Qwen3.8 MTP TENSOR) and `max_tokens=256` (DeepSeek-1214 DSpark TENSOR).
- Reported metric: **System TG tok/s** (`sum(predicted_n) / max(predicted_ms)` — pure generation excluding prefill), **acceptance %**, **`dur(draft)`** / **`dur(accept)`** from `common_speculative` stats, and **`/vitals` CUDA graph counters** (`lch`, `cap`, `reu`).

### Models Covered
1. **Qwen3.8-Flash-Next (`UD-Q4_K_XL`) + MTP (`Q8_0`, `n_max=2`, `T=0.7`)** — Single GPU (`CUDA0`) & Dual GPU (`TENSOR + P2P`), hybrid GDN + full attention.
2. **Qwen3.8-27B (`Q4_K_M`) + DFlash2 (`Q8_0`, `n_max=7`)** — Single GPU (`CUDA0`), dense 27B, tested at both `T=0.0` (greedy) and `T=0.7` (probabilistic + rejection sampling).
3. **Muse-Glimmer-1.5-30B (`NVFP4`) + DFlash2 (`NVFP4`, `n_max=15`, `T=0.0`)** — Single GPU (`CUDA0`), long block size (`16`), ~19% acceptance (heavy tail waste stress test).
4. **DeepSeek-V4.1-Flash-1214 (`UD-Q2_K_XL`, REAP 25% + Engram `--ple`) + DSpark (`BF16`, `n_max=5`, `T=0.7`)** — Dual GPU (`TENSOR + P2P`, tight VRAM ~81/96 GB per GPU).

---

## 3. Final End-to-End Results (Baseline vs Shipped 17-Patch Stack)

### 3.1 Single-GPU (`CUDA0`, TCC)

| Model + SPEC | Concurrency | Baseline Sys TG | Final Sys TG | Speedup | Baseline `dur(draft)` | Final `dur(draft)` | Key Driver |
|--------------|-------------|-----------------|--------------|---------|-----------------------|--------------------|------------|
| **Qwen3.8-Flash-Next + MTP** (`T=0.7`, `n_max=2`) | **`×1`** | 231.5 | **240.5** | **+3.9%** | 5,211 ms | **3,920 ms** (`-24.8%`) | Skip clone + skip `pos0` re-eval + 55× faster `accept` (`33.4→0.61 ms`) |
| | **`×4`** | 489.0 | **499.9** | **+2.2%** | | | (up to `518.1` / `+6.0%` across runs) |
| | **`×8`** | 651.9 | **646.9** | **-0.8%** | | | (up to `684.5` / `+5.0%`; T=0.7 variance) |
| | **`×32`** | 681.9 | **882.2** | **+29.4%** | | | Multi-shape CUDA graph cache + unified MTP KV (up to `942.9` / `+38.3%`) |
| **Qwen3.8-27B + DFlash2** (`T=0.0`, `n_max=7`) | **`×1`** | 328.7 | **325.7** | -0.9% | 4,707 ms | **1,708 ms** (**2.76× faster**) | 95% GPU VRAM bandwidth bound at `×1` |
| | **`×4`** | 617.0 | **743.7** | **+20.5%** | | | Batched `dflash::process()` + unified draft KV + multi-shape graph cache |
| | **`×8`** | 621.9 | **848.4** | **+36.4%** | | | Eliminated 8× serial inject stalls + post-verify tail filtering |
| **Qwen3.8-27B + DFlash2** (`T=0.7` prob, `n_max=7`) | **`×1`** | 280.2 | **282.6** | **+0.9%** | 4,972 ms | **1,832 ms** (**2.71× faster**) | |
| | **`×4`** | 458.4 | **668.7** | **+45.9%** | | | Batched `dflash::process()` + unified draft KV + multi-shape graph cache |
| | **`×8`** | 581.9 | **798.2** | **+37.2%** | | | |
| **Muse-Glimmer-30B + DFlash2** (`T=0.0`, `n_max=15`) | **`×1`** | 245.3 | **247.7** | **+1.0%** | 5,925 ms | **2,706 ms** (**2.19× faster**) | ~77% rejected draft tokens skipped before inject |
| | **`×4`** | 393.6 | **437.4** | **+11.1%** | | | |
| | **`×8`** | 446.3 | **558.7** | **+25.2%** | | | |

### 3.2 Dual-GPU (`TENSOR + P2P`, TCC)

| Model + SPEC | Concurrency | Baseline Sys TG | Final Sys TG | Speedup | Baseline `dur(draft)` | Final `dur(draft)` | Key Driver |
|--------------|-------------|-----------------|--------------|---------|-----------------------|--------------------|------------|
| **DeepSeek-V4.1-Flash-1214 (REAP 25%) + DSpark** (`T=0.7`, `n_max=5`) | **`×1`** | 199.2 | **217.5** | **+9.2%** | 13,375 ms | **6,214 ms** (**2.15× faster**) | Skip sampler clone + post-verify tail skip |
| | **`×4`** | 212.9 | **309.8** | **+45.5%** | | | Batched `dflash::process()` + unified draft KV + parallel CPU SPEC verify |
| | **`×8`** | 230.5 | **317.2** | **+37.6%** | | | (up to `358.0` / `+55%` across runs) |
| | **`×24`** | 302.9 | **341.0** | **+12.6%** | | | VRAM-headroom-aware graph cache (`>= 4 GiB` floor prevents tight-VRAM OOM) |
| **Qwen3.8-Flash-Next + MTP** (`T=0.7`, `n_max=2`, auto-MTP — zero extra flags) | **`×1`** | 184.9 | **217.9** | **+17.8%** | 12,816 ms | **3,965 ms** (**3.23× faster**) | Auto single-GPU standalone MTP (`SPLIT_MODE_NONE`) eliminates Meta AllReduce & unlocks GPU draft sampling |
| | **`×4`** | 306.9 | **477.1** | **+55.5%** | | | + parallel CPU target verify + post-verify MTP `pos0` skip |
| | **`×8`** | 347.3 | **540.8** | **+55.7%** | | | |
| | **`×32`** | 494.7 | **579.5** | **+17.1%** | | | + multi-shape CUDA graph cache (`cap` halved `12,566 → 5,596`) |

### 3.3 Real-World Long-Generation Fusion Code Bench (`DeepSeek-V4.1-Flash-1214` REAP 25% + Engram + DSpark, 1024 tok, 2× RTX PRO 6000 TCC + P2P)

Once warmed past ~1k tokens on Rust code (where DSpark settles near `~99.6%` acceptance vs `~52%` on short 256-token `T=0.7` prompts), the patched `edge` build eliminates multi-slot GPU thrashing and reaches:

| Split Mode | `×1` | `×4` | `×8` | `×16` | `×24` | Power / Notes |
|---|---|---|---|---|---|---|
| **`layer` + P2P ON** | **265 tok/s** | **558 tok/s** (`139/slot`) | **~800 tok/s** | — | **1,152.5 tok/s** (`48/slot`) | ~640–700W total, **12% CPU** at `×4`, GPU backend sampling active (`16–27` graph caps, `0 fb`) |
| **`tensor` + P2P ON** | **285 tok/s** | — | **850 tok/s** | **1,050 tok/s** | **1,200+ tok/s** peak | ~800–850W total, higher CPU usage & graph count (relies heavily on P2P) |

*(Note: DSpark clamps `--spec-draft-n-max` at startup to its trained `block_size`, so setting `n_max` 7–20 runs the same clamped draft block length.)*

---

## 4. Incremental A/B Attribution & Engineering Lessons

1. **Why `kv_unified = true` on `ctx_dft` was essential for both DFlash/DSpark and MTP:**
   - Simply batching `batch_inject` in `dflash::process()` initially produced 0% gain on `×8` because `causal_attn=false` implies `embd_all=true`, forcing `llama_kv_cache` to fall back to `split_seq()` (1 seq per ubatch) whenever `kv_unified=false`. Setting `result.kv_unified = true` on `ctx_dft` (without touching `ctx_tgt`) immediately unlocked true multi-sequence batching in BOTH `draft()` and `process()` (`Qwen3.8-27B ×8`: `622 → 776 tok/s`; `DS-1214 ×4`: `213 → 313 tok/s`).
   - Similarly, post-verify MTP catch-up feeds variable accepted lengths (`0..n_max`) per slot; `kv_unified = true` on standalone MTP `ctx_dft` packs all slots into 1 ubatch via `split_simple` instead of fragmenting per distinct length via `split_equal`.
2. **Why `spec_sample_pool` must gate on CPU sampling:**
   - Waking 16 worker threads when `--backend-sampling` already sampled on GPU regressed 1GPU `×32` MTP (`681.9 → 646.6`). Checking `llama_get_sampled_token_ith(ctx_tgt, e0.spec_i_batch[0]) == LLAMA_TOKEN_NULL` engages the thread pool strictly when CPU sampling is actually running (`SPLIT_MODE_TENSOR` / non-backend-sampled slots).
3. **Why `-devd CUDA0` auto-pinning applies to standalone MTP ONLY (never DFlash/DSpark):**
   - Standalone MTP has its own `tok_embd` and `output` weights and reads only 1 tiny `h_nextn` vector per accepted token → auto-pinning to `main_gpu` (`LLAMA_SPLIT_MODE_NONE`) delivered **+18% `×1` / +56% `×4/×8` / +17% `×32`** (`3.23×` faster draft).
   - Tested `-devd CUDA0` on `DeepSeek-1214 + DSpark`: although `×1` rose to `233.2`, `ctx_dft` lost GPU-direct access to `Meta()`'s 5-layer `layer_inp_dev` and fell back to host copies (`dur(draft)` regressed `6.2s → 18.2s`, hurting `×4/×8/×24`). DFlash/DSpark must stay on `Meta()` when target is `SPLIT_MODE_TENSOR`.
4. **Why CUDA graph shape cache needed a VRAM-headroom floor + device guard:**
   - Keying `cuda_graphs` by an O(1) 32-node shape signature encoded in `const void *` kept `common-context.cuh` 100% untouched (zero 184-file CUDA header rebuilds!).
   - An unbounded `8192` cap OOMed VRAM on tight-VRAM `DeepSeek-1214` (`81/96 GB` per GPU) at `×24`, while a fixed `1024` cap thrashed `Qwen3.8 MTP TENSOR ×32` (`419.7` vs `579.5 tok/s`). Checking `cudaMemGetInfo` above `512` entries with a `4 GiB` free VRAM floor and `4096` hard cap (plus `ggml_cuda_set_device(device)` before `erase()`) solved both simultaneously with zero overhead on cache hits.
5. **Why `×1` single-GPU DFlash2 is near hardware ceiling:**
   - `SPEC_PROF` microsecond breakdown on `Qwen3.8-27B DFlash2 ×1` (`13.76 ms/step`): target 27B Q4_K_M forward (`~11.0 ms`) + draft 1.9B Q8_0 + shared `lm_head` (`~2.1 ms`) + CPU graph build/alloc (`~0.28 ms` total across 2 draft calls) + sync/verify (`~0.38 ms`). **>95% of wall time is pure GDDR7 VRAM bandwidth.**

---

## 5. Shipped Foundry Patches

Two clean, self-contained, plainly-applying patches (`npm run check:patches`: **17/17 PASS** on `origin/master`):

1. **`foundry/patches/ggml-master-cuda-shape-cache.patch`** (`ggml/src/ggml-cuda/ggml-cuda.cu` only, 156 lines)
   - O(1) 32-node shape signature key (`const void *`-encoded, zero header ABI change).
   - VRAM-headroom-aware LRU cap (`GGML_CUDA_GRAPH_CACHE_MAX`, default `4096`, `>= 4 GiB` free VRAM floor) + `ggml_cuda_set_device(device)` guard before graph destruction.
   - Early return in `ggml_backend_cuda_graph_optimize` when `GGML_CUDA_GRAPH_OPT != 1`.
2. **`foundry/patches/ggml-master-spec-pipeline-opt.patch`** (`common/speculative.h`, `common/speculative.cpp`, `tools/server/server-context.cpp`)
   - Batched multi-sequence `dflash::process()` + batched Markov `store_context_features()` (`dspark` / `lilicorr`).
   - Unified draft KV (`kv_unified = true`) for block drafters and standalone MTP.
   - Auto `SPLIT_MODE_NONE` for standalone MTP under `SPLIT_MODE_TENSOR` (unless `-devd` is specified).
   - Deferred post-verify `common_speculative_process()` with per-seq `keep_rows` filtering + single-head MTP `pos0` KV retention (`[TAG_SPEC_AVOID_DRAFT_REEVAL]`) & single-fetch `pending_h`.
   - Server hygiene: skip `common_sampler_clone` unless `use_ckpt_tgt`, skip `slot.spec_prompt` unless ngram, and CPU-gated parallel SPEC verification via `server_sample_pool::run_indexed()`.

### Maintenance & Upstream-Convergence Note
- **`ggml-master-cuda-shape-cache.patch`** is small and isolated to 3 functions in `ggml-cuda.cu` (low rebase cost, zero `.cuh` ABI changes).
- **`ggml-master-spec-pipeline-opt.patch`** touches `common/speculative.cpp` and `tools/server/server-context.cpp`, which are actively evolving upstream — including upstream's own `TODO [TAG_SPEC_AVOID_DRAFT_REEVAL]` where our post-verify deferral hooks in. There is a **high chance upstream lands overlapping pieces** (batched DFlash inject, post-verify catch-up, or MTP `pos0` reuse) in upcoming releases. Leave the full patch intact while rebases stay easy; if an upstream bump causes heavy conflicts in `server-context.cpp` (or upstream lands their own version), drop the deep post-verify/`pos0` half first and retain only the ~120-line core (`kv_unified` on `ctx_dft`, batched `dflash::process()`, sampler-clone guard, auto single-GPU MTP), which captures ~85–90% of real-world multi-slot DSpark/DFlash gains.
