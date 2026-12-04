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
      agent_md: "Kamu adalah ineedbot, AI agent yang ringkas, akurat, inisiatif, dan siap membantu di Lokal maupun Cloud.",
      model_override: null,
      enabled_skills: [],
      permission_mode: "ask",
    },
  ],
  active_agent_id: "agent-default",
};

let settings = structuredClone(DEFAULT_SETTINGS);
let pendingAttachments = [];
let activeBotBubble = null;
let activeBotRaw = "";
let activeStreamThreadId = null;
let thoughtSteps = [];
let activeThoughtEl = null;
let currentSubpath = "";
let threads = [];
let activeThreadByAgent = {};
let memoryByAgent = {};
let vaultEntries = [];
let currentSessionId = crypto.randomUUID ? crypto.randomUUID() : String(Date.now());
let toastTimer = null;

function appLog(level, msg) {
  const line = String(msg || "");
  if (invoke) {
    invoke("append_app_log", { level, message: line }).catch(() => {});
  }
}

window.addEventListener("error", (ev) => appLog("JS_ERROR", `${ev.message} (${ev.filename}:${ev.lineno})`));
window.addEventListener("unhandledrejection", (ev) => appLog("PROMISE_ERR", String(ev.reason)));

function showToast(msg, isErr = false) {
  if (isErr) appLog("TOAST_ERR", msg);
  const t = el("toast");
  if (!t) return;
  t.textContent = msg;
  t.className = `toast${isErr ? " err" : ""}`;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => t.classList.add("hidden"), 2600);
}

function loadLocalStores() {
  try { threads = JSON.parse(localStorage.getItem("ineedbot_threads_v4") || "[]"); } catch { threads = []; }
  try { activeThreadByAgent = JSON.parse(localStorage.getItem("ineedbot_active_thread_v4") || "{}"); } catch { activeThreadByAgent = {}; }
  try { memoryByAgent = JSON.parse(localStorage.getItem("ineedbot_memory_v4") || "{}"); } catch { memoryByAgent = {}; }
  try { vaultEntries = JSON.parse(localStorage.getItem("ineedbot_vault_v4") || "[]"); } catch { vaultEntries = []; }
}

function saveThreads() {
  localStorage.setItem("ineedbot_threads_v4", JSON.stringify(threads));
  localStorage.setItem("ineedbot_active_thread_v4", JSON.stringify(activeThreadByAgent));
}

function saveMemoryStore() {
  localStorage.setItem("ineedbot_memory_v4", JSON.stringify(memoryByAgent));
}

function saveVaultStore() {
  localStorage.setItem("ineedbot_vault_v4", JSON.stringify(vaultEntries));
}

