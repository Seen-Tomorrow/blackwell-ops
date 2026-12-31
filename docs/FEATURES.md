# Blackwell OPS — Product Definition & Feature Set

> **Scope:** This document covers **Blackwell OPS** (Inference Core, Model Hub/Xet, Fusion/Benchmarking, Hardware/OC, Foundry, and Integrated Codex Harness). Remote servicing (**OYM Link**) is separated onto its own product track; see [docs/OYM-LINK-SPLIT.md](OYM-LINK-SPLIT.md).

---

## Product Definition

**Blackwell OPS is a native Windows local-AI operations console that turns a multi-GPU NVIDIA workstation (or single-GPU/eGPU laptop) into a zero-WSL, multi-engine GGUF inference mini-datacenter — with measured VRAM placement, real-time SSE/hardware telemetry, built-in source compilation, and an integrated local Codex agent harness.**

### Positioning Mental Model
- **LM Studio** = consumer single-model chat app (Electron).
- **Ollama** = CLI/background daemon.
- **vLLM / SGLang** = Linux-first datacenter serving (requires WSL2 on Windows).
- **ExLlamaV3 / custom CUDA forks** = specialized single-model speed engines.
- **Blackwell OPS** = **MSI Afterburner + HWiNFO + Portainer for local NVIDIA inference on Windows.**

### Architecture Baseline (Verified)
- **Binary & Runtime Footprint:** ~20.4 MB native Rust/Tauri v2 executable (`blackwell-ops.exe`, 8 runtime npm dependencies, zero Electron).
- **Idle Footprint:** ~80 MB RAM, ~0.2–0.4% modern CPU, 0% GPU activity; scales to ~350 MB app RAM with 64 concurrent engine instances running.
- **Portability:** 100% exe-relative portable folder layout (`blackwell-ops.exe` + `bin/` + `runtime/*/config/`). Zero Windows Registry dependencies at runtime, zero WSL, zero Docker, zero global CUDA or Python installs required.

---

## Full Feature Catalog

### 1. Multi-Engine Fleet Orchestration & Windows Process Hygiene
*(Status: Production Core)*

- **64-Engine Concurrent Fleet (`EngineStack`):** Run up to 64 independent `llama-server` instances simultaneously (hard architectural ceiling: 128), each with its own model, context, port, GPU target, and telemetry stream.
  - **Best part:** Built for real multi-agent/multi-role stacks (Brain + parallel Worker + Vision + Embedder) rather than single-model chat.
- **Monotonic Launch Reservation Tokens:** Every slot launch increments an atomic reservation token (`NEXT_LAUNCH_RESERVATION`) so stale child reapers, health probes, or stderr EOF callbacks from previous occupants can never clobber a relaunched slot.
  - **Best part:** Eliminates race conditions during rapid stop/relaunch and fixed-port hot-swaps.
- **Dual Readiness & Real Load Progress:** Combines stderr readiness detection with HTTP `/slots` + `/health` polling (10-minute tolerance for slow multi-hundred-GB loads) and streams upstream `/models/sse` progress into the UI.
  - **Best part:** Accurate load progress bars without killing slow cold loads.
- **Lock-Verified PID-Only Port Locking:** Atomic per-port JSON locks (`config/engine-locks/<port>.json`) record `engine_pid`, `owner_app_pid`, and `binary_path`. Startup reclaims dead-owner orphans without ever touching unrelated processes.
  - **Best part:** Never kills by port number alone and never suffers PID-recycle misidentification.
- **Private Windows Job Object (`KILL_ON_JOB_CLOSE`):** Every engine and harness child process is bound to a private Win32 Job Object (`engine_job.rs`).
  - **Best part:** Crash, Task Manager kill, or abrupt exit guarantees zero zombie `llama-server` processes holding 48+ GB of VRAM.
- **Hot-Swap Fixed-Port Relaunch:** Swap models, drafts, or parameters on a running seat while preserving its port for connected clients.
  - **Best part:** External tools and agents stay pointed at the same `localhost:<port>`.
- **Pre-Launch Architecture Denial Table (`engine-denials.json`):** Blocks known-broken `(knob, value, architecture)` combinations (such as `kv_quant=f8_e4m3` on unsupported architectures) before spawning.
  - **Best part:** Prevents silent crashes on bleeding-edge GGUF architectures.
