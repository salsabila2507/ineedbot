use base64::{engine::general_purpose::STANDARD as B64, Engine};
use futures_util::{SinkExt, StreamExt};
use ineedbot_core::{
    AgentEvent, AgentMode, AgentProfile, AttachmentPayload, AvatarConfig, ByokConfig,
    ChatMessage, ClientEnvelope, CloudProfile, PermissionMode, ProviderKind, ScheduleJob,
    VaultEntry, WorkflowDef, WorkspaceEntry,
};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{fs, io::{Cursor, Read}, path::PathBuf};
use tauri::{AppHandle, Emitter, Manager};
use tokio_tungstenite::{connect_async, tungstenite::Message};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub mode: AgentMode,
    pub byok: ByokConfig,
    pub clouds: Vec<CloudProfile>,
    pub active_cloud_id: String,
    pub agents: Vec<AgentProfile>,
    pub active_agent_id: String,
    #[serde(default)]
    pub theme: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            mode: AgentMode::Lokal,
            byok: ByokConfig {
                provider: ProviderKind::Gemini,
                api_key: String::new(),
                model: "gemini-2.5-flash".to_string(),
                base_url: None,
            },
            clouds: vec![CloudProfile {
                id: "cloud-1".to_string(),
                label: "Cloud VPS".to_string(),
                endpoint: "https://8787-agrdjfc5vet3kb2vmqqvl7hb5i.instabox.tech".to_string(),
                token: String::new(),
            }],
            active_cloud_id: "cloud-1".to_string(),
            agents: vec![
                AgentProfile {
                    id: "agent-default".to_string(),
                    name: "ineedbot".to_string(),
                    role: "General & Coding Assistant".to_string(),
                    avatar: AvatarConfig::default(),
                    agent_md: "Kamu adalah ineedbot, AI agent yang ringkas, akurat, inisiatif, dan siap membantu di Lokal maupun Cloud.".to_string(),
                    model_override: None,
                    enabled_skills: vec![],
                    permission_mode: PermissionMode::Ask,
                },
            ],
            active_agent_id: "agent-default".to_string(),
            theme: "light".to_string(),
        }
    }
}

fn settings_path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Gagal membaca app_data_dir: {e}"))?;
    fs::create_dir_all(&dir).map_err(|e| format!("Gagal membuat folder data: {e}"))?;
    Ok(dir.join("settings_v3.json"))
}

fn active_cloud(settings: &AppSettings) -> Option<&CloudProfile> {
    settings
        .clouds
        .iter()
        .find(|c| c.id == settings.active_cloud_id)
        .or_else(|| settings.clouds.first())
}

fn active_agent(settings: &AppSettings) -> Option<&AgentProfile> {
    settings
        .agents
        .iter()
        .find(|a| a.id == settings.active_agent_id)
        .or_else(|| settings.agents.first())
}

fn to_ws_url(endpoint: &str, token: &str) -> String {
    let base = endpoint.trim().trim_end_matches('/');
    let ws_base = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        format!("ws://{base}")
    };
    format!("{ws_base}/ws?token={}", token.trim())
}

fn local_agent_dir(app: &AppHandle, agent_id: &str) -> Result<PathBuf, String> {
    let base = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Gagal membaca app_data_dir: {e}"))?;
    let safe: String = agent_id
        .trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    let dir = base.join("workspaces").join(if safe.is_empty() { "agent-default" } else { &safe });
    fs::create_dir_all(&dir).map_err(|e| format!("Gagal membuat workspace lokal: {e}"))?;
    Ok(dir)
}

fn ensure_local_agent_workspace(app: &AppHandle, agent: &AgentProfile) {
    if let Ok(dir) = local_agent_dir(app, &agent.id) {
        let md_path = dir.join("AGENT.md");
        if !md_path.exists() {
            let _ = fs::write(&md_path, &agent.agent_md);
        }
        let mem_path = dir.join("MEMORY.md");
        if !mem_path.exists() {
            let _ = fs::write(&mem_path, "");
        }
    }
}

#[tauri::command]
fn load_settings(app: AppHandle) -> Result<AppSettings, String> {
    let path = settings_path(&app)?;
    let cfg = if !path.exists() {
        AppSettings::default()
    } else {
        let raw = fs::read_to_string(&path).map_err(|e| format!("Gagal membaca settings: {e}"))?;
        serde_json::from_str(&raw).unwrap_or_default()
    };
    for ag in &cfg.agents {
        ensure_local_agent_workspace(&app, ag);
    }
    Ok(cfg)
}

