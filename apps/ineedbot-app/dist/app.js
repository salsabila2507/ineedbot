const invoke = window.__TAURI__?.core?.invoke;
const listen = window.__TAURI__?.event?.listen;

const PRESET_AVATARS = Array.from({ length: 13 }, (_, i) => `./avatars/hood-${i}.png`);

const SVG_PHONE = `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="5" y="2" width="14" height="20" rx="2"/><line x1="12" y1="18" x2="12.01" y2="18"/></svg>`;
const SVG_CLOUD = `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M18 10h-1.26A8 8 0 1 0 9 20h9a5 5 0 0 0 0-10z"/></svg>`;

const DEFAULT_SETTINGS = {
  mode: "lokal",
  byok: {
    provider: "gemini",
    api_key: "",
    model: "gemini-2.5-flash",
    base_url: null,
  },
  clouds: [
    {
      id: "cloud-1",
      label: "Cloud Utama",
      endpoint: "http://127.0.0.1:8787",
      token: "",
    },
  ],
  active_cloud_id: "cloud-1",
  agents: [
    {
      id: "agent-default",
      name: "ineedbot",
      role: "General & Coding Assistant",
      avatar: {
        name: "ineedbot",
        kind: "preset",
        preset_path: "./avatars/hood-0.png",
        accent_color: "#6960F1",
        image_data_url: null,
      },
      agent_md: "Kamu adalah ineedbot, AI agent yang ringkas, akurat, dan siap membantu di Lokal maupun Cloud.",
      model_override: null,
    },
  ],
  active_agent_id: "agent-default",
};

let settings = structuredClone(DEFAULT_SETTINGS);
let pendingAttachments = [];
let activeBotBubble = null;
let activeBotRaw = "";
let currentSessionId = crypto.randomUUID ? crypto.randomUUID() : String(Date.now());

const el = (id) => document.getElementById(id);

function getActiveAgent() {
  return settings.agents.find((a) => a.id === settings.active_agent_id) || settings.agents[0];
}

function getActiveCloud() {
  return settings.clouds.find((c) => c.id === settings.active_cloud_id) || settings.clouds[0];
}

function avatarSrc(avatar) {
  if (avatar?.kind === "image" && avatar.image_data_url) return avatar.image_data_url;
  return avatar?.preset_path || "./avatars/hood-0.png";
}

function renderAvatarInto(container, avatar) {
  container.style.background = avatar?.accent_color || "#6960F1";
  container.innerHTML = `<img class="avatar-img" src="${avatarSrc(avatar)}" alt="avatar" />`;
}