- **10-Variant Typed Fault Taxonomy (`engine_faults.rs`):** Classifies stderr + exit status into actionable faults (`OomVram`, `OomRam`, `DraftIncompatible`, `DraftSpecMismatch`, `UnsupportedArch`, `MissingDll`, `InvalidArg`, `EngineAssertion`, `ModelLoadFailed`, `Unknown`).
  - **Best part:** Turns cryptic `llama-server` exits into clear diagnostics.

### 2. Multi-GPU Placement & Measured VRAM Intelligence
*(Status: Production Core)*

- **Exact Multi-Shard GGUF Layer-Byte Scanner (`layer_plan.rs`):** Scans GGUF headers across all shard siblings to compute exact MiB per `blk.N`, `token_embd`, `output`, `per_layer_token_embd`, and `kv_bytes_per_token_per_layer` (using `attention.key_length` + `attention.value_length` and `max(tensor_bytes, offset_span)` for unknown quant enums).
  - **Best part:** Exact per-layer byte math even on non-uniform MoE models and brand-new quant types.
- **Heterogeneous Min-Max DP Layer Planner (`vramLayerPlan.ts`):** Solves an $O(D \times L^2)$ dynamic program partitioning $L$ blocks across $D$ GPUs to minimize worst-card utilization, then mathematically inverts `llama.cpp`'s `upper_bound` split logic into exact `-ts` values.
  - **Best part:** Balances mixed-VRAM rigs (e.g., 24 GB + 48 GB) far more accurately than naive even splits.
- **Measured-Only UI Forecast Hierarchy (`ggml_master.ts`):** Refuses formulaic guesswork for the primary launch gate, prioritizing `launch_exact` -> `launch_curve` -> `probe_exact` -> `probe_anchored` -> `launch_other`.
  - **Best part:** Shows a skeleton when unmeasured instead of lying with a rough heuristic.
- **2-Point Auto-Calibration (`AUTO-CAL`):** Automatically runs two fast calibration launches at distinct contexts when `< 2` learned points exist, locking in a measured VRAM curve.
  - **Best part:** Replaces trial-and-error OOMs with a 2-load measured curve.
- **2D Bilinear `(ctx, ubatch)` Regression (`vram_learn.rs`):** Fits `c0 + c1*ctx + c2*ub + c3*ctx*ub` via 4x4 Gaussian elimination, isolating `Plain` vs. `CpuExperts` regimes and guarding against host-spill downgrades.
  - **Best part:** Predicts VRAM accurately across both context and micro-batch changes.
- **Dual-Sampled NVML Runtime Residual Calibration (`gpu_calibration.rs`):** Measures CUDA context + graph pool overhead absent from buffer logs at `model loaded` and `+8s`, maintaining a rolling 10-sample median per GPU.
  - **Best part:** Captures real WDDM/CUDA runtime overhead per card.
- **3-Stage NVRAM Forensics (`nvram_snapshot.rs`):** Captures `pre_launch`, `ready`, and `stopped` snapshots plus headless `--nvram-diff a.json b.json` comparison.
  - **Best part:** Proves exactly where every MiB of VRAM went.

### 3. Frontier GGUF, MoE Offloading & Speculative Decoding
*(Status: Production Core)*

- **In-Process Read-Only GGUF v2/v3 Parser (`gguf_patch.rs`, `gguf_meta.rs`):** Extracts architecture, GQA/MoE geometry, RoPE, and tensor tables without spawning `llama-server`, and corrects converter-lied `general.file_type` via byte-weighted tensor accounting.
  - **Best part:** Instant, accurate library metadata even on 200+ GB sharded models.
- **MoE RAM Overdrive & SSD-Paged Mode:** Exposes `--cpu-moe`, `-ncmoe`, dynamic multi-GPU AUTO `--moe-cache-mib`, `--moe-cache-cpu-share`, and `--no-host` SSD-paged mode when weights exceed system RAM.
  - **Best part:** Runs massive MoE models cleanly across VRAM + RAM + Gen5 NVMe.
- **Engram / PLE & MMPROJ Cross-Disk Pairing (`companions.rs`, `shard_sets.rs`):** Isolates `per_layer_token_embd` tables (DeepSeek Engram / Qwen PLE) from weight BPW, auto-pairs missing shards via `--ple`, and physics-verifies `mmproj` (`clip.vision.projection_dim == n_embd`).
  - **Best part:** Keeps extras organized anywhere on disk (`SWAP STORE`) while pairing them safely.