#[tauri::command]
fn save_settings(app: AppHandle, settings: AppSettings) -> Result<(), String> {
    let path = settings_path(&app)?;
    for ag in &settings.agents {
        ensure_local_agent_workspace(&app, ag);
    }
    let raw = serde_json::to_string_pretty(&settings)
        .map_err(|e| format!("Gagal serialisasi settings: {e}"))?;
    fs::write(&path, raw).map_err(|e| format!("Gagal menyimpan settings: {e}"))?;
    Ok(())
}

#[tauri::command]
fn list_local_files(app: AppHandle, agent_id: String, subpath: String) -> Result<Vec<WorkspaceEntry>, String> {
    let root = local_agent_dir(&app, &agent_id)?;
    let mut target = root.clone();
    for seg in subpath.split(['/', '\\']).filter(|s| !s.is_empty() && *s != "." && *s != "..") {
        target.push(seg);
    }
    let mut out = Vec::new();
    let rd = fs::read_dir(&target).map_err(|e| format!("Gagal membaca folder: {e}"))?;
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        let meta = ent.metadata().ok();
        let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        let size = meta.map(|m| m.len()).unwrap_or(0);
        let rel = if subpath.trim().is_empty() {
            name.clone()
        } else {
            format!("{}/{}", subpath.trim_end_matches('/'), name)
        };
        out.push(WorkspaceEntry { name, path: rel, is_dir, size });
    }
    out.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.cmp(&b.name)));
    Ok(out)
}

#[tauri::command]
fn read_local_file(app: AppHandle, agent_id: String, path: String) -> Result<String, String> {
    let root = local_agent_dir(&app, &agent_id)?;
    let mut target = root;
    for seg in path.split(['/', '\\']).filter(|s| !s.is_empty() && *s != "." && *s != "..") {
        target.push(seg);
    }
    fs::read_to_string(&target).map_err(|e| format!("Gagal membaca file: {e}"))
}

#[tauri::command]
fn save_local_memory(app: AppHandle, agent_id: String, content: String) -> Result<(), String> {
    let root = local_agent_dir(&app, &agent_id)?;
    fs::write(root.join("MEMORY.md"), content).map_err(|e| format!("Gagal menyimpan memory: {e}"))
}

fn app_log_path(app: &AppHandle) -> Result<PathBuf, String> {
    let base = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Gagal membaca app_data_dir: {e}"))?;
    let dir = base.join("logs");
    fs::create_dir_all(&dir).map_err(|e| format!("Gagal membuat folder logs: {e}"))?;
    Ok(dir.join("app.log"))
}

#[tauri::command]
fn append_app_log(app: AppHandle, level: String, message: String) -> Result<(), String> {
    let p = app_log_path(&app)?;
    let mut existing = fs::read_to_string(&p).unwrap_or_default();
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    existing.push_str(&format!("[{ts}] [{level}] {message}\n"));
    if existing.len() > 64_000 {
        let cut = existing.len() - 48_000;
        existing = existing[cut..].to_string();
    }
    fs::write(&p, existing).map_err(|e| format!("Gagal menulis log: {e}"))
}

#[tauri::command]
fn read_app_logs(app: AppHandle) -> Result<String, String> {
    let p = app_log_path(&app)?;
    Ok(fs::read_to_string(&p).unwrap_or_default())
}

#[tauri::command]
fn clear_app_logs(app: AppHandle) -> Result<(), String> {
    let p = app_log_path(&app)?;
    fs::write(&p, "").map_err(|e| format!("Gagal menghapus log: {e}"))
}

#[tauri::command]
async fn upload_client_logs(app: AppHandle, endpoint: String, token: String) -> Result<AgentEvent, String> {
    let logs = read_app_logs(app)?;
    ws_roundtrip(&endpoint, &token, ClientEnvelope::UploadClientLogs { logs }).await
}

#[tauri::command]
async fn check_cloud_health(endpoint: String) -> Result<Value, String> {
    let url = format!("{}/health", endpoint.trim().trim_end_matches('/'));
    let client = Client::new();
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("Koneksi Cloud gagal: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Cloud status {}", resp.status()));
    }
    let body = resp
        .text()
        .await
        .map_err(|e| format!("Gagal membaca respons Cloud: {e}"))?;
    Ok(serde_json::from_str::<Value>(&body).unwrap_or_else(|_| {
        serde_json::json!({ "ok": true, "kind": "ineed-serve", "raw": body.trim() })
    }))
}