function getOrCreateThread(agentId, forceNew = false) {
  if (!forceNew && activeThreadByAgent[agentId]) {
    const found = threads.find((t) => t.id === activeThreadByAgent[agentId] && t.agentId === agentId);
    if (found) return found;
  }
  if (!forceNew) {
    const latest = threads.find((t) => t.agentId === agentId);
    if (latest) {
      activeThreadByAgent[agentId] = latest.id;
      saveThreads();
      return latest;
    }
  }
  const t = {
    id: crypto.randomUUID ? crypto.randomUUID() : `th-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
    agentId,
    title: "Chat Baru",
    updatedAt: Date.now(),
    messages: [],
  };
  threads.unshift(t);
  activeThreadByAgent[agentId] = t.id;
  saveThreads();
  return t;
}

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

function copyText(text) {
  if (navigator.clipboard?.writeText) {
    navigator.clipboard.writeText(text).catch(() => fallbackCopy(text));
    return;
  }
  fallbackCopy(text);
}

function fallbackCopy(text) {
  const ta = document.createElement("textarea");
  ta.value = text;
  ta.style.position = "fixed";
  ta.style.opacity = "0";
  document.body.appendChild(ta);
  ta.focus();
  ta.select();
  try {
    document.execCommand("copy");
  } catch {}
  document.body.removeChild(ta);
}

function isPreviewableHtml(lang, rawCode) {
  const l = String(lang || "").trim().toLowerCase();
  if (l === "html" || l === "htm" || l === "svg") return true;
  const trimmed = String(rawCode || "").trim().toLowerCase();
  return trimmed.startsWith("<!doctype html") || trimmed.startsWith("<html");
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
      const rawLang = parts[i + 1] || "code";
      const rawCode = parts[i + 2] || "";
      const lang = esc(rawLang);
      const code = esc(rawCode);
      const enc = encodeURIComponent(rawCode);
      const previewBtn = isPreviewableHtml(rawLang, rawCode)
        ? `<button type="button" class="preview-code-btn" data-html="${enc}">Preview</button>`
        : "";
      html += `<div class="code-wrap"><div class="code-head"><span>${lang}</span><div class="code-actions">${previewBtn}<button type="button" class="copy-btn" data-copy="${enc}">Copy</button></div></div><pre><code>${code}</code></pre></div>`;
    }
  }
  return html;
}

function renderBotBubble(div, raw) {
  div.dataset.raw = String(raw || "");
  div.innerHTML = `${renderMarkdown(raw)}<div class="msg-actions"><button type="button" class="msg-copy-btn">Copy</button><button type="button" class="msg-copy-btn msg-branch-btn">Branch</button></div>`;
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
  renderActiveChatThread();
}

function formatRelTime(ts) {
  if (!ts) return "";
  const d = new Date(ts);
  const now = new Date();
  if (d.toDateString() === now.toDateString()) {
    return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  }
  return d.toLocaleDateString([], { month: "short", day: "numeric" });
}

function renderThreadsList() {
  const rawQ = el("thread-search-input").value || "";
  const q = rawQ.toLowerCase().trim();
  const mentionBox = el("thread-mention-list");
  if (mentionBox) {
    if (q.startsWith("@")) {
      const aq = q.slice(1);
      const matches = settings.agents.filter((a) => a.name.toLowerCase().includes(aq) || a.role.toLowerCase().includes(aq));
      mentionBox.innerHTML = "";
      matches.forEach((ag) => {
        const btn = document.createElement("button");
        btn.type = "button";
        btn.className = "mention-item";
        btn.innerHTML = `<div class="avatar-sm" style="background:${ag.avatar.accent_color}"><img class="avatar-img" src="${avatarSrc(ag.avatar)}" alt="${ag.name}" /></div><div style="min-width:0"><div style="font-weight:600">@${ag.name}</div><div class="muted" style="font-size:11px">${ag.role}</div></div>`;
        btn.addEventListener("click", async () => {
          settings.active_agent_id = ag.id;
          getOrCreateThread(ag.id, true);
          el("thread-search-input").value = "";
          mentionBox.classList.add("hidden");
          await persistSettings();
          applySettingsToUI();
          showScreen("chat");
        });
        mentionBox.appendChild(btn);
      });
      mentionBox.classList.toggle("hidden", matches.length === 0);
    } else {
      mentionBox.classList.add("hidden");
    }
  }
  const wrap = el("threads-list");
  wrap.innerHTML = "";
  const activeAgent = getActiveAgent();
  const list = threads
    .filter((t) => {
      const ag = settings.agents.find((a) => a.id === t.agentId);
      if (!ag) return false;
      if (!q || q.startsWith("@")) return true;
      const last = t.messages?.[t.messages.length - 1]?.text || "";
      return t.title.toLowerCase().includes(q) || ag.name.toLowerCase().includes(q) || last.toLowerCase().includes(q);
    })
    .sort((a, b) => (b.updatedAt || 0) - (a.updatedAt || 0));

  if (list.length === 0) {
    const empty = document.createElement("div");
    empty.className = "muted";
    empty.style.padding = "16px";
    empty.textContent = `Belum ada thread tersimpan. Klik + Thread Baru untuk mulai chat dengan ${activeAgent.name}.`;
    wrap.appendChild(empty);
    return;
  }

  list.forEach((th) => {
    const ag = settings.agents.find((a) => a.id === th.agentId) || activeAgent;
    const lastMsg = th.messages?.[th.messages.length - 1]?.text || "Belum ada pesan";
    const row = document.createElement("div");
    row.className = "thread-row";
    row.innerHTML = `
      <div class="avatar-md" style="background:${ag.avatar.accent_color}">
        <img class="avatar-img" src="${avatarSrc(ag.avatar)}" alt="${ag.name}" />
      </div>
      <div style="flex:1;min-width:0">
        <div style="display:flex;justify-content:space-between;gap:6px;align-items:center">
          <strong style="font-size:14px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis">${th.title}</strong>
          <span class="muted" style="font-size:11px;flex-shrink:0">${ag.name}${th.updatedAt ? ` · ${formatRelTime(th.updatedAt)}` : ""}</span>
        </div>
        <div class="muted" style="white-space:nowrap;overflow:hidden;text-overflow:ellipsis">${lastMsg.replace(/\n/g, " ")}</div>
      </div>
      <button type="button" class="thread-del-btn" aria-label="Hapus thread">×</button>
    `;
    row.addEventListener("click", async (ev) => {
      const delBtn = ev.target.closest(".thread-del-btn");
      if (delBtn) {
        if (delBtn.dataset.armed !== "1") {
          delBtn.dataset.armed = "1";
          delBtn.textContent = "Hapus?";
          showToast("Tap sekali lagi untuk menghapus thread");
          setTimeout(() => {
            if (delBtn.isConnected) {
              delBtn.dataset.armed = "0";
              delBtn.textContent = "×";
            }
          }, 3000);
          return;
        }
        threads = threads.filter((t) => t.id !== th.id);
        if (activeThreadByAgent[th.agentId] === th.id) delete activeThreadByAgent[th.agentId];
        saveThreads();
        renderThreadsList();
        renderActiveChatThread();
        showToast("Thread dihapus");
        return;
      }
      settings.active_agent_id = ag.id;
      activeThreadByAgent[ag.id] = th.id;
      saveThreads();
      await persistSettings();
      applySettingsToUI();
      showScreen("chat");
    });
    wrap.appendChild(row);
  });
}

function renderActiveChatThread() {
  const ag = getActiveAgent();
  const th = getOrCreateThread(ag.id, false);
  currentSessionId = th.id;
  const agentThreads = threads.filter((t) => t.agentId === ag.id);
  const modeTxt = settings.mode === "cloud" ? "Cloud" : "Lokal";
  const subLabel =
    agentThreads.length > 1 && th.title && th.title !== "Chat Baru"
      ? `${th.title.slice(0, 22)} · ${modeTxt}`
      : agentThreads.length > 1
        ? `${agentThreads.length} threads · ${modeTxt}`
        : `Main chat · ${modeTxt}`;
  if (el("chat-agent-sub")) el("chat-agent-sub").textContent = subLabel;
  const box = el("messages");
  box.innerHTML = "";
  activeBotBubble = null;
  activeBotRaw = "";
  activeThoughtEl = null;
  if (!th.messages || th.messages.length === 0) {
    el("chat-empty").classList.remove("hidden");
    return;
  }
  el("chat-empty").classList.add("hidden");
  th.messages.forEach((m) => {
    if (m.thoughtSteps && m.thoughtSteps.length) {
      const w = document.createElement("div");
      w.className = "thought-wrap";
      const b = document.createElement("button");
      b.className = "thought-pill";
      b.textContent = `Thought · ${m.thoughtSteps.length} steps`;
      const bd = document.createElement("div");
      bd.className = "thought-body hidden";
      bd.textContent = m.thoughtSteps.join("\n");
      b.addEventListener("click", () => bd.classList.toggle("hidden"));
      w.appendChild(b);
      w.appendChild(bd);
      box.appendChild(w);
    }
    appendMessage(m.role, m.text, !!m.isError);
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
  renderAvatarInto(el("ag-avatar-preview"), cur.avatar);
  el("agent-workspace-badge").textContent = `Workspace ID: workspaces/${cur.id}/`;
  const agThreadsCount = threads.filter((t) => t.agentId === cur.id).length;
  el("ag-threads-summary").textContent = `${agThreadsCount} thread tersimpan`;
  el("ag-browser-profile-badge").textContent = `Profile: browser_profile/${cur.id}`;
  el("ag-name").value = cur.name;
  el("ag-role").value = cur.role;
  el("ag-model").value = cur.model_override || "";
  el("ag-permission").value = cur.permission_mode || "ask";
  el("ag-color").value = cur.avatar.accent_color || "#7C5CFC";
  el("ag-md").value = cur.agent_md || "";
  el("ag-memory").value = memoryByAgent[cur.id] || "";
  el("delete-agent-btn").disabled = settings.agents.length <= 1;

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
    renderBotBubble(div, text);
  } else {
    div.textContent = text;
  }
  el("messages").appendChild(div);
  el("chat-scroll").scrollTop = el("chat-scroll").scrollHeight;
  return div;
}

async function persistSettings() {
  try {
    localStorage.setItem("ineedbot_settings_backup_v4", JSON.stringify(settings));
  } catch {}
  if (invoke) {
    await invoke("save_settings", { settings });
  } else {
    localStorage.setItem("ineedbot_settings_v3", JSON.stringify(settings));
  }
}

function openPortPreview(port, label) {
  const cloud = getActiveCloud();
  if (!cloud?.endpoint || !cloud?.token) {
    showToast("Cloud VPS belum dikonfigurasi", true);
    return;
  }
  showScreen("control");
  document.querySelectorAll("#view-control .seg-btn").forEach((b) => b.classList.toggle("active", b.dataset.sub === "ports"));
  document.querySelectorAll("#view-control .sub-panel").forEach((p) => p.classList.toggle("active", p.id === "sub-ports"));
  const base = cloud.endpoint.replace(/\/+$/, "");
  el("preview-title").textContent = label || `Port ${port}`;
  el("port-preview-frame").src = `${base}/proxy/${port}/?token=${encodeURIComponent(cloud.token)}`;
  el("port-preview-wrap").classList.remove("hidden");
}

function attachVisualPreviewCard(bubble, { kind, title, subtitle, port, url }) {
  if (!bubble) return;
  const card = document.createElement("div");
  card.className = "visual-preview-card";
  card.innerHTML = `
    <img class="hidden" alt="Preview" />
    <div class="visual-preview-foot">
      <div style="min-width:0;flex:1">
        <strong style="display:block;white-space:nowrap;overflow:hidden;text-overflow:ellipsis">${title}</strong>
        <div class="muted">${subtitle}</div>
      </div>
      <span class="pill-btn" style="flex-shrink:0">Buka Preview →</span>
    </div>
  `;
  card.addEventListener("click", () => {
    if (kind === "port" && port) {
      openPortPreview(port, title);
    } else if (kind === "browser" && url) {
      browserMode = "vps";
      openBrowserUrlForAgent(settings.active_agent_id, url);
      showScreen("browser");
    }
  });
  bubble.appendChild(card);

  const cloud = getActiveCloud();
  const targetUrl = kind === "port" && port ? `http://127.0.0.1:${port}/` : url;
  if (settings.mode === "cloud" && invoke && cloud?.endpoint && cloud?.token && targetUrl) {
    invoke("fetch_cloud_browser", { endpoint: cloud.endpoint, token: cloud.token, url: targetUrl, agentId: settings.active_agent_id })
      .then((res) => {
        if (res?.screenshot_base64) {
          const img = card.querySelector("img");
          img.src = `data:image/png;base64,${res.screenshot_base64}`;
          img.classList.remove("hidden");
        }
      })
      .catch(() => {});
  }
}

function showVaultRequestCard(reqObj, agentId) {
  el("chat-empty").classList.add("hidden");
  const site = reqObj.site || reqObj.domain || "service";
  const label = reqObj.label || `Login ${site}`;
  const card = document.createElement("div");
  card.className = "approval-card";
  card.innerHTML = `
    <div style="font-weight:700;font-size:13px">Permintaan Credential Vault: ${site}</div>
    <div class="muted">Isi di sini agar tersimpan aman di Vault (tidak muncul di riwayat chat):</div>
    <label style="font-size:12px">Website / Label <input type="text" class="vr-label" /></label>
    <label style="font-size:12px">Email / Username <input type="text" class="vr-user" placeholder="user@example.com" /></label>
    <label style="font-size:12px">Password / Secret <input type="password" class="vr-pass" placeholder="••••••••" /></label>
    <label style="font-size:12px">Akses
      <select class="vr-scope">
        <option value="agent">Khusus Agent Ini</option>
        <option value="shared">Shared (Semua Agent)</option>
      </select>
    </label>
    <div class="row-actions">
      <button type="button" class="secondary-btn vr-cancel">Batal</button>
      <button type="button" class="primary-btn vr-save">Simpan ke Vault &amp; Lanjutkan</button>
    </div>
  `;
  card.querySelector(".vr-label").value = `${label} (${site})`;
  card.querySelector(".vr-cancel").addEventListener("click", () => {
    card.remove();
    showToast("Permintaan Vault dibatalkan");
  });
  card.querySelector(".vr-save").addEventListener("click", async () => {
    const lbl = card.querySelector(".vr-label").value.trim() || label;
    const usr = card.querySelector(".vr-user").value.trim();
    const pwd = card.querySelector(".vr-pass").value;
    const scope = card.querySelector(".vr-scope").value;
    if (!usr || !pwd) {
      showToast("Isi Email/Username dan Password", true);
      return;
    }
    const entry = {
      id: `vault-${Date.now()}`,
      label: lbl,
      key_name: `${site}:${usr}`,
      secret: JSON.stringify({ site, username: usr, password: pwd }),
      scope,
      agent_id: scope === "agent" ? agentId : null,
    };
    vaultEntries.push(entry);
    saveVaultStore();
    renderVaultList();
    const cloud = getActiveCloud();
    if (settings.mode === "cloud" && invoke && cloud?.endpoint && cloud?.token) {
      try {
        await invoke("save_cloud_vault", { endpoint: cloud.endpoint, token: cloud.token, entry });
      } catch {}
    }
    card.remove();
    showToast(`Credential ${site} disimpan ke Vault ✓`);
    submitPrompt(`Credential untuk ${site} (${usr}) sudah disimpan di Vault dengan label "${lbl}". Silakan lanjutkan.`, null, true);
  });
  el("messages").appendChild(card);
  el("chat-scroll").scrollTop = el("chat-scroll").scrollHeight;
}

function processAgentDirectives(agentId, text, bubble) {
  const clean = String(text || "");
  const agent = settings.agents.find((a) => a.id === agentId) || getActiveAgent();

  // 0. [VAULT_REQUEST:{...}] -> Agent-initiated credential card
  const vaultMatch = clean.match(/\[VAULT_REQUEST:(\{[\s\S]*?\})\]/i);
  if (vaultMatch) {
    try {
      const reqObj = JSON.parse(vaultMatch[1]);
      showVaultRequestCard(reqObj, agentId);
    } catch {}
  }

  // 1. Agent-proposed Draft Approval ([ACTION_DRAFT]...[/ACTION_DRAFT])
  const draftMatch = clean.match(/\[ACTION_DRAFT\]([\s\S]*?)\[\/ACTION_DRAFT\]/i);
  if (draftMatch && draftMatch[1]?.trim()) {
    showDraftApprovalCard(draftMatch[1].trim(), "Aksi Agent Menunggu Persetujuan");
  }

  // 2. [OPEN_BROWSER:url]
  const openMatches = [...clean.matchAll(/\[OPEN_BROWSER:([^\]]+)\]/gi)];
  openMatches.forEach((m) => {
    const url = (m[1] || "").trim();
    if (!url) return;
    if (agent?.permission_mode === "always_ask" && !draftMatch) {
      showDraftApprovalCard(`Buka URL di Browser:\n${url}`, "Izin Buka Browser");
    } else {
      browserMode = "vps";
      openBrowserUrlForAgent(agentId, url);
      attachVisualPreviewCard(bubble, {
        kind: "browser",
        title: url,
        subtitle: "Preview Browser · Tap untuk buka tab Browser",
        url,
      });
    }
  });

  // 3. [PORT_PREVIEW:port] or localhost:PORT / 127.0.0.1:PORT in agent reply
  const portSet = new Set();
  for (const m of clean.matchAll(/\[PORT_PREVIEW:(\d{2,5})\]/gi)) portSet.add(Number(m[1]));
  for (const m of clean.matchAll(/(?:localhost|127\.0\.0\.1):(\d{2,5})/gi)) portSet.add(Number(m[1]));
  portSet.forEach((port) => {
    if (port > 0 && port < 65536 && port !== 8787 && port !== 7777) {
      attachVisualPreviewCard(bubble, {
        kind: "port",
        title: `Port ${port} Live Preview`,
        subtitle: "Tap untuk langsung buka Port Preview",
        port,
      });
    }
  });

  // 3b. [HTML_PREVIEW]...[/HTML_PREVIEW] -> Sandboxed inline HTML visual preview (OpenBot html_render parity)
  const htmlMatch = clean.match(/\[HTML_PREVIEW\]([\s\S]*?)\[\/HTML_PREVIEW\]/i);
  if (htmlMatch && htmlMatch[1]?.trim() && bubble) {
    const iframe = document.createElement("iframe");
    iframe.className = "inline-html-preview";
    iframe.setAttribute("sandbox", "allow-scripts");
    const bridge = `<script>window.openbotPage={sendMessage:function(t){parent.postMessage({type:"openbot_send",text:String(t||"")},"*")},setContext:function(t){parent.postMessage({type:"openbot_ctx",text:String(t||"")},"*")}};</script>`;
    iframe.srcdoc = htmlMatch[1].trim().replace(/<\/head>/i, `${bridge}</head>`);
    if (!iframe.srcdoc.includes("openbotPage")) iframe.srcdoc = bridge + iframe.srcdoc;
    bubble.appendChild(iframe);
  }

  // 4. [MEMORY_ADD:...]
  const memMatches = [...clean.matchAll(/\[MEMORY_ADD:([^\]]+)\]/gi)];
  if (memMatches.length) {
    const curMem = (memoryByAgent[agentId] || "").trim();
    const additions = memMatches.map((m) => `- ${m[1].trim()}`).join("\n");
    memoryByAgent[agentId] = curMem ? `${curMem}\n${additions}` : additions;
    saveMemoryStore();
    if (el("ag-memory") && settings.active_agent_id === agentId) {
      el("ag-memory").value = memoryByAgent[agentId];
    }
    const cloud = getActiveCloud();
    if (settings.mode === "cloud" && invoke && cloud?.endpoint && cloud?.token) {
      invoke("sync_cloud_memory", { endpoint: cloud.endpoint, token: cloud.token, agentId, writeContent: memoryByAgent[agentId] }).catch(() => {});
    }
    showToast("Memory agent diperbarui");
  }
  return clean;
}

