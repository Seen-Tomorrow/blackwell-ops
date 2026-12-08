# Blackwell Ops

**The native Windows operations console for local AI.**

Blackwell Ops turns a multi-GPU NVIDIA workstation (or single-GPU/eGPU laptop) into a zero-WSL, multi-engine GGUF inference mini-datacenter — with measured VRAM placement, real-time 40 Hz SSE and hardware telemetry, reproducible benchmarking, built-in source compilation, and an integrated local Codex agent harness.

Native Windows 10/11 x64. Built in Rust + Tauri v2. **No WSL, no Docker, no Electron.**

![Blackwell Ops operations view](docs/screenshots/readme-operations.png)

*Operations view on a 2x RTX PRO 6000 workstation: model library, measured VRAM fit, 26 parallel slots, live generation telemetry, and hardware monitor in one window.*

**Windows 10/11 x64 · NVIDIA CUDA (12.9 & 13.4) · GPL-3.0**

*Independent project; not affiliated with NVIDIA.*

**[Download the latest release ->](https://github.com/Seen-Tomorrow/blackwell-ops/releases/latest)**

---

## Think of It As

**MSI Afterburner + HWiNFO + Portainer for local NVIDIA inference on Windows.**

Chat apps hide VRAM math, prefill vs. decode bottlenecks, and multi-GPU splits. Linux serving stacks require WSL2. Blackwell Ops makes the three operational decisions visible in one ~20 MB native binary (~80 MB idle RAM, zero GPU idle tax):

| Fit | Launch | Watch |
|---|---|---|
| Exact multi-shard GGUF layer-byte scanning, $O(D \times L^2)$ heterogeneous DP splitting, 2-point auto-calibration, and 2D bilinear `(ctx, ubatch)` VRAM prediction. | Up to **64 concurrent `llama-server` engines** with `KILL_ON_JOB_CLOSE` Job Objects, PID-only port locks, Autopilot goals, or 100% `--help` parameter control. | 40 Hz SSE **Fusion Display**, Focus HUD, NVML/PDH hardware monitor + GPU overclocking, and verifiable TG/PP benchmarks with 16:9 share cards. |

---

## Core Capabilities

- **Multi-GPU Placement & Measured VRAM:** Exact per-layer byte scanning (`layer_plan`), heterogeneous min-max DP splitting with `-ts` inversion, dual-sampled NVML residual calibration, and NVRAM forensic snapshots (`--nvram-diff`).
- **64-Slot Fleet & Windows Process Hygiene:** Private Win32 Job Objects, lock-verified orphan reclamation, pure-Rust PE import-table DLL diagnostics (`0xC0000135`), VEH/WER crash forensics, and dual CUDA `12.9` / `13.4` runtime isolation.
- **Frontier GGUF, MoE & Speculative Decoding:** In-process GGUF v2/v3 parser, MoE RAM Overdrive (`--cpu-moe`) & `--no-host` SSD-paged mode, DeepSeek Engram / Qwen PLE (`--ple`) & physics-verified `mmproj` cross-disk pairing, plus `ngram-mod`, `MTP`, and `DFlash` / `DFlash2` / `DSpark` / `LiliCorr`.
- **40 Hz Fusion Telemetry & Scientific Benchmarking:** Custom `llama.cpp` C++ patches (`GET /memory`, allocation ledger, parallel multi-slot CPU sampling, `/events/sse` fan-out), `ParallelWaveTracker` burst benchmarks, `/tokenize`-calibrated prompts, and 2x 1800x1012 16:9 PNG share cards.
- **Model Hub & Pure-Rust Xet Delta Updates:** Multi-path catalog (with 1-click LM Studio linking), resumable SHA-256-verified Hugging Face batch downloads, and a native Rust Xet CAS delta updater (`xet_client`) with 0-byte reuse estimation.
- **Foundry In-App Compiler:** 1-click Ninja Multi-Config `llama.cpp` builds (`EDGE` CUDA 13.4 / `STABLE` CUDA 12.9) with PR cherry-picking, `sccache`, and 1-slot `Release.prev` rollback.
- **Integrated Local Codex Harness:** Embedded `codex-app-server` workspace with an in-process `/v1/responses` Seat Router (`BRAIN`/`WORKER`), vision-seat routing, and 18 local Windows/FS/Net/Web MCP tools *(actively hardening)*.

See **[docs/FEATURES.md](docs/FEATURES.md)** for the full feature catalog and **[docs/LAUNCH-ROADMAP.md](docs/LAUNCH-ROADMAP.md)** for the pre-launch roadmap.

---

## Who It Is For

- **Multi-GPU & big-RAM/SSD Windows workstation builders** running 2+ NVIDIA cards, Threadripper/X3D rigs, or OCuLink/eGPU laptops.
- **Power users running local multi-agent stacks** (Codex, Claude Code, Cline, Roo Code, OpenCode, n8n) who need Brain + Worker + Vision + Embedder coexisting cleanly.
- **Model testers, quantizers & hardware reviewers** comparing CUDA 12.9 vs. 13.4, quants, and speculative decoding with reproducible 16:9 benchmark cards.
- **Single-GPU Windows users** who want a fast, portable, zero-WSL GGUF runner with Autopilot presets.

## Current Scope & Limitations

- **Platform:** Windows 10/11 x64 with NVIDIA CUDA (`12.9` / `13.4`). AMD/Intel/Apple GPUs are not supported.
- **Engine Focus:** Built around `llama.cpp` / GGUF (and `llama.cpp` forks).
- **Preview Status:** Binaries are currently unsigned; the integrated Codex harness is undergoing security and native-Win32 hardening.

---

## Quick Start

1. Download and run the latest Windows installer (or extract the portable folder) from **[Releases](https://github.com/Seen-Tomorrow/blackwell-ops/releases/latest)**.
2. Complete the guided setup: link your GGUF folder (or 1-click link LM Studio) and pull the portable CUDA runtime pack.
3. Pick a model, choose **Autopilot** (or **Assisted** for full manual control), and click **Launch Engine**.
4. Point any OpenAI-compatible client or agent at the engine's `http://127.0.0.1:<port>/v1` endpoint.

---

## Code Signing Policy

- **Windows Authenticode:** Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/) *(onboarding in progress — see [docs/CODE-SIGNING.md](docs/CODE-SIGNING.md))*.
- **Release Manifest Integrity:** Update manifests (`channel.json`) support detached offline Ed25519 signatures (`channel.json.sig`) verified in-app against pinned public keys in `src-tauri/channel-pubkeys.json`.
- **Team & Review Roles:** Committers, reviewers, and release approvers are the repository maintainers of `Seen-Tomorrow/blackwell-ops`. Release signing is restricted to CI builds from protected repository revisions.
- **Privacy:** Blackwell Ops runs 100% locally with **zero analytics or user telemetry**. Network calls occur only on explicit user actions (model downloads from Hugging Face, vendor SDK downloads from NVIDIA/Microsoft/Kitware/Ninja, optional web search via user-supplied Brave API key, or update checks against GitHub Releases).

---

## Links

- **Full Feature Catalog:** [docs/FEATURES.md](docs/FEATURES.md)
- **Pre-Launch Roadmap:** [docs/LAUNCH-ROADMAP.md](docs/LAUNCH-ROADMAP.md)
- **Releases:** https://github.com/Seen-Tomorrow/blackwell-ops/releases
- **Issues:** https://github.com/Seen-Tomorrow/blackwell-ops/issues
- **Third-Party Notices:** [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)
- **License:** GPL-3.0 ([LICENSE](LICENSE))