async fn ws_roundtrip(endpoint: &str, token: &str, envelope: ClientEnvelope) -> Result<AgentEvent, String> {
    let ws_url = to_ws_url(endpoint, token);
    let (mut ws, _) = connect_async(&ws_url)
        .await
        .map_err(|e| format!("Gagal konek ke Cloud WebSocket: {e}"))?;
    let payload = serde_json::to_string(&envelope).map_err(|e| e.to_string())?;
    ws.send(Message::Text(payload))
        .await
        .map_err(|e| format!("Gagal mengirim request: {e}"))?;

    while let Some(msg) = ws.next().await {
        let Ok(Message::Text(raw)) = msg else { continue };
        let Ok(ev) = serde_json::from_str::<AgentEvent>(&raw) else {
            continue;
        };
        if matches!(ev, AgentEvent::Ready { .. }) {
            continue;
        }
        return Ok(ev);
    }
    Err("WebSocket ditutup sebelum menerima respons".to_string())
}

#[tauri::command]
async fn exec_cloud_terminal(
    endpoint: String,
    token: String,
    cmd: String,
    agent_id: Option<String>,
) -> Result<AgentEvent, String> {
    ws_roundtrip(&endpoint, &token, ClientEnvelope::TermExec { cmd, agent_id }).await
}

#[tauri::command]
async fn list_cloud_ports(endpoint: String, token: String) -> Result<AgentEvent, String> {
    ws_roundtrip(&endpoint, &token, ClientEnvelope::ListPorts).await
}

#[tauri::command]
async fn list_cloud_files(
    endpoint: String,
    token: String,
    subpath: String,
    agent_id: Option<String>,
) -> Result<AgentEvent, String> {
    ws_roundtrip(&endpoint, &token, ClientEnvelope::ListFiles { subpath, agent_id }).await
}

#[tauri::command]
async fn read_cloud_file(
    endpoint: String,
    token: String,
    path: String,
    agent_id: Option<String>,
) -> Result<AgentEvent, String> {
    ws_roundtrip(&endpoint, &token, ClientEnvelope::ReadFile { path, agent_id }).await
}

#[tauri::command]
async fn sync_cloud_agent_md(
    endpoint: String,
    token: String,
    agent_id: Option<String>,
    write_content: Option<String>,
) -> Result<AgentEvent, String> {
    let env = match write_content {
        Some(content) => ClientEnvelope::WriteAgentMd { content, agent_id },
        None => ClientEnvelope::ReadAgentMd { agent_id },
    };
    ws_roundtrip(&endpoint, &token, env).await
}

#[tauri::command]
async fn sync_cloud_memory(
    endpoint: String,
    token: String,
    agent_id: Option<String>,
    write_content: Option<String>,
) -> Result<AgentEvent, String> {
    let env = match write_content {
        Some(content) => ClientEnvelope::WriteMemory { content, agent_id },
        None => ClientEnvelope::ReadMemory { agent_id },
    };
    ws_roundtrip(&endpoint, &token, env).await
}

#[tauri::command]
async fn list_cloud_vault(
    endpoint: String,
    token: String,
    agent_id: Option<String>,
) -> Result<AgentEvent, String> {
    ws_roundtrip(&endpoint, &token, ClientEnvelope::ListVault { agent_id }).await
}

#[tauri::command]
async fn save_cloud_vault(endpoint: String, token: String, entry: VaultEntry) -> Result<AgentEvent, String> {
    ws_roundtrip(&endpoint, &token, ClientEnvelope::SaveVault { entry }).await
}

#[tauri::command]
async fn delete_cloud_vault(endpoint: String, token: String, id: String) -> Result<AgentEvent, String> {
    ws_roundtrip(&endpoint, &token, ClientEnvelope::DeleteVault { id }).await
}

