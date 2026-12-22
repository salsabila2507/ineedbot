#!/usr/bin/env node
// Drives one hand run against a live ineedbot-node and saves every frame.
//
//   node scripts/demo-hand.mjs \
//     --node http://127.0.0.1:8787 --token inb_xxx \
//     --goal "buka aplikasi Pengaturan dan buka menu About" \
//     --base-url "$ROUTER_BASE_URL" --api-key "$ROUTER_API_KEY" --model "$ROUTER_MODEL" \
//     --out ~/.capy/work/hand-live
//
// The API key is only sent to the node in the WebSocket envelope; it is never
// printed and never written to disk.

import fs from "node:fs";
import path from "node:path";
import os from "node:os";

function arg(name, fallback = undefined) {
  const i = process.argv.indexOf(`--${name}`);
  return i === -1 ? fallback : process.argv[i + 1];
}

const nodeUrl = arg("node", "http://127.0.0.1:8787");
const token = arg("token", process.env.INEEDBOT_TOKEN ?? "");
const goal = arg("goal", "buka aplikasi Pengaturan dan buka menu About");
const baseUrl = arg("base-url", process.env.ROUTER_BASE_URL ?? "");
const apiKey = arg("api-key", process.env.ROUTER_API_KEY ?? "");
const model = arg("model", process.env.ROUTER_MODEL ?? "");
const maxSteps = Number(arg("max-steps", "12"));
const every = Number(arg("screenshot-every", "1"));
const approved = ["1", "true", "yes"].includes(String(arg("approved", "false")).toLowerCase());
const outDir = arg("out", path.join(os.homedir(), ".capy/work/hand-live"));

if (!token) {
  console.error("--token atau INEEDBOT_TOKEN wajib diisi");
  process.exit(2);
}
fs.mkdirSync(outDir, { recursive: true });

const wsUrl = nodeUrl.replace(/^http/, "ws") + `/ws?token=${encodeURIComponent(token)}`;
const ws = new WebSocket(wsUrl);
let frames = 0;
const started = Date.now();

ws.onopen = () => {
  console.log(`terhubung: ${nodeUrl}\ntujuan: ${goal}\nmodel: ${model}\n`);
  ws.send(
    JSON.stringify({
      type: "hand",
      session_id: `demo-${started}`,
      goal,
      max_steps: maxSteps,
      screenshot_every: every,
      byok: { provider: "custom_open_ai", api_key: apiKey, model, base_url: baseUrl },
      approved,
    })
  );
};

ws.onmessage = (ev) => {
  const event = JSON.parse(ev.data);
  const at = ((Date.now() - started) / 1000).toFixed(1);
  switch (event.type) {
    case "ready":
      console.log(`[${at}s] siap: node ${event.node_version}, ineed_connected=${event.ineed_connected}`);
      break;
    case "hand_frame": {
      frames += 1;
      const file = path.join(outDir, `frame-${String(frames).padStart(2, "0")}.png`);
      fs.writeFileSync(file, Buffer.from(event.image_b64, "base64"));
      console.log(`[${at}s] frame ${frames}: ${event.width}x${event.height} -> ${file}`);
      break;
    }
    case "hand_step":
      console.log(`[${at}s] langkah ${event.step}: ${event.action} — ${event.note}`);
      break;
    case "note":
      console.log(`[${at}s] catatan: ${event.text}`);
      break;
    case "done":
      console.log(`\nselesai (aborted=${event.aborted}): ${event.text}`);
      for (const line of event.changed) console.log(`  ${line}`);
      ws.close();
      process.exit(0);
      break;
    case "error":
      console.error(`\nGAGAL: ${event.text}`);
      ws.close();
      process.exit(1);
      break;
    default:
      break;
  }
};

ws.onerror = (err) => {
  console.error("galat websocket:", err?.message ?? err);
  process.exit(2);
};

setTimeout(() => {
  console.error("\nbatas waktu 10 menit; agent dihentikan");
  ws.close();
  process.exit(2);
}, 600_000).unref();
