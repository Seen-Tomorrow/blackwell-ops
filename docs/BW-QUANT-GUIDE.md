# Blackwell `BW QUANT` Guide (`MXFP8` vs `NVFP4` vs `NVFP4 MAX`)

A plain-English reference for understanding what the `CONFIG → RUNTIME → BW QUANT` Tensor Core modes do on Blackwell (`sm_120a`), what perplexity (`PPL`) means in practice, how it behaves during agentic coding and speculative decoding, and when to pick each mode.

For low-level kernel details and hardware roofline probes, see [`BLACKWELL-SILICON-ROADMAP.md`](BLACKWELL-SILICON-ROADMAP.md) and [`FOUNDRY-PATCHES.md`](FOUNDRY-PATCHES.md).

---

## 1. What Perplexity (`PPL`) Means in Plain English

Imagine reading a technical document and asking the model to guess the next token at every position out of its ~250,000-token vocabulary.

**Perplexity is how many equally-likely guesses the model is torn between on average.**
- **`PPL = 10.5`** means the model narrowed 250,000 candidates down to roughly ~10.5 plausible next tokens.
- **Lower = sharper, more confident, fewer subtle slips.**

The easiest way to feel what `+0.18` or `+0.50` PPL actually means is to place our measured `Qwen3.8-27B` numbers (5 × 2,048-token code/docs corpus, `ub=2048`) on a familiar GGUF quantization ruler:

| Config (`Qwen3.8-27B`) | Measured `PPL` | Delta vs `Q4_K_M` | Feels Like |
|---|---:|---:|---|
| `Q6_K` (upstream MMQ) | **`10.47`** | `-0.05` | Reference high precision |
| `Q4_K_M` (upstream MMQ) | **`10.52`** | baseline | Standard daily driver |
| `Q4_K_M` + **`MXFP8`** *(default)* | **`10.63`** | `+0.10` | Virtually lossless (tighter than `Q4_K_S`) |
| `Q4_K_M` + **`NVFP4`** *(hybrid)* | **`10.80`** | `+0.28` (`+0.18` vs FP8) | Stepping `Q4_K_M` → **`IQ4_XS` / `Q4_0`** |
| `Q4_K_M` + **`NVFP4 MAX`** | **`11.03`** | `+0.51` (`+0.40` vs FP8) | Roughly **`IQ3_S` / `Q3_K_M`** |
| `UD-IQ3_XXS` (upstream MMQ) | **`11.21`** | `+0.69` | Aggressive 3-bit quant |

`Q4_K_M` + `NVFP4` (hybrid) at `10.80` stays well ahead of 3-bit quants (`11.21`) and sits near `IQ4_XS` / `Q4_0` quality.

---

## 2. How Each `BW QUANT` Mode Works

On GB202 (`sm_120a`), 5th-gen Tensor Cores run `MXFP8` (`e4m3 × e4m3`) at **1,198 TFLOPS** and `NVFP4` (`e2m1 × e2m1`, 16-element `UE4M3` block scales) at **2,407 TFLOPS (2.00×)** while cutting the persistent VRAM repack cache nearly in half (`0.5625 B/weight` vs `1.031 B/weight`).

| Mode | Env (`GGML_CUDA_BLACKWELL_FAST_QUANT_MODE`) | Protected on `MXFP8` | Tensor Core Tier | Repack Cache vs `MXFP8` |
|---|---|---|---|---|
| **`MXFP8`** *(default)* | *(default / `mxfp8`)* | All dense layers | `1.2 PFLOPS` | Baseline (`23.08 GiB` on 27B) |
| **`NVFP4`** *(hybrid)* | `nvfp4` | `lm_head` + `ffn_down` | `2.4 PFLOPS` on `q/k/v/o/gate/up` | **`-35%`** (`15.04 GiB` on 27B) |
| **`NVFP4 MAX`** | `nvfp4_full` | `lm_head` only | `2.4 PFLOPS` on all transformer layers | **`-45%`** (`12.59 GiB` on 27B) |

**Why `NVFP4` protects `ffn_down` + `lm_head`:**
- `lm_head` (`output.weight`) outputs the final vocabulary logits; protecting it costs **0% speed** during normal prefill (only the last token computes logits) while immediately eliminating ~23% of raw FP4 PPL loss.
- `ffn_down` (`down_proj`) receives unnormalized post-SwiGLU activations with 100×–1,000× channel spikes; keeping just `ffn_down` on `MXFP8` cuts total FP4 PPL delta **more than in half** (`+0.66 → +0.28`) while keeping most of the 2× FP4 speedup.

---

## 3. Prefill vs Decode vs Speculative Verify (Crucial for Agents)

`BW QUANT` only activates when the GEMM batch size reaches **`BW MIN BATCH` (`N >= 64` by default)**:

