# Changelog

All notable user-facing changes to **Blackwell OPS** are documented here.
The release pipeline (`scripts/majestic/majestic.ps1`) publishes the matching version
section (or `## [Unreleased]` when promoting a release) directly into `channel.json`,
GitHub Releases, and the in-app **What's new** viewer.

## [Unreleased]

<!-- Add bullet points under ### Highlights / ### Fixes / ### Improvements for the next release. -->

## [1.1.48] - 2026-12-09

### Highlights
- **Connect External Client presets:** 1-click copyable API configs for Codex, Claude Code, Cline, Roo Code, OpenCode, Open WebUI, and Continue pointed at running engine slots (`Catalog` quick strip and `Stack` view).
- **HW Monitor CPU temperature:** Added zero-spawn CPU temperature telemetry (HWiNFO shared memory, Core Temp shared memory, and Windows ACPI thermal zones) to the CPU widget with thermal tone indicators.
- **Signed update channel manifests:** Added offline Ed25519 `channel.json` signing and client signature verification (live + cached) plus SignPath Foundation Authenticode signing workflow.
- **Vendor-Direct Portable SDK:** Provision CUDA runtimes and Foundry build tools directly from official NVIDIA and Microsoft endpoints into `<app_root>/sdk/` with vendor licenses preserved.

### Fixes
- **CPU topology & affinity:** Fixed Windows `>64-LP` multi-processor-group detection and added Intel hybrid `EfficiencyClass` P-core targeting so shared-L3 hybrid CPUs no longer pin onto E-cores.
- **Speculative memory ledger:** Scoped `ggml-master-memory-ledger.patch` tags for target vs. draft models and lifted the hardcoded `tensor_split[8]` device cap.
- **Xet & Download Manager resilience:** Added Xorb HTTP retries with backoff, free-space preflight, `.xet.ckpt.json` checkpoint resume, prefix sub-term reuse, shared queue priority scheduling, and manifest priority persistence.
- **Codex harness hardening:** Added per-session loopback bearer auth, OS Credential Manager storage for Brave API keys, SHA-256 verification of `codex-app-server`, and tightened delete guard rules.
