# Blackwell Tracking-Fork Workflow

`ggml-master` uses two source tracks configured in `foundry/patches/profiles.json`:

| Profile | Source repo & branch | Foundry clone dir | Vendor patches applied |
|---|---|---|---|
| `blackwell` *(default, curated CUDA 13.4)* | Local fork `C:/Users/GHOST-TOWER/INFRA/llama.cpp-blackwell` (`blackwell-exp`) | `engines/ggml-master/llama.cpp-blackwell` | `none` (all features live as real git commits) |
| `vanilla` *(curated CUDA 13.4)* / `exp` *(latest CUDA 13.5+ DIY)* | `https://github.com/ggml-org/llama.cpp` (`master`) | `engines/ggml-master/llama.cpp` | `core` (13 product plumbing patches) |

`C:\Users\GHOST-TOWER\INFRA\llama.cpp-blackwell` has **no public `origin` remote attached** (only `upstream = https://github.com/ggml-org/llama.cpp.git` with `pushurl = DISABLED`) so kernel source stays private locally while `BLACKWELL` ships as prebuilt compiled binary packs via Distribution.

---

## Daily Blackwell kernel development

1. Edit C++/CUDA directly inside `C:\Users\GHOST-TOWER\INFRA\llama.cpp-blackwell` on branch `blackwell-exp`.
2. Commit your change on `blackwell-exp` (keep one feature/fix per commit so `git blame` and `git revert` stay clean).
3. Run the `blackwell` build in Foundry — Stage 1 pulls your local `blackwell-exp` commit into `engines/ggml-master/llama.cpp-blackwell` at local disk speed (no remote push needed).

### When you change one of the 13 `core` patches
`vanilla` and `exp` still apply the 13 `core` patches onto `ggml-org/llama.cpp`. When you edit a shared product endpoint (`/events/sse`, `/vitals`, `memory-ledger`, `z-fit-print`, `virtual-reap`):
1. Update the `.patch` in `blackwell-ops/foundry/patches/` and verify with `npm run check:patches`.
2. Port the same change into `blackwell-exp` (either `git apply` the patch diff or commit the change directly).

---

## Periodic upstream merge train (every 2–4 weeks)

`vanilla` tracks daily upstream automatically. Keep `blackwell` frozen between trains and bump on your schedule:

```powershell
# 1. Inspect incoming upstream overlap BEFORE merging
npm run fork:train -- triage --fetch

# 2. Merge upstream/master into blackwell-exp (rerere is enabled)
cd C:\Users\GHOST-TOWER\INFRA\llama.cpp-blackwell
git checkout master && git merge --ff-only upstream/master
git checkout blackwell-exp
git merge upstream/master
```

3. Resolve any real conflicts directly in C++/CUDA. If upstream caught up to a disposable bridge feature (e.g. `fast-cpu-sampling`, `spec-*`, `dsv4-unified-kv`), benchmark `blackwell` vs `vanilla` with `scripts/bw-bench-suite.py` — if upstream is within ~5–10%, retire our bridge (`git revert <commit>` or resolve in favor of upstream).
4. Unfreeze `blackwell` in Foundry, run the `blackwell` build, verify greedy token parity + `bw-bench-suite.py` vs `vanilla`, then freeze `blackwell` on the new `blackwell-exp` commit.

Useful inspection commands (all read-only):

```powershell
npm run fork:train -- status      # branch, base commit, upstream lag, remote safety check
npm run fork:train -- features    # numbered ledger of all carried commits on blackwell-exp
npm run fork:train -- triage      # show which upstream commits touch our modified files
```

---

## Optional public-source flip (`Seen-Tomorrow/llama.cpp`)

If/when you ever choose to make the kernel fork public so end-user Foundry installs can build `blackwell` from source:

```powershell
# 1. Attach public fork remote and push master + blackwell-exp
cd C:\Users\GHOST-TOWER\INFRA\llama.cpp-blackwell
git remote add origin https://github.com/Seen-Tomorrow/llama.cpp.git
git push origin master blackwell-exp
```

2. Edit **one line** in `foundry/patches/profiles.json` under `providers.ggml-master.sources.blackwell`:
   ```json
   "git_url": "https://github.com/Seen-Tomorrow/llama.cpp"
   ```
3. Rebuild / ship Blackwell OPS — Foundry's `ensure_git_origin_url` updates `engines/ggml-master/llama.cpp-blackwell`'s `origin` URL automatically on the next build.
