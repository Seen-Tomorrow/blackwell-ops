import { execFileSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { TextDecoder } from "node:util";
import { describe, expect, it } from "vitest";

/**
 * Repo-wide invariants — relationships that must hold no matter how the product
 * changes, so none of them need editing when UI text, themes, or layout move.
 *
 * These live in the frontend suite on purpose: `npm test` runs in ~3 s and is the
 * first thing `majestic ship` gates on, so a violation blocks a release without
 * anyone having to remember to run a separate lint.
 */

const TEXT_EXTENSIONS = new Set([
  ".ts", ".tsx", ".js", ".mjs", ".cjs", ".rs", ".css", ".md", ".json",
  ".ps1", ".nsi", ".nsh", ".yml", ".yaml", ".toml", ".html", ".txt", ".py",
  ".bat", ".cmd", ".lock",
]);

/**
 * UTF-8 bytes decoded as CP1252. Each entry is what a real character turns into:
 * U+00E2 U+20AC is an em/en dash or smart quote, U+00C3 U+00A9 is é, U+00C2 U+00B0
 * is a degree sign.
 *
 * Named by codepoint, never shown literally: **this file is itself scanned**, so
 * writing an example signature in a comment here fails the very test that forbids
 * it — which is exactly what happened, silently reddening `npm run check` and
 * therefore the `majestic ship` gate. Keep the prose in escape form.
 *
 * An explicit list rather than a broad class so the test cannot fire on legitimate
 * accented text.
 */
const MOJIBAKE_SIGNATURES = [
  "\u00E2\u20AC", // U+00E2 U+20AC — em/en dash, single and double quotes, bullet, ellipsis, arrow
  "\u00E2\u0080", // U+00E2 U+0080 — remaining CP1252 continuations of the same family
  "\u00C3\u00A9", "\u00C3\u00A8", "\u00C3\u00A4", "\u00C3\u00B6", "\u00C3\u00BC", // é è ä ö ü
  "\u00C3\u00A1", "\u00C3\u00B3", "\u00C3\u00BA", // á ó ú
  "\u00C2\u00A0", "\u00C2\u00B0", "\u00C2\u00A9", // nbsp, degree, copyright
];

/**
 * `releaseNotes.tsx` holds these sequences deliberately: it is the runtime
 * sanitizer that repairs mojibake arriving in GitHub release notes. Excluding the
 * fix from the test that forbids the bug is the whole point.
 */
const MOJIBAKE_ALLOWLIST = new Set(["src/lib/releaseNotes.tsx"]);

function trackedTextFiles(): string[] {
  const listing = execFileSync("git", ["ls-files", "-z"], { encoding: "buffer" });
  return listing
    .toString("utf8")
    .split("\0")
    .filter((path) => path.length > 0)
    .filter((path) => TEXT_EXTENSIONS.has(`.${path.slice(path.lastIndexOf(".") + 1).toLowerCase()}`));
}

describe("repo invariants", () => {
  it("every tracked text file is valid UTF-8 with no CP1252 mojibake", () => {
    const strict = new TextDecoder("utf-8", { fatal: true });
    const forgiving = new TextDecoder("utf-8");
    const undecodable: string[] = [];
    const corrupted: string[] = [];

    for (const path of trackedTextFiles()) {
      // Tracked in the index but deleted in the working tree is a valid
      // pre-commit state (e.g. removing a retired CSS entry point).
      if (!existsSync(path)) continue;
      if (MOJIBAKE_ALLOWLIST.has(path.replace(/\\/g, "/"))) continue;
      const bytes = readFileSync(path);
      let text: string;
      try {
        text = strict.decode(bytes);
      } catch {
        undecodable.push(path);
        text = forgiving.decode(bytes);
      }
      const signature = MOJIBAKE_SIGNATURES.find((s) => text.includes(s));
      if (signature) corrupted.push(`${path} (contains ${JSON.stringify(signature)})`);
    }

    expect(undecodable, `not valid UTF-8:\n${undecodable.join("\n")}`).toEqual([]);
    expect(corrupted, `CP1252 mojibake:\n${corrupted.join("\n")}`).toEqual([]);
  });

  /**
   * `Instant::now() - Duration` panics with "overflow when subtracting duration
   * from instant" whenever uptime is shorter than the subtracted window. REL is
   * built with `panic = "abort"`, so that panic is an instant process death —
   * documented in AGENTS.md as the blink-close-after-reboot (`0xC0000409`) bug.
   * Only `saturating_sub` / `checked_sub` are safe.
   *
   * Everything from a `#[cfg(test)]` marker to end of file is skipped: fixtures
   * legitimately backdate an Instant, and a panic there fails a test rather than
   * a user's app.
   */
  it("no Rust code subtracts from an Instant without saturating or checked math", () => {
    const unsafe = /Instant::now\(\)\s*-|\bnow\s*-\s*Duration::/;
    const violations: string[] = [];

    for (const path of trackedTextFiles()) {
      if (!existsSync(path)) continue;
      if (!path.endsWith(".rs") || !path.startsWith("src-tauri")) continue;
      const lines: string[] = readFileSync(path, "utf8").split(/\r?\n/);
      for (let i = 0; i < lines.length; i += 1) {
        if (lines[i].includes("#[cfg(test)]")) break;
        const line = lines[i];
        if (line.trimStart().startsWith("//")) continue;
        if (unsafe.test(line) && !/saturating_sub|checked_sub/.test(line)) {
          violations.push(`${path}:${i + 1}: ${line.trim()}`);
        }
      }
    }

    expect(violations, `bare Instant subtraction:\n${violations.join("\n")}`).toEqual([]);
  });
  /**
   * The app promises an isolated environment: Foundry builds use only
   * <app_root>/toolchain/, never a Visual Studio / CUDA / CMake install on the
   * user's machine. A bare program name (Command::new("cmake")) is resolved
   * through PATH, which reintroduces that dependency silently — and it only fails
   * on a machine that does NOT have the tool, never on a dev box that does.
   *
   * Packaging scripts legitimately use system tools; this scans shipped Rust only.
   */
  it("no shipped Rust runs a Foundry build tool by bare name", () => {
    const pattern = new RegExp(
      'Command::new\\(\\s*"(?:cmake|ninja|nvcc|cl|vswhere|msbuild)(?:\\.exe)?"\\s*\\)',
      "i",
    );
    const violations: string[] = [];

    for (const path of trackedTextFiles()) {
      if (!existsSync(path)) continue;
      if (!path.endsWith(".rs") || !path.startsWith("src-tauri")) continue;
      const lines = readFileSync(path, "utf8").split(/\r?\n/);
      for (let i = 0; i < lines.length; i += 1) {
        const line = lines[i];
        if (line.trimStart().startsWith("//")) continue;
        if (pattern.test(line)) violations.push(path + ":" + (i + 1) + ": " + line.trim());
      }
    }

    expect(violations, "Foundry build tool resolved via PATH:\n" + violations.join("\n")).toEqual(
      [],
    );
  });
  /**
   * .gitignore keeps generated and shipped-artifact trees out of the repo and out of
   * searches: target/, dist/, node_modules/, src-tauri/gen/, the multi-GB toolchain
   * and engine binaries. That is all correct.
   *
   * The one dangerous mistake is a rule broad enough to swallow real SOURCE — the
   * file then never reaches a clone, and only a build that imports it would notice.
   * Ignored markers and Python caches under scripts/ (a .majestic-enabled file, a
   * .pyc) are legitimate, so this only counts source extensions: a broad rule like
   * \`src/**\` or \`*.json\` that hides .ts/.tsx/.rs/.css still trips it.
   */
  it("no source file is hidden by .gitignore", () => {
    const listing = execFileSync(
      "git",
      ["ls-files", "--others", "--ignored", "--exclude-standard", "--", "src/", "scripts/", "src-tauri/src/"],
      { encoding: "utf8" },
    );
    const sourceExt = /\.(ts|tsx|js|mjs|rs|css|py|ps1|nsi|nsh)$/;
    const hidden = listing
      .split(/\r?\n/)
      .map((p) => p.trim())
      .filter((p) => p.length > 0 && sourceExt.test(p));

    expect(hidden, "gitignored source paths:\n" + hidden.join("\n")).toEqual([]);
  });
});