- **Speculative Decoding Suite (`spec_draft.rs`, `specDraft.ts`):** Supports `ngram-mod`, baked-in and external `MTP`, and `DFlash` / `DFlash2` / `DSpark` / `LiliCorr` with hard GGUF geometry compatibility checks (`n_embd`, `target_layers`, `hyper_connection.count`) and transactional draft staging.
  - **Best part:** Prevents incompatible draft crashes before launch.
- **Scroll-Wheel Companion Swapping (`LoadoutRail.tsx`):** Hover and scroll on `MMPROJ` or `ENGRAM` slots to cycle compatible candidates or revert to `AUTO`.
  - **Best part:** Zero-friction A/B testing of vision projectors and lookup tables.

### 4. Upstream `llama.cpp` C++ Patches, Blackwell `sm_120a` Silicon Fast Path, Fusion Telemetry & Scientific Benchmarking
*(Status: Production Core)*

- **15 Core Vendor Patches (`vanilla`/`exp`) + Tracking `llama.cpp-blackwell` Fork (`blackwell-exp`):**
  - *Core observability & safety patches:* `GET /memory` (`memory-endpoint`), 8-site `memory-ledger`, non-blocking `/events/sse` (`telemetry-sse`), `/vitals` (`vitals-endpoint`), `z-fit-print` pre-launch VRAM prober, `moe-cache-smart`, `virtual-reap` / `virtual-ablate`, `lazy-load-progress`, `meta-split-state-iterative`, `win-crash-log`, and uncached checkpoint/prompt-save guards.
  - *Blackwell `sm_120a` isolated sidecars (`ggml/src/ggml-cuda/bw-*.{cu,cuh}`, all surfaced in VITALS amber ribbon + `docs/BLACKWELL-SILICON-ROADMAP.md`):*
    1. **2.4-PFLOPS Dense `NVFP4` / `NVFP4 MAX` + MoE Roofline (`bw-mm-quant.cu`, `bw-mm-fp4.cu`, `bw-moe.cuh`):** Native `sm_120a` FP4 dense prefill (`+28–46%` PP over MXFP8, `2.3–3.0×` upstream, `-33%` to `-45%` repack cache VRAM; live dual-view `Qwen3.8-27B` `×48` TG `3.53×`, PP `2.34×`, decode stays bit-exact on MMVQ) + lossless `avg_cols >= 8` MoE gate (`+7–17%` concurrent TG) & `Q2_K`/`IQ2_*`/`IQ3_*`/`IQ4_NL` MoE acceleration (up to `+88%` PP).
    2. **Dedicated Hardware Copy Engines + Reusable Pinned State Pool (`bw-dma.{cu,cuh}`, `batch-copy.cu`, badge `DMA`):** Separate non-blocking H2D/D2H Copy Engine streams, O(1) recycled pinned slab pool (`min(32 GiB, RAM/4)`), persistent descriptors, and 2-GPU parallel fan-out across `-sm layer` and `-sm tensor` — **`2.2–2.3×`** 1G and **`4.1–5.8×`** 2G prompt save/restore/switch (`38.6 GiB/s`), **`1.7–3.3×`** GDN checkpoints, and **`2.1×` lower** concurrent decode ITL stutter (`0` fallbacks, 100% bit-exact).
    3. **Single-CTA TMA + Hardware Sleep-Wait `mbarrier` in FlashAttention (`bw-tma.cuh`, `bw-fattn.cu`, badge `TMA`):** Pre-swizzled Stage-1 `K`/`V` buffers (`64B`/`128B`/`32B` XOR swizzles, zero padding, `-19%` to `-26%` SMEM, `-10..12` regs), 4 single-thread `cp.async.bulk` calls replacing `1,056–1,536` `cp.async.cg.16` instructions per KV block, and `10 ms` hardware sleep-wait `mbarrier` — **`+22–40%`** kernel speedup on PRO 6000 (`573–580 TFLOPS`) / **`+22–50%`** on RTX 5090, **`+5–9.5%`** end-to-end long-context prefill across `D ∈ {64, 128, 256, 512}` (`100%` bit-exact across `F16`/`BF16`/`Q8_0` KV, TCC & WDDM).
    4. **Vectorized Hyper-Connections (`HC`), 64-Aligned QSA Top-K Compaction (`TOPK`), `M_pad` Non-32 GEMM Unlock (`M-PAD`), Opt-In L2 Persistence (`bw-l2`, default OFF), and Whole-Graph P2P AllReduce:** Deliver `+4.5%` to `+31.9%` Qwen4 / DeepSeek-V4.1 gains with `0` graph fallbacks.
    5. **Hardware NVDEC Video Ingest, CUDA Vision Preprocessing & Multi-Turn Media Cache (`bw-vision.{cuh,cu}`, `mtmd-helper-video-ffmpeg.cpp`, `server-common.cpp`, badges `VIS` / `NVDEC`):** Bit-exact 22-bit fixed-point Pillow (`0 / 6.56M` diffs, **`8.9×`** on PRO 6000 / `2.2×` on 5090) & OpenCV bicubic (`5.2×`, `3.58e-7` max diff) CUDA resize + parallel multi-image Wuffs decode (**`2.29×`** faster `8× 4K JPEG` preprocess, `+7–14%` end-to-end wall on `Qwen3.5-4B`, `exact_text = True`), frame-index `select` pushdown (`1.42 GB → 25 MB` pipe), 4× parallel multi-engine `*_cuvid` NVDEC + hardware `-resize` (**`1.55×–1.73×`** end-to-end speedup / `-3.2s` to `-4.8s` saved on 30s 4K60 H.264/HEVC/AV1 with automatic sub-720p skip), explicit `--video-fps` / `MTMD_BW_VIDEO_FPS` override on native video models (`Qwen3.5`, `Muse-Glimmer`, `LFM3`), and a bounded SHA-256 tokenized-media LRU cache (`LLAMA_BW_MEDIA_CACHE_MIB`, adaptive 2 GiB) that eliminates redundant video re-decoding on multi-turn follow-ups (**`6.4×–40.3×`** faster Turn 2+, 100% bit-exact).
       - *Video `mmproj` Architecture Reference:* All video VLMs decode compressed bitstreams to sampled RGB frames first (never raw H.264/HEVC/60 fps) and rely on the LLM's attention layers to connect events over time. **Basic image `mmproj`** (`Gemma 4`, `Pixtral`) treats video as a timestamped slideshow of independent 2D frames; **Native video `mmproj`** (`Qwen3.5`/`Qwen3-VL`, `Muse-Glimmer`, `LFM3-VL`) uses `Conv3D` temporal pair merging (fusing 2 frames at once to capture pixel motion and halve video tokens), 3D `(t, x, y)` M-RoPE, and extra video spatial pooling (with `Qwen3.5` downscaling inside NVDEC `-resize` to match bicubic training, while `Muse-Glimmer` decodes native-res frames for `bw-vision` CUDA Lanczos); **Omni `mmproj`** (`LFM3-Omni`, `Qwen-Omni`) uses the same ~2 fps video vision tower plus an audio encoder that interleaves soundtrack chunks chronologically between frame pairs (needed only for audio, not silent video).
  - **Best part:** Real hardware-level Blackwell acceleration with live `/vitals` verification (`MM`, `MOE`, `FA`, `TMA`, `DMA`, `VIS`, `NVDEC` badges, pool hit rates, and live `GiB/s` checkpoint/prompt-save rates) while keeping upstream rebases isolated in `bw-*` sidecars.