1. **Normal agentic decode (`×1` to `×32` concurrent streams, no spec or small batch):**
   - `NVFP4` runs **during prefill only** (digesting system prompts, codebase files, diffs, and tool outputs into the KV cache).
   - **Token generation (`TG`) drops back to your original exact GGUF weights (100% bit-exact upstream MMVQ).**
   - In plain terms: `NVFP4` slightly softens the model's *reading glasses* during prompt ingestion while keeping its *writing hand* at full native quant precision.
2. **High-concurrency decode (`×48–×96`) and DFlash2 / MTP speculative verification (`N >= 64`):**
   - Speculative verification batches multiple draft tokens across active slots, pushing `N >= 64` so **verify passes also execute on 2.4-PFLOPS NVFP4 Tensor Cores**.
   - This turns concurrent dense serving from bandwidth/compute-starved into interactive speed **per slot**, with minimal impact on draft agreement (`-0.4` to `-0.5 pp` SPEC acceptance in live testing below).

---

## 4. Real-World Impact on Agentic Coding

### Where you rarely notice a difference (`NVFP4` hybrid)
- Ingesting large codebases, diffs, docs, and logs (16K–256K context prefill).
- Standard feature implementation, refactoring, unit test authoring, repo exploration, and multi-turn tool loops.
- High-concurrency agent swarms (`×24–×48` parallel workers) where 3.4×–3.5× throughput and 10 ms ITL massively outweigh a `0.4 pp` spec-acceptance delta.

### Where subtle PPL drift can show up (rare on `NVFP4`, more visible on `NVFP4 MAX`)
- **Deep needle-in-a-haystack recall:** slightly higher chance of missing a single subtle detail buried deep inside a 64K–128K prompt or dropping one rule from a long list of constraints.
- **Strict exact-match tool calling:** slightly higher odds of a minor slip in a nested JSON argument or a search-and-replace target string on long prompts.
- **Hard multi-step reasoning (`<think>`):** on genuinely tricky bugs or math, a tiny shift in early token probabilities can steer a reasoning chain onto a less direct hypothesis.

---

## 5. `BW MIN BATCH` Crossover (`N = 1..64`, `Q4_K_M` vs `Q6_K`)

The `BW MIN BATCH` (`16 | 24 | 32 | 64`) default of **`64`** was originally tuned for `MXFP8`, which reads `1.03 B/weight` (1.83× more GDDR7 traffic than `Q4_K_M`) and therefore loses below `N = 64`. Because **`NVFP4` reads only `0.56 B/weight`** (matching `Q4_K_M` and **30% less than `Q6_K`**), its crossover drops to **`N = 32`** on `Q4_K_M` and **`N = 16–24`** on `Q6_K`.

Measured on RTX PRO 6000 Blackwell (`Qwen3.8-27B`, warm cached, tok/s vs upstream MMQ):

**`Q4_K_M` (`0.56 B/w` native):**

| Batch `N` | Upstream MMQ | `MXFP8` (`1.03 B/w`) | `NVFP4` hybrid | `NVFP4 MAX` (`0.56 B/w`) |
|---:|---:|---:|---:|---:|
| `1` *(tg1)* | `99.7` | `97.6` (`-2.1%`) | `97.7` (`-2.1%`) | `97.5` (`-2.3%`) |
| `8` | `678` | `420` (`-38.1%`) | `514` (`-24.1%`) | `550` (`-18.9%`) |
| `16` | `1,235` | `815` (`-34.0%`) | `1,008` (`-18.3%`) | `1,070` (`-13.3%`) |
| `24` | `1,667` | `1,164` (`-30.2%`) | `1,407` (`-15.6%`) | `1,518` (`-8.9%`) |
| **`32`** | `1,905` | `1,633` (`-14.3%`) | **`1,931` (`+1.3%`)** | **`2,070` (`+8.7%`)** |
| **`48`** | `2,456` | `2,213` (`-9.9%`) | **`2,713` (`+10.4%`)** | **`2,830` (`+15.2%`)** |
| **`64`** | `2,922` | `2,984` (`+2.1%`) | **`3,589` (`+22.8%`)** | **`3,660` (`+25.3%`)** |

**`Q6_K` (`0.82 B/w` native):**

| Batch `N` | Upstream MMQ | `MXFP8` | `NVFP4` hybrid | `NVFP4 MAX` |
|---:|---:|---:|---:|---:|
| `1` *(tg1)* | `79.7` | `78.6` (`-1.3%`) | `78.5` (`-1.4%`) | `78.3` (`-1.7%`) |
| `8` | `540` | `417` (`-22.8%`) | `512` (`-5.1%`) | **`546` (`+1.1%`)** |
| **`16`** | `1,000` | `816` (`-18.4%`) | `998` (`-0.3%`) | **`1,079` (`+7.9%`)** |
| **`24`** | `1,357` | `1,151` (`-15.2%`) | **`1,395` (`+2.9%`)** | **`1,487` (`+9.6%`)** |
| **`32`** | `1,566` | `1,623` (`+3.6%`) | **`1,899` (`+21.2%`)** | **`2,054` (`+31.1%`)** |
| **`48`** | `2,041` | `2,170` (`+6.3%`) | **`2,669` (`+30.8%`)** | **`2,812` (`+37.8%`)** |
| **`64`** | `2,508` | `2,972` (`+18.5%`) | **`3,575` (`+42.5%`)** | **`3,741` (`+49.2%`)** |