async function init() {
  loadLocalStores();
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
  try {
    const bak = JSON.parse(localStorage.getItem("ineedbot_settings_backup_v4") || "null");
    if (bak) {
      if (!settings.byok?.api_key && bak.byok?.api_key) {
        settings.byok = bak.byok;
      }
      if (bak.clouds?.[0]?.token && !settings.clouds?.[0]?.token) {
        settings.clouds = bak.clouds;
      }
    }
  } catch {}
  applySettingsToUI();
  const activeCloud = getActiveCloud();
  if (!settings.byok?.api_key && !activeCloud?.token && !localStorage.getItem("ineedbot_qs_dismissed")) {
    el("quick-setup-modal").classList.remove("hidden");
  }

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
        renderBotBubble(activeBotBubble, activeBotRaw);
        el("chat-scroll").scrollTop = el("chat-scroll").scrollHeight;
      } else if (payload.type === "done") {
        const finalText = activeBotRaw || payload.text || "";
        if (activeBotBubble && finalText) {
          renderBotBubble(activeBotBubble, finalText);
        }
        const agId = settings.active_agent_id;
        const th = threads.find((t) => t.id === (activeStreamThreadId || currentSessionId));
        if (th && finalText) {
          th.messages.push({ role: "assistant", text: finalText, thoughtSteps: [...thoughtSteps] });
          th.updatedAt = Date.now();
          saveThreads();
          renderThreadsList();
        }
        const finalBubble = activeBotBubble;
        if (finalText) processAgentDirectives(agId, finalText, finalBubble);
        activeBotBubble = null;
        activeBotRaw = "";
        activeThoughtEl = null;
      } else if (payload.type === "error") {
        appendMessage("bot", payload.text, true);
        const th = threads.find((t) => t.id === (activeStreamThreadId || currentSessionId));
        if (th) {
          th.messages.push({ role: "assistant", text: payload.text, isError: true });
          th.updatedAt = Date.now();
          saveThreads();
        }
        activeBotBubble = null;
        activeBotRaw = "";
        activeThoughtEl = null;
      }
    });
  }
}

