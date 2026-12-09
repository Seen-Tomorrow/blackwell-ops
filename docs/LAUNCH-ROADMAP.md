# Blackwell OPS — Launch Roadmap, Positioning & Hardening Backlog

> **Purpose:** Persistent engineering & product plan synthesized from a full code-only audit of the repository. Keeps positioning, open architectural decisions, and P0/P1/P2 checklists out of chat history and tracked in-repo.

---

## 1. Product Positioning & Late-2026 Competitive Matrix

| Dimension | LM Studio | Ollama | Jan / KoboldCpp | llama-swap / GPUStack | ExLlamaV3 / Custom CUDA Forks | **Blackwell OPS (Core)** |
|---|---|---|---|---|---|---|
| **Windows Native Zero-WSL** | Good (Electron) | Good (CLI/tray) | Good | Weak / Linux-first | Python / DIY | **Best-in-class** (Rust/Tauri, portable, ~80 MB idle) |
| **Multi-GPU Placement & Fit** | Manual toggles / even split | Auto-split / env vars | Basic `-sm` | Config-file / cluster | Manual | **Category-leading** (exact GGUF byte DP + `-ts` inversion + 2-pt measured VRAM) |
| **Concurrent Multi-Engine Fleet** | Limited | Manual multi-instance | Single-focus | Strong (proxy/cluster) | Manual | **Category-leading on desktop** (64 slots, port locks, Job Object, Dual Fusion) |
| **Frontier GGUF / MoE / Spec** | Lags upstream | Lags upstream | Moderate | Manual CLI | Non-GGUF / narrow | **Day-one** (Engram/PLE, DFlash2/DSpark/LiliCorr, MoE RAM/SSD overdrive, 100% `--help`) |
| **Live Telemetry + HW + OC** | Basic RAM/VRAM | None | Minimal | Cluster Prometheus | None | **Unmatched** (40 Hz SSE Fusion, NVML/PDH, OC + WDDM/TCC, Focus HUD) |
| **Verifiable Benchmarking** | Basic tok/s | Basic tok/s | Basic | None | CLI scripts | **Unmatched** (parallel wave isolation, tokenize calibration, 16:9 share cards) |
| **Single-GPU Raw Peak TPS** | Baseline `llama.cpp` | Baseline `llama.cpp` | Baseline | Engine-dependent | **Fastest** | **Fastest `llama.cpp`** (dual CUDA 12.9/13.4 + parallel sampling patch + native builds) |
| **Beginner Polish / Trust** | **Highest** (signed, slick) | **Highest** (trusted CLI) | Medium | Technical | Low | **Needs P0/P1 polish** (unsigned PEs, post-onboarding cliff, dev chrome leaks) |

### Target Audiences
1. **Multi-GPU & Big-RAM/SSD Windows Workstations** (2x–4x RTX 3090/4090/5090/RTX PRO Blackwell, Threadripper/9950X3D, OCuLink/eGPU laptops).
2. **Power Users Running Multi-Agent Local Stacks** (Codex, Claude Code, Cline, Roo Code, OpenCode, n8n needing Brain + Worker + Vision + Embedder simultaneously).
3. **Model Testers, Quantizers & Hardware Reviewers** (CUDA 12.9 vs. 13.4, Q4 vs. UD-XL, DFlash2 vs. MTP, parallel throughput verification, 16:9 benchmark cards).
4. **Regular GGUF Users on Windows** (secondary funnel via `AUTOPILOT` once default mode is flipped).

---

## 2. Public Claims Reality Check