- **Evaluated & Ruled-Out GB202 Silicon Experiments *(Logged to Avoid Rediscovery — Full Numbers in [docs/BLACKWELL-SILICON-ROADMAP.md](BLACKWELL-SILICON-ROADMAP.md))*:**
  - **752 TMUs for `BC6H` (2.67 bpw) & `BC4`/`BC5` (4.00 bpw) Read-Only Weights:** Hardware `BC6H_SF16` decode works on CUDA 13.4 / `sm_120a`, but fails **both** accuracy and speed gates on real `Qwen3.5-9B` weights (`BC6H` forces 3 nearly orthogonal weight rows onto 1 shared 3D line -> `47.4–67.0%` Rel-RMSE / `3.5–6.5 dB` vs `Q2_K` `33.1%` / `9.6 dB`, and runs `4%` slower than `Q2_K __dp4a`). `BC4`/`BC5` (`14.1%` Rel-RMSE / `17.0 dB`) only gains `+6%` over `Q4_K` (vs `-5.0 dB` accuracy loss and `-15.6%` slower than `Q3_K`) because GB202's 188/170 SMs already saturate `95–100%` of raw GDDR7 (`2,008 GB/s` PRO 6000 / `1,671 GB/s` 5090) in `__dp4a` — SM weight dequant ALU is a 0% bottleneck.
  - **Active `BC5` TMU KV Cache:** CUDA forbids `surf2Dwrite` on block-linear `BC1–BC7` `cudaArray_t` surfaces, conflicting with in-graph GPU `k_set_rows` KV scatter (and unnecessary on 96–192 GiB PRO 6000 rigs where `F16`/`Q8_0` KV + TMA FA runs at `552–580 TFLOPS`).
  - **Multi-Thread Scattered TMA (`bw-moe.cuh` `sB` gather & `D=512` sparse MLA `K` gather):** 32–64 threads issuing scattered `256–512 B` TMA rows serialize in GB202's TMA descriptor issue queue (`-52%` slower on sparse `D=512` gather, flat `-1.2%..+0.4%` on `IQ4_NL`/`IQ3_S` MoEs). TMA wins on GB202 only when 1 thread issues 1–4 large contiguous tiles (`>= 4–16 KB`); scattered gathers stay on 256-thread `cp.async.cg.16`.
  - **Other Disproven Prototypes:** `bw-moe-fp4` on non-FP4 MoE quants (GDDR7-bandwidth bound at `AI = 114–228`, only `+1–6%` PP at `+0.12–0.84 dPPL`), `RHT16` Bent-Hadamard on NVFP4 (slower + degraded PPL vs 16-elem UE4M3 scales), L2 persistence default-ON (`-4.8%` on dense because cuBLASLt already saturates full 128 MiB L2; kept opt-in OFF), `--moe-cache` `CUDA_CACHE_FILL_BLOCKS` tuning (upstream already hits `98.4%` of PCIe DMA), `-ncmoe` prefetch (`0` calls on Qwen MoEs), and `bw-gdn` v1/v2 (`-1.2%..2.3%`, FP32 register-bound).
