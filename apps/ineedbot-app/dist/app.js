const invoke = window.__TAURI__?.core?.invoke;
const listen = window.__TAURI__?.event?.listen;

const PRESET_AVATARS = Array.from({ length: 13 }, (_, i) => `./avatars/hood-${i}.png`);

const DEFAULT_SETTINGS = {
  mode: "lokal",
  theme: "light",
  byok: {
    provider: "gemini",
    api_key: "",
    model: "gemini-2.5-flash",
    base_url: null,
  },
  clouds: [
    {
      id: "cloud-1",
      label: "Cloud VPS",
      endpoint: "https://8787-agrdjfc5vet3kb2vmqqvl7hb5i.instabox.tech",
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
        accent_color: "#7C5CFC",
        image_data_url: null,
      },
      agent_md: "Kamu adalah ineedbot, AI agent yang ringkas, akurat, dan siap membantu di Lokal maupun Cloud.",
      model_override: null,
      enabled_skills: [],
    },
  ],
  active_agent_id: "agent-default",
};

let settings = structuredClone(DEFAULT_SETTINGS);
let pendingAttachments = [];
let activeBotBubble = null;
let activeBotRaw = "";
let thoughtSteps = [];
let activeThoughtEl = null;
let currentSubpath = "";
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
  container.style.background = avatar?.accent_color || "#7C5CFC";
  container.innerHTML = `<img class="avatar-img" src="${avatarSrc(avatar)}" alt="avatar" />`;
}

function showScreen(name) {
  document.querySelectorAll(".screen").forEach((s) => s.classList.remove("active"));
  el(`view-${name}`).classList.add("active");
  el("drawer-overlay").classList.add("hidden");
}

function renderMarkdown(raw) {
  const esc = (s) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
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
  document.documentElement.setAttribute("data-theme", settings.theme || "light");
  const agent = getActiveAgent();
  const cloud = getActiveCloud();
  document.documentElement.style.setProperty("--accent", agent?.avatar?.accent_color || "#7C5CFC");

  const isCloud = settings.mode === "cloud";
  el("mode-toggle").classList.toggle("cloud", isCloud);
  el("mode-label").textContent = isCloud ? "Cloud" : "Lokal";

  el("drawer-server-name").textContent = isCloud ? cloud?.label || "Cloud VPS" : "Lokal";
  el("drawer-server-sub").textContent = isCloud ? cloud?.endpoint || "-" : settings.byok.provider;
  renderAvatarInto(el("drawer-avatar"), agent.avatar);

  el("chat-agent-name").textContent = agent.name;
  el("chat-agent-sub").textContent = isCloud ? "Main chat · Cloud" : "Main chat · Lokal";
  el("prompt-input").placeholder = `Ask ${agent.name}`;
  el("hero-title").textContent = agent.name;
  el("hero-role").textContent = agent.role;
  renderAvatarInto(el("chat-avatar"), agent.avatar);
  renderAvatarInto(el("hero-avatar"), agent.avatar);

  el("cfg-theme").value = settings.theme || "light";
  el("cfg-provider").value = settings.byok.provider;
  el("cfg-api-key").value = settings.byok.api_key || "";
  el("cfg-model").value = settings.byok.model || "";
  el("cfg-base-url").value = settings.byok.base_url || "";
  el("cfg-cloud-label").value = cloud?.label || "Cloud VPS";
  el("cfg-cloud-url").value = cloud?.endpoint || "";
  el("cfg-cloud-token").value = cloud?.token || "";

  renderThreadsList();
  renderAgentsTab();
}

