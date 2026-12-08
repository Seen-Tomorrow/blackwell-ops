# OYM Link — Executed Spin-Out Record & Vector 2 B2B Architecture Skeleton

> **Status (2026-12-08):** **Spin-out executed.** `OYM Link` (`link/`, remote half of `gateway/`, 12 OYM/link scripts, historical `docs/remote-servicing/` archive, and a snapshot of the legacy `REMOTE` UI) has been extracted to standalone repository `../oym-link` and removed from **Blackwell OPS**.
>
> Blackwell OPS retains only the GPL-3.0 local **Codex Harness** (`harness-bridge/` — `seat_router`, `mcp_{fs,win,net,web}`, and DEV `mcp_dev`).

---

## 1. Completed Cut-Out Summary (Blackwell OPS)

- **Extracted to `../oym-link`:**
  - `gateway/` (remote relay half: `gateway.rs`, `devices.rs`, `invites.rs`, `protocol.rs`, `state.rs`, `bin/gateway.rs`, `bin/oym-invite.rs`)
  - Entire `link/` tree (`link/src/`, `link/core/`, `link/service/`, `link/app/`, `link/tests/`)
  - 12 OYM/link PowerShell scripts (`build-link`, `make-link-installer`, `make-oym-helper-nsis`, `install-oym-service`, `uninstall-oym-service`, `pack-link-update`, `ship-link`, `run-detached-link-build`, `remote-exec`, `remote-tunnel`, `cloudflare-zone-status`, `sign-dev`)
  - Reference snapshot of the former `REMOTE` control room UI (`RemotePage.tsx`, `RemoteTerminalOverlay.tsx`, `remote.ts`, `remote.css`, `gateway_cmds.rs`) in `../oym-link/reference/control-ui/`
  - Historical design notes restored from git (`2c07b5504^:docs/remote-servicing/`) in `../oym-link/docs/archive-remote-servicing/`
- **Retained in Blackwell OPS (re-homed to `harness-bridge/`, GPL-3.0):**
  - `harness-bridge/src/{seat_router.rs, mcp_fs.rs, mcp_win.rs, mcp_net.rs, mcp_web.rs, bin/mcp_dev.rs}`
- **Removed from Blackwell OPS:**
  - `REMOTE` tab & overlay (`RemotePage.tsx`, `RemoteTerminalOverlay.tsx`, `remote.ts`, `remote.css`, `@xterm/xterm`, `@xterm/addon-fit`)
  - `src-tauri/src/gateway_cmds.rs` and DEV `:7443` gateway / route-refresh startup hooks in `src-tauri/src/main.rs`
  - `link` release channel wiring across `src-tauri/release-channels.json`, `release_channels.rs`, `distribution.rs`, `DistributionDevPanel.tsx`, `majestic.ps1`, `run-release-plan.ps1`, `package.json`, and `test-release-channels.ps1`

### Clean Runtime Integration Contract (Zero Compile-Time Coupling)
Standalone `oym-gateway` / OYM Control connects to Blackwell OPS purely over standard local OpenAI-compatible HTTP endpoints (`http://127.0.0.1:<port>/v1/models`, `/v1/responses`, `/v1/chat/completions`). Blackwell OPS serves as the on-prem GPU inference appliance for OYM Link without sharing a single Rust crate.

---

## 2. Vector 2 B2B Target — Sovereign AI-Assisted Windows RMM (Skeleton)

*Full working roadmap lives in `../oym-link/docs/B2B-ARCHITECTURE-SKELETON.md`. Core shape:*

```text
Customer Windows Endpoint (Plane 1)    -->  WSS + E2E (Plane 2)  -->  MSP Control Plane (Plane 3)
- Signed native Rust SCM service           - Outbound-only relay      - Standalone operator UI
- OYM Link tray / OYM-Help SFX             - Noise/mTLS E2E inside    - Operator auth, RBAC, MFA
- Interactive end-user consent + banner      WSS (opaque to edge)     - Tenants + immutable audit log
- Pure-Rust Win32 MCP tool runner          - SQLite WAL state store   - Signed updates (Ed25519)
  (replaces legacy pi.exe --no-mcp)        - Bounded rate limits                |
                                                                                v
                                                                      Blackwell OPS (Plane 4)
                                                                      On-prem GPU inference over HTTP
```

### Key Architectural Shifts from Prototype to B2B
1. **Private-AI Differentiation:** Customer logs, registry snapshots, hardware/network state, and remediation commands route strictly to the MSP's local GPU workstation (Blackwell OPS), never to cloud LLM APIs.
2. **Zero EDR / MITRE Triggers:** Replace WinSW + hidden elevated PowerShell install/uninstall scripts with a native OV/EV Authenticode-signed Rust SCM binary; remove `explorer.exe` token duplication (`link_restart_normal`, MITRE T1134) and self-deleting PS1 uninstallers.
3. **Zero-Trust Security Baseline:** Mandatory interactive end-user consent + visible active-session indicator, application-layer E2E encryption over WSS, locked `%ProgramData%\OYM\Link` NTFS ACLs, DPAPI/LSA device secret storage, Ed25519-signed `channel.json`, SQLite WAL persistence (replacing 10s `devices.json` fsync), and clean NSIS uninstall.
4. **Native Servicing Agent:** Retire `pi.exe --no-mcp` + `write_pi_launch_bat` in favor of hardened pure-Rust Win32 diagnostic/servicing MCP tools with operator + end-user approval gates and authenticated file transfer.

### Phased Restart Plan (Post-Blackwell Launch)
- **Phase 0:** Root Cargo workspace + CI in `../oym-link`, dedicated GitHub repo & Ed25519-signed update channel, commercial/MIT licensing.
- **Phase 1:** OV/EV Authenticode signing, native SCM service installer/uninstaller, EDR cleanup, ACL/DPAPI hardening, end-user consent UI, SQLite state store.
- **Phase 2:** Standalone `control/` console (seeded from `reference/control-ui/`) talking to Blackwell OPS over HTTP; native Win32 MCP servicing runner; file transfer.
- **Phase 3:** Operator accounts, RBAC, MFA, E2E encryption over relay, tenant grouping, and tamper-evident audit logs.
