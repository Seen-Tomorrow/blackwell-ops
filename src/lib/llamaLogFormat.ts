/**
 * Pure single-pass llama.cpp log tokenizer and search-highlight overlay.
 *
 * Designed for high-throughput multi-engine log rendering:
 * - Zero external dependencies, strictly O(n) precompiled regexes.
 * - Lossless invariant: `tokens.map((t) => t.text).join("") === line`.
 * - Long-line guard (> 1024 body chars) keeps tokenizer dumps cheap.
 */

export type LogLineSeverity = "normal" | "warn" | "error";

export type LogTokenKind =
  | "plain"
  | "ts"
  | "lvl-info"
  | "lvl-warn"
  | "lvl-error"
  | "cat-srv"
  | "cat-slot"
  | "cat-timing"
  | "cat-sched"
  | "cat-spec"
  | "cat-loader"
  | "punct"
  | "key"
  | "val"
  | "val-mem"
  | "val-speed"
  | "val-time"
  | "val-path";

export interface LogToken {
  kind: LogTokenKind;
  text: string;
}

export interface ParsedLogLine {
  severity: LogLineSeverity;
  isTiming: boolean;
  tokens: LogToken[];
}

export interface HighlightedSegment {
  kind: LogTokenKind;
  text: string;
  isHit: boolean;
}

