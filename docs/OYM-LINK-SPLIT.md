# OYM Link — Separated Feature Inventory, Extraction Boundary & B2B Spin-Out Blueprint

> **Decision:** **OYM Link** (`link/` + remote half of `gateway/`) is separated out of **Blackwell OPS** and will spin out into its own standalone repository and B2B Windows RMM / AI-assisted remote servicing product. Blackwell OPS remains focused on local inference + integrated Codex harness.

---

## 1. OYM Link Feature Inventory (Current Code Reality)

### What Exists Today
- **Outbound-Only WSS Relay (`gateway/src/gateway.rs`):** Host-side Axum WebSocket relay (`127.0.0.1:7443`) exposed via Cloudflare Tunnel (`cloudflared`), requiring zero inbound firewall ports on client or host.
- **Pairing & Single-Use Invites (`gateway/src/devices.rs`, `invites.rs`, `link/core/src/pairing.rs`):** 8-character 5-minute pairing codes and time-bounded single-use invites (`oym_inv_*`), using 256-bit `OsRng` tokens stored as SHA-256 hashes with constant-time comparison and Windows Credential Manager (`OYMLink`) storage.
- **Dual-Persona Companion Tray App (`link/app/`):**
  - `OYM Link.exe`: Tray flyout + secondary terminal window supporting Portable, Elevated, and Integrated (`OymLink` Windows Service) modes, network kill switch, Local Assistant (`--local`) mode, and GitHub release self-updates.
  - `OYM-Help.exe`: One-click NSIS support SFX (`make-oym-helper-nsis.ps1`) with embedded `oym-invite.json` that auto-redeems on launch and renders a simplified disconnect/reconnect screen.
- **`OymLink` Windows Service (`link/service/`):** WinSW v2.12.0 + Rust supervisor running as `LocalSystem` with `KILL_ON_JOB_CLOSE` Job Object, Session 0 orphan reaping, `network-off` kill switch, and `service-status.json` aggregation.
- **Remote ConPTY Maintenance Terminal (`link/src/main.rs`):** Spawns `pi.exe` (v1.4.0) inside ConPTY, tunneling `/v1/chat/completions` calls back to the host's local `llama-server` slots, with host-side JSONL session transcripts.

### What Does NOT Exist Yet (Do Not Claim)
- No file transfer UI (`link/app/src/App.tsx:948-951` is a `"coming soon"` stub).
- No interactive end-user session consent dialog (`SessionOpen` spawns `pi.exe --no-approve` immediately).
- No remote Windows MCP tools (`pi.exe` runs with `--no-mcp`; the 18 MCP tools live only on Blackwell OPS's local `seat_router`).
- No operator accounts, RBAC, MFA, screen sharing, or E2E encryption beyond Cloudflare's edge TLS.

---

## 2. Exact Cut-Out Boundary (Removing OYM Link from Blackwell OPS)

### Crate Untangling (`gateway/` Split)
`oym-gateway` currently mixes two unrelated subsystems:
- **Keep in Blackwell OPS** (move to an internal crate, e.g. `harness-bridge/`, or module under `src-tauri/`):
  - `gateway/src/seat_router.rs`
  - `gateway/src/mcp_fs.rs`, `mcp_win.rs`, `mcp_net.rs`, `mcp_web.rs`
  - `gateway/src/bin/mcp_dev.rs`
- **Move to standalone OYM Link repo:**
  - `gateway/src/{gateway.rs, devices.rs, invites.rs, protocol.rs, state.rs, bin/gateway.rs, bin/oym-invite.rs}`
  - Entire `link/` tree (`link/src/`, `link/core/`, `link/service/`, `link/app/`, `link/tests/`)

### Files to Remove/Edit in Blackwell OPS When Executing the Cut
- **Rust (`src-tauri/`):** Remove `oym-gateway` dependency from `src-tauri/Cargo.toml`, delete `src-tauri/src/gateway_cmds.rs`, and remove DEV gateway initialization/polling + `remote_*` handlers in `src-tauri/src/main.rs`.
- **Frontend (`src/`):** Delete `src/lib/remote.ts`, `src/components/RemotePage.tsx`, `src/components/RemoteTerminalOverlay.tsx`, `src/styles/remote.css`; remove `remote` nav routes/imports from `src/lib/appNav.ts`, `src/components/HeaderNav.tsx`, `src/App.tsx`, and `src/index.css`.
- **Release & Scripts:** Remove `link` channel from `src-tauri/release-channels.json`; remove `majestic:pack:link`, `majestic:ship:link`, and `remote:tunnel` from `package.json`; move `scripts/{build-link,make-link-installer,make-oym-helper-nsis,install-oym-service,uninstall-oym-service,pack-link-update,ship-link,run-detached-link-build,remote-exec,remote-tunnel,cloudflare-zone-status,sign-dev}.ps1` to the OYM Link repo.

### Clean Runtime Integration Contract (Zero Compile-Time Coupling)
Standalone `oym-gateway` connects to Blackwell OPS purely over standard local OpenAI-compatible HTTP endpoints (`http://127.0.0.1:<port>/v1/models`, `/v1/chat/completions`, `/v1/responses`). Blackwell OPS serves as the on-prem GPU inference appliance for OYM Link without sharing a single Rust crate.

---

## 3. B2B MSP Productization & Security Hardening Checklist

- [ ] **Commercial & License Separation:** Host OYM Link in its own repo with clean MIT/commercial licensing, separated from Blackwell OPS's GPL-3.0 license.
- [ ] **OV/EV Authenticode Code Signing:** Mandatory for all `OYM Link` / `OYM-Help` / `OymLink` binaries and installers (resolves SmartScreen and Bitdefender ATC false-positive kills).
- [ ] **Eliminate EDR / MITRE ATT&CK Triggers:**
  - [ ] Remove `explorer.exe` token duplication (`link_restart_normal`, MITRE T1134)
  - [ ] Replace hidden elevated PowerShell service installation (`install-oym-service.ps1`) with native signed SCM APIs
  - [ ] Eliminate self-deleting hidden PowerShell uninstallers
- [ ] **Security & Enterprise Architecture:**
  - [ ] Add operator accounts, RBAC, and MFA
  - [ ] Add mandatory interactive end-user session consent prompt + visible active-session indicator
  - [ ] Add E2E/mTLS encryption so relay/Cloudflare edge cannot inspect PTY/LLM traffic
  - [ ] Lock ACLs on `%ProgramData%\OYM\Link\service` (fix `LocalSystem` LPE) and store machine device token via DPAPI/LSA secret instead of plaintext `device.token`
  - [ ] Sign update manifests (Ed25519/Authenticode) instead of relying on unsigned `channel.json`
  - [ ] Fix batch metacharacter injection in `write_pi_launch_bat`, global pairing rate-limit DoS, and 10s `devices.json` fsync thrash
  - [ ] Fix NSIS `Uninstall` section so it cleanly stops/deletes the `OymLink` service, `%ProgramData%\OYM\Link`, and Credential Manager entries
- [ ] **Agent & CI Unification:** Replace `pi.exe --no-mcp` with hardened native-Win32 Windows servicing MCP tools and add full CI build/test coverage.