| Over-Claim to Avoid | Verified Code Reality | Safe, Accurate Public Wording |
|---|---|---|
| "Single ~20 MB `APP.exe` revives itself from an empty folder" | `blackwell-ops.exe` is 20.4 MB, but `.7z` extraction requires external `bin/7z.exe` + `bin/7z.dll`, templates live in `runtime/*/config/`, and equal-version repair is disabled. | "~20 MB native Rust/WebView2 binary in a 100% portable, self-contained folder (zero registry, WSL, or global CUDA/Python installs) with on-demand runtime packs." |
| "Full Auto helps regular users out of the box" | Onboarding is clean, but `appDefaults.ts` drops new users into `cockpitMode: "assisted"` + `configView: "full"`, and exiting Autopilot skips `essentials`. | Once P1 flips defaults to `AUTOPILOT`: "Zero-config Autopilot for daily GGUF runs, with full manual override when you want it." |
| "All Windows MCP tools are zero-subprocess pure Rust" | Zero PowerShell calls remain (`harness-bridge/src/win32_native.rs` uses native Win32 APIs: `iphlpapi`, `cfgmgr32`, `advapi32`, `kernel32`, `wintrust`, `crypt32`, `shlwapi`, `shell32`); a few tools invoke fast native Windows CLIs (`rg`, `wevtutil`, `reg`, `schtasks`). | "Native Win32/Rust Windows diagnostic MCP tools with zero PowerShell overhead." |
| "Full XET protocol for all HF downloads" | Fresh downloads use standard HTTP `GET`; Xet CAS is used for delta updates of existing `.gguf` files. | "Resumable HF Hub batch downloads + pure-Rust Xet CAS delta updates for existing GGUF files." |
| "Multi-engine agnostic" | Deeply `llama.cpp`-specific (`ggml-master`, `llama-server.exe`, GGUF-only, 4 C++ patches). | "Built for `llama.cpp` / GGUF (and `llama.cpp` forks)." |
| "Includes remote PC servicing" | `OYM Link` has been spun out to standalone repo `../oym-link` and removed from Blackwell OPS. | Omit from Blackwell OPS public messaging; tracked separately in [docs/OYM-LINK-SPLIT.md](OYM-LINK-SPLIT.md). |

---

## 3. Open Strategic Discussion Items (Before Code Edits)

1. **Foundry Stays — Solving Toolchain Redistribution Legally (Strictly Portable, ~1 GB):**
   - *Design constraint:* Portability and strict isolation from the user's host environment are core product values (no scanning user drives, no 25 GB VS+CUDA install, deterministic behavior on every Windows box).
   - *Current risk:* `toolchain-build-v4.7z` publicly redistributes stripped Microsoft VS 2022/2026 Build Tools + Windows SDK `10.0.26100.0` + NVIDIA CUDA `nvcc`/headers on GitHub Releases, and `scripts/slim-foundry-toolchain.ps1:111` explicitly deletes CUDA `EULA.txt` and `LICENSE`.
   - *Compliant portable path (keeps ~1 GB isolated `<app_root>/toolchain/` with zero host-env pollution):*
     - **CUDA Runtime & Toolkit:** Fetch official NVIDIA redistributable `.zip`/`.nupkg` components directly from NVIDIA's official manifest (`developer.download.nvidia.com/compute/cuda/redist/redistrib_*.json`) straight into `<app_root>/toolchain/cuda/` (preserving `EULA.txt`/`LICENSE` and extracting only `cudart`/`cublas`/`cublasLt`/`nvcc`/headers — ~400 MB, 100% vendor-hosted).
     - **MSVC + Windows SDK:** Fetch official Microsoft VS/WinSDK component packages directly from Microsoft's official VS/NuGet CDN (using a deterministic `xwin` / `portable-msvc` style manifest downloader into `<app_root>/toolchain/vs/` + `kits/`), rather than re-hosting stripped Microsoft binaries on GitHub Releases.
2. **Integrated Codex Harness — UX & Windows Low-IL Constraint:**
   - *Windows Low-IL CWD constraint:* Upstream `codex-app-server`'s `workspace-write` sandbox stamps Windows Low Integrity Level (`Low`) onto the workspace CWD and does not lift it after session exit, leaving binaries unrunnable (`0x800700AA` / `os error 5`). Any hardening around `danger-full-access` must avoid reintroducing un-lifted Low-IL stamps on the CWD (e.g., use explicit path confinement + command/MCP policy or isolated scratch dirs, and restore Medium IL on cleanup if any sandbox ever touches IL).
   - *UX decision:* Keep `HARNESS` as a clean first-class tab without leaking `BRAIN`/`WORKER` set complexity into the default Model Catalog for non-harness users.
   - *Hardening:* Fix REL Admin MCP elevation, real workspace confinement, `/mcp` loopback auth, `keyring` for Brave API key, and Phase-2 rewrite of the 6 PowerShell 5.1 MCP tools into pure Win32 Rust.

