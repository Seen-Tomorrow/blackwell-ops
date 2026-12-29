#!/usr/bin/env node
/**
 * Tracking-fork maintainer helper for the Blackwell EXP llama.cpp branch.
 *
 * Commands:
 *   node scripts/fork-train.mjs status [--dir <path>]
 *   node scripts/fork-train.mjs features [--dir <path>]
 *   node scripts/fork-train.mjs triage [--fetch] [--dir <path>]
 *
 * Read-only except `--fetch` (runs `git fetch upstream`). Never merges or pushes.
 */
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

function parseArgs(argv) {
  let cmd = "status";
  let dir = null;
  let doFetch = false;
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "--fetch") doFetch = true;
    else if (a === "--dir" && i + 1 < argv.length) dir = argv[++i];
    else if (!a.startsWith("-")) cmd = a;
  }
  return { cmd, dir, doFetch };
}

function resolveForkDir(explicitDir) {
  if (explicitDir) return path.resolve(explicitDir);
  const profilesPath = path.join(repoRoot, "foundry", "patches", "profiles.json");
  if (existsSync(profilesPath)) {
    try {
      const m = JSON.parse(readFileSync(profilesPath, "utf8"));
      const src = m?.providers?.["ggml-master"]?.sources?.blackwell?.git_url;
      if (src && !src.includes("://") && !src.startsWith("git@") && existsSync(src)) {
        return path.resolve(src);
      }
    } catch {
      /* fall back */
    }
  }
  return path.resolve(repoRoot, "..", "llama.cpp-blackwell");
}