- **40 Hz Fusion Display & Focus HUD (`fusion/`, `FusionOverlay.tsx`):** One SSE brain per engine, Gen5 NVMe DMA booter animation, per-slot KV context bars, Dual Fusion (`SIDE`/`STACK`), and Focus HUD that physically resizes the native window into a compact desktop gauge.
  - **Best part:** Live multi-slot prefill, decode, and speculative acceptance without polling `/slots`.
- **Scientific In-Glass Benchmarking (`burst_bench.rs`, `bench_pp_burst.rs`, `bench_archive.rs`):** TG/PP/Both burst benchmarks with `ParallelWaveTracker` (isolating steady-state parallel decode from ramp and drain tail), `/tokenize`-calibrated Prose/Code/JSON prompts, immediate abortable TCP sockets, and SHA-256 comparability hashes.
  - **Best part:** Reproducible, no-BS parallel throughput numbers.
- **16:9 Shareable PNG Benchmark Cards (`fusionShareCapture.tsx`):** Generates 2x 1800x1012 ARCTIC/SLATE benchmark cards to clipboard or PNG with GPU swatches, driver/CUDA badges, and full launch chips.
  - **Best part:** Instant, verifiable benchmark sharing.
- **Zero-Overhead Built-In Benchmark & Social Video Recorder (`screen_recorder.rs`, `ScreenRecorderControl.tsx`, `REC ▾`):** Public 60/30 fps headless DXGI capture (`ddagrab`) cropped directly to the `Fusion` bezel or full app `Window`, auto-routed to an idle Blackwell GPU's NVENC (`h264_nvenc` / `hevc_nvenc` / `av1_nvenc` via direct `BGRA -> hwupload_cuda`, zero CPU color conversion, X-ready `yuv420p` High Profile + `faststart` MP4) or zero-copy D3D11 AMD iGPU `hevc_amf`, strictly pinned to compute CCD1 (`BelowNormal` priority) so CCD0 3D V-Cache stays untouched (`30.3K–31.2K tok/s` vs `31.4K` baseline on `LFM2.5-1.2B ×128`). Includes **Auto-record Bench** (auto-captures `TG` / `PP` / `BOTH` / `RUN A/B` with a 1.5s result hold) and full DEV automation CLI (`engine-test.py rec-start` / `rec-stop` / `rec-status`).
  - **Best part:** Social-ready 60 fps MP4 benchmark clips with ~0–3% overhead instead of the ~20% hit from preview-compositing screen recorders.