---

## 4. P0 / P1 / P2 Pre-Launch Action Checklist

### P0 — Legal, Supply-Chain & Trust (Showstoppers)
- [x] Resolve Foundry/CUDA toolchain redistribution compliance & restore NVIDIA `EULA.txt`/`LICENSE` notices — **Implemented Vendor-Direct Portable Multi-Backend SDK (`<app_root>/sdk/`)**: provisions official NVIDIA redistrib + Microsoft VS/Win11SDK + CMake + Ninja directly from vendor CDNs with vendor licenses intact, supports `edge`/`stable`/`exp` profiles + Foundry `EXP` CUDA/MSVC version selector (`vendor_list_exp_versions`), and removes legacy `.7z` toolchain redistribution scripts (`src-tauri/src/vendor_toolchain/`, `foundry_toolchain.rs`, `FoundryBuildForm.tsx`, `FoundryToolchainPanel.tsx`).
- [x] Sign `channel.json` with offline minisign/Ed25519 key and verify signature in `src-tauri/src/github_releases.rs` / `release_channels.rs` — **Live & Active**: offline `channel-sign` Rust CLI + `scripts/channel-sign.ps1`, pinned primary key `7154fed88f8eebf1` in `src-tauri/channel-pubkeys.json`, Ed25519 verification of raw `channel.json` bytes against `channel.json.sig` (live + cached), `majestic.ps1` auto-sign on ship, and all 3 live GitHub channels (`app`, `full`, `engines`) signed & verified. *(Keep `scripts/majestic/.channel-signing.key` backed up offline.)*
- [ ] Set up Windows Authenticode code signing via SignPath Foundation — **Repo prep complete** (`README.md` SignPath Code Signing Policy, updated `docs/CODE-SIGNING.md`, manual `.github/workflows/signpath-release.yml`); awaiting SignPath Foundation approval & GitHub secrets.
- [x] Reconcile license headers cleanly (root GPLv3 vs. MIT on `gateway/` & `link/` once split) — **Executed**: OYM Link (`link/` + remote half of `gateway/` + scripts + `REMOTE` UI) spun out to `../oym-link`; local Codex harness bridge re-homed into GPL-3.0 `harness-bridge/` crate.

### P1 — First-Impression UX & Dev-Leak Cleanup
- [x] Flip default post-onboarding mode in `src/lib/appDefaults.ts` to `cockpitMode: "autopilot"` and exit-Autopilot target in `src/hooks/useLaunchMode.ts` to `configView: "essentials"`
- [x] Remove `"....In maintanace..."` stub (`ENGINE LOAD INVENTORY`), copy typos, and hardcoded `"9950X3D"` text in `src/components/RuntimeConfig.tsx`
- [x] Demote `MEMORY LOG` (hidden in Autopilot REL, keeping Assisted/DEV access), remove permanent `RECOVERY` header button (`Layout.tsx`), and clean `"NoBSproof"` tooltip jargon (`EngineLaunchDock.tsx`)
- [x] Consolidate software/runtime updates into one canonical flow — **Implemented**: shared `SoftwareUpdatesContext` (`src/context/SoftwareUpdatesContext.tsx`) driving Header `UPDATE` (triage + App & Engine badges + "What's new"), `DOWNLOADS → SOFTWARE` (single canonical install/update center for App + Engines + `<SdkComponentsPanel>` + transfers, with driver-floor guards), and `CONFIG → ENGINE` (runtime selection & `SOURCES` switching only, linking to `DOWNLOADS → SOFTWARE`). Added real end-to-end APP changelog (`CHANGELOG.md` + `majestic.ps1` / `DistributionDevPanel` editor + multi-version aggregation in `github_releases.rs`), and removed dead legacy commands (`check_app_update`, `AppUpdateInfo`, `get_pack_update_provider_ids`, `get_profile_labels`, `get_plugin_catalog`, `revert_binary_to_bundled`, `fetch_latest_release_tag`, `StartupUpdatesCache`).
- [x] Add 1-click "Connect External Client" API presets (Codex, Claude Code, Cline, Roo Code, OpenCode, Open WebUI, Continue) — **Implemented** (`src/lib/externalClientPresets.ts`, `src/components/ConnectClientPresets.tsx`, wired into `CatalogQuickStrip.tsx` and `StackView.tsx`).

