#!/usr/bin/env node
/**
 * css-visual-baseline.mjs — zero-dependency CDP multi-theme visual baseline & diff harness.
 *
 *   node scripts/css-visual-baseline.mjs capture <label> [--port 9222]
 *   node scripts/css-visual-baseline.mjs diff <labelA> <labelB> [--threshold 4]
 *
 * Attaches to the already-running DEV WebView2 CDP endpoint (never starts a second app).
 * Saves and restores the user's theme, display face, bezel/side textures, recess toggle,
 * docked console state, and active primary/sub tab in a `finally` block.
 *
 * Outputs land in gitignored `tmp/css-baseline/<label>/` and
 * `tmp/css-baseline/diff-<labelA>-vs-<labelB>/`.
 */

import fs from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";
import { deflateSync, inflateSync } from "node:zlib";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const BASE_DIR = path.join(ROOT, "tmp", "css-baseline");

const { values, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    port: { type: "string" },
    threshold: { type: "string" },
  },
});

const CMD = positionals[0];
const PORT = values.port ?? process.env.CDP_PORT ?? "9222";
const THRESHOLD = Number(values.threshold ?? 4);
const DIFF_PNG_PCT_THRESHOLD = 0.15;

const THEMES = [
  { id: "matrix", label: "MATRIX" },
  { id: "slate", label: "SLATE" },
  { id: "arctic", label: "ARCTIC" },
];

const LANDMARK_SELECTORS = [
  ".app-shell",
  ".app-header",
  ".app-header__primary-switch",
  ".app-header__sub-switch",
  ".phosphor-screen-inner",
  ".catalog-list-panel",
  ".config-launch-btn",
  ".app-footer-console",
  ".hw-mon",
  ".theme-surface",
];

const STYLE_PROPS = ["color", "backgroundColor", "borderTopColor", "fontSize", "boxShadow"];

const VIEWS = [
  { id: "ops-dotted", primary: "OPERATIONS", sub: "OPS", subAria: "Operations section", face: "DOTTED" },
  { id: "ops-clean", primary: "OPERATIONS", sub: "OPS", subAria: "Operations section", face: "CLEAN" },
  {
    id: "ops-brush-diamond",
    primary: "OPERATIONS",
    sub: "OPS",
    subAria: "Operations section",
    face: "DOTTED",
    sideSurface: "LEATHER",
    centerSurface: "BRUSH",
  },
  { id: "ops-boc-docked", primary: "OPERATIONS", sub: "OPS", subAria: "Operations section", face: "DOTTED", bocOpen: true },
  { id: "ops-running", primary: "OPERATIONS", sub: "RUNNING", subAria: "Operations section", lazy: true },
  { id: "ops-harness", primary: "OPERATIONS", sub: "HARNESS", subAria: "Operations section", lazy: true },
  { id: "ops-native-harness", primary: "OPERATIONS", sub: "BW NATIVE", subAria: "Operations section", lazy: true },
  { id: "ops-logs", primary: "OPERATIONS", sub: "LOGS", subAria: "Operations section", lazy: true },
  { id: "downloads-models", primary: "DOWNLOAD", sub: "MODELS", subAria: "Downloads section", lazy: true },
  { id: "downloads-software", primary: "DOWNLOAD", sub: "SOFTWARE", subAria: "Downloads section", lazy: true },
  { id: "config-engine", primary: "CONFIG", sub: "ENGINE", subAria: "Config section", lazy: true },
  { id: "config-params", primary: "CONFIG", sub: "PARAMETERS", subAria: "Config section", lazy: true },
  { id: "config-runtime", primary: "CONFIG", sub: "RUNTIME", subAria: "Config section", lazy: true },
  { id: "foundry-build", primary: "FOUNDRY", sub: "BUILD", subAria: "Foundry section", lazy: true },
];

// ── CDP client ───────────────────────────────────────────────────────────────