- **External `llama-bench` & Nsight (`nsys`) Launchers:** Spawns external `llama-bench` sweeps or Nsight Systems (`nsys.exe`) profiling sessions with portable CUDA paths.
  - **Best part:** Cross-checks in-app numbers against standalone CLI tools.

### 5. Model Catalog, Hugging Face Hub & Pure-Rust Xet Delta Updates
*(Status: Production Core)*

- **Multi-Path Catalog & LM Studio Link:** Scans multiple folders (including `author/repo/file.gguf` layouts) with mtime-cached GGUF metadata and 1-click LM Studio library linking.
  - **Best part:** Instant library discovery without duplicating terabytes of weights.
- **Evidence-Tiered Role Classifier (`file_role.rs`):** Separates `Model`, `Draft`, `PleTable`, `Mmproj`, and `Adapter` using GGUF header/tensor evidence.
  - **Best part:** Keeps companion assets out of the main model grid.
- **Hugging Face Hub & Resumable Batch Downloads (`hf_api.rs`, `download_manager.rs`):** Role-tagged repo trees (`MAIN/DRAFT/SWAP/VISION/IMATRIX/EXTRA`), multi-shard atomic `.part` promotion, SHA-256 verification, and free-space preflight.
  - **Best part:** Crash-safe multi-shard downloads with clean verification.
- **Pure-Rust Xet CAS Delta Updater (`xet_client.rs`):** Native Xorb LZ4 + BG4-LZ4 decoder, commit-history prior-recipe discovery, and 0-byte dry-run reuse estimation directly against existing `.gguf` files.
  - **Best part:** Updates quantized GGUFs over the wire without maintaining a duplicate local chunk store.

### 6. Autopilot, Parameter Surface & Configuration Control
*(Status: Production Core)*

- **Goal-Driven `AUTOPILOT` vs. `ASSISTED` Cockpit:** `AUTOPILOT` offers 4 clear goals (`BALANCED | MAX CTX | MAX AGENTS | MAX PERFORMANCE`) + task chips; `ASSISTED` exposes `ESSENTIALS | FULL` tuning.
  - **Best part:** Lets newcomers launch cleanly while giving enthusiasts full manual control.
- **Live `--help` Discovery (`llama_catalog.rs`):** Probes `<binary> --help` on demand to expose 100% of engine flags with alias deduplication.
  - **Best part:** Zero lag when upstream `llama.cpp` adds new CLI flags.
- **3-Layer Config Architecture (`config/`):** Versioned factory templates (with automatic user backup on `templateVersion` bump), validated user overrides, and per-model launch bags.
  - **Best part:** Preserves user customizations across app updates.

### 7. Windows-Native Hardware Monitor, GPU Overclocking & OS Engineering
*(Status: Production Core)*

- **Dynamic `nvml.dll` Telemetry (`nvml_metrics.rs`):** Polls VRAM (`reserved` vs. `used`), clocks, power, temperature, throttle reasons, and rate-limits PCIe throughput to 1 GPU per tick.
  - **Best part:** Rich telemetry with negligible CPU/PCIe overhead.
- **NVML Overclocking & WDDM/TCC Switching (`nvml_oc.rs`, `gpu_control.rs`):** `SYNC / PER GPU` power limits, P0 core/memory clock offsets, and elevated `nvidia-smi -dm` WDDM/TCC hot-switching.
  - **Best part:** Built-in GPU tuning without leaving the console.
- **Demand-Driven PDH Disk I/O & Turbo Clock (`disk_io_pdh.rs`, `telemetry.rs`):** Locale-independent English PDH counters that auto-stop 5s after model boot finishes.
  - **Best part:** Zero background polling tax when idle.
- **AMD X3D L3-Domain Affinity Pinning (`cpu_topology.rs`):** Detects asymmetric V-Cache vs. compute CCDs via `GetLogicalProcessorInformationEx` and pins engine threads + OS process affinity (auto-disabled during host offload).
  - **Best part:** Automatic CCD pinning on dual-CCD X3D workstations.
- **Pure-Rust PE Import Walker (`engine_deps.rs`) & VEH/WER Crash Forensics (`crash_log.rs`):** Pre-flight DLL dependency checks and structured crash logs in `%TEMP%\blackwell-crash.log`.
  - **Best part:** Eliminates silent `0xC0000135` / `0xC0000409` mysteries.
- **Dual CUDA `12.9` + `13.4` Isolation (`foundry_toolchain.rs`):** Scrubs system CUDA paths, gates on driver major version (`576+` / `610+`), and stages app-local MSVC CRT DLLs.
  - **Best part:** 1-click A/B testing across CUDA generations with zero system conflicts.