#[tauri::command]
async fn fetch_provider_models(byok: ByokConfig) -> Result<Vec<String>, String> {
    let api_key = byok.api_key.trim();
    if api_key.is_empty() {
        return Err("API Key kosong. Isi API Key terlebih dahulu.".to_string());
    }
    let base = byok
        .base_url
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| byok.provider.default_base_url())
        .trim_end_matches('/');
    let url = format!("{base}/models");
    let client = Client::new();
    let mut req = client.get(&url);
    if byok.provider == ProviderKind::Anthropic {
        req = req.header("x-api-key", api_key).header("anthropic-version", "2023-06-01");
    } else {
        req = req.bearer_auth(api_key);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Gagal fetch models: {e}"))?;
    if !resp.status().is_success() {
        let st = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {st}: {}", body.chars().take(180).collect::<String>()));
    }
    let val: Value = resp
        .json()
        .await
        .map_err(|e| format!("Format respons models tidak valid: {e}"))?;
    let mut models: Vec<String> = val["data"]
        .as_array()
        .or_else(|| val["models"].as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item["id"].as_str().or_else(|| item["name"].as_str()).map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    models.sort();
    models.dedup();
    Ok(models)
}

#[tauri::command]
async fn list_cloud_schedules(endpoint: String, token: String) -> Result<AgentEvent, String> {
    ws_roundtrip(&endpoint, &token, ClientEnvelope::ListSchedules).await
}

#[tauri::command]
async fn save_cloud_schedule(endpoint: String, token: String, job: ScheduleJob) -> Result<AgentEvent, String> {
    ws_roundtrip(&endpoint, &token, ClientEnvelope::SaveSchedule { job }).await
}

#[tauri::command]
async fn delete_cloud_schedule(endpoint: String, token: String, id: String) -> Result<AgentEvent, String> {
    ws_roundtrip(&endpoint, &token, ClientEnvelope::DeleteSchedule { id }).await
}

#[tauri::command]
async fn list_cloud_workflows(endpoint: String, token: String) -> Result<AgentEvent, String> {
    ws_roundtrip(&endpoint, &token, ClientEnvelope::ListWorkflows).await
}

#[tauri::command]
async fn save_cloud_workflow(endpoint: String, token: String, workflow: WorkflowDef) -> Result<AgentEvent, String> {
    ws_roundtrip(&endpoint, &token, ClientEnvelope::SaveWorkflow { workflow }).await
}

#[tauri::command]
async fn list_cloud_skills(endpoint: String, token: String) -> Result<AgentEvent, String> {
    ws_roundtrip(&endpoint, &token, ClientEnvelope::ListSkills).await
}

#[tauri::command]
async fn fetch_cloud_browser(
    endpoint: String,
    token: String,
    url: String,
    agent_id: Option<String>,
) -> Result<AgentEvent, String> {
    ws_roundtrip(&endpoint, &token, ClientEnvelope::BrowserFetch { url, agent_id }).await
}

#[tauri::command]
async fn run_cloud_workflow(
    app: AppHandle,
    session_id: String,
    workflow_id: String,
    settings: AppSettings,
) -> Result<(), String> {
    let cloud = active_cloud(&settings)
        .ok_or_else(|| "Belum ada profil Cloud yang dipilih".to_string())?
        .clone();
    let ws_url = to_ws_url(&cloud.endpoint, &cloud.token);
    let ws_conn = connect_async(&ws_url).await;
    let mut ws = match ws_conn {
        Ok((ws, _)) => ws,
        Err(ws_err) => {
            // Fallback: connect directly to `ineed serve` (GET /events + POST /task) if endpoint is `ineed`.
            if run_direct_ineed_serve(&app, &cloud.endpoint, &cloud.token, &session_id, &prompt)
                .await
                .is_ok()
            {
                return Ok(());
            }
            return Err(format!("Gagal konek ke Cloud WebSocket: {ws_err}"));
        }
    };

    let req = ClientEnvelope::RunWorkflow {
        id: workflow_id,
        session_id,
        byok: settings.byok,
    };
    let payload = serde_json::to_string(&req).map_err(|e| e.to_string())?;
    ws.send(Message::Text(payload))
        .await
        .map_err(|e| format!("Gagal mengirim workflow: {e}"))?;

    while let Some(msg) = ws.next().await {
        let Ok(Message::Text(raw)) = msg else { continue };
        let Ok(ev) = serde_json::from_str::<AgentEvent>(&raw) else {
            continue;
        };
        let is_terminal = matches!(ev, AgentEvent::Done { .. } | AgentEvent::Error { .. });
        let _ = app.emit("agent-event", &ev);
        if is_terminal {
            break;
        }
    }
    Ok(())
}

async fn run_direct_ineed_serve(
    app: &AppHandle,
    endpoint: &str,
    token: &str,
    session_id: &str,
    prompt: &str,
) -> Result<(), String> {
    let base = endpoint.trim().trim_end_matches('/');
    let client = Client::new();
    let mut ev_req = client.get(format!("{base}/events"));
    if !token.trim().is_empty() {
        ev_req = ev_req.bearer_auth(token.trim());
    }
    let ev_resp = ev_req.send().await.map_err(|e| e.to_string())?;
    if !ev_resp.status().is_success() {
        return Err(format!("HTTP {}", ev_resp.status()));
    }

    let client_post = client.clone();
    let task_url = format!("{base}/task");
    let tok = token.trim().to_string();
    let prompt_owned = prompt.to_string();
    tokio::spawn(async move {
        let mut req = client_post
            .post(&task_url)
            .json(&serde_json::json!({ "text": prompt_owned }));
        if !tok.is_empty() {
            req = req.bearer_auth(&tok);
        }
        let _ = req.send().await;
    });

    let mut stream = ev_resp.bytes_stream();
    let mut buffer = String::new();
    let mut current_event = String::new();

    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| e.to_string())?;
        buffer.push_str(&String::from_utf8_lossy(&bytes));
        while let Some(pos) = buffer.find('\n') {
            let line = buffer[..pos].trim_end_matches('\r').to_string();
            buffer.drain(..=pos);
            if line.is_empty() {
                current_event.clear();
                continue;
            }
            if let Some(ev_name) = line.strip_prefix("event:") {
                current_event = ev_name.trim().to_string();
                continue;
            }
            if let Some(raw_data) = line.strip_prefix("data:") {
                let Ok(val) = serde_json::from_str::<Value>(raw_data.trim()) else {
                    continue;
                };
                let ev = match current_event.as_str() {
                    "started" => Some(AgentEvent::Started {
                        session_id: session_id.to_string(),
                        text: val["text"].as_str().unwrap_or(prompt).to_string(),
                    }),
                    "note" => Some(AgentEvent::Note {
                        session_id: session_id.to_string(),
                        text: val["text"].as_str().unwrap_or("").to_string(),
                    }),
                    "tool" => Some(AgentEvent::Tool {
                        session_id: session_id.to_string(),
                        name: val["name"].as_str().unwrap_or("tool").to_string(),
                    }),
                    "text" => Some(AgentEvent::Text {
                        session_id: session_id.to_string(),
                        text: val["text"].as_str().unwrap_or("").to_string(),
                    }),
                    "done" => Some(AgentEvent::Done {
                        session_id: session_id.to_string(),
                        text: val["text"].as_str().unwrap_or("").to_string(),
                        changed: val["changed"]
                            .as_array()
                            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                            .unwrap_or_default(),
                        aborted: val["aborted"].as_bool().unwrap_or(false),
                    }),
                    "error" => Some(AgentEvent::Error {
                        session_id: session_id.to_string(),
                        text: val["text"].as_str().unwrap_or("Unknown error").to_string(),
                    }),
                    _ => None,
                };
                if let Some(ev) = ev {
                    let is_terminal = matches!(ev, AgentEvent::Done { .. } | AgentEvent::Error { .. });
                    let _ = app.emit("agent-event", &ev);
                    if is_terminal {
                        return Ok(());
                    }
                }
            }
        }
    }
    Ok(())
}