function renderMarkdown(raw) {
  const esc = (s) =>
    s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
  const parts = String(raw || "").split(/```([a-zA-Z0-9_-]*)\n([\s\S]*?)```/g);
  let html = "";
  for (let i = 0; i < parts.length; i += 3) {
    const text = esc(parts[i] || "")
      .replace(/\*\*(.+?)\*\*/g, "<strong>$1</strong>")
      .replace(/`([^`]+)`/g, "<code>$1</code>")
      .replace(/\n/g, "<br/>");
    html += text;
    if (i + 2 < parts.length) {
      const lang = esc(parts[i + 1] || "code");
      const code = esc(parts[i + 2] || "");
      html += `<div class="code-wrap"><div class="code-head"><span>${lang}</span><button class="copy-btn" data-copy="${encodeURIComponent(parts[i + 2] || "")}">Copy</button></div><pre><code>${code}</code></pre></div>`;
    }
  }
  return html;
}

function applySettingsToUI() {
  const agent = getActiveAgent();
  const cloud = getActiveCloud();
  const accent = agent?.avatar?.accent_color || "#6960F1";
  document.documentElement.style.setProperty("--accent", accent);

  el("bot-name").textContent = agent?.name || "ineedbot";
  el("hero-title").textContent = `Halo, saya ${agent?.name || "ineedbot"}`;
  el("hero-role").textContent = agent?.role || "";

  renderAvatarInto(el("header-avatar"), agent.avatar);
  renderAvatarInto(el("hero-avatar"), agent.avatar);

  const isCloud = settings.mode === "cloud";
  el("mode-icon").innerHTML = isCloud ? SVG_CLOUD : SVG_PHONE;
  el("mode-label").textContent = isCloud ? "Cloud" : "Lokal";
  el("mode-toggle").classList.toggle("cloud-active", isCloud);
  el("status-line").textContent = isCloud
    ? `Cloud · ${cloud?.label || cloud?.endpoint || "-"}`
    : `Lokal · ${settings.byok.provider}`;

  el("term-cloud-label").textContent = cloud
    ? `Cloud aktif: ${cloud.label} (${cloud.endpoint})`
    : "Belum ada Cloud dipilih";

  el("cfg-provider").value = settings.byok.provider;
  el("cfg-api-key").value = settings.byok.api_key || "";
  el("cfg-model").value = settings.byok.model || "";
  el("cfg-base-url").value = settings.byok.base_url || "";

  renderCloudList();
  renderAgentsTab();
}

function renderCloudList() {
  const wrap = el("cloud-list");
  wrap.innerHTML = "";
  settings.clouds.forEach((c) => {
    const card = document.createElement("div");
    card.className = `item-card ${c.id === settings.active_cloud_id ? "selected" : ""}`;
    card.innerHTML = `
      <div>
        <div><strong>${c.label}</strong></div>
        <div class="muted">${c.endpoint}</div>
      </div>
      <div class="row-actions">
        <button type="button" class="secondary-btn pick-cloud">Pilih</button>
        ${settings.clouds.length > 1 ? '<button type="button" class="secondary-btn del-cloud">Hapus</button>' : ""}
      </div>
    `;
    card.querySelector(".pick-cloud").addEventListener("click", () => {
      settings.active_cloud_id = c.id;
      applySettingsToUI();
    });
    const del = card.querySelector(".del-cloud");
    if (del) {
      del.addEventListener("click", () => {
        settings.clouds = settings.clouds.filter((x) => x.id !== c.id);
        settings.active_cloud_id = settings.clouds[0].id;
        applySettingsToUI();
      });
    }
    wrap.appendChild(card);
  });

  const active = getActiveCloud();
  el("cfg-cloud-label").value = active?.label || "";
  el("cfg-cloud-url").value = active?.endpoint || "";
  el("cfg-cloud-token").value = active?.token || "";
}

function renderAgentsTab() {
  const list = el("agents-list");
  list.innerHTML = "";
  settings.agents.forEach((ag) => {
    const card = document.createElement("div");
    card.className = `agent-card ${ag.id === settings.active_agent_id ? "selected" : ""}`;
    card.innerHTML = `
      <div class="avatar-badge" style="background:${ag.avatar.accent_color}">
        <img class="avatar-img" src="${avatarSrc(ag.avatar)}" alt="${ag.name}" />
      </div>
      <div style="min-width:0">
        <div style="font-weight:600;font-size:13px">${ag.name}</div>
        <div class="muted" style="white-space:nowrap;overflow:hidden;text-overflow:ellipsis">${ag.role}</div>
      </div>
    `;
    card.addEventListener("click", async () => {
      settings.active_agent_id = ag.id;
      await persistSettings();
      applySettingsToUI();
    });
    list.appendChild(card);
  });

  const cur = getActiveAgent();
  el("ag-name").value = cur.name;
  el("ag-role").value = cur.role;
  el("ag-color").value = cur.avatar.accent_color || "#6960F1";
  el("ag-md").value = cur.agent_md || "";

  const gal = el("avatar-gallery");
  gal.innerHTML = "";
  PRESET_AVATARS.forEach((path) => {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = `gal-item ${cur.avatar.kind === "preset" && cur.avatar.preset_path === path ? "selected" : ""}`;
    btn.innerHTML = `<img src="${path}" alt="avatar" />`;
    btn.addEventListener("click", () => {
      cur.avatar.kind = "preset";
      cur.avatar.preset_path = path;
      renderAgentsTab();
    });
    gal.appendChild(btn);
  });
}

function renderAttachments() {
  const strip = el("attach-strip");
  strip.innerHTML = "";
  strip.classList.toggle("hidden", pendingAttachments.length === 0);
  pendingAttachments.forEach((att, idx) => {
    const pill = document.createElement("div");
    pill.className = "attach-pill";
    pill.innerHTML = `<span>${att.name}</span><button type="button" class="copy-btn">x</button>`;
    pill.querySelector("button").addEventListener("click", () => {
      pendingAttachments.splice(idx, 1);
      renderAttachments();
    });
    strip.appendChild(pill);
  });
}

function appendMessage(role, text, isError = false) {
  el("welcome-card").classList.add("hidden");
  const div = document.createElement("div");
  div.className = `msg ${role}${isError ? " error" : ""}`;
  if (role === "bot" && !isError) {
    div.innerHTML = renderMarkdown(text);
  } else {
    div.textContent = text;
  }
  el("messages").appendChild(div);
  el("chat-scroll").scrollTop = el("chat-scroll").scrollHeight;
  return div;
}

async function persistSettings() {
  if (invoke) {
    await invoke("save_settings", { settings });
  } else {
    localStorage.setItem("ineedbot_settings_v2", JSON.stringify(settings));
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
    const raw = localStorage.getItem("ineedbot_settings_v2");
    if (raw) settings = JSON.parse(raw);
  }
  applySettingsToUI();

  if (listen) {
    await listen("agent-event", ({ payload }) => {
      const bar = el("tool-bar");
      if (payload.type === "started") {
        bar.classList.remove("hidden");
        bar.textContent = "Memproses...";
        activeBotRaw = "";
        activeBotBubble = appendMessage("bot", "");
      } else if (payload.type === "tool") {
        bar.classList.remove("hidden");
        bar.textContent = `Tool: ${payload.name}`;
      } else if (payload.type === "note") {
        bar.classList.remove("hidden");
        bar.textContent = payload.text;
      } else if (payload.type === "text") {
        if (!activeBotBubble) {
          activeBotRaw = "";
          activeBotBubble = appendMessage("bot", "");
        }
        activeBotRaw += payload.text;
        activeBotBubble.innerHTML = renderMarkdown(activeBotRaw);
        el("chat-scroll").scrollTop = el("chat-scroll").scrollHeight;
      } else if (payload.type === "done") {
        bar.classList.add("hidden");
        if (activeBotBubble && !activeBotRaw && payload.text) {
          activeBotBubble.innerHTML = renderMarkdown(payload.text);
        }
        activeBotBubble = null;
        activeBotRaw = "";
      } else if (payload.type === "error") {
        bar.classList.add("hidden");
        appendMessage("bot", payload.text, true);
        activeBotBubble = null;
        activeBotRaw = "";
      }
    });
  }
}

async function submitPrompt(text) {
  const prompt = text.trim();
  if (!prompt && pendingAttachments.length === 0) return;

  const label = pendingAttachments.length
    ? `${prompt}\n[Lampiran: ${pendingAttachments.map((a) => a.name).join(", ")}]`
    : prompt;
  appendMessage("user", label);
  el("prompt-input").value = "";

  const attachmentsToSend = [...pendingAttachments];
  pendingAttachments = [];
  renderAttachments();

  if (!invoke) {
    appendMessage("bot", "Mode preview browser aktif. Jalankan via Tauri/APK untuk backend Rust.");
    return;
  }

  try {
    await invoke("send_prompt", {
      sessionId: currentSessionId,
      prompt: prompt || "Analisa lampiran berikut.",
      attachments: attachmentsToSend,
      settings,
    });
  } catch (err) {
    appendMessage("bot", String(err), true);
  }
}

// Navigation tabs
document.querySelectorAll(".nav-btn").forEach((btn) => {
  btn.addEventListener("click", () => {
    const target = btn.dataset.tab;
    document.querySelectorAll(".nav-btn").forEach((b) => b.classList.remove("active"));
    document.querySelectorAll(".tab-view").forEach((v) => v.classList.remove("active"));
    btn.classList.add("active");
    el(`view-${target}`).classList.add("active");
  });
});

el("open-agent-tab").addEventListener("click", () => {
  document.querySelector('.nav-btn[data-tab="agents"]').click();
});

// Copy code blocks
el("messages").addEventListener("click", (e) => {
  const btn = e.target.closest(".copy-btn");
  if (!btn || !btn.dataset.copy) return;
  navigator.clipboard?.writeText(decodeURIComponent(btn.dataset.copy));
  btn.textContent = "Copied";
  setTimeout(() => (btn.textContent = "Copy"), 1200);
});

el("chat-form").addEventListener("submit", (e) => {
  e.preventDefault();
  submitPrompt(el("prompt-input").value);
});

document.querySelectorAll("#view-chat .chip").forEach((btn) => {
  btn.addEventListener("click", () => submitPrompt(btn.dataset.prompt || ""));
});

el("file-input").addEventListener("change", (e) => {
  const files = Array.from(e.target.files || []);
  files.forEach((file) => {
    const reader = new FileReader();
    reader.onload = () => {
      const dataUrl = String(reader.result || "");
      const b64 = dataUrl.includes(",") ? dataUrl.split(",")[1] : dataUrl;
      pendingAttachments.push({
        name: file.name,
        mime: file.type || "application/octet-stream",
        data_base64: b64,
      });
      renderAttachments();
    };
    reader.readAsDataURL(file);
  });
  e.target.value = "";
});

// Mode toggle Lokal <-> Cloud
el("mode-toggle").addEventListener("click", async () => {
  settings.mode = settings.mode === "lokal" ? "cloud" : "lokal";
  applySettingsToUI();
  await persistSettings();
});

// Terminal
async function runTermCmd(cmd) {
  const clean = cmd.trim();
  if (!clean) return;
  const out = el("term-output");
  out.textContent += `\n$ ${clean}\n`;
  el("term-input").value = "";
  const cloud = getActiveCloud();
  if (!invoke || !cloud) {
    out.textContent += "Cloud belum dikonfigurasi.\n";
    return;
  }
  try {
    const res = await invoke("exec_cloud_terminal", {
      endpoint: cloud.endpoint,
      token: cloud.token,
      cmd: clean,
    });
    if (res.stdout) out.textContent += res.stdout;
    if (res.stderr) out.textContent += `[stderr] ${res.stderr}`;
    out.textContent += `[exit ${res.exit_code ?? 0}]\n`;
  } catch (err) {
    out.textContent += `[error] ${err}\n`;
  }
  out.scrollTop = out.scrollHeight;
}

el("term-form").addEventListener("submit", (e) => {
  e.preventDefault();
  runTermCmd(el("term-input").value);
});
document.querySelectorAll(".term-quick").forEach((btn) => {
  btn.addEventListener("click", () => runTermCmd(btn.dataset.cmd || ""));
});
el("term-clear-btn").addEventListener("click", () => {
  el("term-output").textContent = "$ Ready\n";
});

// Ports
el("refresh-ports-btn").addEventListener("click", async () => {
  const list = el("ports-list");
  const cloud = getActiveCloud();
  if (!invoke || !cloud) return;
  list.innerHTML = `<div class="muted">Memindai port di ${cloud.label}...</div>`;
  try {
    const res = await invoke("list_cloud_ports", {
      endpoint: cloud.endpoint,
      token: cloud.token,
    });
    const ports = res.ports || [];
    if (!ports.length) {
      list.innerHTML = `<div class="muted">Tidak ada port aktif terdeteksi.</div>`;
      return;
    }
    list.innerHTML = "";
    ports.forEach((p) => {
      const card = document.createElement("div");
      card.className = "item-card";
      card.innerHTML = `
        <div>
          <strong>Port ${p.port}</strong>
          <div class="muted">${p.process}</div>
        </div>
        <button type="button" class="secondary-btn">Preview</button>
      `;
      card.querySelector("button").addEventListener("click", () => {
        const base = cloud.endpoint.replace(/\/+$/, "");
        const url = `${base}${p.preview_path}?token=${encodeURIComponent(cloud.token)}`;
        el("preview-title").textContent = `Port ${p.port} (${p.process})`;
        el("port-preview-frame").src = url;
        el("port-preview-wrap").classList.remove("hidden");
      });
      list.appendChild(card);
    });
  } catch (err) {
    list.innerHTML = `<div class="muted">Gagal scan port: ${err}</div>`;
  }
});

el("close-preview-btn").addEventListener("click", () => {
  el("port-preview-wrap").classList.add("hidden");
  el("port-preview-frame").src = "about:blank";
});

// Agents
el("new-agent-btn").addEventListener("click", async () => {
  const idx = settings.agents.length + 1;
  const id = `agent-${Date.now()}`;
  settings.agents.push({
    id,
    name: `Agent ${idx}`,
    role: "Custom Assistant",
    avatar: {
      name: `Agent ${idx}`,
      kind: "preset",
      preset_path: PRESET_AVATARS[idx % PRESET_AVATARS.length],
      accent_color: "#6960F1",
      image_data_url: null,
    },
    agent_md: "Bantu pengguna dengan jelas dan ringkas.",
    model_override: null,
  });
  settings.active_agent_id = id;
  await persistSettings();
  applySettingsToUI();
});

el("ag-avatar-file").addEventListener("change", (e) => {
  const file = e.target.files?.[0];
  if (!file) return;
  const reader = new FileReader();
  reader.onload = () => {
    const cur = getActiveAgent();
    cur.avatar.kind = "image";
    cur.avatar.image_data_url = String(reader.result || "");
    renderAgentsTab();
  };
  reader.readAsDataURL(file);
});

el("save-agent-btn").addEventListener("click", async () => {
  const cur = getActiveAgent();
  cur.name = el("ag-name").value.trim() || "ineedbot";
  cur.role = el("ag-role").value.trim();
  cur.avatar.name = cur.name;
  cur.avatar.accent_color = el("ag-color").value;
  cur.agent_md = el("ag-md").value;
  await persistSettings();
  applySettingsToUI();
});

el("sync-agent-md-btn").addEventListener("click", async () => {
  const cloud = getActiveCloud();
  if (!invoke || !cloud) return;
  await invoke("sync_cloud_agent_md", {
    endpoint: cloud.endpoint,
    token: cloud.token,
    writeContent: el("ag-md").value,
  });
});

// Settings Modal
el("open-settings").addEventListener("click", () => el("settings-modal").classList.remove("hidden"));
el("close-settings").addEventListener("click", () => el("settings-modal").classList.add("hidden"));

el("add-cloud-btn").addEventListener("click", () => {
  const id = `cloud-${Date.now()}`;
  settings.clouds.push({
    id,
    label: `Cloud ${settings.clouds.length + 1}`,
    endpoint: "https://",
    token: "",
  });
  settings.active_cloud_id = id;
  renderCloudList();
});

el("test-cloud-btn").addEventListener("click", async () => {
  const resEl = el("cloud-test-result");
  resEl.textContent = "Mengecek...";
  try {
    const res = await invoke("check_cloud_health", { endpoint: el("cfg-cloud-url").value });
    resEl.textContent = res.ineed_connected ? "Cloud + ineed aktif" : "Cloud aktif (ineed offline)";
  } catch (err) {
    resEl.textContent = `Gagal: ${err}`;
  }
});

el("save-settings-btn").addEventListener("click", async () => {
  settings.byok.provider = el("cfg-provider").value;
  settings.byok.api_key = el("cfg-api-key").value.trim();
  settings.byok.model = el("cfg-model").value.trim();
  settings.byok.base_url = el("cfg-base-url").value.trim() || null;

  const active = getActiveCloud();
  if (active) {
    active.label = el("cfg-cloud-label").value.trim() || "Cloud";
    active.endpoint = el("cfg-cloud-url").value.trim();
    active.token = el("cfg-cloud-token").value.trim();
  }

  await persistSettings();
  applySettingsToUI();
  el("settings-modal").classList.add("hidden");
});

init();
