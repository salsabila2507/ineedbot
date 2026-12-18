#!/usr/bin/env node
// End-to-end probe for hand: real ineedbot-node, real HTTP/WS protocol,
// fake `adb` fixture (records every call, serves synthetic Android screens) and
// a fake OpenAI-compatible vision endpoint that answers with scripted actions.
//
//   node scripts/probe-hand.mjs [--out DIR]
//
// Exits non-zero when a check fails. Screenshots received over the socket are
// written to the output directory as evidence.

import { spawn } from "node:child_process";
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import os from "node:os";
import { fileURLToPath } from "node:url";

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const BIN = process.env.NODE_BIN || path.join(repo, "target/debug/ineedbot-node");
const TOKEN = "probe-token";
const FAKE_ADB = path.join(repo, "scripts/fixtures/fake-adb.sh");
const outDir =
  process.argv[process.argv.indexOf("--out") + 1] !== undefined && process.argv.includes("--out")
    ? path.resolve(process.argv[process.argv.indexOf("--out") + 1])
    : path.join(os.homedir(), ".capy/work/hand-proof");

const results = [];
function check(name, ok, detail = "") {
  results.push({ name, ok: !!ok, detail });
  console.log(`${ok ? "PASS" : "FAIL"}  ${name}${detail ? ` — ${detail}` : ""}`);
}

if (!fs.existsSync(BIN)) {
  console.error(`binary tidak ada: ${BIN} (jalankan cargo build -p ineedbot-node)`);
  process.exit(2);
}
fs.mkdirSync(outDir, { recursive: true });

// ---------- fake vision model ----------
const queues = new Map(); // goal -> scripted answers
const delays = new Map(); // goal -> ms to wait before answering
const modelCalls = [];
let modelPort = 0;

const modelServer = http.createServer((req, res) => {
  let body = "";
  req.on("data", (c) => (body += c));
  req.on("end", () => {
    let parsed = {};
    try {
      parsed = JSON.parse(body);
    } catch {
      parsed = {};
    }
    const content = parsed?.messages?.at(-1)?.content ?? [];
    const textPart = Array.isArray(content)
      ? content.find((c) => c.type === "text")?.text ?? ""
      : String(content);
    const imagePart = Array.isArray(content)
      ? content.find((c) => c.type === "image_url")?.image_url?.url ?? ""
      : "";
    const goal = /Tujuan:\s*(.+)/.exec(textPart)?.[1]?.trim() ?? "";
    modelCalls.push({
      goal,
      model: parsed.model,
      protocol: parsed.stream === false ? "chat/completions" : "stream",
      hasImage: imagePart.startsWith("data:image/png;base64,"),
      imageB64Len: imagePart.length,
      text: textPart,
    });
    const queue = queues.get(goal) ?? [];
    const answer = queue.length ? queue.shift() : JSON.stringify({ type: "done" });
    const reply = () => {
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify({ choices: [{ message: { role: "assistant", content: answer } }] }));
    };
    const delay = delays.get(goal) ?? 0;
    if (delay > 0) setTimeout(reply, delay);
    else reply();
  });
});

// ---------- node under test ----------
function freePort() {
  return new Promise((resolve) => {
    const s = http.createServer();
    s.listen(0, "127.0.0.1", () => {
      const { port } = s.address();
      s.close(() => resolve(port));
    });
  });
}