#[tauri::command]
async fn send_prompt(
    app: AppHandle,
    session_id: String,
    prompt: String,
    attachments: Vec<AttachmentPayload>,
    history: Vec<ChatMessage>,
    memory: String,
    vault_hints: Vec<String>,
    approved: bool,
    settings: AppSettings,
) -> Result<(), String> {
    let agent = active_agent(&settings).cloned();
    let agent_id = agent.as_ref().map(|a| a.id.clone());
    let agent_md = agent.as_ref().map(|a| a.agent_md.clone()).unwrap_or_default();
    let permission_mode = agent
        .as_ref()
        .map(|a| a.permission_mode.clone())
        .unwrap_or_default();
    let mut byok = settings.byok.clone();
    if let Some(ov) = agent.as_ref().and_then(|a| a.model_override.as_ref()) {
        if !ov.trim().is_empty() {
            byok.model = ov.clone();
        }
    }

    match settings.mode {
        AgentMode::Cloud => {
            let cloud = active_cloud(&settings)
                .ok_or_else(|| "Belum ada profil Cloud yang dipilih".to_string())?
                .clone();
            run_cloud_task(
                app,
                session_id,
                agent_id,
                prompt,
                attachments,
                agent_md,
                memory,
                history,
                vault_hints,
                permission_mode,
                approved,
                byok,
                cloud,
            )
            .await
        }
        AgentMode::Lokal => {
            run_local_byok(
                app,
                session_id,
                prompt,
                attachments,
                agent_md,
                memory,
                history,
                vault_hints,
                byok,
            )
            .await
        }
    }
}

