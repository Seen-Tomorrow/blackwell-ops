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

### 4. Upstream `llama.cpp` C++ Patches, Fusion Telemetry & Scientific Benchmarking
*(Status: Production Core)*

- **4 Applied Vendor C++ Patches (`foundry/patches/`):**
  1. `GET /memory` (`memory-endpoint.patch`) — exposes CUDA/WDDM device budgets as seen by `ggml`.
  2. Allocation Ledger (`memory-ledger.patch`) — `llama_set_memory_record_cb` instruments 8 buffer sites + post-`--fit` effective params.
  3. Parallel Multi-Slot Sampling (`parallel-sampling.patch`) — `server_sample_pool` runs concurrent CPU logit sampling when >= 2 slots generate together.
  4. Non-Blocking SSE Fan-Out (`telemetry-sse.patch`) — `/events/sse` broadcasts `state`, `prompt_progress`, 20 Hz `gen_progress`, and `request_end` with zero idle overhead and 1 MiB slow-consumer drop protection.
  - **Best part:** Real systems-level instrumentation inside `llama-server` without touching the hot decode loop when idle.
- **40 Hz Fusion Display & Focus HUD (`fusion/`, `FusionOverlay.tsx`):** One SSE brain per engine, Gen5 NVMe DMA booter animation, per-slot KV context bars, Dual Fusion (`SIDE`/`STACK`), and Focus HUD that physically resizes the native window into a compact desktop gauge.
  - **Best part:** Live multi-slot prefill, decode, and speculative acceptance without polling `/slots`.
- **Scientific In-Glass Benchmarking (`burst_bench.rs`, `bench_pp_burst.rs`, `bench_archive.rs`):** TG/PP/Both burst benchmarks with `ParallelWaveTracker` (isolating steady-state parallel decode from ramp and drain tail), `/tokenize`-calibrated Prose/Code/JSON prompts, immediate abortable TCP sockets, and SHA-256 comparability hashes.
  - **Best part:** Reproducible, no-BS parallel throughput numbers.
- **16:9 Shareable PNG Benchmark Cards (`fusionShareCapture.tsx`):** Generates 2x 1800x1012 ARCTIC/SLATE benchmark cards to clipboard or PNG with GPU swatches, driver/CUDA badges, and full launch chips.
  - **Best part:** Instant, verifiable benchmark sharing.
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