const NON_SGR_RE = [
  /\x1b\].*?\x07/g,
  /\x1b\[[?0-9;]*[A-HJ-Kf]/g,
  /\x1b\[\?[0-9;]*[hl]/g,
];

const ALL_ANSI_RE = [
  ...NON_SGR_RE,
  /\x1b\[[0-9;]*m/g,
];

/** Strip OSC, cursor movement, and DEC private-mode sequences while keeping SGR colors. */
export function stripNonSgr(text: string): string {
  if (!text.includes("\x1b")) return text;
  let result = text;
  for (const re of NON_SGR_RE) {
    result = result.replace(re, "");
  }
  return result;
}

/** Strip all ANSI control and SGR color sequences. */
export function stripAllAnsi(text: string): string {
  if (!text.includes("\x1b")) return text;
  let result = text;
  for (const re of ALL_ANSI_RE) {
    result = result.replace(re, "");
  }
  return result;
}

const MAX_RICH_BODY_CHARS = 1024;

const LLAMA_TS_LEVEL_RE = /^(\d+(?:\.\d+){2,3})([ \t]+)([IWED])(?=[ \t]|$)/;
const BRACKET_TS_RE = /^(\[\d{2}:\d{2}:\d{2}(?:\.\d+)?\])([ \t]+)/;
const LEADING_WS_RE = /^[ \t]+/;

const TWO_PART_CAT_RE = /^(srv|slot|spec|cmn)([ \t]+)([A-Za-z_][\w ()-]{0,36}?)(:)(?=[ \t]|$)/;
const SINGLE_CAT_RE = /^(Device[ \t]+\d+|operator[ \t]*\(\)|[A-Za-z_][\w-]{1,54})(:)(?=[ \t]|$)/;
const BRACKET_CAT_RE = /^(\[[A-Za-z0-9_-]{2,32}\])(?=[ \t]|$)/;
const SEVERITY_ERROR_START_RE = /^(?:fatal|error|CUDA error)\b/i;

const SLOT_SUBPREFIX_RE =
  /^([ \t]*)(id)([ \t]+)(-?\d+)([ \t]*)(\|)([ \t]*)(task)([ \t]+)(-?\d+)([ \t]*)(\|)/;

// Non-backtracking single-pass body scanner:
// 1. Single-quoted path/token (never preceded by a word char, so contractions stay plain)
// 2. Hex mask (0xffff0000)
// 3. Unified numeric + optional unit (group 1=num, 2=ws, 3=unit, 4=ws, 5="tokens")
// 4. Device tag (CUDA0, CUDA_Host, ROCm0, Vulkan0, Metal, CPU)
// 5. Spaced key = (groups 6=key, 7=ws, 8="=")
// 6. Tight key= (groups 9=key, 10="=")
// 7. Structural punctuation (| or ->)
const BODY_TOKEN_RE =
  /(?<=^|[\s=(\[])'[^'\n]{1,260}'|\b0x[0-9a-fA-F]+\b|(?<![A-Za-z_])(-?\d+(?:\.\d+)?)(?:([ \t]*)(tokens per second|tok\/s|t\/s|ms per token|ms|us|µs|s|TiB|GiB|MiB|KiB|TB|GB|MB|KB|BPW|bpw|bytes)\b(?![/\w])|([ \t]+)(tokens)\b(?![/\w]))?(?![A-Za-z_])|\b(?:CUDA\d+|CUDA_Host|ROCm\d+|Vulkan\d+|Metal|CPU)\b|([#A-Za-z_][\w./-]*(?:\([^)\s]{1,12}\))?(?: [A-Za-z_][\w./-]*){0,2})([ \t]+)(=)|([#A-Za-z_][\w./-]{1,40})(=)|\||->/g;

function pushToken(tokens: LogToken[], kind: LogTokenKind, text: string): void {
  if (!text) return;
  if (kind === "plain" && tokens.length > 0 && tokens[tokens.length - 1].kind === "plain") {
    tokens[tokens.length - 1].text += text;
    return;
  }
  tokens.push({ kind, text });
}

function classifySingleCategory(name: string): LogTokenKind {
  if (
    name.startsWith("sched_") ||
    name.startsWith("ggml_") ||
    name.startsWith("llama_kv_") ||
    name.startsWith("llama_memory_") ||
    name.startsWith("llama_context") ||
    name.startsWith("llama_prepare_") ||
    name.startsWith("Device ") ||
    name === "resolve_fused_ops" ||
    name.startsWith("h_nextn_")
  ) {
    return "cat-sched";
  }
  if (name.startsWith("common_speculative") || name.startsWith("spec_")) {
    return "cat-spec";
  }
  if (name.startsWith("srv_")) {
    return "cat-srv";
  }
  if (name.startsWith("slot_")) {
    return "cat-slot";
  }
  return "cat-loader";
}

function classifyNumericUnit(unit: string | undefined): LogTokenKind {
  if (!unit) return "val";
  if (unit === "tokens per second" || unit === "tok/s" || unit === "t/s") {
    return "val-speed";
  }
  if (unit === "ms per token" || unit === "ms" || unit === "us" || unit === "µs" || unit === "s") {
    return "val-time";
  }
  if (
    unit === "TiB" ||
    unit === "GiB" ||
    unit === "MiB" ||
    unit === "KiB" ||
    unit === "TB" ||
    unit === "GB" ||
    unit === "MB" ||
    unit === "KB" ||
    unit === "BPW" ||
    unit === "bpw" ||
    unit === "bytes"
  ) {
    return "val-mem";
  }
  return "val";
}

/** Parse a single plain (ANSI-free) llama.cpp log line into semantic tokens. */
export function parseLlamaLogLine(line: string): ParsedLogLine {
  const tokens: LogToken[] = [];
  let severity: LogLineSeverity = "normal";
  let isTiming = false;
  let cursor = 0;

  if (!line) {
    return { severity, isTiming, tokens };
  }

  // Step A — Leading timestamp + level
  const tsLevelMatch = LLAMA_TS_LEVEL_RE.exec(line);
  if (tsLevelMatch) {
    const [full, ts, ws, lvl] = tsLevelMatch;
    pushToken(tokens, "ts", ts);
    pushToken(tokens, "plain", ws);
    if (lvl === "W") {
      pushToken(tokens, "lvl-warn", lvl);
      severity = "warn";
    } else if (lvl === "E") {
      pushToken(tokens, "lvl-error", lvl);
      severity = "error";
    } else {
      pushToken(tokens, "lvl-info", lvl);
    }
    cursor = full.length;
    const trailWs = LEADING_WS_RE.exec(line.slice(cursor));
    if (trailWs) {
      pushToken(tokens, "plain", trailWs[0]);
      cursor += trailWs[0].length;
    }
  } else {
    const bracketTsMatch = BRACKET_TS_RE.exec(line);
    if (bracketTsMatch) {
      pushToken(tokens, "ts", bracketTsMatch[1]);
      pushToken(tokens, "plain", bracketTsMatch[2]);
      cursor = bracketTsMatch[0].length;
    }
  }

  // Step B — Category prefix
  const afterHeader = line.slice(cursor);
  const twoPartMatch = TWO_PART_CAT_RE.exec(afterHeader);
  if (twoPartMatch) {
    const [full, subsys, ws, fn, colon] = twoPartMatch;
    let catKind: LogTokenKind;
    if (subsys === "srv") {
      catKind = "cat-srv";
    } else if (subsys === "slot") {
      if (fn.trim() === "print_timing") {
        catKind = "cat-timing";
        isTiming = true;
      } else {
        catKind = "cat-slot";
      }
    } else if (subsys === "spec") {
      catKind = "cat-spec";
    } else {
      catKind = "cat-loader";
    }
    pushToken(tokens, catKind, subsys + ws + fn);
    pushToken(tokens, "punct", colon);
    cursor += full.length;
  } else {
    const singleCatMatch = SINGLE_CAT_RE.exec(afterHeader);
    if (singleCatMatch) {
      const [full, name, colon] = singleCatMatch;
      pushToken(tokens, classifySingleCategory(name), name);
      pushToken(tokens, "punct", colon);
      cursor += full.length;
    } else {
      const bracketCatMatch = BRACKET_CAT_RE.exec(afterHeader);
      if (bracketCatMatch) {
        pushToken(tokens, "cat-loader", bracketCatMatch[1]);
        cursor += bracketCatMatch[1].length;
      }
    }
  }

  if (severity === "normal") {
    const checkStart = line.slice(cursor).replace(LEADING_WS_RE, "");
    if (SEVERITY_ERROR_START_RE.test(checkStart)) {
      severity = "error";
    }
  }

  // Step C — Optional `id N | task M |` slot sub-prefix
  const slotSubMatch = SLOT_SUBPREFIX_RE.exec(line.slice(cursor));
  if (slotSubMatch) {
    pushToken(tokens, "plain", slotSubMatch[1]);
    pushToken(tokens, "key", slotSubMatch[2]);
    pushToken(tokens, "plain", slotSubMatch[3]);
    pushToken(tokens, "val", slotSubMatch[4]);
    pushToken(tokens, "plain", slotSubMatch[5]);
    pushToken(tokens, "punct", slotSubMatch[6]);
    pushToken(tokens, "plain", slotSubMatch[7]);
    pushToken(tokens, "key", slotSubMatch[8]);
    pushToken(tokens, "plain", slotSubMatch[9]);
    pushToken(tokens, "val", slotSubMatch[10]);
    pushToken(tokens, "plain", slotSubMatch[11]);
    pushToken(tokens, "punct", slotSubMatch[12]);
    cursor += slotSubMatch[0].length;
  }

  // Step D — Body tokenization
  const rest = line.slice(cursor);
  if (!rest) {
    return { severity, isTiming, tokens };
  }
  if (rest.length > MAX_RICH_BODY_CHARS) {
    pushToken(tokens, "plain", rest);
    return { severity, isTiming, tokens };
  }

  BODY_TOKEN_RE.lastIndex = 0;
  let bodyCursor = 0;
  let m: RegExpExecArray | null;
  while ((m = BODY_TOKEN_RE.exec(rest)) !== null) {
    const start = m.index;
    if (start > bodyCursor) {
      pushToken(tokens, "plain", rest.slice(bodyCursor, start));
    }

    const full = m[0];
    if (full[0] === "'") {
      pushToken(tokens, "val-path", full);
    } else if (full[0] === "0" && (full[1] === "x" || full[1] === "X")) {
      pushToken(tokens, "val", full);
    } else if (m[1] !== undefined) {
      pushToken(tokens, classifyNumericUnit(m[3]), full);
    } else if (m[6] !== undefined) {
      pushToken(tokens, "key", m[6]);
      pushToken(tokens, "plain", m[7]);
      pushToken(tokens, "punct", m[8]);
    } else if (m[9] !== undefined) {
      pushToken(tokens, "key", m[9]);
      pushToken(tokens, "punct", m[10]);
    } else if (full === "|" || full === "->") {
      pushToken(tokens, "punct", full);
    } else {
      pushToken(tokens, "val-mem", full);
    }

    bodyCursor = start + full.length;
  }

  if (bodyCursor < rest.length) {
    pushToken(tokens, "plain", rest.slice(bodyCursor));
  }

  return { severity, isTiming, tokens };
}

function mergeRanges(ranges: Array<[number, number]>): Array<[number, number]> {
  if (ranges.length === 0) return [];
  const sorted = [...ranges].sort((a, b) => a[0] - b[0]);
  const merged: Array<[number, number]> = [sorted[0]];
  for (let i = 1; i < sorted.length; i++) {
    const last = merged[merged.length - 1];
    const cur = sorted[i];
    if (cur[0] <= last[1]) {
      last[1] = Math.max(last[1], cur[1]);
    } else {
      merged.push(cur);
    }
  }
  return merged;
}

function findHighlightRanges(text: string, terms: readonly string[]): Array<[number, number]> {
  const lower = text.toLowerCase();
  const ranges: Array<[number, number]> = [];

  for (const term of terms) {
    if (!term) continue;
    const qLower = term.toLowerCase();
    let idx = lower.indexOf(qLower);
    while (idx !== -1) {
      ranges.push([idx, idx + qLower.length]);
      idx = lower.indexOf(qLower, idx + qLower.length);
    }
  }

  return mergeRanges(ranges);
}

/**
 * Overlay case-insensitive search hits onto pre-parsed tokens.
 * Each merged match range becomes exactly one `{ kind: "plain", text, isHit: true }`
 * segment so cross-token queries count as a single `<mark>` hit.
 */
export function overlayLogHighlights(
  tokens: readonly LogToken[],
  plainText: string,
  terms: readonly string[],
): HighlightedSegment[] {
  if (terms.length === 0) {
    return tokens.map((t) => ({ kind: t.kind, text: t.text, isHit: false }));
  }

  const ranges = findHighlightRanges(plainText, terms);
  if (ranges.length === 0) {
    return tokens.map((t) => ({ kind: t.kind, text: t.text, isHit: false }));
  }

  const out: HighlightedSegment[] = [];
  let tokIdx = 0;
  let tokOffset = 0;
  let pos = 0;

  const emitSlice = (endPos: number): void => {
    while (pos < endPos && tokIdx < tokens.length) {
      const tok = tokens[tokIdx];
      const remaining = tok.text.length - tokOffset;
      const take = Math.min(remaining, endPos - pos);
      if (take > 0) {
        out.push({
          kind: tok.kind,
          text: tok.text.slice(tokOffset, tokOffset + take),
          isHit: false,
        });
        tokOffset += take;
        pos += take;
      }
      if (tokOffset >= tok.text.length) {
        tokIdx++;
        tokOffset = 0;
      }
    }
  };

  const skipTo = (endPos: number): void => {
    while (pos < endPos && tokIdx < tokens.length) {
      const tok = tokens[tokIdx];
      const remaining = tok.text.length - tokOffset;
      const skip = Math.min(remaining, endPos - pos);
      tokOffset += skip;
      pos += skip;
      if (tokOffset >= tok.text.length) {
        tokIdx++;
        tokOffset = 0;
      }
    }
  };

  for (const [rangeStart, rangeEnd] of ranges) {
    emitSlice(rangeStart);
    out.push({
      kind: "plain",
      text: plainText.slice(rangeStart, rangeEnd),
      isHit: true,
    });
    skipTo(rangeEnd);
  }

  emitSlice(plainText.length);
  return out;
}