function renderThreadsList() {
  const q = (el("thread-search-input").value || "").toLowerCase().trim();
  const wrap = el("threads-list");
  wrap.innerHTML = "";
  settings.agents
    .filter((a) => !q || a.name.toLowerCase().includes(q) || a.role.toLowerCase().includes(q))
    .forEach((ag) => {
      const row = document.createElement("div");
      row.className = "thread-row";
      row.innerHTML = `
        <div class="avatar-md" style="background:${ag.avatar.accent_color}">
          <img class="avatar-img" src="${avatarSrc(ag.avatar)}" alt="${ag.name}" />
        </div>
        <div style="flex:1;min-width:0">
          <div style="font-weight:700;font-size:15px">${ag.name}</div>
          <div class="muted" style="white-space:nowrap;overflow:hidden;text-overflow:ellipsis">${ag.role}</div>
        </div>
      `;
      row.addEventListener("click", async () => {
        settings.active_agent_id = ag.id;
        await persistSettings();
        applySettingsToUI();
        showScreen("chat");
      });
      wrap.appendChild(row);
    });
}

function renderAgentsTab() {
  const list = el("agents-list");
  list.innerHTML = "";
  settings.agents.forEach((ag) => {
    const card = document.createElement("div");
    card.className = `agent-card ${ag.id === settings.active_agent_id ? "selected" : ""}`;
    card.innerHTML = `
      <div class="avatar-sm" style="background:${ag.avatar.accent_color}">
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
  el("ag-color").value = cur.avatar.accent_color || "#7C5CFC";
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
    pill.innerHTML = `<span>${att.name}</span><button type="button" class="copy-btn" style="color:inherit">x</button>`;
    pill.querySelector("button").addEventListener("click", () => {
      pendingAttachments.splice(idx, 1);
      renderAttachments();
    });
    strip.appendChild(pill);
  });
}

function ensureThoughtBlock() {
  if (activeThoughtEl) return activeThoughtEl;
  const wrap = document.createElement("div");
  wrap.style.display = "flex";
  wrap.style.flexDirection = "column";
  wrap.style.gap = "4px";
  const btn = document.createElement("button");
  btn.type = "button";
  btn.className = "thought-pill";
  btn.textContent = "Thought · 0 steps";
  const body = document.createElement("div");
  body.className = "thought-body hidden";
  btn.addEventListener("click", () => body.classList.toggle("hidden"));
  wrap.appendChild(btn);
  wrap.appendChild(body);
  el("messages").appendChild(wrap);
  activeThoughtEl = { btn, body };
  return activeThoughtEl;
}

function appendMessage(role, text, isError = false) {
  el("chat-empty").classList.add("hidden");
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
    localStorage.setItem("ineedbot_settings_v3", JSON.stringify(settings));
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
    const raw = localStorage.getItem("ineedbot_settings_v3");
    if (raw) settings = JSON.parse(raw);
  }
  applySettingsToUI();

  if (listen) {
    await listen("agent-event", ({ payload }) => {
      if (payload.type === "started") {
        thoughtSteps = [];
        activeThoughtEl = null;
        activeBotRaw = "";
        activeBotBubble = appendMessage("bot", "...");
      } else if (payload.type === "tool" || payload.type === "note") {
        const label = payload.type === "tool" ? `Tool: ${payload.name}` : payload.text;
        thoughtSteps.push(label);
        const th = ensureThoughtBlock();
        th.btn.textContent = `Thought · ${thoughtSteps.length} steps`;
        th.body.textContent = thoughtSteps.join("\n");
      } else if (payload.type === "text") {
        if (!activeBotBubble) {
          activeBotRaw = "";
          activeBotBubble = appendMessage("bot", "");
        }
        activeBotRaw += payload.text;
        activeBotBubble.innerHTML = renderMarkdown(activeBotRaw);
        el("chat-scroll").scrollTop = el("chat-scroll").scrollHeight;
      } else if (payload.type === "done") {
        if (activeBotBubble && !activeBotRaw && payload.text) {
          activeBotBubble.innerHTML = renderMarkdown(payload.text);
        }
        activeBotBubble = null;
        activeBotRaw = "";
        activeThoughtEl = null;
      } else if (payload.type === "error") {
        appendMessage("bot", payload.text, true);
        activeBotBubble = null;
        activeBotRaw = "";
        activeThoughtEl = null;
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

  if (!invoke) return;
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

// Drawer & Screen Navigation
el("open-drawer-btn").addEventListener("click", () => el("drawer-overlay").classList.remove("hidden"));
el("drawer-backdrop").addEventListener("click", () => el("drawer-overlay").classList.add("hidden"));
el("open-settings-top").addEventListener("click", () => showScreen("settings"));
el("drawer-settings-btn").addEventListener("click", () => showScreen("settings"));
el("chat-back-btn").addEventListener("click", () => showScreen("threads"));
el("chat-tools-btn").addEventListener("click", () => showScreen("control"));
document.querySelectorAll(".back-home").forEach((b) => b.addEventListener("click", () => showScreen("threads")));

document.querySelectorAll(".drawer-item").forEach((btn) => {
  btn.addEventListener("click", () => {
    const nav = btn.dataset.nav;
    showScreen(nav);
    if (nav === "schedule") loadSchedules();
    if (nav === "workflows") loadWorkflows();
    if (nav === "marketplace") loadSkills();
  });
});

// Threads search
el("thread-search-input").addEventListener("input", renderThreadsList);
el("thread-search-form").addEventListener("submit", (e) => {
  e.preventDefault();
  const q = el("thread-search-input").value.trim();
  showScreen("chat");
  if (q && !q.startsWith("@")) submitPrompt(q);
  el("thread-search-input").value = "";
});

// Mode toggle Lokal <-> Cloud
el("mode-toggle").addEventListener("click", async () => {
  settings.mode = settings.mode === "lokal" ? "cloud" : "lokal";
  applySettingsToUI();
  await persistSettings();
});

// Chat form & Voice & Attachments
el("chat-form").addEventListener("submit", (e) => {
  e.preventDefault();
  submitPrompt(el("prompt-input").value);
});

el("messages").addEventListener("click", (e) => {
  const btn = e.target.closest(".copy-btn");
  if (!btn || !btn.dataset.copy) return;
  navigator.clipboard?.writeText(decodeURIComponent(btn.dataset.copy));
  btn.textContent = "Copied";
  setTimeout(() => (btn.textContent = "Copy"), 1200);
});

el("file-input").addEventListener("change", (e) => {
  Array.from(e.target.files || []).forEach((file) => {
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

el("mic-btn").addEventListener("click", () => {
  const SR = window.SpeechRecognition || window.webkitSpeechRecognition;
  if (!SR) {
    el("prompt-input").placeholder = "Voice tidak didukung di WebView ini";
    return;
  }
  const rec = new SR();
  rec.lang = "id-ID";
  rec.onresult = (ev) => {
    const txt = ev.results?.[0]?.[0]?.transcript || "";
    el("prompt-input").value += (el("prompt-input").value ? " " : "") + txt;
  };
  rec.start();
});

// Control computer sub-tabs
document.querySelectorAll(".seg-btn").forEach((btn) => {
  btn.addEventListener("click", () => {
    document.querySelectorAll(".seg-btn").forEach((b) => b.classList.remove("active"));
    document.querySelectorAll(".sub-panel").forEach((p) => p.classList.remove("active"));
    btn.classList.add("active");
    el(`sub-${btn.dataset.sub}`).classList.add("active");
    if (btn.dataset.sub === "files") loadFiles(currentSubpath);
  });
});

async function runTermCmd(cmd) {
  const clean = cmd.trim();
  if (!clean) return;
  const out = el("term-output");
  out.textContent += `\n$ ${clean}\n`;
  el("term-input").value = "";
  const cloud = getActiveCloud();
  if (!invoke || !cloud) return;
  try {
    const res = await invoke("exec_cloud_terminal", { endpoint: cloud.endpoint, token: cloud.token, cmd: clean });
    if (res.stdout) out.textContent += res.stdout;
    if (res.stderr) out.textContent += `[stderr] ${res.stderr}`;
    out.textContent += `[exit ${res.exit_code ?? 0}]\n`;
  } catch (err) {
    out.textContent += `[error] ${err}\n`;
  }
  out.scrollTop = out.scrollHeight;
}

el("term-form").addEventListener("submit", (e) => { e.preventDefault(); runTermCmd(el("term-input").value); });
document.querySelectorAll(".term-quick").forEach((b) => b.addEventListener("click", () => runTermCmd(b.dataset.cmd || "")));
el("term-clear-btn").addEventListener("click", () => (el("term-output").textContent = "$ Ready\n"));

el("refresh-ports-btn").addEventListener("click", async () => {
  const list = el("ports-list");
  const cloud = getActiveCloud();
  if (!invoke || !cloud) return;
  list.innerHTML = `<div class="muted">Memindai port...</div>`;
  try {
    const res = await invoke("list_cloud_ports", { endpoint: cloud.endpoint, token: cloud.token });
    const ports = res.ports || [];
    list.innerHTML = ports.length ? "" : `<div class="muted">Tidak ada port aktif.</div>`;
    ports.forEach((p) => {
      const card = document.createElement("div");
      card.className = "item-card";
      card.innerHTML = `<div><strong>Port ${p.port}</strong><div class="muted">${p.process}</div></div><button class="secondary-btn">Preview</button>`;
      card.querySelector("button").addEventListener("click", () => {
        const base = cloud.endpoint.replace(/\/+$/, "");
        el("preview-title").textContent = `Port ${p.port} (${p.process})`;
        el("port-preview-frame").src = `${base}${p.preview_path}?token=${encodeURIComponent(cloud.token)}`;
        el("port-preview-wrap").classList.remove("hidden");
      });
      list.appendChild(card);
    });
  } catch (err) {
    list.innerHTML = `<div class="muted">${err}</div>`;
  }
});
el("close-preview-btn").addEventListener("click", () => {
  el("port-preview-wrap").classList.add("hidden");
  el("port-preview-frame").src = "about:blank";
});

async function loadFiles(subpath) {
  currentSubpath = subpath || "";
  el("files-path-label").textContent = `/${currentSubpath}`;
  el("file-viewer").classList.add("hidden");
  const cloud = getActiveCloud();
  if (!invoke || !cloud) return;
  try {
    const res = await invoke("list_cloud_files", { endpoint: cloud.endpoint, token: cloud.token, subpath: currentSubpath });
    const list = el("files-list");
    list.innerHTML = "";
    (res.entries || []).forEach((ent) => {
      const card = document.createElement("div");
      card.className = "item-card";
      card.innerHTML = `<div><strong>${ent.is_dir ? "[DIR] " : ""}${ent.name}</strong><div class="muted">${ent.size} bytes</div></div>`;
      card.addEventListener("click", async () => {
        if (ent.is_dir) {
          loadFiles(ent.path);
        } else {
          const f = await invoke("read_cloud_file", { endpoint: cloud.endpoint, token: cloud.token, path: ent.path });
          el("file-viewer").textContent = f.content || "";
          el("file-viewer").classList.remove("hidden");
        }
      });
      list.appendChild(card);
    });
  } catch {}
}
el("files-refresh-btn").addEventListener("click", () => loadFiles(currentSubpath));
el("files-up-btn").addEventListener("click", () => {
  const parts = currentSubpath.split("/").filter(Boolean);
  parts.pop();
  loadFiles(parts.join("/"));
});

// Schedule, Workflows, Marketplace
async function loadSchedules() {
  const cloud = getActiveCloud();
  if (!invoke || !cloud) return;
  try {
    const res = await invoke("list_cloud_schedules", { endpoint: cloud.endpoint, token: cloud.token });
    const list = el("schedule-list");
    list.innerHTML = "";
    (res.jobs || []).forEach((j) => {
      const card = document.createElement("div");
      card.className = "item-card";
      card.innerHTML = `<div><strong>${j.name}</strong><div class="muted">Tiap ${j.interval_mins} menit · ${j.enabled ? "Aktif" : "Mati"}</div></div><button class="secondary-btn">Hapus</button>`;
      card.querySelector("button").addEventListener("click", async () => {
        await invoke("delete_cloud_schedule", { endpoint: cloud.endpoint, token: cloud.token, id: j.id });
        loadSchedules();
      });
      list.appendChild(card);
    });
  } catch {}
}
el("refresh-sched-btn").addEventListener("click", loadSchedules);
el("save-sched-btn").addEventListener("click", async () => {
  const cloud = getActiveCloud();
  if (!invoke || !cloud) return;
  await invoke("save_cloud_schedule", {
    endpoint: cloud.endpoint,
    token: cloud.token,
    job: {
      id: `sched-${Date.now()}`,
      name: el("sched-name").value.trim() || "Tugas Baru",
      interval_mins: Number(el("sched-interval").value) || 60,
      prompt: el("sched-prompt").value.trim(),
      enabled: true,
      last_run: null,
      last_result: null,
    },
  });
  loadSchedules();
});

async function loadWorkflows() {
  const cloud = getActiveCloud();
  if (!invoke || !cloud) return;
  try {
    const res = await invoke("list_cloud_workflows", { endpoint: cloud.endpoint, token: cloud.token });
    const list = el("workflows-list");
    list.innerHTML = "";
    (res.workflows || []).forEach((w) => {
      const card = document.createElement("div");
      card.className = "item-card";
      card.innerHTML = `<div><strong>${w.name}</strong><div class="muted">${w.description}</div></div><button class="secondary-btn">Run</button>`;
      card.querySelector("button").addEventListener("click", async () => {
        showScreen("chat");
        appendMessage("user", `Run workflow: ${w.name}`);
        await invoke("run_cloud_workflow", { sessionId: currentSessionId, workflowId: w.id, settings });
      });
      list.appendChild(card);
    });
  } catch {}
}
el("refresh-wf-btn").addEventListener("click", loadWorkflows);

async function loadSkills() {
  const cloud = getActiveCloud();
  if (!invoke || !cloud) return;
  try {
    const res = await invoke("list_cloud_skills", { endpoint: cloud.endpoint, token: cloud.token });
    const list = el("skills-list");
    const cur = getActiveAgent();
    list.innerHTML = "";
    (res.skills || []).forEach((sk) => {
      const active = (cur.enabled_skills || []).includes(sk.id);
      const card = document.createElement("div");
      card.className = "item-card";
      card.innerHTML = `<div><strong>${sk.name}</strong><div class="muted">${sk.description}</div></div><button class="secondary-btn">${active ? "Aktif" : "Pasang"}</button>`;
      card.querySelector("button").addEventListener("click", async () => {
        cur.enabled_skills = cur.enabled_skills || [];
        if (!cur.enabled_skills.includes(sk.id)) {
          cur.enabled_skills.push(sk.id);
          cur.agent_md = `${cur.agent_md}\n\n[${sk.name}]\n${sk.instructions}`.trim();
          await persistSettings();
          applySettingsToUI();
          loadSkills();
        }
      });
      list.appendChild(card);
    });
  } catch {}
}
el("refresh-skills-btn").addEventListener("click", loadSkills);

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
      accent_color: "#7C5CFC",
      image_data_url: null,
    },
    agent_md: "Bantu pengguna dengan jelas dan ringkas.",
    model_override: null,
    enabled_skills: [],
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
  await invoke("sync_cloud_agent_md", { endpoint: cloud.endpoint, token: cloud.token, writeContent: el("ag-md").value });
});

// Server Settings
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
  settings.theme = el("cfg-theme").value;
  settings.byok.provider = el("cfg-provider").value;
  settings.byok.api_key = el("cfg-api-key").value.trim();
  settings.byok.model = el("cfg-model").value.trim();
  settings.byok.base_url = el("cfg-base-url").value.trim() || null;

  const cloud = getActiveCloud();
  if (cloud) {
    cloud.label = el("cfg-cloud-label").value.trim() || "Cloud VPS";
    cloud.endpoint = el("cfg-cloud-url").value.trim();
    cloud.token = el("cfg-cloud-token").value.trim();
  }
  await persistSettings();
  applySettingsToUI();
  showScreen("threads");
});

init();