async function connectCdp(port) {
  const res = await fetch(`http://127.0.0.1:${port}/json/list`);
  if (!res.ok) throw new Error(`CDP /json/list HTTP ${res.status}`);
  const targets = await res.json();
  const page = targets.find((t) => t.type === "page");
  if (!page?.webSocketDebuggerUrl) {
    throw new Error(`No page target on :${port} — ensure DEV app is running with CDP enabled`);
  }

  const ws = new WebSocket(page.webSocketDebuggerUrl);
  let nextId = 1;
  const pending = new Map();

  ws.addEventListener("message", (event) => {
    const msg = JSON.parse(String(event.data));
    if (msg.id == null) return;
    const entry = pending.get(msg.id);
    if (!entry) return;
    pending.delete(msg.id);
    if (msg.error) entry.reject(new Error(JSON.stringify(msg.error)));
    else entry.resolve(msg.result);
  });

  await new Promise((resolve, reject) => {
    ws.addEventListener("open", resolve, { once: true });
    ws.addEventListener("error", (e) => reject(e.error ?? new Error("CDP WS error")), { once: true });
    setTimeout(() => reject(new Error("CDP open timeout")), 8000);
  });

  const call = (method, params = {}) =>
    new Promise((resolve, reject) => {
      const id = nextId++;
      pending.set(id, { resolve, reject });
      ws.send(JSON.stringify({ id, method, params }));
    });

  const evalJs = async (expression) => {
    const wrapped = `(() => {
      const __v = (${expression});
      if (__v && typeof __v.then === "function") {
        const __s = (globalThis.__cdpKeep ??= new Set());
        const __p = Promise.resolve(__v).finally(() => __s.delete(__p));
        __s.add(__p);
        return __p;
      }
      return __v;
    })()`;
    const r = await call("Runtime.evaluate", {
      expression: wrapped,
      returnByValue: true,
      awaitPromise: true,
    });
    if (r.exceptionDetails) {
      throw new Error(`CDP eval error: ${JSON.stringify(r.exceptionDetails)}`);
    }
    return r.result?.value;
  };

  return { ws, call, evalJs };
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const rafSettle = async (evalJs, waitMs = 350) => {
  await sleep(waitMs);
  await evalJs("new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)))");
};

// ── UI automation helpers ────────────────────────────────────────────────────

const SURFACE_VALUE_TO_LABEL = {
  clean: "CLEAN",
  sandblast: "SANDBLAST",
  diamond: "LEATHER",
  brush: "BRUSH",
};

const FACE_VALUE_TO_LABEL = {
  dotted: "DOTTED",
  clean: "CLEAN",
};

async function readState(evalJs) {
  return evalJs(`(() => {
    const root = document.documentElement;
    const activePrimary = document.querySelector('[aria-label="Main navigation"] .segment-switch__option--active');
    const subSwitch = document.querySelector('.app-header__sub-switch');
    const activeSub = subSwitch?.querySelector('.segment-switch__option--active');
    const subAria = subSwitch?.getAttribute('aria-label') || null;
    const primaryLabel = activePrimary ? (
      activePrimary.classList.contains('app-header__primary-option--downloads') ? 'DOWNLOAD' :
      activePrimary.classList.contains('app-header__primary-option--foundry') ? 'FOUNDRY' :
      activePrimary.textContent.trim()
    ) : null;
    return {
      w: window.innerWidth,
      h: window.innerHeight,
      dpr: window.devicePixelRatio,
      theme: root.getAttribute('data-theme'),
      face: root.getAttribute('data-display-face'),
      bezel: root.getAttribute('data-industrial-bezel'),
      side: root.getAttribute('data-side-bezel'),
      recess: root.getAttribute('data-side-recess'),
      bocOpen: Boolean(document.querySelector('.app-shell')?.classList.contains('app-shell--console-docked')),
      primaryLabel,
      subAria,
      subLabel: activeSub ? activeSub.textContent.trim() : null,
    };
  })()`);
}

async function clickTheme(evalJs, label) {
  const ok = await evalJs(`(() => {
    const grp = document.querySelector('[aria-label="Theme"]');
    if (!grp) return false;
    const btn = [...grp.querySelectorAll('button')].find((b) => b.textContent.trim().toUpperCase() === ${JSON.stringify(label)});
    if (!btn) return false;
    if (btn.getAttribute('aria-pressed') !== 'true') btn.click();
    return true;
  })()`);
  if (!ok) throw new Error(`Theme button not found: ${label}`);
}

async function clickDisplayFace(evalJs, label) {
  const res = await evalJs(`(async () => {
    const trig = document.querySelector('[title^="Display glass:"]');
    if (!trig) return 'no-trigger';
    if (trig.getAttribute('aria-expanded') !== 'true') trig.click();
    await new Promise((r) => requestAnimationFrame(r));
    const pop = document.querySelector('[role="listbox"][aria-label="DISPLAY"]');
    if (!pop) return 'no-popover';
    const btn = [...pop.querySelectorAll('[role="option"]')].find((b) => b.textContent.trim().toUpperCase() === ${JSON.stringify(label)});
    if (!btn) { trig.click(); return 'no-option'; }
    if (btn.getAttribute('aria-selected') !== 'true') btn.click();
    if (trig.getAttribute('aria-expanded') === 'true') trig.click();
    return 'ok';
  })()`);
  if (res !== "ok") throw new Error(`Display face switch failed (${label}): ${res}`);
}

async function setSurfaces(evalJs, sideLabel, centerLabel, recessWant) {
  const res = await evalJs(`(async () => {
    const trig = document.querySelector('[title^="Sides:"]');
    if (!trig) return 'no-trigger';
    if (trig.getAttribute('aria-expanded') !== 'true') trig.click();
    await new Promise((r) => requestAnimationFrame(r));
    const pick = (aria, label) => {
      const box = document.querySelector('[role="listbox"][aria-label="' + aria + '"]');
      if (!box) return false;
      const btn = [...box.querySelectorAll('[role="option"]')].find((b) => b.textContent.trim().toUpperCase() === label);
      if (!btn) return false;
      if (btn.getAttribute('aria-selected') !== 'true') btn.click();
      return true;
    };
    if (${JSON.stringify(sideLabel)} && !pick('Side panels surface', ${JSON.stringify(sideLabel)})) {
      if (trig.getAttribute('aria-expanded') === 'true') trig.click();
      return 'no-side';
    }
    if (${JSON.stringify(centerLabel)} && !pick('Center panels surface', ${JSON.stringify(centerLabel)})) {
      if (trig.getAttribute('aria-expanded') === 'true') trig.click();
      return 'no-center';
    }
    const wantRecess = ${JSON.stringify(recessWant ?? null)};
    if (wantRecess !== null) {
      const btn = document.querySelector('[role="dialog"][aria-label="Panel surfaces"] button[aria-pressed]');
      if (btn) {
        const isPressed = btn.getAttribute('aria-pressed') === 'true';
        if (isPressed !== wantRecess) btn.click();
      }
    }
    if (trig.getAttribute('aria-expanded') === 'true') trig.click();
    return 'ok';
  })()`);
  if (res !== "ok") throw new Error(`Surface switch failed (side=${sideLabel}, center=${centerLabel}): ${res}`);
}

async function setBocOpen(evalJs, wantOpen) {
  await evalJs(`(() => {
    const isOpen = Boolean(document.querySelector('.app-shell')?.classList.contains('app-shell--console-docked'));
    if (isOpen === ${JSON.stringify(wantOpen)}) return;
    if (${JSON.stringify(wantOpen)}) {
      const live = document.querySelector('.app-footer-console__live');
      if (live) live.click();
    } else {
      const close = document.querySelector('.app-footer-console__collapse');
      if (close) close.click();
    }
  })()`);
}

async function navigateTab(evalJs, primaryLabel, subAria, subLabel) {
  const primOk = await evalJs(`(() => {
    const grp = document.querySelector('[aria-label="Main navigation"]');
    if (!grp) return false;
    const label = ${JSON.stringify(primaryLabel)};
    const btns = [...grp.querySelectorAll('button')];
    const btn = btns.find((b) => {
      if (label === 'DOWNLOAD') return b.classList.contains('app-header__primary-option--downloads') || b.textContent.trim().toUpperCase().includes('DOWNLOAD');
      if (label === 'FOUNDRY') return b.classList.contains('app-header__primary-option--foundry') || b.textContent.trim().toUpperCase().includes('FOUNDRY');
      return b.textContent.trim().toUpperCase() === label;
    });
    if (!btn || btn.disabled) return false;
    if (!btn.classList.contains('segment-switch__option--active')) btn.click();
    return true;
  })()`);
  if (!primOk) return { ok: false, reason: `primary not available: ${primaryLabel}` };

  await sleep(120);

  if (subAria && subLabel) {
    const subOk = await evalJs(`(() => {
      const grp = document.querySelector('[aria-label="${subAria}"]');
      if (!grp) return false;
      const btn = [...grp.querySelectorAll('button')].find((b) => b.textContent.trim().toUpperCase() === ${JSON.stringify(subLabel)});
      if (!btn || btn.disabled) return false;
      if (!btn.classList.contains('segment-switch__option--active')) btn.click();
      return true;
    })()`);
    if (!subOk) return { ok: false, reason: `sub not available: ${subAria}/${subLabel}` };
  }
  return { ok: true };
}

async function sampleStyles(evalJs) {
  return evalJs(`(() => {
    const selectors = ${JSON.stringify(LANDMARK_SELECTORS)};
    const props = ${JSON.stringify(STYLE_PROPS)};
    const out = {};
    for (const sel of selectors) {
      const el = document.querySelector(sel);
      if (!el) continue;
      const rect = el.getBoundingClientRect();
      if (rect.width === 0 || rect.height === 0) continue;
      const cs = getComputedStyle(el);
      const entry = {};
      for (const p of props) entry[p] = cs[p];
      out[sel] = entry;
    }
    return out;
  })()`);
}

// ── Capture command ──────────────────────────────────────────────────────────

async function runCapture(label) {
  if (!label) {
    console.error("usage: node scripts/css-visual-baseline.mjs capture <label> [--port 9222]");
    process.exit(2);
  }
  const outDir = path.join(BASE_DIR, label);
  fs.mkdirSync(outDir, { recursive: true });

  const { ws, call, evalJs } = await connectCdp(PORT);
  await call("Page.enable");
  const initial = await readState(evalJs);
  const visitedLazy = new Set();
  const styles = {};
  const skipped = [];
  let shots = 0;

  try {
    const defaultFace = FACE_VALUE_TO_LABEL[initial.face] ?? "DOTTED";
    const defaultSide = SURFACE_VALUE_TO_LABEL[initial.side] ?? "SANDBLAST";
    const defaultCenter = SURFACE_VALUE_TO_LABEL[initial.bezel] ?? "SANDBLAST";
    const defaultRecess = initial.recess !== "0";

    for (const theme of THEMES) {
      await clickTheme(evalJs, theme.label);
      await rafSettle(evalJs, 200);

      for (const view of VIEWS) {
        const key = `${view.id}-${theme.id}`;
        const nav = await navigateTab(evalJs, view.primary, view.subAria, view.sub);
        if (!nav.ok) {
          skipped.push({ key, reason: nav.reason });
          console.error(`SKIP ${key}: ${nav.reason}`);
          continue;
        }

        const targetFace = view.face ?? defaultFace;
        const targetSide = view.sideSurface ?? defaultSide;
        const targetCenter = view.centerSurface ?? defaultCenter;
        await clickDisplayFace(evalJs, targetFace);
        await setSurfaces(evalJs, targetSide, targetCenter, defaultRecess);
        await setBocOpen(evalJs, Boolean(view.bocOpen));

        const firstLazy = view.lazy && !visitedLazy.has(view.id);
        if (firstLazy) visitedLazy.add(view.id);
        await rafSettle(evalJs, firstLazy ? 650 : 350);

        const shot = await call("Page.captureScreenshot", { format: "png" });
        const pngPath = path.join(outDir, `${key}.png`);
        fs.writeFileSync(pngPath, Buffer.from(shot.data, "base64"));
        styles[key] = await sampleStyles(evalJs);
        shots++;
      }
    }

    fs.writeFileSync(path.join(outDir, "styles.json"), JSON.stringify(styles, null, 2) + "\n");
    fs.writeFileSync(
      path.join(outDir, "meta.json"),
      JSON.stringify({ label, capturedAt: new Date().toISOString(), initial, shots, skipped }, null, 2) + "\n",
    );
    console.log(`Captured ${shots} screenshots into ${path.relative(ROOT, outDir)} (skipped: ${skipped.length})`);
  } finally {
    // Restore user's exact visual state
    try {
      await setBocOpen(evalJs, initial.bocOpen);
      const themeObj = THEMES.find((t) => t.id === initial.theme);
      if (themeObj) await clickTheme(evalJs, themeObj.label);
      const faceLabel = FACE_VALUE_TO_LABEL[initial.face];
      if (faceLabel) await clickDisplayFace(evalJs, faceLabel);
      const sideLabel = SURFACE_VALUE_TO_LABEL[initial.side];
      const centerLabel = SURFACE_VALUE_TO_LABEL[initial.bezel];
      if (sideLabel && centerLabel) {
        await setSurfaces(evalJs, sideLabel, centerLabel, initial.recess !== "0");
      }
      if (initial.primaryLabel) {
        await navigateTab(evalJs, initial.primaryLabel, initial.subAria, initial.subLabel);
      }
    } catch (err) {
      console.error("WARN: state restore failed:", err.message);
    }
    ws.close();
  }
}

// ── Zero-dependency PNG decoder / encoder ────────────────────────────────────

const PNG_SIG = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);