### 8. Workspace UI, Industrial Themes & Blackwell Output Console (BOC)
*(Status: Production Core)*

- **Industrial Design System (`app-themes.ts`):** 3 themes (`MATRIX`, `SLATE`, `ARCTIC`) x 2 glass textures (`CLEAN`, `DOTTED`) x 4 bezel materials (`clean`, `sandblast`, `brush`, `diamond`), plus decoupled WebView2 zoom and text scale.
  - **Best part:** Crisp, readable instrument aesthetics at 1080p, 1440p, and 4K.
- **Blackwell Output Console (BOC):** Persistent 1-line footer ticker, 6 channels (`Engines | Utils | Foundry | Error | Scenarios | Debug`), inline dock or detachable floating window, and `ATTENTION` fault routing.
  - **Best part:** Every background action and engine event is observable without opening DevTools.
- **Guided Onboarding (`SetupGuideDisplay.tsx`, `LibraryEmptyState.tsx`):** 2-required + 1-advisory setup checklist with 1-click LM Studio link, inline runtime download, driver check, and a 731 MB starter model.
  - **Best part:** Gets a brand-new Windows user from zero to running inference in minutes.

### 9. Foundry — In-App Source Compiler
*(Status: Builder / Expert)*

- **1-Click Ninja Multi-Config Builds (`reactor_foundry/`):** Compiles `llama-server`, `llama-fit-params`, and `llama-bench` for `EDGE` (CUDA 13.4), `STABLE` (CUDA 12.9), or sequential `BOTH`, with `sccache` and SHA-256 configure cache fingerprinting.
  - **Best part:** Build upstream `llama.cpp` master or cherry-picked PRs in-app with 1-slot `Release.prev` rollback.
- **Upstream Changelogs & Patch Gate:** Displays release/commit changelogs and applies `foundry/patches/*.patch` deterministically before configure.
  - **Best part:** Keeps custom telemetry and parallel sampling intact across upstream updates.

### 10. Integrated Codex Harness & Local Windows Servicing Tools
*(Status: Active Hardening — see [docs/LAUNCH-ROADMAP.md](LAUNCH-ROADMAP.md))*

- **Embedded `codex-app-server` Workspace (`harness/`, `HarnessWorkspace.tsx`):** Multi-thread agent IDE with project grouping, thread fork/compact/archive, split-pane subagent tree, slash triage playbooks, and embedded `HarnessFusionStrip`.
  - **Best part:** Local coding and system-triage agent running directly against your local GPU fleet.
- **In-Process Axum Seat Router (`seat_router.rs`):** Bridges OpenAI `/v1/responses` and Codex `namespace` collaboration tools (`spawn_agent`) onto local `llama-server` `BRAIN`/`WORKER` pools with live SSE namespace re-injection and vision-seat image routing.
  - **Best part:** Makes Codex v2 multi-agent workflows work cleanly on local `llama-server` instances.
- **18 Local MCP Tools (`mcp_fs.rs`, `mcp_win.rs`, `mcp_net.rs`, `mcp_web.rs`):**
  - *Filesystem:* `read_file`, `grep_search`, `find_files` (pure Rust / bundled `rg.exe` with early-kill caps).
  - *Windows & Network (pure Rust/Win32):* `win_who_locks` (`rstrtmgr.dll`), `win_recycle`, `win_net_diag`, `win_pe_inspect` (hybrid), `win_events` (`wevtutil` + Rust deduplication), `win_reg_read`, `win_reg_snapshot`.
  - *Windows & Network (PowerShell 5.1 + CIM wrappers, slated for native Win32 Rust rewrites):* `win_hw_tree`, `win_services_ports`, `win_autoruns`, `win_disk_health`, `win_net_adapters`, `win_firewall_rules`.
  - *Web:* `web_search` (Brave API), `web_fetch`.
  - **Best part:** Collapses multi-step Windows diagnostics into compact, token-saving tool responses.

---

## Living Document Maintenance

When adding, graduating, or removing features in Blackwell OPS:
1. Update the relevant domain section above with the new capability, its **"Best part:"** highlight, and its accurate maturity status.
2. Move resolved hardening/bug items out of [docs/LAUNCH-ROADMAP.md](LAUNCH-ROADMAP.md) when they ship.
