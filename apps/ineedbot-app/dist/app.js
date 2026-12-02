const invoke = window.__TAURI__?.core?.invoke;
const listen = window.__TAURI__?.event?.listen;

const DEFAULT_SETTINGS = {
  mode: "local_direct",
  byok: {
    provider: "gemini",
    api_key: "",
    model: "gemini-2.5-flash",
    base_url: null,
  },
  avatar: {
    name: "ineedbot",
    kind: "eyes",
    accent_color: "#6960F1",
    image_data_url: null,
  },
  vps: {
    id: "tencent-cloud",
    label: "Tencent Cloud VPS",
    endpoint: "http://127.0.0.1:8787",
    token: "",
  },
};

let settings = structuredClone(DEFAULT_SETTINGS);
let activeBotBubble = null;
let currentSessionId = crypto.randomUUID ? crypto.randomUUID() : String(Date.now());

const el = (id) => document.getElementById(id);

function renderAvatarInto(container, avatar) {
  container.style.background = avatar.accent_color || "#6960F1";
  if (avatar.kind === "image" && avatar.image_data_url) {
    container.innerHTML = `<img class="avatar-img" src="${avatar.image_data_url}" alt="avatar" />`;
    return;
  }
  if (avatar.kind === "orb") {
    container.innerHTML = `<div style="width:48%;height:48%;border-radius:50%;background:rgba(255,255,255,0.85);filter:blur(1px);"></div>`;
    return;
  }
  container.innerHTML = `<div class="avatar-eyes"><span></span><span></span></div>`;
}

function applySettingsToUI() {
  document.documentElement.style.setProperty("--accent", settings.avatar.accent_color || "#6960F1");
  el("bot-name").textContent = settings.avatar.name || "ineedbot";
  el("hero-title").textContent = `Halo, saya ${settings.avatar.name || "ineedbot"}`;

  renderAvatarInto(el("header-avatar"), settings.avatar);
  renderAvatarInto(el("hero-avatar"), settings.avatar);

  const isVps = settings.mode === "vps_ineed";
  el("mode-toggle").textContent = isVps ? "VPS ☁️" : "Local";
  el("mode-toggle").classList.toggle("vps-active", isVps);
  el("status-line").textContent = isVps
    ? `VPS · ${settings.vps.endpoint}`
    : `Local · ${settings.byok.provider}`;

  el("cfg-bot-name").value = settings.avatar.name || "ineedbot";
  el("cfg-avatar-kind").value = settings.avatar.kind || "eyes";
  el("cfg-avatar-color").value = settings.avatar.accent_color || "#6960F1";
  el("avatar-file-wrap").classList.toggle("hidden", settings.avatar.kind !== "image");

  el("cfg-provider").value = settings.byok.provider;
  el("cfg-api-key").value = settings.byok.api_key || "";
  el("cfg-model").value = settings.byok.model || "";
  el("cfg-base-url").value = settings.byok.base_url || "";

  el("cfg-mode").value = settings.mode;
  el("cfg-vps-url").value = settings.vps.endpoint || "";
  el("cfg-vps-token").value = settings.vps.token || "";
}

function appendMessage(role, text, isError = false) {
  el("welcome-card").classList.add("hidden");
  const div = document.createElement("div");
  div.className = `msg ${role}${isError ? " error" : ""}`;
  div.textContent = text;
  el("messages").appendChild(div);
  el("chat-scroll").scrollTop = el("chat-scroll").scrollHeight;
  return div;
}

async function persistSettings() {
  if (invoke) {
    await invoke("save_settings", { settings });
  } else {
    localStorage.setItem("ineedbot_settings", JSON.stringify(settings));
  }
}