async function startNode(env = {}) {
  const port = await freePort();
  const workdir = fs.mkdtempSync(path.join(os.tmpdir(), "ineedbot-probe-"));
  const proc = spawn(BIN, [], {
    cwd: workdir,
    env: {
      ...process.env,
      INEEDBOT_BIND: `127.0.0.1:${port}`,
      INEEDBOT_TOKEN: TOKEN,
      INEEDBOT_WORKDIR: workdir,
      INEEDBOT_ADB: FAKE_ADB,
      INEEDBOT_ADB_SERIAL: "emulator-5554",
      INEED_SERVE_URL: "http://127.0.0.1:1", // keep the bridge out of the way
      RUST_LOG: "ineedbot_node=warn",
      ...env,
    },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let log = "";
  proc.stdout.on("data", (d) => (log += d));
  proc.stderr.on("data", (d) => (log += d));
  for (let i = 0; i < 100; i++) {
    try {
      const r = await fetch(`http://127.0.0.1:${port}/health`);
      if (r.ok) return { port, workdir, proc, log: () => log, stop: () => proc.kill("SIGKILL") };
    } catch {}
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error(`node gagal start di port ${port}: ${log.slice(-800)}`);
}

function resetAdbFixture(workdir) {
  const log = path.join(workdir, "fake-adb.log");
  const state = path.join(workdir, "fake-adb.state");
  fs.writeFileSync(log, "");
  fs.writeFileSync(state, "0");
  for (const suffix of [".focus", ".text", ".polls", ".attempts"]) {
    fs.rmSync(state + suffix, { force: true });
  }
  return { log, state };
}

const typedField = (workdir) => {
  try {
    return fs.readFileSync(path.join(workdir, "fake-adb.state.text"), "utf8");
  } catch {
    return "<tidak ada>";
  }
};

function adbCalls(logPath) {
  return fs
    .readFileSync(logPath, "utf8")
    .split("\n")
    .filter((l) => l.trim().length > 0);
}

function runHand({ port, goal, maxSteps = 6, screenshotEvery = 1, approved = false, closeAfterMs = 0 }) {
  return new Promise((resolve) => {
    const ws = new WebSocket(`ws://127.0.0.1:${port}/ws?token=${TOKEN}`);
    const events = [];
    let settled = false;
    const finish = (timedOut = false) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      clearTimeout(closer);
      try {
        ws.close();
      } catch {}
      resolve({ events, timedOut });
    };
    const timer = setTimeout(() => finish(true), 90_000);
    // Simulates the app going away mid-run: the socket closes while the loop is
    // still working, and nothing may reach the device afterwards.
    const closer = closeAfterMs > 0 ? setTimeout(() => finish(false), closeAfterMs) : null;
    ws.onopen = () =>
      ws.send(
        JSON.stringify({
          type: "hand",
          session_id: "hand-probe",
          goal,
          max_steps: maxSteps,
          screenshot_every: screenshotEvery,
          byok: {
            provider: "custom_open_ai",
            api_key: "probe-key",
            model: "fake-vision",
            base_url: `http://127.0.0.1:${modelPort}/v1`,
          },
          approved,
        })
      );
    ws.onmessage = (ev) => {
      const event = JSON.parse(ev.data);
      events.push(event);
      if (event.type === "done" || event.type === "error") setTimeout(() => finish(false), 60);
    };
    ws.onerror = () => finish(false);
  });
}

function saveFrames(name, events) {
  let i = 0;
  for (const event of events) {
    if (event.type !== "hand_frame") continue;
    i += 1;
    const file = path.join(outDir, `${name}-${String(i).padStart(2, "0")}.png`);
    fs.writeFileSync(file, Buffer.from(event.image_b64, "base64"));
  }
  return i;
}

const types = (events) => events.map((e) => e.type);

// ---------- checks ----------
async function main() {
  await new Promise((resolve) => modelServer.listen(0, "127.0.0.1", resolve));
  modelPort = modelServer.address().port;
  console.log(`fake vision model: http://127.0.0.1:${modelPort}/v1`);
  console.log(`node binary: ${BIN}\n`);

  const node = await startNode();
  const { log: adbLog } = resetAdbFixture(node.workdir);
  const base = `http://127.0.0.1:${node.port}`;
  const auth = { authorization: `Bearer ${TOKEN}` };

  // --- GET /screen ---
  const screenRes = await fetch(`${base}/screen`, { headers: auth });
  const screen = await screenRes.json();
  check("GET /screen 200", screenRes.status === 200, `status ${screenRes.status}`);
  check("GET /screen returns a PNG with size", screen.ok && screen.width === 1080 && screen.height === 2400, `${screen.width}x${screen.height}, ${screen.bytes} byte`);
  const png = Buffer.from(screen.image_b64 ?? "", "base64");
  check("GET /screen payload is a real PNG", png.subarray(0, 8).equals(Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])));
  check("screencap went through adb exec-out", adbCalls(adbLog).some((l) => l.includes("exec-out screencap -p")), adbCalls(adbLog)[0] ?? "");

  const unauthorized = await fetch(`${base}/screen`);
  check("GET /screen without token is 401", unauthorized.status === 401, `status ${unauthorized.status}`);

  // --- POST /act ---
  const post = (body, qs = "") =>
    fetch(`${base}/act${qs}`, { method: "POST", headers: { ...auth, "content-type": "application/json" }, body: JSON.stringify(body) });

  const tap = await post({ type: "tap", x: 170, y: 420 });
  const tapBody = await tap.json();
  check("POST /act tap 200", tap.status === 200 && tapBody.ok, JSON.stringify(tapBody));
  check("tap reached the device", adbCalls(adbLog).some((l) => l.includes("shell input tap 170 420")), adbCalls(adbLog).at(-1) ?? "");

  const oob = await post({ type: "tap", x: 5000, y: 9000 });
  const oobBody = await oob.json();
  check("POST /act off-screen tap is 400", oob.status === 400, JSON.stringify(oobBody));
  check("off-screen tap never reached adb", !adbCalls(adbLog).some((l) => l.includes("input tap 5000")));

  const bad = await post({ type: "double_click", x: 1, y: 1 });
  check("POST /act unknown action is 400", bad.status === 400, `status ${bad.status}`);

  // Typed text stays one quoted argument: adb shell must not see a new command.
  const injected = await post({ type: "type", text: "it's; rm -rf / $(reboot)", target: "kotak pencarian" });
  const injectedLine = adbCalls(adbLog).filter((l) => l.includes("input text")).at(-1) ?? "";
  check(
    "typed text reaches adb as one quoted argument",
    injected.status === 200 && injectedLine.endsWith("input text 'it'\\''s;%srm%s-rf%s/%s$(reboot)'"),
    injectedLine
  );

  await post({ type: "type", text: "diskon 100%", target: "kotak pencarian" });
  const percentLine = adbCalls(adbLog).filter((l) => l.includes("input text")).at(-1) ?? "";
  check("a literal % is not doubled", percentLine.endsWith("input text 'diskon%s100%'"), percentLine);

  // scroll must travel the requested distance across the middle of the screen.
  const scrolled = await post({ type: "scroll", dx: 800, dy: 0 });
  const scrollLine = adbCalls(adbLog).filter((l) => l.includes("input swipe")).at(-1) ?? "";
  check(
    "scroll dx=800 travels 800 px across the screen",
    scrolled.status === 200 && scrollLine.endsWith("input swipe 140 1200 940 1200 300"),
    scrollLine
  );

  // --- typing: tap the field, wait for focus, verify the result ---
  resetAdbFixture(node.workdir);
  const typeStarted = Date.now();
  const typed = await post({ type: "type", text: "Andi Uji", target: "nama", x: 540, y: 700 });
  const typedBody = await typed.json();
  const typeMs = Date.now() - typeStarted;
  const typeCalls = adbCalls(adbLog);
  const tapAt = typeCalls.findIndex((l) => l.includes("input tap 540 700"));
  const textAt = typeCalls.findIndex((l) => l.includes("input text"));
  check(
    "type is verified against the field",
    typed.status === 200 && /terverifikasi/.test(typedBody.result ?? ""),
    JSON.stringify(typedBody)
  );
  check(
    "type taps the field before the first character",
    tapAt >= 0 && textAt > tapAt,
    typeCalls.slice(0, 6).join(" | ")
  );
  check("the field holds exactly the text that was sent", typedField(node.workdir) === "Andi Uji", JSON.stringify(typedField(node.workdir)));
  check("the focus wait stops as soon as the IME is ready", typeMs < 900, `${typeMs} ms`);

  // A tap must not inherit the typing pause.
  resetAdbFixture(node.workdir);
  const plainTapStarted = Date.now();
  await post({ type: "tap", x: 170, y: 420 });
  const plainTapMs = Date.now() - plainTapStarted;
  check(
    "a tap does not wait for focus",
    plainTapMs < 250 && !adbCalls(adbLog).some((l) => l.includes("dumpsys")),
    `${plainTapMs} ms`
  );

  // A device that never reports focus: the wait is bounded, the text still goes.
  const neverNode = await startNode({ FAKE_ADB_IME: "never" });
  const neverStarted = Date.now();
  const neverRes = await fetch(`http://127.0.0.1:${neverNode.port}/act`, {
    method: "POST",
    headers: auth,
    body: JSON.stringify({ type: "type", text: "halo", x: 100, y: 200 }),
  });
  const neverMs = Date.now() - neverStarted;
  check(
    "the focus wait is bounded when the IME never reports",
    neverRes.status === 200 && neverMs >= 1400 && neverMs < 3500,
    `${neverMs} ms, status ${neverRes.status}`
  );
  neverNode.stop();

  // A device that drops the first character: one retry must recover the text.
  const dropNode = await startNode({ FAKE_ADB_DROP_FIRST: "1" });
  const dropRes = await fetch(`http://127.0.0.1:${dropNode.port}/act`, {
    method: "POST",
    headers: auth,
    body: JSON.stringify({ type: "type", text: "Andi Uji", target: "nama", x: 540, y: 700 }),
  });
  const dropBody = await dropRes.json();
  const dropLog = fs.readFileSync(path.join(dropNode.workdir, "fake-adb.log"), "utf8").split("\n");
  check(
    "a dropped first character is retried once and recovered",
    dropRes.status === 200 &&
      /terverifikasi/.test(dropBody.result ?? "") &&
      dropLog.filter((l) => l.includes("input text")).length === 2 &&
      typedField(dropNode.workdir) === "Andi Uji",
    `${JSON.stringify(dropBody)} field=${JSON.stringify(typedField(dropNode.workdir))}`
  );
  dropNode.stop();

  const longText = await post({ type: "type", text: "a".repeat(4001), target: "kotak pencarian" });
  const longBody = await longText.json();
  check(
    "text over 4000 chars is rejected as a bad action, not as a dead device",
    longText.status === 400 && /melebihi batas/.test(longBody.error ?? ""),
    `${longText.status} ${longBody.error ?? ""}`
  );

  const typeCreds = await post({ type: "type", text: "hunter2", target: "Password" });
  const credsBody = await typeCreds.json();
  check("POST /act typing a password is 403 without approval", typeCreds.status === 403, JSON.stringify(credsBody));

  const typeApproved = await post({ type: "type", text: "hunter2", target: "Password" }, "?approved=1");
  check("POST /act typing a password is allowed with ?approved=1", typeApproved.status === 200, `status ${typeApproved.status}`);
  const typeApprovedWord = await post({ type: "type", text: "hunter2", target: "Password" }, "?approved=true");
  check("POST /act accepts ?approved=true too", typeApprovedWord.status === 200, `status ${typeApprovedWord.status}`);
  check("approved text reached adb", adbCalls(adbLog).some((l) => l.includes("input text")));

  const auditFile = path.join(node.workdir, ".ineedbot_state", "hand_audit.jsonl");
  const auditRaw = fs.existsSync(auditFile) ? fs.readFileSync(auditFile, "utf8") : "";
  check("audit log recorded the actions", auditRaw.includes('"outcome":"ok"') && auditRaw.includes('"outcome":"rejected"'));
  check("audit log never contains the typed secret", !auditRaw.includes("hunter2"));

  // --- the loop: success ---
  resetAdbFixture(node.workdir);
  const goalOk = "buka aplikasi Pengaturan dan buka menu About";
  queues.set(goalOk, [
    JSON.stringify({ thought: "Ikon Pengaturan ada di kiri atas", action: { type: "tap", x: 170, y: 420 } }),
    JSON.stringify({ thought: "Menu Tentang ponsel terlihat", action: { type: "tap", x: 540, y: 960 } }),
    JSON.stringify({ thought: "Halaman About terbuka", action: { type: "done", note: "Menu Tentang ponsel terbuka, versi Android 14." } }),
  ]);
  const okRun = await runHand({ port: node.port, goal: goalOk, maxSteps: 6 });
  check("loop ends with done within the budget", !okRun.timedOut && okRun.events.at(-1)?.type === "done", JSON.stringify(types(okRun.events)));
  check("loop emitted started → frame → step → done", types(okRun.events).includes("started") && types(okRun.events).includes("hand_frame") && types(okRun.events).filter((t) => t === "hand_step").length === 3);
  const firstStep = okRun.events.find((e) => e.type === "hand_step");
  check("step carries the action and the model note", firstStep?.action === "tap 170,420" && String(firstStep?.note).includes("Pengaturan"), JSON.stringify(firstStep));
  const frames = saveFrames("loop", okRun.events);
  check("frames received and saved as PNG", frames >= 2, `${frames} frame → ${outDir}`);
  check("loop tapped the device twice", adbCalls(adbLog).filter((l) => l.includes("shell input tap")).length === 2, adbCalls(adbLog).filter((l) => l.includes("input tap")).join(" | "));
  check("model got a real screenshot each step", modelCalls.slice(-3).every((c) => c.hasImage && c.imageB64Len > 10_000), `b64 len ${modelCalls.at(-1)?.imageB64Len}`);
  check("done event lists the actions that ran", okRun.events.at(-1)?.type === "done" && (okRun.events.at(-1)?.changed ?? []).length === 2, JSON.stringify(okRun.events.at(-1)?.changed));

  const screenshotEveryRun = await (async () => {
    resetAdbFixture(node.workdir);
    const goal = "frame tiap dua langkah";
    queues.set(goal, [
      JSON.stringify({ action: { type: "tap", x: 10, y: 10 } }),
      JSON.stringify({ action: { type: "tap", x: 20, y: 20 } }),
      JSON.stringify({ action: { type: "done", note: "selesai" } }),
    ]);
    return runHand({ port: node.port, goal, maxSteps: 5, screenshotEvery: 2 });
  })();
  const everyFrames = screenshotEveryRun.events.filter((e) => e.type === "hand_frame").length;
  check("screenshot_every=2 sends fewer frames", everyFrames >= 1 && everyFrames <= 3, `${everyFrames} frame`);

  // --- failure: the model answers prose ---
  resetAdbFixture(node.workdir);
  const goalNoJson = "jawaban model bukan json";
  queues.set(goalNoJson, ["Saya akan membuka Pengaturan lalu menekan About."]);
  const noJsonRun = await runHand({ port: node.port, goal: goalNoJson, maxSteps: 5 });
  const noJsonError = noJsonRun.events.find((e) => e.type === "error")?.text ?? "";
  check("non-JSON answer stops the run with an error", noJsonRun.events.at(-1)?.type === "error", noJsonError);
  check("the error names the invalid model answer", noJsonError.includes("tidak mengembalikan satu objek JSON aksi yang valid"), "");
  check("no action ran after the invalid answer", adbCalls(adbLog).filter((l) => l.includes("shell input")).length === 0);

  // --- failure: an action the model merely describes must not run ---
  resetAdbFixture(node.workdir);
  const goalQuoted = "aksi yang cuma disebut di prosa";
  queues.set(goalQuoted, ['Saya tidak akan menekan {"type":"tap","x":999,"y":888} di situ.']);
  const quotedRun = await runHand({ port: node.port, goal: goalQuoted, maxSteps: 3 });
  check(
    "an action quoted in prose is refused, not executed",
    quotedRun.events.at(-1)?.type === "error" &&
      !adbCalls(adbLog).some((l) => l.includes("input tap 999")),
    String(quotedRun.events.at(-1)?.text).slice(0, 160)
  );
  const quotedAudit = fs.existsSync(auditFile) ? fs.readFileSync(auditFile, "utf8") : "";
  check(
    "the audit keeps only the length of a bad answer",
    quotedAudit.includes("karakter tidak bisa diparse") && !quotedAudit.includes("tidak akan menekan"),
    quotedAudit.trim().split("\n").at(-1) ?? ""
  );

  // --- failure: two actions in one answer ---
  resetAdbFixture(node.workdir);
  const goalTwo = "dua aksi sekaligus";
  queues.set(goalTwo, [
    '{"action":{"type":"tap","x":11,"y":11}}\n{"action":{"type":"tap","x":22,"y":22}}',
  ]);
  const twoRun = await runHand({ port: node.port, goal: goalTwo, maxSteps: 3 });
  check(
    "two actions in one answer are rejected with a clear message",
    twoRun.events.at(-1)?.type === "error" &&
      /2 objek JSON/.test(String(twoRun.events.at(-1)?.text)) &&
      !adbCalls(adbLog).some((l) => l.includes("input tap 22")),
    String(twoRun.events.at(-1)?.text).slice(0, 160)
  );

  // --- the client closing its socket stops the loop ---
  resetAdbFixture(node.workdir);
  const goalDisconnect = "klien putus di tengah jalan";
  queues.set(
    goalDisconnect,
    Array.from({ length: 60 }, (_, i) => JSON.stringify({ action: { type: "tap", x: 10 + i, y: 10 } }))
  );
  delays.set(goalDisconnect, 200);
  const discRun = await runHand({
    port: node.port,
    goal: goalDisconnect,
    maxSteps: 50,
    screenshotEvery: 4,
    closeAfterMs: 900,
  });
  const tapsAtClose = adbCalls(adbLog).filter((l) => l.includes("shell input tap")).length;
  await new Promise((r) => setTimeout(r, 1500));
  const tapsLater = adbCalls(adbLog).filter((l) => l.includes("shell input tap")).length;
  check(
    "closing the socket stops the loop: no tap after the client leaves",
    tapsAtClose > 0 && tapsAtClose === tapsLater,
    `${tapsAtClose} tap saat putus, ${tapsLater} tap 1,5 detik kemudian`
  );
  delays.delete(goalDisconnect);

  // --- failure: impossible goal burns the step budget, then stops ---
  resetAdbFixture(node.workdir);
  const goalImpossible = "buka aplikasi yang tidak ada di layar ini";
  queues.set(goalImpossible, Array.from({ length: 10 }, (_, i) => JSON.stringify({ thought: "mencoba lagi", action: { type: "tap", x: 5 + i, y: 5 } })));
  const budgetRun = await runHand({ port: node.port, goal: goalImpossible, maxSteps: 3 });
  const budgetDone = budgetRun.events.at(-1);
  check("impossible goal stops at the step budget", budgetDone?.type === "done" && budgetDone?.aborted === true, JSON.stringify(budgetDone?.text));
  check("budget run ran exactly 3 taps", adbCalls(adbLog).filter((l) => l.includes("shell input tap")).length === 3);

  // --- failure: credential typing inside the loop needs approval ---
  resetAdbFixture(node.workdir);
  const goalCreds = "isi password di kolom login";
  queues.set(goalCreds, [JSON.stringify({ action: { type: "type", text: "hunter2", target: "Password" } }), JSON.stringify({ action: { type: "done" } })]);
  const credsRun = await runHand({ port: node.port, goal: goalCreds, maxSteps: 3 });
  check("loop refuses to type a credential without approval", credsRun.events.at(-1)?.type === "error" && String(credsRun.events.at(-1)?.text).includes("kredensial"), JSON.stringify(credsRun.events.at(-1)?.text));
  check("blocked credential never reached adb", !adbCalls(adbLog).some((l) => l.includes("input text")));

  node.stop();

  // --- failure: adb has no device attached ---
  const deadNode = await startNode({ FAKE_ADB_MODE: "dead", INEEDBOT_ADB_SERIAL: "" });
  const deadBase = `http://127.0.0.1:${deadNode.port}`;
  const deadScreen = await fetch(`${deadBase}/screen`, { headers: auth });
  const deadBody = await deadScreen.json();
  check("dead adb: /screen answers 502 with a clear error", deadScreen.status === 502 && /tidak terhubung|no devices/.test(deadBody.error ?? ""), JSON.stringify(deadBody));
  const deadRun = await (async () => {
    const goal = "adb mati";
    queues.set(goal, [JSON.stringify({ action: { type: "tap", x: 1, y: 1 } })]);
    return new Promise((resolve) => {
      const ws = new WebSocket(`ws://127.0.0.1:${deadNode.port}/ws?token=${TOKEN}`);
      const events = [];
      const timer = setTimeout(() => {
        ws.close();
        resolve({ events });
      }, 20_000);
      ws.onopen = () =>
        ws.send(
          JSON.stringify({
            type: "hand",
            session_id: "hand-dead",
            goal,
            max_steps: 2,
            byok: { provider: "custom_open_ai", api_key: "k", model: "m", base_url: `http://127.0.0.1:${modelPort}/v1` },
          })
        );
      ws.onmessage = (ev) => {
        const e = JSON.parse(ev.data);
        events.push(e);
        if (e.type === "error" || e.type === "done") {
          clearTimeout(timer);
          ws.close();
          resolve({ events });
        }
      };
    });
  })();
  check("dead adb: loop stops with an actionable error", deadRun.events.at(-1)?.type === "error" && String(deadRun.events.at(-1)?.text).includes("adb devices"), String(deadRun.events.at(-1)?.text));
  deadNode.stop();

  // --- failure: adb binary missing entirely ---
  const noAdbNode = await startNode({ INEEDBOT_ADB: "/nonexistent/adb" });
  const noAdbScreen = await fetch(`http://127.0.0.1:${noAdbNode.port}/screen`, { headers: auth });
  const noAdbBody = await noAdbScreen.json();
  check("missing adb binary: /screen explains it", noAdbScreen.status === 502 && String(noAdbBody.error).includes("adb tidak bisa dijalankan"), JSON.stringify(noAdbBody));
  noAdbNode.stop();

  // --- failure: model endpoint unreachable ---
  const offlineNode = await startNode();
  const offlineRun = await (async () => {
    const goal = "model mati";
    return new Promise((resolve) => {
      const ws = new WebSocket(`ws://127.0.0.1:${offlineNode.port}/ws?token=${TOKEN}`);
      const events = [];
      const timer = setTimeout(() => {
        ws.close();
        resolve({ events });
      }, 30_000);
      ws.onopen = () =>
        ws.send(
          JSON.stringify({
            type: "hand",
            session_id: "hand-offline",
            goal,
            max_steps: 2,
            byok: { provider: "custom_open_ai", api_key: "k", model: "m", base_url: "http://127.0.0.1:1/v1" },
          })
        );
      ws.onmessage = (ev) => {
        const e = JSON.parse(ev.data);
        events.push(e);
        if (e.type === "error" || e.type === "done") {
          clearTimeout(timer);
          ws.close();
          resolve({ events });
        }
      };
    });
  })();
  check("unreachable model stops the loop with an error", offlineRun.events.at(-1)?.type === "error", String(offlineRun.events.at(-1)?.text).slice(0, 160));
  offlineNode.stop();

  // --- a screenshot larger than the cap must not be buffered whole ---
  const bigAdb = path.join(os.tmpdir(), `fake-adb-big-${process.pid}.sh`);
  fs.writeFileSync(
    bigAdb,
    `#!/usr/bin/env bash\ncase "$*" in\n  *exec-out*)\n    i=0\n    while [ $i -lt 400 ]; do\n      head -c 262144 /dev/zero\n      i=$((i+1))\n      sleep 0.01\n    done ;;\n  *'wm size'*) printf 'Physical size: 1080x2400\\n' ;;\nesac\n`,
    { mode: 0o755 }
  );
  const bigNode = await startNode({ INEEDBOT_ADB: bigAdb });
  const rss = (pid) => {
    try {
      return Math.round(Number(fs.readFileSync(`/proc/${pid}/status`, "utf8").match(/VmRSS:\s+(\d+)/)[1]) / 1024);
    } catch {
      return -1;
    }
  };
  const rssBefore = rss(bigNode.proc.pid);
  let rssPeak = rssBefore;
  const sampler = setInterval(() => (rssPeak = Math.max(rssPeak, rss(bigNode.proc.pid))), 10);
  const bigStart = Date.now();
  const bigRes = await fetch(`http://127.0.0.1:${bigNode.port}/screen`, { headers: auth });
  const bigBody = await bigRes.json();
  clearInterval(sampler);
  const bigMs = Date.now() - bigStart;
  check(
    "an oversized screencap is capped while reading, without buffering it",
    bigRes.status === 502 && /melebihi batas/.test(bigBody.error ?? "") && bigMs < 10_000,
    `${bigMs} ms, ${bigBody.error ?? ""}`
  );
  check(
    "the cap keeps the node's memory flat",
    rssPeak >= 0 && rssPeak < rssBefore + 120,
    `RSS ${rssBefore} MB → puncak ${rssPeak} MB`
  );
  bigNode.stop();
  fs.rmSync(bigAdb, { force: true });

  modelServer.close();

  const passed = results.filter((r) => r.ok).length;
  const failed = results.length - passed;
  fs.writeFileSync(
    path.join(outDir, "report.json"),
    JSON.stringify({ passed, failed, results, modelCalls: modelCalls.length, at: new Date().toISOString() }, null, 2)
  );
  console.log(`\n${passed}/${results.length} cek lulus${failed ? `, ${failed} GAGAL` : ""} — bukti di ${outDir}`);
  process.exit(failed ? 1 : 0);
}

main().catch((err) => {
  console.error("probe gagal:", err);
  process.exit(2);
});