async fn run_cloud_task(
    app: AppHandle,
    session_id: String,
    agent_id: Option<String>,
    prompt: String,
    attachments: Vec<AttachmentPayload>,
    agent_md: String,
    memory: String,
    history: Vec<ChatMessage>,
    vault_hints: Vec<String>,
    permission_mode: PermissionMode,
    approved: bool,
    byok: ByokConfig,
    cloud: CloudProfile,
) -> Result<(), String> {
    let ws_url = to_ws_url(&cloud.endpoint, &cloud.token);
    let ws_conn = connect_async(&ws_url).await;
    let mut ws = match ws_conn {
        Ok((ws, _)) => ws,
        Err(ws_err) => {
            // Fallback: connect directly to `ineed serve` (GET /events + POST /task) if endpoint is `ineed`.
            if run_direct_ineed_serve(&app, &cloud.endpoint, &cloud.token, &session_id, &prompt)
                .await
                .is_ok()
            {
                return Ok(());
            }
            return Err(format!("Gagal konek ke Cloud WebSocket: {ws_err}"));
        }
    };

    let req = ClientEnvelope::RunTask {
        session_id: session_id.clone(),
        agent_id,
        prompt,
        byok,
        agent_md,
        memory,
        history,
        vault_hints,
        permission_mode,
        approved,
        attachments,
    };
    let payload = serde_json::to_string(&req).map_err(|e| e.to_string())?;
    ws.send(Message::Text(payload))
        .await
        .map_err(|e| format!("Gagal mengirim task ke Cloud: {e}"))?;

    while let Some(msg) = ws.next().await {
        let Ok(Message::Text(raw)) = msg else { continue };
        let Ok(ev) = serde_json::from_str::<AgentEvent>(&raw) else {
            continue;
        };
        let is_terminal = matches!(ev, AgentEvent::Done { .. } | AgentEvent::Error { .. });
        let _ = app.emit("agent-event", &ev);
        if is_terminal {
            break;
        }
    }
    Ok(())
}

async fn run_direct_ineed_serve(
    app: &AppHandle,
    endpoint: &str,
    token: &str,
    session_id: &str,
    prompt: &str,
) -> Result<(), String> {
    let base = endpoint.trim().trim_end_matches('/');
    let client = Client::new();
    let mut ev_req = client.get(format!("{base}/events"));
    if !token.trim().is_empty() {
        ev_req = ev_req.bearer_auth(token.trim());
    }
    let ev_resp = ev_req.send().await.map_err(|e| e.to_string())?;
    if !ev_resp.status().is_success() {
        return Err(format!("HTTP {}", ev_resp.status()));
    }

    let client_post = client.clone();
    let task_url = format!("{base}/task");
    let tok = token.trim().to_string();
    let prompt_owned = prompt.to_string();
    tokio::spawn(async move {
        let mut req = client_post
            .post(&task_url)
            .json(&serde_json::json!({ "text": prompt_owned }));
        if !tok.is_empty() {
            req = req.bearer_auth(&tok);
        }
        let _ = req.send().await;
    });

    let mut stream = ev_resp.bytes_stream();
    let mut buffer = String::new();
    let mut current_event = String::new();

    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| e.to_string())?;
        buffer.push_str(&String::from_utf8_lossy(&bytes));
        while let Some(pos) = buffer.find('\n') {
            let line = buffer[..pos].trim_end_matches('\r').to_string();
            buffer.drain(..=pos);
            if line.is_empty() {
                current_event.clear();
                continue;
            }
            if let Some(ev_name) = line.strip_prefix("event:") {
                current_event = ev_name.trim().to_string();
                continue;
            }
            if let Some(raw_data) = line.strip_prefix("data:") {
                let Ok(val) = serde_json::from_str::<Value>(raw_data.trim()) else {
                    continue;
                };
                let ev = match current_event.as_str() {
                    "started" => Some(AgentEvent::Started {
                        session_id: session_id.to_string(),
                        text: val["text"].as_str().unwrap_or(prompt).to_string(),
                    }),
                    "note" => Some(AgentEvent::Note {
                        session_id: session_id.to_string(),
                        text: val["text"].as_str().unwrap_or("").to_string(),
                    }),
                    "tool" => Some(AgentEvent::Tool {
                        session_id: session_id.to_string(),
                        name: val["name"].as_str().unwrap_or("tool").to_string(),
                    }),
                    "text" => Some(AgentEvent::Text {
                        session_id: session_id.to_string(),
                        text: val["text"].as_str().unwrap_or("").to_string(),
                    }),
                    "done" => Some(AgentEvent::Done {
                        session_id: session_id.to_string(),
                        text: val["text"].as_str().unwrap_or("").to_string(),
                        changed: val["changed"]
                            .as_array()
                            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                            .unwrap_or_default(),
                        aborted: val["aborted"].as_bool().unwrap_or(false),
                    }),
                    "error" => Some(AgentEvent::Error {
                        session_id: session_id.to_string(),
                        text: val["text"].as_str().unwrap_or("Unknown error").to_string(),
                    }),
                    _ => None,
                };
                if let Some(ev) = ev {
                    let is_terminal = matches!(ev, AgentEvent::Done { .. } | AgentEvent::Error { .. });
                    let _ = app.emit("agent-event", &ev);
                    if is_terminal {
                        return Ok(());
                    }
                }
            }
        }
    }
    Ok(())
}