function showDraftApprovalCard(draftText, heading = "Draft Preview & Approval") {
  el("chat-empty").classList.add("hidden");
  const card = document.createElement("div");
  card.className = "approval-card";
  card.innerHTML = `
    <div style="font-weight:700;font-size:13px">${heading}</div>
    <div class="muted">Periksa atau edit draft aksi agent sebelum dijalankan:</div>
    <textarea class="approval-textarea" rows="3"></textarea>
    <div class="row-actions">
      <button type="button" class="secondary-btn ap-cancel">Cancel</button>
      <button type="button" class="secondary-btn ap-edit">Edit</button>
      <button type="button" class="primary-btn ap-send">Kirim / Jalankan</button>
    </div>
  `;
  const ta = card.querySelector(".approval-textarea");
  ta.value = draftText;
  ta.readOnly = true;
  card.querySelector(".ap-cancel").addEventListener("click", () => {
    card.remove();
    showToast("Aksi agent dibatalkan");
  });
  card.querySelector(".ap-edit").addEventListener("click", () => {
    ta.readOnly = false;
    ta.focus();
  });
  card.querySelector(".ap-send").addEventListener("click", () => {
    const edited = ta.value.trim();
    card.remove();
    if (edited) submitPrompt(`Disetujui, jalankan sekarang:\n${edited}`, null, true);
  });
  el("messages").appendChild(card);
  el("chat-scroll").scrollTop = el("chat-scroll").scrollHeight;
}