const CRC_TABLE = new Uint32Array(256);
for (let n = 0; n < 256; n++) {
  let c = n;
  for (let k = 0; k < 8; k++) c = (c & 1) ? (0xedb88320 ^ (c >>> 1)) : (c >>> 1);
  CRC_TABLE[n] = c >>> 0;
}

function crc32(buf) {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i++) c = CRC_TABLE[(c ^ buf[i]) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

function paethPredictor(a, b, c) {
  const p = a + b - c;
  const pa = Math.abs(p - a);
  const pb = Math.abs(p - b);
  const pc = Math.abs(p - c);
  if (pa <= pb && pa <= pc) return a;
  if (pb <= pc) return b;
  return c;
}

function decodePng(filePath) {
  const buf = fs.readFileSync(filePath);
  if (!buf.subarray(0, 8).equals(PNG_SIG)) throw new Error(`Not a PNG: ${filePath}`);
  let off = 8;
  let width = 0, height = 0, bitDepth = 0, colorType = 0, interlace = 0;
  const idats = [];

  while (off < buf.length) {
    const len = buf.readUInt32BE(off);
    const type = buf.subarray(off + 4, off + 8).toString("ascii");
    const data = buf.subarray(off + 8, off + 8 + len);
    off += 12 + len;
    if (type === "IHDR") {
      width = data.readUInt32BE(0);
      height = data.readUInt32BE(4);
      bitDepth = data[8];
      colorType = data[9];
      interlace = data[12];
    } else if (type === "IDAT") {
      idats.push(data);
    } else if (type === "IEND") {
      break;
    }
  }

  if (bitDepth !== 8 || interlace !== 0 || (colorType !== 2 && colorType !== 6)) {
    throw new Error(`Unsupported PNG format in ${filePath}: bitDepth=${bitDepth} colorType=${colorType} interlace=${interlace}`);
  }
  const bpp = colorType === 6 ? 4 : 3;
  const stride = width * bpp;
  const raw = inflateSync(Buffer.concat(idats));
  const pixels = Buffer.alloc(width * height * 4);
  const prevRow = new Uint8Array(stride);
  const curRow = new Uint8Array(stride);

  for (let y = 0; y < height; y++) {
    const rowStart = y * (stride + 1);
    const filter = raw[rowStart];
    for (let x = 0; x < stride; x++) {
      const val = raw[rowStart + 1 + x];
      const left = x >= bpp ? curRow[x - bpp] : 0;
      const up = prevRow[x];
      const upLeft = x >= bpp ? prevRow[x - bpp] : 0;
      let out = val;
      if (filter === 1) out = (val + left) & 0xff;
      else if (filter === 2) out = (val + up) & 0xff;
      else if (filter === 3) out = (val + ((left + up) >> 1)) & 0xff;
      else if (filter === 4) out = (val + paethPredictor(left, up, upLeft)) & 0xff;
      curRow[x] = out;
    }
    prevRow.set(curRow);
    for (let x = 0; x < width; x++) {
      const si = x * bpp;
      const di = (y * width + x) * 4;
      pixels[di] = curRow[si];
      pixels[di + 1] = curRow[si + 1];
      pixels[di + 2] = curRow[si + 2];
      pixels[di + 3] = bpp === 4 ? curRow[si + 3] : 255;
    }
  }
  return { width, height, pixels };
}

function pngChunk(type, data) {
  const typeBuf = Buffer.from(type, "ascii");
  const lenBuf = Buffer.alloc(4);
  lenBuf.writeUInt32BE(data.length, 0);
  const crcBuf = Buffer.alloc(4);
  crcBuf.writeUInt32BE(crc32(Buffer.concat([typeBuf, data])), 0);
  return Buffer.concat([lenBuf, typeBuf, data, crcBuf]);
}

function encodePngRgba(width, height, pixels) {
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 6; // RGBA
  const stride = width * 4;
  const raw = Buffer.alloc(height * (stride + 1));
  for (let y = 0; y < height; y++) {
    raw[y * (stride + 1)] = 0; // filter None
    pixels.copy(raw, y * (stride + 1) + 1, y * stride, (y + 1) * stride);
  }
  const idat = deflateSync(raw, { level: 6 });
  return Buffer.concat([PNG_SIG, pngChunk("IHDR", ihdr), pngChunk("IDAT", idat), pngChunk("IEND", Buffer.alloc(0))]);
}

// ── Diff command ─────────────────────────────────────────────────────────────

function runDiff(labelA, labelB) {
  if (!labelA || !labelB) {
    console.error("usage: node scripts/css-visual-baseline.mjs diff <labelA> <labelB> [--threshold 4]");
    process.exit(2);
  }
  const dirA = path.join(BASE_DIR, labelA);
  const dirB = path.join(BASE_DIR, labelB);
  const diffDir = path.join(BASE_DIR, `diff-${labelA}-vs-${labelB}`);
  fs.mkdirSync(diffDir, { recursive: true });

  const stylesA = fs.existsSync(path.join(dirA, "styles.json"))
    ? JSON.parse(fs.readFileSync(path.join(dirA, "styles.json"), "utf8"))
    : {};
  const stylesB = fs.existsSync(path.join(dirB, "styles.json"))
    ? JSON.parse(fs.readFileSync(path.join(dirB, "styles.json"), "utf8"))
    : {};

  const filesA = fs.readdirSync(dirA).filter((f) => f.endsWith(".png")).sort();
  const filesB = new Set(fs.readdirSync(dirB).filter((f) => f.endsWith(".png")));
  const rows = [];

  for (const file of filesA) {
    if (!filesB.has(file)) {
      rows.push({ view: file.replace(/\.png$/, ""), missing: true });
      continue;
    }
    const key = file.replace(/\.png$/, "");
    const a = decodePng(path.join(dirA, file));
    const b = decodePng(path.join(dirB, file));
    const sameSize = a.width === b.width && a.height === b.height;
    let changed = 0;
    let maxDelta = 0;
    let sumDelta = 0;
    let total = 0;
    let diffBuf = null;

    if (sameSize) {
      total = a.width * a.height;
      diffBuf = Buffer.alloc(total * 4);
      for (let i = 0; i < total * 4; i += 4) {
        const dr = Math.abs(a.pixels[i] - b.pixels[i]);
        const dg = Math.abs(a.pixels[i + 1] - b.pixels[i + 1]);
        const db = Math.abs(a.pixels[i + 2] - b.pixels[i + 2]);
        const d = Math.max(dr, dg, db);
        if (d > maxDelta) maxDelta = d;
        sumDelta += (dr + dg + db) / 3;
        if (d > THRESHOLD) {
          changed++;
          diffBuf[i] = 255;
          diffBuf[i + 1] = 32;
          diffBuf[i + 2] = 64;
          diffBuf[i + 3] = 255;
        } else {
          // Dimmed grayscale backdrop so diffs pop immediately.
          const lum = Math.round((b.pixels[i] * 0.3 + b.pixels[i + 1] * 0.59 + b.pixels[i + 2] * 0.11) * 0.35);
          diffBuf[i] = lum;
          diffBuf[i + 1] = lum;
          diffBuf[i + 2] = lum;
          diffBuf[i + 3] = 255;
        }
      }
    }

    const changedPct = sameSize && total > 0 ? (changed / total) * 100 : 100;
    const meanDelta = sameSize && total > 0 ? sumDelta / total : 255;

    if (diffBuf && changedPct > DIFF_PNG_PCT_THRESHOLD) {
      fs.writeFileSync(path.join(diffDir, file), encodePngRgba(a.width, a.height, diffBuf));
    }

    const sa = stylesA[key] ?? {};
    const sb = stylesB[key] ?? {};
    const styleDiffs = [];
    for (const sel of new Set([...Object.keys(sa), ...Object.keys(sb)])) {
      for (const prop of STYLE_PROPS) {
        const va = sa[sel]?.[prop];
        const vb = sb[sel]?.[prop];
        if (va !== vb) styleDiffs.push({ sel, prop, a: va ?? null, b: vb ?? null });
      }
    }

    rows.push({
      view: key,
      sizeMatch: sameSize,
      changedPct: Number(changedPct.toFixed(3)),
      maxChannelDelta: maxDelta,
      meanDelta: Number(meanDelta.toFixed(3)),
      styleDiffCount: styleDiffs.length,
      styleDiffs,
    });
  }

  fs.writeFileSync(
    path.join(diffDir, "report.json"),
    JSON.stringify({ labelA, labelB, threshold: THRESHOLD, generatedAt: new Date().toISOString(), rows }, null, 2) + "\n",
  );

  console.log(`\n| view | changedPct | maxDelta | meanDelta | styleDiffs |`);
  console.log(`|---|---:|---:|---:|---:|`);
  for (const r of rows) {
    if (r.missing) {
      console.log(`| ${r.view} | MISSING | - | - | - |`);
      continue;
    }
    const sz = r.sizeMatch ? "" : " (RESIZE)";
    console.log(`| ${r.view}${sz} | ${r.changedPct.toFixed(2)}% | ${r.maxChannelDelta} | ${r.meanDelta.toFixed(2)} | ${r.styleDiffCount} |`);
  }
  const flagged = rows.filter((r) => !r.missing && (r.changedPct > 0.5 || r.styleDiffCount > 0));
  console.log(`\nSummary: ${rows.length} views compared, ${flagged.length} with >0.5% pixel change or style diffs. Report: ${path.relative(ROOT, path.join(diffDir, "report.json"))}`);
}

// ── Main ─────────────────────────────────────────────────────────────────────

if (CMD === "capture") {
  await runCapture(positionals[1]);
} else if (CMD === "diff") {
  runDiff(positionals[1], positionals[2]);
} else {
  console.error("usage:\n  node scripts/css-visual-baseline.mjs capture <label> [--port 9222]\n  node scripts/css-visual-baseline.mjs diff <labelA> <labelB> [--threshold 4]");
  process.exit(2);
}