fn summarize_zip_for_prompt(name: &str, bytes: &[u8]) -> String {
    let Ok(mut archive) = zip::ZipArchive::new(Cursor::new(bytes)) else {
        return format!("[ZIP `{name}` gagal dibaca]");
    };
    let mut out = format!("[Isi ZIP `{name}` ({} entri)]:\n", archive.len());
    for i in 0..archive.len().min(20) {
        if let Ok(mut f) = archive.by_index(i) {
            let fname = f.name().to_string();
            out.push_str(&format!("- {fname} ({} bytes)\n", f.size()));
            if !f.is_dir() && f.size() <= 16_384 {
                let lower = fname.to_ascii_lowercase();
                if lower.ends_with(".md")
                    || lower.ends_with(".txt")
                    || lower.ends_with(".rs")
                    || lower.ends_with(".js")
                    || lower.ends_with(".ts")
                    || lower.ends_with(".json")
                    || lower.ends_with(".toml")
                    || lower.ends_with(".py")
                    || lower.ends_with(".html")
                    || lower.ends_with(".css")
                {
                    let mut text = String::new();
                    if f.read_to_string(&mut text).is_ok() {
                        out.push_str(&format!("```\n{}\n```\n", text.chars().take(2500).collect::<String>()));
                    }
                }
            }
        }
    }
    out
}