**Recommended `BW MIN BATCH` pairing:**
- **`MXFP8` + `Q4_K_M`:** keep **`64`** (loses below 64).
- **`NVFP4` / `NVFP4 MAX` + `Q4_K_M`:** set **`32`** to unlock `+8.7%` at `×32` and `+10.4%–15.2%` at `×48` while keeping `×1–×24` decode bit-exact on MMVQ/MMQ.
- **`NVFP4` / `NVFP4 MAX` + `Q6_K` / `Q8_0`:** **`24`** (hybrid) or **`16`** (`NVFP4 MAX`) wins across the board (`+8%` at `×16`, `+31%` at `×32`, `+38%` at `×48`).
- **Avoid `< 16`:** `cuBLASLt` pads `N` to `32` + runs quant/epilogue kernels, so `N = 1..8` loses on `Q4_K_M` and adds FP4 noise to single-user decode.

---

## 6. Live A/B Showcase (`Qwen3.8-27B Q4_K_M`, 512K ctx, `×48` + DFlash2, Single RTX PRO 6000)

Measured side-by-side in Blackwell OPS Dual A/B (`-c 524288 -np 48 -b 4096 -ub 2048`, DFlash2 spec, `0` CUDA graph fallbacks):

| Engine | `BW QUANT` | `TG ×48` (per slot) | Peak `TG` | `ITL` | `PP 8K` (8,251 tok) | `SPEC ACC` | Repack Cache |
|---|---|---:|---:|---:|---:|---:|---:|
| **Vanilla** *(upstream)* | — | `1,319 t/s` (`27.5/slot`) | `1,635` | `36.4 ms` | `4,838 t/s` (`1.71 s`) | `95.7%` | `0.00 GiB` |
| **Blackwell** | **`NVFP4`** *(hybrid)* | **`4,439 t/s`** (`92.5/slot`, **`+244%` / `3.44×`**) | `5,678` | **`10.8 ms`** (`-71%`) | **`10,437 t/s`** (`791 ms`, **`+117%` / `2.17×`**) | **`95.3%`** (`-0.4 pp`) | `16.72 GiB` |
| **Blackwell** | **`NVFP4 MAX`** | **`4,653 t/s`** (`96.9/slot`, **`+253%` / `3.53×`**) | `5,940` | **`10.3 ms`** (`-72%`) | **`11,329 t/s`** (`728 ms`, **`+134%` / `2.34×`**) | **`95.2%`** (`-0.5 pp`) | `14.19 GiB` |

*Note: On 32 GiB RTX 5090 (WDDM), `NVFP4 MAX` shrinks the 27B repack cache from `23.08 GiB` down to `12.59 GiB`, allowing ~89% of the dense model to stay cached instead of spilling to streaming (`+25.1%` over `MXFP8`, `+87.5%` over upstream).*

---

## 7. Which Button When — Quick Rule of Thumb

- **`MXFP8` (Default):** Daily driver on **RTX PRO 6000 (96 GiB)** for highest-stakes architecting, strict tool-calling, and deep debugging. Virtually lossless (`+0.10` PPL), still `+78%–108%` over upstream prefill.
- **`NVFP4` (Hybrid — Best Speed/Quality Balance):** Ideal for **27B–31B dense models** (`Qwen3.8-27B`, `Gemma-4-31B`) in heavy context-re-prefill loops, multi-agent swarms (`×24–×48`), or when you want **~8 GiB more KV headroom** — **`+28%–32%` over `MXFP8`**, **`3.44×` concurrent TG with DFlash2**, and only **`-0.4 pp` SPEC acceptance**.
- **`NVFP4 MAX`:** Best on **RTX 5090 (32 GiB)** (saves **10.5 GiB** repack VRAM so 27B dense models stay cached) or for high-throughput bulk/worker workloads (codebase indexing, log triage, batch summaries, fast swarm runs) — **`+41%–46%` over `MXFP8`** and **`3.53×` concurrent TG**.
- **MoE Models (`Qwen4-35B-A3B`, `DSV4.1`, `Ornith`):** Dense layers are small on MoEs so `BW QUANT` barely changes speed or quality; leave on `MXFP8`. Track #1's MoE gains (`bw-moe.cuh` `avg_cols >= 8` + quant pruning) are **always ON and 100% lossless**.
