#!/usr/bin/env node
/**
 * Full-cycle autonomous E2E test & benchmark runner for BW Native Harness.
 *
 * Attaches to the ALREADY-RUNNING DEV blackwell-ops WebView2 over CDP (:9222)
 * — never spawns a duplicate app instance (per AGENTS.md).
 *
 * Drives the real React UI + real Tauri IPC + live llama-server seats:
 *   - Lists or launches your predefined BRAIN/WORKER Catalog Endpoint sets
 *   - Opens OPERATIONS -> HARNESS
 *   - Runs isolated sandbox scenarios:
 *       list-sets : inspect saved endpoint sets and currently running seats
 *       coding          : fs_batch -> edit_file -> exec_batch in temp workspace
 *       checkpoint-undo : edit file -> open Diff Drawer -> click UNDO TURN -> verify restored
 *       approval        : POLICY:ASK -> win_maint recycle -> click ALLOW ONCE banner
 *       win-diag        : POLICY:READ-ONLY -> win_diag_batch pure-Win32 triage
 *       cancel          : long turn -> click CANCEL -> verify slot idle
 *       steer           : active turn -> send mid-turn STEER -> verify steer injected
 *       swarm           : multi-file parallel spawn_agents -> wait_agents -> metrics
 *       plan-handoff    : /plan -> Plan Review card -> click PROCEED -> verify edit
 *       bg-task         : background daemon task -> TASKS popover -> click KILL
 *       ask-question    : ask_question tool -> Question card -> select option -> SUBMIT
 *       audio-media     : stage WAV audio via IPC -> verify audio chip & capability hint
 *       parity          : runs plan-handoff, bg-task, ask-question, audio-media, coding (KV >= 85%) + live multimodal role:"tool" probe
 *       all             : runs coding, checkpoint-undo, approval, win-diag, cancel, swarm
 *       custom          : run any --prompt against --workspace
 *
 * Examples:
 *   node scripts/native-harness-e2e.mjs list-sets
 *   node scripts/native-harness-e2e.mjs approval
 *   node scripts/native-harness-e2e.mjs parity --out tmp/parity-report.json
 *   node scripts/native-harness-e2e.mjs all --launch-active-set --out tmp/e2e.json
 *   node scripts/native-harness-e2e.mjs swarm --launch-set 0 --swarm-mode tiered
 */

import fs from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";

const { values, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    port: { type: "string", default: process.env.CDP_PORT ?? "9222" },
    "launch-set": { type: "string" },
    "launch-active-set": { type: "boolean", default: false },
    "swarm-mode": { type: "string", default: "tiered" },
    policy: { type: "string", default: "ask" },
    workspace: { type: "string" },
    prompt: { type: "string" },
    "timeout-s": { type: "string", default: "180" },
    out: { type: "string" },
    shot: { type: "string" },
    "shot-popover": { type: "string" },
    "shot-diff": { type: "string" },
    "keep-sessions": { type: "boolean", default: false },
  },
});

const suite = positionals[0] ?? "list-sets";
const cdpPort = values.port;
const timeoutMs = Math.max(15_000, Number(values["timeout-s"]) * 1000);

class CdpClient {
  constructor(ws) {
    this.ws = ws;
    this.nextId = 1;
    this.pending = new Map();
    this.consoleErrors = [];
    this.exceptions = [];

    ws.addEventListener("message", (event) => {
      const msg = JSON.parse(String(event.data));
      if (msg.id != null) {
        const entry = this.pending.get(msg.id);
        if (!entry) return;
        this.pending.delete(msg.id);
        if (msg.error) entry.reject(new Error(JSON.stringify(msg.error)));
        else entry.resolve(msg.result);
        return;
      }
      if (msg.method === "Runtime.consoleAPICalled" && msg.params.type === "error") {
        const text = (msg.params.args ?? [])
          .map((a) => (a.value !== undefined ? String(a.value) : a.description ?? a.type))
          .join(" ");
        this.consoleErrors.push(text);
      } else if (msg.method === "Runtime.exceptionThrown") {
        const desc =
          msg.params?.exceptionDetails?.exception?.description ??
          msg.params?.exceptionDetails?.text ??
          "Unhandled exception";
        this.exceptions.push(desc);
      }
    });
  }

  static async connect(port) {
    const res = await fetch(`http://127.0.0.1:${port}/json/list`).catch(() => null);
    if (!res || !res.ok) {
      throw new Error(
        `No DEV WebView2 CDP responding on http://127.0.0.1:${port}. Start the DEV app via 'npm run dev' first.`,
      );
    }
    const targets = await res.json();
    const page = targets.find((t) => t.type === "page");
    if (!page?.webSocketDebuggerUrl) {
      throw new Error(`No page target on :${port}`);
    }
    const ws = new WebSocket(page.webSocketDebuggerUrl);
    await new Promise((resolve, reject) => {
      ws.addEventListener("open", resolve, { once: true });
      ws.addEventListener("error", reject, { once: true });
      setTimeout(() => reject(new Error("CDP WebSocket open timeout")), 8000);
    });
    const client = new CdpClient(ws);
    await client.call("Runtime.enable");
    return client;
  }

