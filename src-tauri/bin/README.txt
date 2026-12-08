Sidecar binaries (bin/)
=======================

Place executables in this folder before dev or release builds.
Files are gitignored (*.exe, *.dll); MinGit at git/ is fully gitignored — copy or stage locally.

  gsudo.exe              — elevated UAC helper (https://github.com/gerardog/gsudo)
  rg.exe                 — ripgrep search binary for embedded Codex harness & blackwell-fs MCP (https://github.com/BurntSushi/ripgrep)
  7z.exe + 7z.dll        — 7-Zip console archiver for extracting engine/app packs (.7z) and vendor SDK archives (.zip/.vsix)
  git/                   — MinGit portable tree (cmd/git.exe + mingw64/ + usr/)

MinGit setup (one-time before dev or release build):
  .\scripts\stage-mingit.ps1
  → extracts to src-tauri/bin/git/

Portable CMake, Ninja, MSVC, WinSDK, and CUDA are NOT in bin/ — Blackwell Ops downloads them
directly from official vendor CDNs into {app_root}/sdk/ (e.g. sdk/host/cmake/bin/cmake.exe).

On first use, Blackwell Ops stages copies to {app_root}/bin/ next to the running
executable (see `stage_bin` / `stage_7z` / `stage_gsudo` / `stage_git`) so the app stays portable.

See THIRD_PARTY_NOTICES.md for attribution and licenses.