function git(cwd, args, allowFail = false) {
  try {
    return execFileSync("git", args, { cwd, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trim();
  } catch (e) {
    if (allowFail) return "";
    const msg = `${e.stdout ?? ""}${e.stderr ?? ""}`.trim() || e.message;
    throw new Error(`git ${args.join(" ")} failed: ${msg}`);
  }
}

function resolveUpstreamRef(cwd) {
  for (const ref of ["upstream/master", "master"]) {
    if (git(cwd, ["rev-parse", "--verify", "--quiet", ref], true)) return ref;
  }
  throw new Error("Neither upstream/master nor master exists in fork repo");
}

const { cmd, dir, doFetch } = parseArgs(process.argv.slice(2));
const forkDir = resolveForkDir(dir);

if (!existsSync(path.join(forkDir, ".git"))) {
  console.error(`[fork-train] Fork repository not found at: ${forkDir}`);
  console.error("  Pass --dir <path> or check foundry/patches/profiles.json");
  process.exit(1);
}

const branch = "blackwell-exp";
if (!git(forkDir, ["rev-parse", "--verify", "--quiet", branch], true)) {
  console.error(`[fork-train] Branch '${branch}' does not exist in ${forkDir}`);
  process.exit(1);
}

if (doFetch) {
  console.log(`[fork-train] Fetching upstream in ${forkDir}...`);
  execFileSync("git", ["fetch", "upstream", "master"], { cwd: forkDir, stdio: "inherit" });
}

const upstreamRef = resolveUpstreamRef(forkDir);
const mergeBase = git(forkDir, ["merge-base", upstreamRef, branch]);
const baseShort = mergeBase.slice(0, 9);
const expHead = git(forkDir, ["rev-parse", "--short", branch]);
const upstreamHead = git(forkDir, ["rev-parse", "--short", upstreamRef]);
const aheadUpstream = Number(git(forkDir, ["rev-list", "--count", `${mergeBase}..${upstreamRef}`]) || "0");
const carriedCount = Number(git(forkDir, ["rev-list", "--count", "--no-merges", `${upstreamRef}..${branch}`]) || "0");

if (cmd === "status") {
  const curBranch = git(forkDir, ["rev-parse", "--abbrev-ref", "HEAD"]);
  const dirty = git(forkDir, ["status", "--short"]);
  const remotes = git(forkDir, ["remote", "-v"]);
  const hasOrigin = remotes.split("\n").some((l) => l.startsWith("origin\t"));

  console.log(`[fork-train] Repo          : ${forkDir}`);
  console.log(`[fork-train] Checked out   : ${curBranch}${dirty ? " (DIRTY)" : " (clean)"}`);
  console.log(`[fork-train] ${branch} : ${expHead} (${carriedCount} non-merge feature commit(s) above ${upstreamRef})`);
  console.log(`[fork-train] Upstream base : ${baseShort} (current ${upstreamRef}: ${upstreamHead}, +${aheadUpstream} commit(s) ahead)`);
  console.log(`[fork-train] Public remote : ${hasOrigin ? "CONFIGURED (check `git remote -v`)" : "none (local-only / private)"}`);
  if (remotes) {
    for (const line of remotes.split("\n")) {
      console.log(`  ${line}`);
    }
  }
  process.exit(0);
}

if (cmd === "features") {
  const lines = git(forkDir, [
    "log",
    "--no-merges",
    "--reverse",
    "--format=%h\t%s",
    `${upstreamRef}..${branch}`,
  ]);
  const entries = lines ? lines.split("\n") : [];
  console.log(`[fork-train] ${entries.length} feature commit(s) on ${branch} (base ${baseShort}):\n`);
  entries.forEach((line, idx) => {
    const [sha, ...rest] = line.split("\t");
    const subj = rest.join("\t");
    const files = git(forkDir, ["diff-tree", "--no-commit-id", "--name-only", "-r", sha], true)
      .split("\n")
      .filter(Boolean);
    const label = files.length <= 3 ? files.join(", ") : `${files.slice(0, 3).join(", ")} (+${files.length - 3} more)`;
    console.log(`${String(idx + 1).padStart(2)}. ${sha}  ${subj}`);
    console.log(`    files: ${label}`);
  });
  process.exit(0);
}

if (cmd === "triage") {
  console.log(`[fork-train] Triage ${baseShort}..${upstreamRef} (+${aheadUpstream} upstream commit(s)) against ${branch}\n`);
  if (aheadUpstream === 0) {
    console.log("Already up to date with upstream. Nothing to merge.");
    process.exit(0);
  }

  // Map every upstream-existing file modified on blackwell-exp to the feature commits that touch it.
  const modifiedFiles = git(forkDir, ["diff", "--name-only", "--diff-filter=M", mergeBase, branch])
    .split("\n")
    .filter(Boolean);
  const modifiedSet = new Set(modifiedFiles);

  const fileOwners = new Map();
  const featureLines = git(forkDir, [
    "log",
    "--no-merges",
    "--reverse",
    "--format=%h\t%s",
    `${mergeBase}..${branch}`,
  ])
    .split("\n")
    .filter(Boolean);
  for (const line of featureLines) {
    const [sha, ...rest] = line.split("\t");
    const subj = rest.join("\t");
    const touched = git(forkDir, ["diff-tree", "--no-commit-id", "--name-only", "-r", sha], true)
      .split("\n")
      .filter(Boolean);
    for (const f of touched) {
      if (!modifiedSet.has(f)) continue;
      if (!fileOwners.has(f)) fileOwners.set(f, []);
      fileOwners.get(f).push(`${sha} ${subj}`);
    }
  }

  // Find upstream commits in mergeBase..upstreamRef touching any of our modified files.
  const raw = git(
    forkDir,
    [
      "log",
      "--no-merges",
      "--name-only",
      "--format=COMMIT\t%h\t%ad\t%s",
      "--date=short",
      `${mergeBase}..${upstreamRef}`,
      "--",
      ...modifiedFiles,
    ],
    true,
  );

  if (!raw) {
    console.log(`0 upstream commits touch any of our ${modifiedFiles.length} modified upstream file(s). Merge should be conflict-free.`);
    process.exit(0);
  }

  const hits = [];
  let cur = null;
  for (const line of raw.split("\n")) {
    if (line.startsWith("COMMIT\t")) {
      const [, sha, date, ...subj] = line.split("\t");
      cur = { sha, date, subject: subj.join("\t"), files: [] };
      hits.push(cur);
    } else if (cur && line.trim() && modifiedSet.has(line.trim())) {
      cur.files.push(line.trim());
    }
  }

  console.log(`${hits.length} upstream commit(s) overlap ${modifiedFiles.length} file(s) modified on ${branch}:\n`);
  for (const h of hits) {
    console.log(`  ${h.sha} (${h.date}) ${h.subject}`);
    for (const f of h.files) {
      const owners = fileOwners.get(f) ?? [];
      console.log(`    - ${f}  ← ${owners.length} feature(s): ${owners.map((o) => o.split(" ")[0]).join(", ")}`);
    }
  }
  console.log(`\nNext step when ready to merge:\n  cd "${forkDir}"\n  git checkout ${branch}\n  git merge ${upstreamRef}`);
  process.exit(0);
}

console.error(`Unknown command '${cmd}'. Expected: status | features | triage [--fetch]`);
process.exit(2);