  call(method, params = {}) {
    return new Promise((resolve, reject) => {
      const id = this.nextId++;
      this.pending.set(id, { resolve, reject });
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }

  async evalJson(expression) {
    const res = await this.call("Runtime.evaluate", {
      expression,
      awaitPromise: true,
      returnByValue: true,
    });
    if (res.exceptionDetails) {
      const msg =
        res.exceptionDetails.exception?.description ??
        res.exceptionDetails.text ??
        "JS evaluate exception";
      throw new Error(msg);
    }
    return res.result?.value;
  }

  async invokeTauri(cmd, args = {}) {
    const expr = `(async () => {
      const inv = window.__TAURI_INTERNALS__?.invoke ?? window.__TAURI__?.core?.invoke;
      if (!inv) throw new Error("Tauri invoke not available on window");
      return await inv(${JSON.stringify(cmd)}, ${JSON.stringify(args)});
    })()`;
    return await this.evalJson(expr);
  }

  async screenshot(outPath) {
    const { data } = await this.call("Page.captureScreenshot", { format: "png" });
    fs.mkdirSync(path.dirname(path.resolve(outPath)), { recursive: true });
    fs.writeFileSync(outPath, Buffer.from(data, "base64"));
  }

  clearErrors() {
    this.consoleErrors.length = 0;
    this.exceptions.length = 0;
  }

  close() {
    try {
      this.ws.close();
    } catch {
      // ignore
    }
  }
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function pollUntil(fn, maxMs, intervalMs = 300, label = "condition") {
  const deadline = Date.now() + maxMs;
  while (Date.now() < deadline) {
    const val = await fn();
    if (val) return val;
    await sleep(intervalMs);
  }
  throw new Error(`Timed out after ${Math.round(maxMs / 1000)}s waiting for ${label}`);
}

async function getSavedEndpointSets(cdp) {
  return await cdp.evalJson(`(() => {
    try {
      const raw = localStorage.getItem("BlackOps-catalog-quick-access");
      return raw ? JSON.parse(raw) : null;
    } catch {
      return null;
    }
  })()`);
}

async function ensureEnginesReady(cdp) {
  const launchSetRaw = values["launch-set"];
  const launchActive = values["launch-active-set"];

  let seats = await cdp.invokeTauri("native_harness_list_seats");
  if (seats.length > 0 && launchSetRaw === undefined && !launchActive) {
    return seats;
  }

  if (launchSetRaw !== undefined || launchActive) {
    const store = await getSavedEndpointSets(cdp);
    if (!store || !Array.isArray(store.sets)) {
      throw new Error("No saved Catalog Endpoint sets found in localStorage['BlackOps-catalog-quick-access']");
    }
    const setIdx = launchSetRaw !== undefined ? Number(launchSetRaw) : Number(store.activeSet ?? 0);
    const set = store.sets[setIdx] ?? [];
    if (set.length === 0) {
      throw new Error(`Predefined Endpoint Set #${setIdx} is empty`);
    }
    console.log(
      `[e2e] Launching predefined Endpoint Set #${setIdx} (${set.map((e) => `${e.role.toUpperCase()}:${path.basename(e.path)}`).join(", ")})...`,
    );
    await cdp.evalJson(`(() => {
      window.dispatchEvent(new CustomEvent("BlackOps-navigate-catalog"));
      setTimeout(() => {
        window.dispatchEvent(new CustomEvent("BlackOps-catalog-launch-endpoints", {
          detail: { setIndex: ${setIdx}, endpointIds: ${JSON.stringify(set.map((e) => e.id))} }
        }));
      }, 250);
    })()`);

    seats = await pollUntil(
      async () => {
        const live = await cdp.invokeTauri("native_harness_list_seats");
        return live.length >= set.length ? live : null;
      },
      Math.max(timeoutMs, 180_000),
      1500,
      `Endpoint Set #${setIdx} (${set.length} engine(s)) to reach RUNNING`,
    );
    console.log(`[e2e] All ${seats.length} predefined seat(s) RUNNING.`);
    return seats;
  }

  throw new Error(
    "No RUNNING llama-server engines found. Launch your seats in the app or pass --launch-active-set / --launch-set <N>.",
  );
}

async function openNativeTab(cdp) {
  await cdp.evalJson(`(() => {
    window.dispatchEvent(new CustomEvent("BlackOps-navigate-harness"));
  })()`);
  await pollUntil(
    () => cdp.evalJson(`Boolean(document.querySelector('[data-native-workspace]'))`),
    10_000,
    200,
    "HARNESS workspace mount",
  );
}

async function setUiControls(cdp, { policy, swarmMode }) {
  if (policy) {
    await cdp.invokeTauri("native_harness_set_policy", { mode: policy });
  }
  if (swarmMode) {
    await cdp.invokeTauri("native_harness_set_swarm_mode", { mode: swarmMode });
  }
  // Sync React UI status from backend.
  await cdp.evalJson(`(() => {
    const syncBtn = Array.from(document.querySelectorAll('[data-native-workspace] button'))
      .find((b) => b.textContent?.trim() === 'SYNC');
    syncBtn?.click();
  })()`);
  await sleep(200);
}

async function createAndSelectSession(cdp, cwd, seatId) {
  const detail = await cdp.invokeTauri("native_harness_session_create", { cwd, seatId });
  const sid = detail.meta.id;
  // Refresh sidebar list and click the newly created session so React loads it into state.
  await cdp.evalJson(`(() => {
    const syncBtn = Array.from(document.querySelectorAll('[data-native-workspace] button'))
      .find((b) => b.textContent?.trim() === 'SYNC');
    syncBtn?.click();
  })()`);
  await sleep(350);
  await cdp.evalJson(`(() => {
    const exact = document.querySelector('[data-native-session-row="${sid}"]');
    if (exact) {
      exact.click();
      return;
    }
    const items = Array.from(document.querySelectorAll('[data-native-workspace] [role="button"]'));
    if (items[0]) items[0].click();
  })()`);
  await pollUntil(
    async () => {
      const active = await cdp.evalJson(
        `document.querySelector('[data-native-workspace]')?.getAttribute('data-native-session-id')`,
      );
      return active === sid;
    },
    8_000,
    200,
    `UI selection of session ${sid}`,
  );
  return sid;
}

async function sendPromptViaUi(cdp, promptText) {
  await cdp.evalJson(`(() => {
    const ta = document.querySelector('[data-native-prompt]');
    if (!ta) throw new Error('Composer textarea [data-native-prompt] not found');
    const setter = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set;
    setter.call(ta, ${JSON.stringify(promptText)});
    ta.dispatchEvent(new Event('input', { bubbles: true }));
  })()`);
  await sleep(100);
  await cdp.evalJson(`(() => {
    const btn = document.querySelector('[data-native-send]');
    if (!btn) throw new Error('Send button [data-native-send] not found');
    if (btn.disabled) throw new Error('Send button is disabled');
    btn.click();
  })()`);
}

function makeTinyWav(durationMs = 200, sampleRate = 8000) {
  const numSamples = Math.max(16, Math.floor((sampleRate * durationMs) / 1000));
  const dataBytes = numSamples * 2;
  const buf = Buffer.alloc(44 + dataBytes);
  buf.write("RIFF", 0);
  buf.writeUInt32LE(36 + dataBytes, 4);
  buf.write("WAVE", 8);
  buf.write("fmt ", 12);
  buf.writeUInt32LE(16, 16);
  buf.writeUInt16LE(1, 20); // PCM
  buf.writeUInt16LE(1, 22); // mono
  buf.writeUInt32LE(sampleRate, 24);
  buf.writeUInt32LE(sampleRate * 2, 28);
  buf.writeUInt16LE(2, 32);
  buf.writeUInt16LE(16, 34);
  buf.write("data", 36);
  buf.writeUInt32LE(dataBytes, 40);
  return buf;
}

async function waitForTurnCompletion(cdp, { autoApprove = null, autoProceedPlan = false, autoAnswerQuestion = false, maxMs = timeoutMs } = {}) {
  let approvalsHandled = 0;
  let planReviewsHandled = 0;
  let questionsHandled = 0;
  // Wait briefly for status to enter active (or finish fast).
  await sleep(300);

  await pollUntil(
    async () => {
      const state = await cdp.evalJson(`(() => {
        const ws = document.querySelector('[data-native-workspace]');
        const banner = document.querySelector('[data-native-approval-banner]');
        const planCard = document.querySelector('[data-native-plan-review]');
        const qCard = document.querySelector('[data-native-question-card]');
        const err = ws?.querySelector('[class*="noticeError"]')?.textContent ?? null;
        return {
          status: ws?.getAttribute('data-native-status') ?? 'idle',
          subagents: Number(ws?.getAttribute('data-native-subagent-count') ?? '0'),
          hasApproval: Boolean(banner),
          approvalText: banner?.textContent?.trim() ?? null,
          hasPlanReview: Boolean(planCard),
          hasQuestion: Boolean(qCard),
          errorBanner: err,
        };
      })()`);

      if (state.hasApproval && autoApprove !== null) {
        approvalsHandled += 1;
        const selector = autoApprove ? "[data-native-approve]" : "[data-native-deny]";
        console.log(
          `[e2e] Approval banner detected -> clicking ${autoApprove ? "ALLOW ONCE" : "DENY"} (${state.approvalText})`,
        );
        await cdp.evalJson(`document.querySelector(${JSON.stringify(selector)})?.click()`);
        await sleep(300);
        return false;
      }

      if (state.hasPlanReview && autoProceedPlan) {
        planReviewsHandled += 1;
        console.log("[e2e] Plan Review card detected -> clicking PROCEED");
        await cdp.evalJson(`document.querySelector('[data-native-plan-proceed]')?.click()`);
        await sleep(300);
        return false;
      }

      if (state.hasQuestion && autoAnswerQuestion) {
        questionsHandled += 1;
        console.log("[e2e] Question card detected -> selecting first option and clicking SUBMIT");
        await cdp.evalJson(`(() => {
          const card = document.querySelector('[data-native-question-card]');
          const firstInput = card?.querySelector('input[type="radio"], input[type="checkbox"]');
          if (firstInput) firstInput.click();
          card?.querySelector('[data-native-question-submit]')?.click();
        })()`);
        await sleep(300);
        return false;
      }

      if (state.status === "idle") {
        return { ...state, approvalsHandled, planReviewsHandled, questionsHandled };
      }
      return false;
    },
    maxMs,
    400,
    "turn completion (data-native-status === idle)",
  );

  const errorBanner = await cdp.evalJson(
    `document.querySelector('[data-native-workspace] [class*="noticeError"]')?.textContent ?? null`,
  );
  return { approvalsHandled, planReviewsHandled, questionsHandled, errorBanner };
}

function makeSandbox(name) {
  const dir = path.resolve("tmp", `e2e-${name}-${Date.now()}`);
  fs.mkdirSync(dir, { recursive: true });
  return dir;
}

async function runScenario(cdp, seats, name) {
  cdp.clearErrors();
  const brainSeat = seats.find((s) => s.role === "brain") ?? seats[0];
  const t0 = Date.now();
  let sandbox = null;
  let sessionId = null;

  try {
    if (name === "coding") {
      sandbox = makeSandbox("coding");
      fs.writeFileSync(
        path.join(sandbox, "calc.py"),
        "def add(a, b):\n    return a - b\n\nif __name__ == '__main__':\n    assert add(2, 3) == 5\n    print('PASS')\n",
        "utf8",
      );
      await setUiControls(cdp, { policy: "ask", swarmMode: values["swarm-mode"] });
      sessionId = await createAndSelectSession(cdp, sandbox, brainSeat.seatId);
      await sendPromptViaUi(
        cdp,
        "Read calc.py, fix the bug in add(a, b) using edit_file so it returns a + b, then run `python calc.py` with exec_batch to verify it prints PASS.",
      );
      const { errorBanner } = await waitForTurnCompletion(cdp);
      if (errorBanner) throw new Error(`UI error banner: ${errorBanner}`);
      const content = fs.readFileSync(path.join(sandbox, "calc.py"), "utf8");
      if (!content.includes("a + b")) {
        throw new Error(`Expected calc.py to contain 'a + b', got:\n${content}`);
      }
    } else if (name === "checkpoint-undo") {
      sandbox = makeSandbox("undo");
      const target = path.join(sandbox, "config.txt");
      const original = "MODE=original\nPORT=8080\n";
      fs.writeFileSync(target, original, "utf8");
      await setUiControls(cdp, { policy: "allow", swarmMode: values["swarm-mode"] });
      sessionId = await createAndSelectSession(cdp, sandbox, brainSeat.seatId);
      await sendPromptViaUi(
        cdp,
        "Read config.txt and edit it with edit_file to change MODE=original to MODE=patched.",
      );
      const { errorBanner } = await waitForTurnCompletion(cdp);
      if (errorBanner) throw new Error(`UI error banner: ${errorBanner}`);
      const patched = fs.readFileSync(target, "utf8");
      if (!patched.includes("MODE=patched")) {
        throw new Error(`Expected config.txt to be patched, got:\n${patched}`);
      }
      // Open Checkpoints & Diffs drawer and capture optional screenshot
      const drawerOpen = await cdp.evalJson(`Boolean(document.querySelector('[data-native-diff-drawer]'))`);
      if (!drawerOpen) {
        await cdp.evalJson(`document.querySelector('[data-native-diff-toggle]')?.click()`);
      }
      await pollUntil(
        () => cdp.evalJson(`Boolean(document.querySelector('[data-native-undo-turn]:not(:disabled)'))`),
        8_000,
        200,
        "enabled UNDO TURN button in diff drawer",
      );
      if (values["shot-diff"]) {
        await cdp.screenshot(values["shot-diff"]);
        console.log(`[e2e] Saved diff drawer screenshot -> ${values["shot-diff"]}`);
      }
      await cdp.evalJson(`document.querySelector('[data-native-undo-turn]:not(:disabled)')?.click()`);
      await pollUntil(
        async () => fs.readFileSync(target, "utf8") === original,
        8_000,
        200,
        "config.txt restoration after UNDO TURN",
      );
      // Close drawer cleanly after verifying
      await cdp.evalJson(`document.querySelector('[data-native-diff-toggle]')?.click()`);
    } else if (name === "steer") {
      sandbox = makeSandbox("steer");
      fs.writeFileSync(path.join(sandbox, "notes.txt"), "INITIAL\n", "utf8");
      await setUiControls(cdp, { policy: "allow", swarmMode: values["swarm-mode"] });
      sessionId = await createAndSelectSession(cdp, sandbox, brainSeat.seatId);
      await sendPromptViaUi(
        cdp,
        "First run exec_batch with `ping -n 4 127.0.0.1`, then read notes.txt and reply with one sentence.",
      );
      await pollUntil(
        () =>
          cdp.evalJson(
            `document.querySelector('[data-native-workspace]')?.getAttribute('data-native-status') === 'active'`,
          ),
        10_000,
        150,
        "turn to enter active state for steer",
      );
      await sleep(900);
      await cdp.evalJson(`(() => {
        const ta = document.querySelector('[data-native-prompt]');
        if (!ta) throw new Error('Composer textarea not found during active turn');
        const setter = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set;
        setter.call(ta, 'Include the exact codeword BLACKWELL_STEER_OK in your final reply.');
        ta.dispatchEvent(new Event('input', { bubbles: true }));
      })()`);
      await sleep(100);
      await cdp.evalJson(`document.querySelector('[data-native-steer]')?.click()`);
      const { errorBanner } = await waitForTurnCompletion(cdp);
      if (errorBanner) throw new Error(`UI error banner: ${errorBanner}`);
      const hasSteerTag = await cdp.evalJson(
        `document.querySelector('[data-native-workspace]')?.textContent?.includes('MID-TURN STEER') ?? false`,
      );
      if (!hasSteerTag) {
        throw new Error("Expected MID-TURN STEER entry in timeline after clicking STEER");
      }
    } else if (name === "approval") {
      sandbox = makeSandbox("approval");
      const targetFile = path.join(sandbox, "disposable.txt");
      fs.writeFileSync(targetFile, "safe temp file for recycle approval test\n", "utf8");
      await setUiControls(cdp, { policy: "ask", swarmMode: values["swarm-mode"] });
      sessionId = await createAndSelectSession(cdp, sandbox, brainSeat.seatId);
      await sendPromptViaUi(
        cdp,
        "Move disposable.txt to the Windows Recycle Bin using win_maint with action='recycle' and path='disposable.txt'.",
      );
      const { approvalsHandled, errorBanner } = await waitForTurnCompletion(cdp, {
        autoApprove: true,
      });
      if (errorBanner) throw new Error(`UI error banner: ${errorBanner}`);
      if (approvalsHandled < 1) {
        throw new Error("Expected at least 1 UI approval banner to appear and be approved");
      }
      if (fs.existsSync(targetFile)) {
        throw new Error("disposable.txt still exists after approving win_maint recycle");
      }
    } else if (name === "win-diag") {
      sandbox = makeSandbox("windiag");
      await setUiControls(cdp, { policy: "readonly", swarmMode: values["swarm-mode"] });
      sessionId = await createAndSelectSession(cdp, sandbox, brainSeat.seatId);
      await sendPromptViaUi(
        cdp,
        "Use win_diag_batch in a single call to inspect net_adapters and reg_read on HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion (value ProductName), then report the Windows product name.",
      );
      const { errorBanner } = await waitForTurnCompletion(cdp);
      if (errorBanner) throw new Error(`UI error banner: ${errorBanner}`);
    } else if (name === "cancel") {
      sandbox = makeSandbox("cancel");
      await setUiControls(cdp, { policy: "readonly", swarmMode: values["swarm-mode"] });
      sessionId = await createAndSelectSession(cdp, sandbox, brainSeat.seatId);
      await sendPromptViaUi(
        cdp,
        "Write a very detailed 2000-word essay explaining every layer of the Windows NT kernel architecture without calling any tools.",
      );
      await pollUntil(
        () =>
          cdp.evalJson(
            `document.querySelector('[data-native-workspace]')?.getAttribute('data-native-status') === 'active'`,
          ),
        10_000,
        150,
        "turn to enter active state",
      );
      await sleep(1200);
      await cdp.evalJson(`document.querySelector('[data-native-cancel]')?.click()`);
      await pollUntil(
        () =>
          cdp.evalJson(
            `document.querySelector('[data-native-workspace]')?.getAttribute('data-native-status') === 'idle'`,
          ),
        10_000,
        200,
        "session to return idle after HARD CANCEL",
      );
    } else if (name === "swarm") {
      sandbox = makeSandbox("swarm");
      fs.writeFileSync(path.join(sandbox, "alpha.txt"), "ALPHA=0\n", "utf8");
      fs.writeFileSync(path.join(sandbox, "beta.txt"), "BETA=0\n", "utf8");
      await setUiControls(cdp, { policy: "allow", swarmMode: values["swarm-mode"] });
      sessionId = await createAndSelectSession(cdp, sandbox, brainSeat.seatId);
      await sendPromptViaUi(
        cdp,
        "Use spawn_agents in a single call to spawn two worker subagents in parallel: worker 1 updates ALPHA=0 to ALPHA=42 in alpha.txt, worker 2 updates BETA=0 to BETA=84 in beta.txt. Then call wait_agents (mode='all') and report both results.",
      );
      const { errorBanner } = await waitForTurnCompletion(cdp, {
        maxMs: Math.max(timeoutMs, 240_000),
      });
      if (errorBanner) throw new Error(`UI error banner: ${errorBanner}`);
      const a = fs.readFileSync(path.join(sandbox, "alpha.txt"), "utf8");
      const b = fs.readFileSync(path.join(sandbox, "beta.txt"), "utf8");
      if (!a.includes("ALPHA=42") || !b.includes("BETA=84")) {
        throw new Error(`Expected ALPHA=42 and BETA=84; got alpha=${a.trim()} beta=${b.trim()}`);
      }
    } else if (name === "plan-handoff") {
      sandbox = makeSandbox("plan-handoff");
      const target = path.join(sandbox, "plan_target.txt");
      fs.writeFileSync(target, "STATE=before\n", "utf8");
      await setUiControls(cdp, { policy: "allow", swarmMode: values["swarm-mode"] });
      sessionId = await createAndSelectSession(cdp, sandbox, brainSeat.seatId);
      await sendPromptViaUi(
        cdp,
        "/plan Inspect plan_target.txt, call exit_plan_mode with a 2-step plan to change STATE=before to STATE=after, then after approval edit plan_target.txt and report done.",
      );
      const { planReviewsHandled, errorBanner } = await waitForTurnCompletion(cdp, {
        autoProceedPlan: true,
        maxMs: Math.max(timeoutMs, 240_000),
      });
      if (errorBanner) throw new Error(`UI error banner: ${errorBanner}`);
      if (planReviewsHandled < 1) {
        throw new Error("Expected Plan Review card ([data-native-plan-review]) to appear and proceed");
      }
      const updated = fs.readFileSync(target, "utf8");
      if (!updated.includes("STATE=after")) {
        throw new Error(`Expected plan_target.txt to contain STATE=after, got:\n${updated}`);
      }
    } else if (name === "bg-task") {
      sandbox = makeSandbox("bg-task");
      await setUiControls(cdp, { policy: "allow", swarmMode: values["swarm-mode"] });
      sessionId = await createAndSelectSession(cdp, sandbox, brainSeat.seatId);
      await sendPromptViaUi(
        cdp,
        "Run exec_batch with cmds=['ping -n 30 127.0.0.1'], wait_ms_before_async=600, is_daemon=true, then immediately reply with the task id.",
      );
      await pollUntil(
        () => cdp.evalJson(`Boolean(document.querySelector('[data-native-tasks-trigger]'))`),
        Math.max(timeoutMs, 60_000),
        400,
        "TASKS indicator pill ([data-native-tasks-trigger])",
      );
      await cdp.evalJson(`document.querySelector('[data-native-tasks-trigger]')?.click()`);
      await pollUntil(
        () => cdp.evalJson(`Boolean(document.querySelector('[data-native-task-kill]'))`),
        10_000,
        250,
        "KILL button in background tasks popover",
      );
      await cdp.evalJson(`document.querySelector('[data-native-task-kill]')?.click()`);
      await pollUntil(
        async () => {
          const tasks = await cdp.invokeTauri("native_harness_tasks_list", { sessionId });
          return Array.isArray(tasks) && tasks.every((t) => t.status !== "running");
        },
        10_000,
        300,
        "background task termination after KILL",
      );
      await waitForTurnCompletion(cdp, { maxMs: 60_000 });
    } else if (name === "ask-question") {
      sandbox = makeSandbox("ask-question");
      await setUiControls(cdp, { policy: "readonly", swarmMode: values["swarm-mode"] });
      sessionId = await createAndSelectSession(cdp, sandbox, brainSeat.seatId);
      await sendPromptViaUi(
        cdp,
        "Call ask_question with one single-select question asking which build profile to use (options: ['debug', 'release']), then echo the chosen option.",
      );
      const { questionsHandled, errorBanner } = await waitForTurnCompletion(cdp, {
        autoAnswerQuestion: true,
        maxMs: Math.max(timeoutMs, 180_000),
      });
      if (errorBanner) throw new Error(`UI error banner: ${errorBanner}`);
      if (questionsHandled < 1) {
        throw new Error("Expected ask_question card ([data-native-question-card]) to appear and submit");
      }
    } else if (name === "audio-media") {
      sandbox = makeSandbox("audio-media");
      const wavPath = path.join(sandbox, "tone.wav");
      fs.writeFileSync(wavPath, makeTinyWav(200, 8000));
      const staged = await cdp.invokeTauri("native_harness_stage_media_paths", {
        paths: [wavPath],
      });
      if (!staged?.items?.length || staged.items[0].kind !== "audio") {
        throw new Error(`Expected staged audio item for tone.wav, got: ${JSON.stringify(staged)}`);
      }
      await setUiControls(cdp, { policy: "readonly", swarmMode: values["swarm-mode"] });
      sessionId = await createAndSelectSession(cdp, sandbox, brainSeat.seatId);
      const audioSeat = seats.find((s) => s.audio) ?? brainSeat;
      await cdp.invokeTauri("native_harness_turn_start", {
        sessionId,
        userText: "Acknowledge the attached audio file briefly.",
        seatId: audioSeat.seatId,
        attachments: [
          {
            kind: staged.items[0].kind,
            mime: staged.items[0].mime,
            name: staged.items[0].name,
            sizeBytes: staged.items[0].sizeBytes,
            source: staged.items[0].source,
          },
        ],
      });
      await pollUntil(
        () =>
          cdp.evalJson(`Boolean(document.querySelector('[data-native-media-kind="audio"]'))`),
        10_000,
        250,
        "rendered audio attachment chip in timeline",
      );
      const { errorBanner } = await waitForTurnCompletion(cdp, { maxMs: 90_000 });
      if (errorBanner) throw new Error(`UI error banner: ${errorBanner}`);
    } else if (name === "custom") {
      const ws = values.workspace ? path.resolve(values.workspace) : makeSandbox("custom");
      const prompt = values.prompt;
      if (!prompt) throw new Error("custom suite requires --prompt '...'");
      await setUiControls(cdp, { policy: values.policy, swarmMode: values["swarm-mode"] });
      sessionId = await createAndSelectSession(cdp, ws, brainSeat.seatId);
      await sendPromptViaUi(cdp, prompt);
      const { errorBanner } = await waitForTurnCompletion(cdp, { autoApprove: true });
      if (errorBanner) throw new Error(`UI error banner: ${errorBanner}`);
    } else {
      throw new Error(`Unknown scenario: ${name}`);
    }

    const metrics = sessionId
      ? await cdp.invokeTauri("native_harness_export_metrics", {
          sessionId,
          verifyAudit: true,
        })
      : null;

    if (metrics && metrics.auditChainVerified === false) {
      throw new Error("audit.jsonl hash-chain verification FAILED");
    }
    if (cdp.exceptions.length > 0) {
      throw new Error(`Uncaught WebView exceptions: ${cdp.exceptions.join(" | ")}`);
    }

    return {
      scenario: name,
      ok: true,
      elapsedMs: Date.now() - t0,
      sessionId,
      sandbox,
      metrics,
      consoleErrors: [...cdp.consoleErrors],
    };
  } catch (err) {
    return {
      scenario: name,
      ok: false,
      elapsedMs: Date.now() - t0,
      sessionId,
      sandbox,
      error: err instanceof Error ? err.message : String(err),
      consoleErrors: [...cdp.consoleErrors],
      exceptions: [...cdp.exceptions],
    };
  }
}

const KV_HIT_TARGET_PCT = 85;
// Minimal valid 1x1 transparent PNG (68 bytes).
const TINY_PNG_BASE64 =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgAAEAAQABDQottAAAAABJRU5ErkJggg==";

async function probeMultimodalToolAttachment(seats) {
  const visionSeat = seats.find((s) => s.vision && Number(s.port) > 0);
  if (!visionSeat) {
    return {
      check: "multimodal_role_tool_probe",
      status: "SKIPPED",
      seatId: null,
      httpStatus: null,
      detail: "No running local vision seat found",
    };
  }

  const url = `http://127.0.0.1:${visionSeat.port}/v1/chat/completions`;
  const payload = {
    model: visionSeat.modelName || "local",
    stream: false,
    max_tokens: 1,
    messages: [
      { role: "system", content: "Reply briefly." },
      { role: "user", content: "Inspect the tool image." },
      {
        role: "assistant",
        content: null,
        tool_calls: [
          {
            id: "probe_call_1",
            type: "function",
            function: { name: "read_file", arguments: "{\"path\":\"probe.png\"}" },
          },
        ],
      },
      {
        role: "tool",
        tool_call_id: "probe_call_1",
        name: "read_file",
        content: [
          {
            type: "image_url",
            image_url: { url: `data:image/png;base64,${TINY_PNG_BASE64}` },
          },
          { type: "text", text: "1x1 PNG probe attachment." },
        ],
      },
    ],
  };

  try {
    const res = await fetch(url, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
      signal: AbortSignal.timeout(15_000),
    });
    const text = (await res.text()).replace(/\s+/g, " ").trim().slice(0, 240);
    if (res.ok) {
      return {
        check: "multimodal_role_tool_probe",
        status: "PASS",
        seatId: visionSeat.seatId,
        port: visionSeat.port,
        httpStatus: res.status,
        detail: "llama-server accepted role:'tool' multimodal content array",
      };
    }
    return {
      check: "multimodal_role_tool_probe",
      status: "FALLBACK_NEEDED",
      seatId: visionSeat.seatId,
      port: visionSeat.port,
      httpStatus: res.status,
      detail: text || `HTTP ${res.status}`,
    };
  } catch (err) {
    return {
      check: "multimodal_role_tool_probe",
      status: "SKIPPED",
      seatId: visionSeat.seatId,
      port: visionSeat.port,
      httpStatus: null,
      detail: err instanceof Error ? err.message : String(err),
    };
  }
}

function printSummaryTable(rows) {
  const wCheck = Math.max(12, ...rows.map((r) => r.name.length));
  const wStatus = Math.max(6, ...rows.map((r) => r.status.length));
  const pad = (s, n) => String(s).padEnd(n, " ");
  console.log(`\n${pad("CHECK", wCheck)}  ${pad("STATUS", wStatus)}  DETAIL`);
  console.log(`${"-".repeat(wCheck)}  ${"-".repeat(wStatus)}  ${"-".repeat(36)}`);
  for (const r of rows) {
    console.log(`${pad(r.name, wCheck)}  ${pad(r.status, wStatus)}  ${r.detail}`);
  }
}

async function main() {
  const cdp = await CdpClient.connect(cdpPort);
  try {
    if (suite === "list-sets") {
      const store = await getSavedEndpointSets(cdp);
      const seats = await cdp.invokeTauri("native_harness_list_seats");
      console.log("=== LIVE RUNNING SEATS ===");
      if (seats.length === 0) {
        console.log("  (none)");
      } else {
        for (const s of seats) {
          console.log(
            `  ${s.seatId}  ${s.alias}  role=${s.role}  port=${s.port}  P=${s.parallel}  ctx=${s.slotCtx}  reasoning=[${s.reasoningLevels.join(",")}]`,
          );
        }
      }
      console.log("\n=== PREDEFINED CATALOG ENDPOINT SETS ===");
      const sets = store?.sets ?? [];
      sets.forEach((set, idx) => {
        if (!set || set.length === 0) return;
        const activeMark = idx === store.activeSet ? " *ACTIVE*" : "";
        const desc = set.map((e) => `${e.role.toUpperCase()}:${path.basename(e.path)}`).join(" + ");
        console.log(`  Set #${idx}${activeMark}: ${desc}`);
      });
      return;
    }

    const seats = await ensureEnginesReady(cdp);
    await openNativeTab(cdp);

    const plan =
      suite === "parity"
        ? ["plan-handoff", "bg-task", "ask-question", "audio-media", "coding"]
        : suite === "all"
          ? ["coding", "checkpoint-undo", "approval", "win-diag", "cancel", "steer", "swarm"]
          : [suite];
    const results = [];
    try {

    for (const sc of plan) {
      console.log(`\n=== Running scenario: ${sc} ===`);
      const res = await runScenario(cdp, seats, sc);
      results.push(res);
      if (res.ok) {
        const kv = res.metrics ? `${res.metrics.avgCacheHitPct?.toFixed(0) ?? "?"}% KV` : "";
        const tools = res.metrics
          ? `${res.metrics.toolCallsOk}/${res.metrics.toolCallsTotal} tools ok`
          : "";
        const subs = res.metrics?.subagentCount
          ? ` · ${res.metrics.subagentCompleted}/${res.metrics.subagentCount} subagents`
          : "";
        console.log(`[PASS] ${sc} (${res.elapsedMs}ms) ${kv} · ${tools}${subs}`);
      } else {
        console.error(`[FAIL] ${sc} (${res.elapsedMs}ms): ${res.error}`);
      }
    }

    let kvGate = null;
    let multimodalProbe = null;
    if (suite === "parity") {
      const codingRes = results.find((r) => r.scenario === "coding");
      const kvPct =
        codingRes?.ok && typeof codingRes.metrics?.avgCacheHitPct === "number"
          ? codingRes.metrics.avgCacheHitPct
          : null;
      const kvPass = kvPct !== null && kvPct >= KV_HIT_TARGET_PCT;
      kvGate = {
        check: "kv_cache_hit_rate",
        targetPct: KV_HIT_TARGET_PCT,
        measuredPct: kvPct,
        status: kvPass ? "PASS" : "FAIL",
        detail:
          kvPct === null
            ? "No coding scenario KV metric recorded"
            : `${kvPct.toFixed(1)}% (target >= ${KV_HIT_TARGET_PCT}%)`,
      };
      multimodalProbe = await probeMultimodalToolAttachment(seats);

      const tableRows = results.map((r) => ({
        name: r.scenario,
        status: r.ok ? "PASS" : "FAIL",
        detail: r.ok
          ? `${r.elapsedMs}ms${typeof r.metrics?.avgCacheHitPct === "number" ? ` · ${r.metrics.avgCacheHitPct.toFixed(1)}% KV` : ""}`
          : r.error ?? "failed",
      }));
      tableRows.push({ name: kvGate.check, status: kvGate.status, detail: kvGate.detail });
      tableRows.push({
        name: multimodalProbe.check,
        status: multimodalProbe.status,
        detail: multimodalProbe.httpStatus
          ? `HTTP ${multimodalProbe.httpStatus} · ${multimodalProbe.detail}`
          : multimodalProbe.detail,
      });
      printSummaryTable(tableRows);
    }

    if (values["shot-popover"]) {
      await cdp.evalJson(`document.querySelector('[data-native-settings-trigger]')?.click()`);
      await sleep(250);
      await cdp.screenshot(values["shot-popover"]);
      console.log(`[e2e] Saved settings popover screenshot -> ${values["shot-popover"]}`);
      await cdp.evalJson(`document.querySelector('[data-native-settings-trigger]')?.click()`);
      await sleep(150);
    }

    if (values.shot) {
      await cdp.screenshot(values.shot);
      console.log(`[e2e] Saved screenshot -> ${values.shot}`);
    }

    const failed = results.filter((r) => !r.ok);
    const kvFailed = kvGate !== null && kvGate.status === "FAIL";
    const overallPass = failed.length === 0 && !kvFailed;

    const reportPath =
      values.out ?? path.resolve("tmp", `native-harness-e2e-${Date.now()}.json`);
    fs.mkdirSync(path.dirname(path.resolve(reportPath)), { recursive: true });
    const report =
      suite === "parity"
        ? {
            timestamp: new Date().toISOString(),
            suite,
            overallStatus: overallPass ? "PASS" : "FAIL",
            kvCacheGate: kvGate,
            multimodalToolProbe: multimodalProbe,
            seats,
            results,
          }
        : { timestamp: new Date().toISOString(), seats, results };
    fs.writeFileSync(reportPath, JSON.stringify(report, null, 2) + "\n", "utf8");
    console.log(`\nReport written to ${reportPath}`);

    if (!overallPass) {
      process.exitCode = 1;
    }
    } finally {
      if (!values["keep-sessions"]) {
        for (const r of results) {
          if (r.sessionId) {
            await cdp
              .invokeTauri("native_harness_session_delete", { sessionId: r.sessionId })
              .catch(() => {});
          }
          if (r.sandbox) {
            try {
              fs.rmSync(r.sandbox, { recursive: true, force: true });
            } catch {
              // ignore cleanup errors on locked temp files
            }
          }
        }
        await cdp
          .evalJson(`(() => {
            const syncBtn = Array.from(document.querySelectorAll('[data-native-workspace] button'))
              .find((b) => b.textContent?.trim() === 'SYNC');
            syncBtn?.click();
          })()`)
          .catch(() => {});
      }
    }
  } finally {
    cdp.close();
  }
  process.exit(process.exitCode ?? 0);
}

main().catch((err) => {
  console.error(`[e2e] FATAL: ${err instanceof Error ? err.message : String(err)}`);
  process.exit(1);
});