async function submitPrompt(text, overrideAttachments = null, approved = false) {
  const prompt = text.trim();
  const atts = overrideAttachments || [...pendingAttachments];
  if (!prompt && atts.length === 0) return;

  const agent = getActiveAgent();
  const openMatch = prompt.match(/^(?:tolong\s+)?buka(?:kan)?\s+([^\s]+)$/i);
  if (openMatch) {
    const target = openMatch[1].toLowerCase() === "google" ? "https://www.google.com" : openMatch[1];
    browserMode = "vps";
    openBrowserUrlForAgent(agent.id, target);
    showToast(`Membuka ${target} di Browser`);
  }

  const th = getOrCreateThread(agent.id, false);
  currentSessionId = th.id;
  activeStreamThreadId = th.id;

  const label = atts.length
    ? `${prompt}\n[Lampiran: ${atts.map((a) => a.name).join(", ")}]`
    : prompt;
  appendMessage("user", label);
  el("prompt-input").value = "";

  const priorHistory = (th.messages || [])
    .filter((m) => !m.isError)
    .slice(-14)
    .map((m) => ({ role: m.role === "user" ? "user" : "assistant", content: m.text }));

  if (!th.title || th.title === "Chat Baru") {
    th.title = (prompt || "Lampiran").slice(0, 40);
  }
  th.messages.push({ role: "user", text: label });
  th.updatedAt = Date.now();
  saveThreads();
  renderThreadsList();

  if (!overrideAttachments) {
    pendingAttachments = [];
    renderAttachments();
  }

  const vaultHints = vaultEntries
    .filter((v) => v.scope === "shared" || v.agent_id === agent.id)
    .map((v) => `- ${v.label} (key: ${v.key_name}, scope: ${v.scope})`);

  if (!invoke) return;
  try {
    await invoke("send_prompt", {
      sessionId: th.id,
      prompt: prompt || "Analisa lampiran berikut.",
      attachments: atts,
      history: priorHistory,
      memory: memoryByAgent[agent.id] || "",
      vaultHints,
      approved,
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
el("chat-back-btn").addEventListener("click", () => {
  el("chat-thread-menu").classList.add("hidden");
  showScreen("threads");
});
el("chat-browser-btn").addEventListener("click", () => {
  el("chat-thread-menu").classList.add("hidden");
  if (settings.mode === "cloud") browserMode = "vps";
  renderBrowser();
  showScreen("browser");
});
el("chat-tools-btn").addEventListener("click", () => {
  el("chat-thread-menu").classList.add("hidden");
  showScreen("control");
});

function renderChatThreadMenu() {
  const ag = getActiveAgent();
  const list = el("menu-thread-list");
  list.innerHTML = "";
  const agThreads = threads.filter((t) => t.agentId === ag.id);
  const activeId = activeThreadByAgent[ag.id];
  agThreads.forEach((th, idx) => {
    const btn = document.createElement("button");
    btn.type = "button";
    const isAct = th.id === activeId;
    btn.className = `thread-menu-item ${isAct ? "active" : ""}`;
    const label = idx === 0 && th.title === "Chat Baru" ? "Main chat" : (th.title && th.title !== "Chat Baru" ? th.title : `Thread ${idx + 1}`);
    btn.innerHTML = `<span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${label}</span><span>${isAct ? "✓" : ""}</span>`;
    btn.addEventListener("click", () => {
      activeThreadByAgent[ag.id] = th.id;
      saveThreads();
      el("chat-thread-menu").classList.add("hidden");
      renderActiveChatThread();
    });
    list.appendChild(btn);
  });
}

el("chat-agent-pill").addEventListener("click", (ev) => {
  ev.stopPropagation();
  const menu = el("chat-thread-menu");
  const willOpen = menu.classList.contains("hidden");
  if (willOpen) renderChatThreadMenu();
  menu.classList.toggle("hidden", !willOpen);
});
document.addEventListener("click", (ev) => {
  const menu = el("chat-thread-menu");
  if (!menu || menu.classList.contains("hidden")) return;
  if (!menu.contains(ev.target) && !el("chat-agent-pill").contains(ev.target)) {
    menu.classList.add("hidden");
  }
});
el("menu-new-thread").addEventListener("click", () => {
  const ag = getActiveAgent();
  getOrCreateThread(ag.id, true);
  el("chat-thread-menu").classList.add("hidden");
  renderThreadsList();
  renderActiveChatThread();
  showToast(`Thread baru untuk ${ag.name}`);
});
el("menu-all-threads").addEventListener("click", () => {
  el("chat-thread-menu").classList.add("hidden");
  renderThreadsList();
  showScreen("threads");
});
el("menu-agent-info").addEventListener("click", () => {
  el("chat-thread-menu").classList.add("hidden");
  renderAgentsTab();
  showScreen("agents");
});
el("ag-open-files-btn").addEventListener("click", () => {
  showScreen("control");
  document.querySelector('#view-control .seg-btn[data-pane="files"]')?.click();
});
el("ag-open-threads-btn").addEventListener("click", () => {
  renderThreadsList();
  showScreen("threads");
});
el("ag-open-browser-btn").addEventListener("click", () => {
  if (settings.mode === "cloud") browserMode = "vps";
  renderBrowser();
  showScreen("browser");
});
el("ag-open-schedule-btn").addEventListener("click", () => {
  loadSchedules();
  showScreen("schedule");
});
document.querySelectorAll(".back-home").forEach((b) => b.addEventListener("click", () => showScreen("threads")));

document.querySelectorAll(".drawer-item").forEach((btn) => {
  btn.addEventListener("click", () => {
    const nav = btn.dataset.nav;
    showScreen(nav);
    if (nav === "schedule") loadSchedules();
    if (nav === "workflows") loadWorkflows();
    if (nav === "marketplace") loadSkills();
    if (nav === "browser") renderBrowser();
    if (nav === "vault") loadVault();
    if (nav === "agents") renderAgentsTab();
  });
});

el("new-thread-btn").addEventListener("click", () => {
  const ag = getActiveAgent();
  getOrCreateThread(ag.id, true);
  renderThreadsList();
  renderActiveChatThread();
  showScreen("chat");
  showToast(`Thread baru untuk ${ag.name}`);
});

el("chat-new-thread-btn").addEventListener("click", () => {
  const ag = getActiveAgent();
  getOrCreateThread(ag.id, true);
  renderThreadsList();
  renderActiveChatThread();
  showToast(`Thread baru untuk ${ag.name}`);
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
  const codeBtn = e.target.closest(".copy-btn");
  if (codeBtn && codeBtn.dataset.copy) {
    copyText(decodeURIComponent(codeBtn.dataset.copy));
    codeBtn.textContent = "Copied";
    setTimeout(() => (codeBtn.textContent = "Copy"), 1200);
    return;
  }
  const branchBtn = e.target.closest(".msg-branch-btn");
  if (branchBtn) {
    const bubble = branchBtn.closest(".msg");
    const raw = (bubble?.dataset?.raw || bubble?.innerText || "").trim();
    const ag = getActiveAgent();
    const newTh = getOrCreateThread(ag.id, true);
    newTh.title = `Branch: ${raw.slice(0, 26)}`;
    newTh.messages.push({ role: "bot", text: raw });
    saveThreads();
    renderThreadsList();
    renderActiveChatThread();
    showToast("Thread cabang dibuat");
    return;
  }
  const msgCopyBtn = e.target.closest(".msg-copy-btn");
  if (msgCopyBtn) {
    const bubble = msgCopyBtn.closest(".msg");
    copyText(bubble?.dataset?.raw || bubble?.innerText || "");
    msgCopyBtn.textContent = "Copied";
    setTimeout(() => (msgCopyBtn.textContent = "Copy"), 1200);
    return;
  }
  const previewBtn = e.target.closest(".preview-code-btn");
  if (previewBtn && previewBtn.dataset.html) {
    el("html-preview-frame").srcdoc = decodeURIComponent(previewBtn.dataset.html);
    el("html-preview-modal").classList.remove("hidden");
  }
});

el("close-html-preview-btn").addEventListener("click", () => {
  el("html-preview-modal").classList.add("hidden");
  el("html-preview-frame").srcdoc = "";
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
document.querySelectorAll("#view-control .seg-btn").forEach((btn) => {
  btn.addEventListener("click", () => {
    const sub = btn.dataset.sub;
    const panel = sub ? el(`sub-${sub}`) : null;
    if (!panel) return;
    document.querySelectorAll("#view-control .seg-btn").forEach((b) => b.classList.remove("active"));
    document.querySelectorAll("#view-control .sub-panel").forEach((p) => p.classList.remove("active"));
    btn.classList.add("active");
    panel.classList.add("active");
    if (sub === "files") loadFiles(currentSubpath);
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
    const res = await invoke("exec_cloud_terminal", { endpoint: cloud.endpoint, token: cloud.token, cmd: clean, agentId: settings.active_agent_id });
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
  const list = el("files-list");
  if (!invoke) return;

  if (settings.mode === "lokal") {
    try {
      const entries = await invoke("list_local_files", { agentId: settings.active_agent_id, subpath: currentSubpath });
      list.innerHTML = entries.length ? "" : `<div class="muted">Workspace lokal kosong.</div>`;
      entries.forEach((ent) => {
        const card = document.createElement("div");
        card.className = "item-card";
        card.innerHTML = `<div><strong>${ent.is_dir ? "[DIR] " : ""}${ent.name}</strong><div class="muted">${ent.size} bytes (Lokal)</div></div>`;
        card.addEventListener("click", async () => {
          if (ent.is_dir) loadFiles(ent.path);
          else {
            const content = await invoke("read_local_file", { agentId: settings.active_agent_id, path: ent.path });
            el("file-viewer").textContent = content || "";
            el("file-viewer").classList.remove("hidden");
          }
        });
        list.appendChild(card);
      });
    } catch (err) {
      list.innerHTML = `<div class="muted">${err}</div>`;
    }
    return;
  }

  const cloud = getActiveCloud();
  if (!cloud?.endpoint || !cloud?.token) {
    list.innerHTML = `<div class="muted">Cloud VPS belum dikonfigurasi.</div>`;
    return;
  }
  try {
    const res = await invoke("list_cloud_files", { endpoint: cloud.endpoint, token: cloud.token, subpath: currentSubpath, agentId: settings.active_agent_id });
    list.innerHTML = "";
    (res.entries || []).forEach((ent) => {
      const card = document.createElement("div");
      card.className = "item-card";
      card.innerHTML = `<div><strong>${ent.is_dir ? "[DIR] " : ""}${ent.name}</strong><div class="muted">${ent.size} bytes</div></div>`;
      card.addEventListener("click", async () => {
        if (ent.is_dir) {
          loadFiles(ent.path);
        } else {
          const f = await invoke("read_cloud_file", { endpoint: cloud.endpoint, token: cloud.token, path: ent.path, agentId: settings.active_agent_id });
          el("file-viewer").textContent = f.content || "";
          el("file-viewer").classList.remove("hidden");
        }
      });
      list.appendChild(card);
    });
  } catch (err) {
    list.innerHTML = `<div class="muted">${err}</div>`;
  }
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
    agent_md: "Kamu adalah AI agent yang ringkas, akurat, dan inisiatif.",
    model_override: null,
    enabled_skills: [],
    permission_mode: "ask",
  });
  settings.active_agent_id = id;
  await persistSettings();
  const cloud = getActiveCloud();
  if (settings.mode === "cloud" && invoke && cloud?.endpoint && cloud?.token) {
    invoke("sync_cloud_agent_md", { endpoint: cloud.endpoint, token: cloud.token, agentId: id, writeContent: "Kamu adalah AI agent yang ringkas, akurat, dan inisiatif." }).catch(() => {});
  }
  applySettingsToUI();
  showToast(`Agent ${idx} dibuat (workspace: workspaces/${id}/)`);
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
    showToast("Avatar dipilih, klik Simpan Agent");
  };
  reader.readAsDataURL(file);
});

el("save-agent-btn").addEventListener("click", async () => {
  const cur = getActiveAgent();
  cur.name = el("ag-name").value.trim() || "ineedbot";
  cur.role = el("ag-role").value.trim();
  cur.model_override = el("ag-model").value.trim() || null;
  cur.permission_mode = el("ag-permission").value || "ask";
  cur.avatar.name = cur.name;
  cur.avatar.accent_color = el("ag-color").value;
  cur.agent_md = el("ag-md").value;
  await persistSettings();
  applySettingsToUI();
  showToast(`Agent ${cur.name} tersimpan ✓`);
});

el("delete-agent-btn").addEventListener("click", async () => {
  if (settings.agents.length <= 1) return;
  const removed = getActiveAgent()?.name;
  settings.agents = settings.agents.filter((a) => a.id !== settings.active_agent_id);
  settings.active_agent_id = settings.agents[0].id;
  await persistSettings();
  applySettingsToUI();
  showToast(`Agent ${removed} dihapus`);
});

el("sync-agent-md-btn").addEventListener("click", async () => {
  const cloud = getActiveCloud();
  if (!invoke || !cloud?.endpoint || !cloud?.token) {
    showToast("Endpoint/Token Cloud belum diisi", true);
    return;
  }
  const btn = el("sync-agent-md-btn");
  btn.textContent = "Syncing...";
  try {
    await invoke("sync_cloud_agent_md", {
      endpoint: cloud.endpoint,
      token: cloud.token,
      agentId: settings.active_agent_id,
      writeContent: el("ag-md").value,
    });
    showToast("AGENT.md tersinkron ke workspace agent ✓");
  } catch (err) {
    showToast(`Sync gagal: ${err}`, true);
  } finally {
    btn.textContent = "Sync Cloud";
  }
});

el("save-memory-btn").addEventListener("click", async () => {
  const cur = getActiveAgent();
  memoryByAgent[cur.id] = el("ag-memory").value;
  saveMemoryStore();
  if (invoke) {
    invoke("save_local_memory", { agentId: cur.id, content: el("ag-memory").value }).catch(() => {});
  }
  showToast(`Memory ${cur.name} tersimpan ✓`);
});

el("sync-memory-btn").addEventListener("click", async () => {
  const cur = getActiveAgent();
  memoryByAgent[cur.id] = el("ag-memory").value;
  saveMemoryStore();
  const cloud = getActiveCloud();
  if (!invoke || !cloud?.endpoint || !cloud?.token) {
    showToast("Memory tersimpan lokal (Cloud belum diisi)");
    return;
  }
  const btn = el("sync-memory-btn");
  btn.textContent = "Syncing...";
  try {
    await invoke("sync_cloud_memory", {
      endpoint: cloud.endpoint,
      token: cloud.token,
      agentId: cur.id,
      writeContent: el("ag-memory").value,
    });
    showToast("MEMORY.md tersinkron ke Cloud ✓");
  } catch (err) {
    showToast(`Sync memory gagal: ${err}`, true);
  } finally {
    btn.textContent = "Sync Cloud";
  }
});

async function fetchModelsInto(selectEl, targetInputEl, byokCfg) {
  if (!invoke) return;
  try {
    showToast("Mengambil daftar model...");
    const models = await invoke("fetch_provider_models", { byok: byokCfg });
    if (!models || models.length === 0) {
      showToast("Tidak ada daftar model dari API ini", true);
      return;
    }
    selectEl.innerHTML = `<option value="">-- Pilih dari ${models.length} model --</option>`;
    models.forEach((m) => {
      const opt = document.createElement("option");
      opt.value = m;
      opt.textContent = m;
      selectEl.appendChild(opt);
    });
    selectEl.classList.remove("hidden");
    showToast(`${models.length} model ditemukan ✓`);
  } catch (err) {
    showToast(String(err), true);
  }
}

el("fetch-models-btn").addEventListener("click", () => {
  fetchModelsInto(el("cfg-model-select"), el("cfg-model"), {
    provider: el("cfg-provider").value,
    api_key: el("cfg-api-key").value.trim(),
    model: el("cfg-model").value.trim(),
    base_url: el("cfg-base-url").value.trim() || null,
  });
});
el("cfg-model-select").addEventListener("change", () => {
  if (el("cfg-model-select").value) el("cfg-model").value = el("cfg-model-select").value;
});

el("fetch-ag-models-btn").addEventListener("click", () => {
  fetchModelsInto(el("ag-model-select"), el("ag-model"), settings.byok);
});
el("ag-model-select").addEventListener("change", () => {
  if (el("ag-model-select").value) el("ag-model").value = el("ag-model-select").value;
});

// Vault
function renderVaultList() {
  const list = el("vault-list");
  list.innerHTML = "";
  const cur = getActiveAgent();
  const visible = vaultEntries.filter((v) => v.scope === "shared" || v.agent_id === cur.id);
  if (visible.length === 0) {
    list.innerHTML = `<div class="muted">Vault kosong untuk ${cur.name}.</div>`;
    return;
  }
  visible.forEach((v) => {
    const card = document.createElement("div");
    card.className = "item-card";
    card.innerHTML = `
      <div style="min-width:0;flex:1">
        <strong>${v.label}</strong>
        <div class="muted">${v.key_name} · ${v.scope === "shared" ? "Shared" : cur.name}</div>
      </div>
      <div class="row-actions">
        <button type="button" class="secondary-btn v-copy">Copy</button>
        <button type="button" class="secondary-btn v-del">Hapus</button>
      </div>
    `;
    card.querySelector(".v-copy").addEventListener("click", () => {
      copyText(v.secret);
      showToast(`Secret ${v.label} disalin`);
    });
    card.querySelector(".v-del").addEventListener("click", async () => {
      vaultEntries = vaultEntries.filter((x) => x.id !== v.id);
      saveVaultStore();
      renderVaultList();
      const cloud = getActiveCloud();
      if (settings.mode === "cloud" && invoke && cloud?.endpoint && cloud?.token) {
        invoke("delete_cloud_vault", { endpoint: cloud.endpoint, token: cloud.token, id: v.id }).catch(() => {});
      }
      showToast("Credential dihapus");
    });
    list.appendChild(card);
  });
}

async function loadVault() {
  const cloud = getActiveCloud();
  if (settings.mode === "cloud" && invoke && cloud?.endpoint && cloud?.token) {
    try {
      const res = await invoke("list_cloud_vault", { endpoint: cloud.endpoint, token: cloud.token, agentId: settings.active_agent_id });
      if (res?.entries) {
        vaultEntries = res.entries;
        saveVaultStore();
      }
    } catch {}
  }
  renderVaultList();
}

el("refresh-vault-btn").addEventListener("click", async () => {
  await loadVault();
  showToast("Vault disinkronkan ✓");
});

el("save-vault-btn").addEventListener("click", async () => {
  const label = el("vault-label").value.trim();
  const key_name = el("vault-key").value.trim();
  const secret = el("vault-secret").value;
  const scope = el("vault-scope").value;
  if (!label || !key_name || !secret) {
    showToast("Lengkapi Label, Key, dan Secret", true);
    return;
  }
  const entry = {
    id: `vault-${Date.now()}`,
    label,
    key_name,
    secret,
    scope,
    agent_id: scope === "agent" ? settings.active_agent_id : null,
  };
  vaultEntries.push(entry);
  saveVaultStore();
  el("vault-label").value = "";
  el("vault-key").value = "";
  el("vault-secret").value = "";
  renderVaultList();
  const cloud = getActiveCloud();
  if (settings.mode === "cloud" && invoke && cloud?.endpoint && cloud?.token) {
    try {
      await invoke("save_cloud_vault", { endpoint: cloud.endpoint, token: cloud.token, entry });
    } catch {}
  }
  showToast(`Credential ${label} disimpan ke Vault ✓`);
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
  showToast("Pengaturan tersimpan ✓");
  showScreen("threads");
});

// Quick Setup & Debug Logs
el("open-quick-setup-btn").addEventListener("click", () => {
  el("quick-setup-modal").classList.remove("hidden");
});
el("close-quick-setup-btn").addEventListener("click", () => {
  localStorage.setItem("ineedbot_qs_dismissed", "1");
  el("quick-setup-modal").classList.add("hidden");
});
el("qs-cloud-btn").addEventListener("click", async () => {
  const raw = el("qs-pairing").value.trim();
  if (!raw) {
    showToast("Tempel URL ineed / VPS terlebih dahulu", true);
    return;
  }
  const sep = raw.indexOf("|");
  const endpoint = (sep > 0 ? raw.slice(0, sep) : raw).trim().replace(/\/+$/, "");
  const token = sep > 0 ? raw.slice(sep + 1).trim() : "";
  if (!/^https?:\/\//i.test(endpoint)) {
    showToast("URL harus diawali http:// atau https://", true);
    return;
  }
  const cloud = getActiveCloud();
  if (cloud) {
    cloud.endpoint = endpoint;
    if (token) cloud.token = token;
  }
  settings.mode = "cloud";
  await persistSettings();
  localStorage.setItem("ineedbot_qs_dismissed", "1");
  applySettingsToUI();
  el("quick-setup-modal").classList.add("hidden");
  showToast("Terhubung ke server ✓");
});
el("qs-copy-cmd-btn").addEventListener("click", () => {
  copyText("curl -fsSL https://raw.githubusercontent.com/salsabila2507/ineedbot/main/scripts/setup-vps.sh | bash");
  showToast("Perintah setup VPS disalin ✓");
});
el("qs-local-btn").addEventListener("click", async () => {
  const key = el("qs-api-key").value.trim();
  if (!key) {
    showToast("Tempel API Key terlebih dahulu", true);
    return;
  }
  settings.mode = "lokal";
  settings.byok.provider = el("qs-provider").value;
  settings.byok.api_key = key;
  settings.byok.base_url = el("qs-base-url").value.trim() || null;
  await persistSettings();
  localStorage.setItem("ineedbot_qs_dismissed", "1");
  applySettingsToUI();
  el("quick-setup-modal").classList.add("hidden");
  showToast("Mode Lokal siap digunakan ✓");
});

el("refresh-logs-btn").addEventListener("click", async () => {
  if (!invoke) return;
  try {
    const logs = await invoke("read_app_logs");
    el("cfg-logs-view").textContent = logs || "(Log kosong)";
    el("cfg-logs-view").classList.remove("hidden");
  } catch (err) {
    showToast(`Gagal baca log: ${err}`, true);
  }
});
el("copy-logs-btn").addEventListener("click", async () => {
  if (!invoke) return;
  try {
    const logs = await invoke("read_app_logs");
    copyText(logs || "");
    showToast("Log disalin ✓");
  } catch (err) {
    showToast(String(err), true);
  }
});
el("upload-logs-btn").addEventListener("click", async () => {
  const cloud = getActiveCloud();
  if (!invoke || !cloud?.endpoint || !cloud?.token) {
    showToast("Cloud VPS belum dikonfigurasi", true);
    return;
  }
  try {
    await invoke("upload_client_logs", { endpoint: cloud.endpoint, token: cloud.token });
    showToast("Log dikirim ke VPS ✓");
  } catch (err) {
    showToast(`Upload log gagal: ${err}`, true);
  }
});
el("clear-logs-btn").addEventListener("click", async () => {
  if (!invoke) return;
  await invoke("clear_app_logs");
  el("cfg-logs-view").textContent = "(Log kosong)";
  showToast("Log dibersihkan");
});

// Browser Agent (terisolasi per agent_id)
const browserByAgent = {};
let browserMode = "live"; // "live" | "vps"

function getBrowserState(agentId = settings.active_agent_id) {
  if (!browserByAgent[agentId]) {
    browserByAgent[agentId] = {
      tabs: [{ id: "tab-1", url: "https://example.com", title: "example.com", history: ["https://example.com"], histIdx: 0, readerText: "", readerMeta: "" }],
      activeTabId: "tab-1",
    };
  }
  return browserByAgent[agentId];
}

function getActiveBrowserTab(agentId = settings.active_agent_id) {
  const st = getBrowserState(agentId);
  return st.tabs.find((t) => t.id === st.activeTabId) || st.tabs[0];
}

function normalizeUrl(raw) {
  const s = String(raw || "").trim();
  if (!s) return "https://example.com";
  if (/^https?:\/\//i.test(s)) return s;
  if (/^[a-zA-Z0-9.-]+\.[a-zA-Z]{2,}/.test(s)) return `https://${s}`;
  return `https://duckduckgo.com/?q=${encodeURIComponent(s)}`;
}

function renderBrowser() {
  const ag = getActiveAgent();
  if (el("browser-agent-badge")) {
    el("browser-agent-badge").textContent = `${ag.name} · browser_profile/${ag.id}`;
  }
  const st = getBrowserState();
  const strip = el("browser-tabs");
  strip.innerHTML = "";
  st.tabs.forEach((tab) => {
    const btn = document.createElement("div");
    btn.className = `browser-tab ${tab.id === st.activeTabId ? "active" : ""}`;
    btn.innerHTML = `<span>${tab.title || "Tab"}</span>${st.tabs.length > 1 ? '<span class="tab-close" style="opacity:.7">×</span>' : ""}`;
    btn.addEventListener("click", (ev) => {
      if (ev.target.classList.contains("tab-close")) {
        st.tabs = st.tabs.filter((t) => t.id !== tab.id);
        st.activeTabId = st.tabs[0].id;
        renderBrowser();
        return;
      }
      st.activeTabId = tab.id;
      renderBrowser();
    });
    strip.appendChild(btn);
  });

  const cur = getActiveBrowserTab();
  el("browser-url-input").value = cur.url;
  const isVps = browserMode === "vps";
  el("browser-mode-live").classList.toggle("active", !isVps);
  el("browser-mode-vps").classList.toggle("active", isVps);
  el("browser-frame").classList.toggle("hidden", isVps);
  el("browser-reader").classList.toggle("hidden", !isVps);

  if (isVps) {
    el("browser-reader-meta").textContent = cur.readerMeta || "Mode VPS Reader — klik Buka untuk mengambil halaman lewat Chromium VPS.";
    const shotImg = el("browser-reader-img");
    if (cur.screenshotBase64) {
      shotImg.src = `data:image/png;base64,${cur.screenshotBase64}`;
      shotImg.classList.remove("hidden");
    } else {
      shotImg.classList.add("hidden");
    }
    el("browser-reader-text").textContent = cur.readerText || "";
  } else if (el("browser-frame").src !== cur.url) {
    el("browser-frame").src = cur.url;
  }
}

async function openBrowserUrlForAgent(agentId, rawUrl, pushHist = true) {
  const cur = getActiveBrowserTab(agentId);
  const url = normalizeUrl(rawUrl);
  cur.url = url;
  try {
    cur.title = new URL(url).hostname;
  } catch {
    cur.title = url.slice(0, 24);
  }
  if (pushHist && cur.history[cur.histIdx] !== url) {
    cur.history = cur.history.slice(0, cur.histIdx + 1);
    cur.history.push(url);
    cur.histIdx = cur.history.length - 1;
  }
  if (agentId === settings.active_agent_id) renderBrowser();

  if (browserMode === "vps") {
    const cloud = getActiveCloud();
    if (!invoke || !cloud?.endpoint || !cloud?.token) {
      cur.readerMeta = "Cloud VPS belum dikonfigurasi (Endpoint/Token kosong).";
      if (agentId === settings.active_agent_id) renderBrowser();
      return;
    }
    cur.readerMeta = `Merender ${url} dengan Chromium di VPS...`;
    cur.readerText = "";
    cur.screenshotBase64 = null;
    if (agentId === settings.active_agent_id) renderBrowser();
    try {
      const res = await invoke("fetch_cloud_browser", { endpoint: cloud.endpoint, token: cloud.token, url, agentId });
      if (res?.type === "browser_page") {
        cur.url = res.url || url;
        cur.title = (res.title || cur.title).slice(0, 24);
        cur.readerMeta = `${res.title} · HTTP ${res.status} · ${res.url}`;
        cur.readerText = res.text_preview || "(Konten teks kosong)";
        cur.screenshotBase64 = res.screenshot_base64 || null;
      } else {
        cur.readerMeta = res?.text || "Gagal memuat halaman.";
      }
    } catch (err) {
      cur.readerMeta = String(err);
    }
    if (agentId === settings.active_agent_id) renderBrowser();
  } else if (agentId === settings.active_agent_id) {
    el("browser-frame").src = cur.url;
  }
}

async function openBrowserUrl(rawUrl, pushHist = true) {
  return openBrowserUrlForAgent(settings.active_agent_id, rawUrl, pushHist);
}

el("browser-url-form").addEventListener("submit", (e) => {
  e.preventDefault();
  openBrowserUrl(el("browser-url-input").value, true);
});

el("browser-new-tab-btn").addEventListener("click", () => {
  const st = getBrowserState();
  const id = `tab-${Date.now()}`;
  st.tabs.push({ id, url: "https://example.com", title: "New Tab", history: ["https://example.com"], histIdx: 0, readerText: "", readerMeta: "" });
  st.activeTabId = id;
  renderBrowser();
});

el("browser-back-btn").addEventListener("click", () => {
  const cur = getActiveBrowserTab();
  if (cur.histIdx > 0) {
    cur.histIdx -= 1;
    openBrowserUrl(cur.history[cur.histIdx], false);
  }
});

el("browser-reload-btn").addEventListener("click", () => {
  const cur = getActiveBrowserTab();
  openBrowserUrl(cur.url, false);
});

el("browser-mode-live").addEventListener("click", () => {
  browserMode = "live";
  renderBrowser();
});

el("browser-mode-vps").addEventListener("click", () => {
  browserMode = "vps";
  openBrowserUrl(getActiveBrowserTab().url, false);
});

el("browser-ask-read-btn").addEventListener("click", () => {
  const cur = getActiveBrowserTab();
  const excerpt = cur.readerText ? `\n\nCuplikan halaman:\n${cur.readerText.slice(0, 2000)}` : "";
  showScreen("chat");
  submitPrompt(`Baca dan ringkas isi halaman ini: ${cur.url}${excerpt}`);
});

el("browser-ask-vps-btn").addEventListener("click", () => {
  const cur = getActiveBrowserTab();
  showScreen("chat");
  el("prompt-input").value = `Buka dan cek halaman ${cur.url} dari VPS, lalu `;
  el("prompt-input").focus();
});

window.addEventListener("message", (ev) => {
  if (!ev?.data || typeof ev.data !== "object") return;
  if (ev.data.type === "openbot_send" && typeof ev.data.text === "string") {
    el("prompt-input").value = ev.data.text;
    el("prompt-input").focus();
  } else if (ev.data.type === "openbot_ctx" && typeof ev.data.text === "string") {
    const cur = el("prompt-input").value.trim();
    el("prompt-input").value = ev.data.text ? `[Context: ${ev.data.text}]\n${cur}` : cur;
  }
});

init();