### P1 — Integrated Codex Harness Hardening
- [x] Fix REL Admin MCP elevation mismatch (elevated `--mcp-serve` loopback sidecar spawned via `gsudo` when Admin mode is enabled)
- [x] Remove duplicate `mcp_net::tool_definitions()` registration in `harness-bridge/src/mcp_fs.rs`
- [x] Verify SHA-256 checksum on downloaded `codex-app-server` binary in `src-tauri/src/harness/install.rs` (`src-tauri/codex-pinned-sha256.txt`)
- [x] Move `braveApiKey` out of plaintext `localStorage` (`src/components/HarnessWorkspace.tsx`) into OS Credential Manager (`src-tauri/src/secrets.rs`)
- [x] Add per-session loopback bearer auth on Seat Router (`/v1/models`, `/v1/responses`, `/mcp`), elevated `--mcp-serve`, and DEV `mcp_dev`
- [x] Fix multi-byte UTF-8 chunk-boundary corruption in `harness-bridge/src/seat_router.rs`
- [x] Fix `win_hw_tree` `class_filter` skill mismatch (`install.rs`), `win_net_diag` card prefix mismatch (`HarnessTimeline.tsx`), schema-vs-code mismatches (`win_autoruns`, `win_net_adapters`, `win_firewall_rules`, `web_fetch` 2 MiB stream cap & SSRF guard), and reactive `endpoints` wiring into `deriveHarnessSeats` (`HarnessWorkspace.tsx`, `HarnessFusionStrip.tsx`)
- [x] Register `HarnessStatus` and `HarnessSeatTarget` in `src-tauri/src/ipc_contract.rs` and sync `src/lib/types.ts` / `src/lib/harnessClient.ts`
- [x] Harden Delete Guard bypasses (newline/`$(...)`/backtick chaining, expanded `default.rules`, `win_recycle` tamper check + UNC/protected roots, tool-scoped `turn_recycle_override`) and rewrite all 6 PowerShell 5.1 MCP tools (`win_net_adapters`, `win_firewall_rules`, `win_hw_tree`, `win_services_ports`, `win_pe_inspect` Authenticode, `win_autoruns`, `win_disk_health`) in native Win32 Rust (`harness-bridge/src/win32_native.rs`, zero `powershell.exe` calls remaining)
- [x] Clean up stale `src-tauri/src/external_agents.rs` dead code and `harness-bridge/src/mcp_web.rs` stale DuckDuckGo comments