async function init() {
  if (invoke) {
    try {
      settings = await invoke("load_settings");
    } catch {
      settings = structuredClone(DEFAULT_SETTINGS);
    }
  } else {
    const raw = localStorage.getItem("ineedbot_settings");
    if (raw) settings = JSON.parse(raw);
  }
  applySettingsToUI();

  if (listen) {
    await listen("agent-event", ({ payload }) => {
      const bar = el("tool-bar");
      if (payload.type === "started") {
        bar.classList.remove("hidden");
        bar.textContent = "⏳ Memproses...";
        activeBotBubble = appendMessage("bot", "");
      } else if (payload.type === "tool") {
        bar.classList.remove("hidden");
        bar.textContent = `🔧 Menjalankan tool: ${payload.name}`;
      } else if (payload.type === "note") {
        bar.classList.remove("hidden");
        bar.textContent = `ℹ️ ${payload.text}`;
      } else if (payload.type === "text") {
        if (!activeBotBubble) activeBotBubble = appendMessage("bot", "");
        activeBotBubble.textContent += payload.text;
        el("chat-scroll").scrollTop = el("chat-scroll").scrollHeight;
      } else if (payload.type === "done") {
        bar.classList.add("hidden");
        if (activeBotBubble && !activeBotBubble.textContent && payload.text) {
          activeBotBubble.textContent = payload.text;
        }
        activeBotBubble = null;
      } else if (payload.type === "error") {
        bar.classList.add("hidden");
        appendMessage("bot", payload.text, true);
        activeBotBubble = null;
      }
    });
  }
}

async function submitPrompt(text) {
  const prompt = text.trim();
  if (!prompt) return;
  appendMessage("user", prompt);
  el("prompt-input").value = "";

  if (!invoke) {
    appendMessage("bot", "Mode preview browser: jalankan lewat Tauri (`npm run dev` / APK) untuk memanggil Rust backend.");
    return;
  }

  try {
    await invoke("send_prompt", {
      sessionId: currentSessionId,
      prompt,
      settings,
    });
  } catch (err) {
    appendMessage("bot", String(err), true);
  }
}

el("chat-form").addEventListener("submit", (e) => {
  e.preventDefault();
  submitPrompt(el("prompt-input").value);
});

document.querySelectorAll(".chip").forEach((btn) => {
  btn.addEventListener("click", () => submitPrompt(btn.dataset.prompt || ""));
});

el("mode-toggle").addEventListener("click", async () => {
  settings.mode = settings.mode === "local_direct" ? "vps_ineed" : "local_direct";
  applySettingsToUI();
  await persistSettings();
});

el("open-settings").addEventListener("click", () => el("settings-modal").classList.remove("hidden"));
el("close-settings").addEventListener("click", () => el("settings-modal").classList.add("hidden"));

el("cfg-avatar-kind").addEventListener("change", (e) => {
  el("avatar-file-wrap").classList.toggle("hidden", e.target.value !== "image");
});

el("cfg-avatar-file").addEventListener("change", (e) => {
  const file = e.target.files?.[0];
  if (!file) return;
  const reader = new FileReader();
  reader.onload = () => {
    settings.avatar.image_data_url = String(reader.result || "");
  };
  reader.readAsDataURL(file);
});

el("test-vps-btn").addEventListener("click", async () => {
  const resEl = el("vps-test-result");
  resEl.textContent = "Mengecek...";
  try {
    const res = await invoke("check_vps_health", { endpoint: el("cfg-vps-url").value });
    resEl.textContent = res.ineed_connected ? "✅ VPS + ineed aktif" : "✅ VPS aktif (ineed offline)";
  } catch (err) {
    resEl.textContent = `❌ ${err}`;
  }
});

el("save-settings-btn").addEventListener("click", async () => {
  settings.avatar.name = el("cfg-bot-name").value.trim() || "ineedbot";
  settings.avatar.kind = el("cfg-avatar-kind").value;
  settings.avatar.accent_color = el("cfg-avatar-color").value;
  settings.byok.provider = el("cfg-provider").value;
  settings.byok.api_key = el("cfg-api-key").value.trim();
  settings.byok.model = el("cfg-model").value.trim();
  settings.byok.base_url = el("cfg-base-url").value.trim() || null;
  settings.mode = el("cfg-mode").value;
  settings.vps.endpoint = el("cfg-vps-url").value.trim();
  settings.vps.token = el("cfg-vps-token").value.trim();

  await persistSettings();
  applySettingsToUI();
  el("settings-modal").classList.add("hidden");
});

init();