async fn run_local_byok(
    app: AppHandle,
    session_id: String,
    prompt: String,
    attachments: Vec<AttachmentPayload>,
    agent_md: String,
    memory: String,
    history: Vec<ChatMessage>,
    vault_hints: Vec<String>,
    byok: ByokConfig,
) -> Result<(), String> {
    let api_key = byok.api_key.trim().to_string();
    if api_key.is_empty() {
        let _ = app.emit(
            "agent-event",
            &AgentEvent::Error {
                session_id,
                text: "API key BYOK kosong. Buka Server settings lalu masukkan API key Anda.".to_string(),
            },
        );
        return Ok(());
    }

    let _ = app.emit(
        "agent-event",
        &AgentEvent::Started {
            session_id: session_id.clone(),
            text: prompt.clone(),
        },
    );

    let mut text_prompt = prompt.clone();
    let mut image_urls: Vec<String> = Vec::new();
    for att in &attachments {
        if att.mime.starts_with("image/") {
            image_urls.push(format!("data:{};base64,{}", att.mime, att.data_base64));
        } else if let Ok(bytes) = B64.decode(att.data_base64.trim()) {
            let is_zip = att.name.to_ascii_lowercase().ends_with(".zip") || att.mime.contains("zip");
            if is_zip {
                text_prompt.push_str("\n\n");
                text_prompt.push_str(&summarize_zip_for_prompt(&att.name, &bytes));
            } else if let Ok(txt) = String::from_utf8(bytes) {
                text_prompt.push_str(&format!(
                    "\n\n[File `{}`]:\n```\n{}\n```",
                    att.name,
                    txt.chars().take(6000).collect::<String>()
                ));
            }
        }
    }

    let model = if byok.model.trim().is_empty() {
        byok.provider.default_model().to_string()
    } else {
        byok.model.clone()
    };

    let mut sys_prompt = if agent_md.trim().is_empty() {
        "You are ineedbot, a helpful AI agent.".to_string()
    } else {
        agent_md
    };
    sys_prompt.push_str("\n\n[Kemampuan Aplikasi]\n- Aplikasi ini punya tab Browser in-app; jika user minta buka situs/URL, sertakan `[OPEN_BROWSER:https://...]`.\n- Jika Anda menjalankan web/server di port tertentu, sertakan `[PORT_PREVIEW:PORT]` agar chat menampilkan kartu preview yang bisa langsung diklik.\n- Jika butuh login/credential yang belum ada di Vault, JANGAN minta password di chat; emit `[VAULT_REQUEST:{\"site\":\"domain.com\",\"label\":\"Login\",\"fields\":[\"username\",\"password\"]}]`.\n- Jika Mode Permission bukan turbo dan aksi bersifat eksternal/sensitif, tampilkan draft di `[ACTION_DRAFT]...[/ACTION_DRAFT]` sebelum eksekusi.\n- Jika ada info penting untuk diingat lintas sesi, sertakan `[MEMORY_ADD:ringkasan]`.\n- Pahami bahasa santai Indonesia dan manfaatkan konteks percakapan sesi ini.");
    if !memory.trim().is_empty() {
        sys_prompt.push_str("\n\n[Agent Memory]\n");
        sys_prompt.push_str(memory.trim());
    }
    if !vault_hints.is_empty() {
        sys_prompt.push_str("\n\n[Vault Keys Available]\n");
        sys_prompt.push_str(&vault_hints.join("\n"));
    }

    let client = Client::new();
    let base = byok
        .base_url
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| byok.provider.default_base_url())
        .trim_end_matches('/');

    let mut api_msgs: Vec<Value> = history
        .iter()
        .rev()
        .take(16)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|m| {
            let role = if m.role == "assistant" { "assistant" } else { "user" };
            json!({ "role": role, "content": m.content })
        })
        .collect();

    let resp = if byok.provider == ProviderKind::Anthropic {
        api_msgs.push(json!({ "role": "user", "content": text_prompt }));
        client
            .post(format!("{base}/messages"))
            .header("x-api-key", &api_key)
            .header("anthropic-version", "2023-06-01")
            .json(&json!({
                "model": model,
                "max_tokens": 4096,
                "system": sys_prompt,
                "stream": true,
                "messages": api_msgs
            }))
            .send()
            .await
    } else {
        let user_content = if image_urls.is_empty() {
            json!(text_prompt)
        } else {
            let mut parts = vec![json!({ "type": "text", "text": text_prompt })];
            for url in image_urls {
                parts.push(json!({ "type": "image_url", "image_url": { "url": url } }));
            }
            json!(parts)
        };
        let mut openai_msgs = vec![json!({ "role": "system", "content": sys_prompt })];
        openai_msgs.extend(api_msgs);
        openai_msgs.push(json!({ "role": "user", "content": user_content }));
        client
            .post(format!("{base}/chat/completions"))
            .bearer_auth(&api_key)
            .json(&json!({
                "model": model,
                "stream": true,
                "messages": openai_msgs
            }))
            .send()
            .await
    }
    .map_err(|e| format!("Network error: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        let _ = app.emit(
            "agent-event",
            &AgentEvent::Error {
                session_id,
                text: format!("Provider error ({status}): {body}"),
            },
        );
        return Ok(());
    }

    let mut full_text = String::new();
    let mut buffer = String::new();
    let mut stream = resp.bytes_stream();

    while let Some(chunk) = stream.next().await {
        let Ok(bytes) = chunk else { break };
        buffer.push_str(&String::from_utf8_lossy(&bytes));
        while let Some(pos) = buffer.find('\n') {
            let line = buffer[..pos].trim().to_string();
            buffer.drain(..=pos);
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data == "[DONE]" {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<Value>(data) {
                let delta = if byok.provider == ProviderKind::Anthropic {
                    if val["type"].as_str() == Some("content_block_delta") {
                        val["delta"]["text"].as_str().unwrap_or("")
                    } else {
                        ""
                    }
                } else {
                    val["choices"][0]["delta"]["content"].as_str().unwrap_or("")
                };
                if !delta.is_empty() {
                    full_text.push_str(delta);
                    let _ = app.emit(
                        "agent-event",
                        &AgentEvent::Text {
                            session_id: session_id.clone(),
                            text: delta.to_string(),
                        },
                    );
                }
            }
        }
    }

    let _ = app.emit(
        "agent-event",
        &AgentEvent::Done {
            session_id,
            text: full_text,
            changed: vec![],
            aborted: false,
        },
    );

    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            load_settings,
            save_settings,
            list_local_files,
            read_local_file,
            save_local_memory,
            append_app_log,
            read_app_logs,
            clear_app_logs,
            upload_client_logs,
            check_cloud_health,
            exec_cloud_terminal,
            list_cloud_ports,
            list_cloud_files,
            read_cloud_file,
            sync_cloud_agent_md,
            sync_cloud_memory,
            list_cloud_vault,
            save_cloud_vault,
            delete_cloud_vault,
            fetch_provider_models,
            list_cloud_schedules,
            save_cloud_schedule,
            delete_cloud_schedule,
            list_cloud_workflows,
            save_cloud_workflow,
            run_cloud_workflow,
            list_cloud_skills,
            fetch_cloud_browser,
            send_prompt,
        ])
        .run(tauri::generate_context!())
        .expect("error while running ineedbot");
}
