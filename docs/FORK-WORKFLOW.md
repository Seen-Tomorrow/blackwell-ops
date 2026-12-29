# Blackwell EXP Tracking-Fork Workflow

`ggml-master` uses two source tracks configured in `foundry/patches/profiles.json`:

| Profile | Source repo & branch | Foundry clone dir | Vendor patches applied |
|---|---|---|---|
| `edge` / `stable` | `https://github.com/ggml-org/llama.cpp` (`master`) | `engines/ggml-master/llama.cpp` | `core` (13 product plumbing patches) |
| `exp` | Local fork `C:/Users/GHOST-TOWER/INFRA/llama.cpp-blackwell` (`blackwell-exp`) | `engines/ggml-master/llama.cpp-exp` | `none` (all features live as real git commits) |

`C:\Users\GHOST-TOWER\INFRA\llama.cpp-blackwell` has **no public `origin` remote attached** (only `upstream = https://github.com/ggml-org/llama.cpp.git` with `pushurl = DISABLED`) so EXP kernel work stays private locally until public release day.

---

## Daily EXP kernel development

1. Edit C++/CUDA directly inside `C:\Users\GHOST-TOWER\INFRA\llama.cpp-blackwell` on branch `blackwell-exp`.
2. Commit your change on `blackwell-exp` (keep one feature/fix per commit so `git blame` and `git revert` stay clean).
3. Run the `exp` build in Foundry — Stage 1 pulls your local `blackwell-exp` commit into `engines/ggml-master/llama.cpp-exp` at local disk speed (no remote push needed).

### When you change one of the 13 `core` patches
`edge`/`stable` still apply the 13 `core` patches onto `ggml-org/llama.cpp`. When you edit a shared product endpoint (`/events/sse`, `/vitals`, `memory-ledger`, `z-fit-print`, `virtual-reap`):
1. Update the `.patch` in `blackwell-ops/foundry/patches/` and verify with `npm run check:patches`.
2. Port the same change into `blackwell-exp` (either `git apply` the patch diff or commit the change directly).

---

## Periodic upstream merge train (every 2–4 weeks)

`edge` tracks daily upstream automatically. Keep `exp` frozen between trains and bump on your schedule:

```powershell
# 1. Inspect incoming upstream overlap BEFORE merging
npm run fork:train -- triage --fetch

# 2. Merge upstream/master into blackwell-exp (rerere is enabled)
cd C:\Users\GHOST-TOWER\INFRA\llama.cpp-blackwell
git checkout master && git merge --ff-only upstream/master
git checkout blackwell-exp
git merge upstream/master
```

3. Resolve any real conflicts directly in C++/CUDA. If upstream caught up to a disposable bridge feature (e.g. `fast-cpu-sampling`, `spec-*`, `dsv4-unified-kv`), benchmark `exp` vs `edge` with `scripts/bw-bench-suite.py` — if upstream is within ~5–10%, retire our bridge (`git revert <commit>` or resolve in favor of upstream).
4. Unfreeze `exp` in Foundry, run the `exp` build, verify greedy token parity + `bw-bench-suite.py` vs `edge`, then freeze `exp` on the new `blackwell-exp` commit.

Useful inspection commands (all read-only):

```powershell
npm run fork:train -- status      # branch, base commit, upstream lag, remote safety check
npm run fork:train -- features    # numbered ledger of all carried commits on blackwell-exp
npm run fork:train -- triage      # show which upstream commits touch our modified files
```

---

## Release-day flip (publishing EXP to `Seen-Tomorrow/llama.cpp`)

When ready to publish EXP so end-user Foundry installs can build `exp` directly:

```powershell
# 1. Attach public fork remote and push master + blackwell-exp
cd C:\Users\GHOST-TOWER\INFRA\llama.cpp-blackwell
git remote add origin https://github.com/Seen-Tomorrow/llama.cpp.git
git push origin master blackwell-exp
```

2. Edit **one line** in `foundry/patches/profiles.json` under `providers.ggml-master.sources.exp`:
   ```json
   "git_url": "https://github.com/Seen-Tomorrow/llama.cpp"
   ```
3. Rebuild / ship Blackwell OPS — Foundry's `ensure_git_origin_url` updates `engines/ggml-master/llama.cpp-exp`'s `origin` URL automatically on the next build.