### P2 — Core Code Bugs Backlog
- [x] `src/components/ModelHubSearch.tsx:527-540`: Fix double-loop Xet update calling `xet_update_model_file` per shard
- [x] `src-tauri/src/bench_archive.rs`: Divide aggregate multi-slot `gen_tps` by `parallel_requests` before `Suspect`/`Rejected` classification; fix cosmetic `wall_ms` log in `src-tauri/src/burst_bench.rs:318`
- [x] `src/services/vram/shared.ts` & `src/hooks/useLayerPlan.ts`: Deduplicate `kvBytesForQuant` and add `f8_e4m3` (`1.0`, currently falls back to `2.0`)
- [x] `src-tauri/src/templates.rs:14-39`: Fix `resolve_auto_value` raw `cache.get(model_path)` backslash lookup bug on Windows
- [x] `src-tauri/src/telemetry.rs`, `cpu_topology.rs`, `cpu_temp.rs`, `HwCpu.tsx`: Fixed `cores` via `System::physical_core_count()`, added `>64-LP` multi-processor-group + Intel hybrid `EfficiencyClass` P-core affinity in `cpu_topology.rs`, and added zero-spawn CPU temperature telemetry (HWiNFO / Core Temp / MSI Afterburner / AIDA64 shared memory + PDH ACPI thermal zones) to the HW Monitor CPU widget.
- [x] `src-tauri/src/disk_io_pdh.rs:44,71-76`: Fix PDH query handle leak on partial init and `counter_double` status check (`ERROR_SUCCESS` + `value.CStatus`)
- [x] `src/components/EngineConfigPanel.tsx:339-355`: Remove duplicate raw `listen("foundry-progress")` inside `useEffect`
- [x] `foundry/patches/ggml-master-memory-ledger.patch`: Scoped target/draft tags (`server_memory_ledger_set_scope` / `reset`) to prevent overwrite under external speculative drafts and lifted hardcoded `tensor_split[8]` to dynamic device count (`npm run check:patches` passing on `origin/master`).
- [x] `src-tauri/src/launch_memory_parse.rs:218,479`: Lift hardcoded `CUDA0..CUDA3` limit for 5+ GPU hosts
- [x] `src-tauri/src/xet_client.rs`, `downloads.rs`, `download_manager.rs`: Added Xorb HTTP retries (backoff), free-space preflight, shared `(priority, id)` scheduler integration across all Xet paths, prefix sub-term reuse + `.xet.ckpt.json` checkpoint resume, and manifest priority persistence.
- [x] `src-tauri/src/model_catalog.rs:173`, `file_role.rs:187`, `companions.rs`, `gguf_meta.rs`, `gguf_shape.rs`: Fixed case-sensitive `.gguf`, `imatrix`-as-`Mmproj` fallback, `.gguf_file` companion discovery, and unified canonical GGML type table (`gguf_meta::ggml_type_info`) covering `MXFP4` / `NVFP4` / `Q1_0` / `Q2_0` / `F8_E4M3`
- [x] `src-tauri/src/engine_deps.rs:238`: Include `msvc_runtime_dir()` in `missing_dependencies_for_profile`
- [x] `scripts/majestic/majestic.ps1:731-804`, `run-release-plan.ps1:209`, `distribution.rs`, `release-channels.json`: Removed dead `pi` check block and retired legacy GitHub `toolchain` channel / `pack:toolchain` / `ship:toolchain` (DEV-only `LOCAL_REL_DIR` already honors `BLACKWELL_LOCAL_REL_DIR`)
- [x] Deleted dead `src/hooks/useKeyboardNav.ts` (and unused `zone` plumbing in `useModelCatalog.ts` / `ModelCatalog.tsx`) and documented SSE-only Fusion (`SseBrain` + clean 404 stop on unpatched engines) in `docs/AGENTS-REFERENCE.md`

---

## 5. Distribution & Engineer-Friendly Growth Playbook

1. **16:9 Benchmark Cards as Organic Distribution:** Publish reproducible multi-GPU, MoE Overdrive, CUDA 12.9 vs. 13.4, and DFlash2/MTP data posts on `r/LocalLLaMA`, Level1Techs, and X using `fusionShareCapture` cards whenever major GGUFs drop.
2. **One Deep Technical Launch Post (Show HN / `r/LocalLLaMA`):** Lead with concrete engineering solved (exact GGUF DP layer splitting, measured 2-point VRAM calibration, 40 Hz SSE Fusion telemetry, pure-Rust Xet delta updates) + a 45-second silent demo GIF/video.
3. **Upstream & Community Credibility:** Upstream `parallel-sampling` and `/events/sse` to `ggml-org/llama.cpp` to cut rebase burden and earn contributor credibility; add `ik_llama.cpp` as a 2nd runtime profile in Horizon 2.
