use futures_util::{SinkExt, StreamExt};
use ineedbot_core::{
    AgentEvent, AgentMode, AvatarConfig, ByokConfig, ClientEnvelope, ProviderKind, VpsProfile,
};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{fs, path::PathBuf};
use tauri::{AppHandle, Emitter, Manager};
use tokio_tungstenite::{connect_async, tungstenite::Message};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub mode: AgentMode,
    pub byok: ByokConfig,
    pub avatar: AvatarConfig,
    pub vps: VpsProfile,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            mode: AgentMode::LocalDirect,
            byok: ByokConfig {
                provider: ProviderKind::Gemini,
                api_key: String::new(),
                model: "gemini-2.5-flash".to_string(),
                base_url: None,
            },
            avatar: AvatarConfig::default(),
            vps: VpsProfile {
                id: "tencent-cloud".to_string(),
                label: "Tencent Cloud VPS".to_string(),
                endpoint: "http://127.0.0.1:8787".to_string(),
                token: String::new(),
            },
        }
    }
}

fn settings_path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Gagal membaca app_data_dir: {e}"))?;
    fs::create_dir_all(&dir).map_err(|e| format!("Gagal membuat folder data: {e}"))?;
    Ok(dir.join("settings.json"))
}

#[tauri::command]
fn load_settings(app: AppHandle) -> Result<AppSettings, String> {
    let path = settings_path(&app)?;
    if !path.exists() {
        return Ok(AppSettings::default());
    }
    let raw = fs::read_to_string(&path).map_err(|e| format!("Gagal membaca settings: {e}"))?;
    Ok(serde_json::from_str(&raw).unwrap_or_default())
}

#[tauri::command]
fn save_settings(app: AppHandle, settings: AppSettings) -> Result<(), String> {
    let path = settings_path(&app)?;
    let raw = serde_json::to_string_pretty(&settings)
        .map_err(|e| format!("Gagal serialisasi settings: {e}"))?;
    fs::write(&path, raw).map_err(|e| format!("Gagal menyimpan settings: {e}"))?;
    Ok(())
}

#[tauri::command]
async fn check_vps_health(endpoint: String) -> Result<Value, String> {
    let url = format!("{}/health", endpoint.trim_end_matches('/'));
    let client = Client::new();
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("Koneksi VPS gagal: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("VPS status {}", resp.status()));
    }
    resp.json::<Value>()
        .await
        .map_err(|e| format!("Respons VPS tidak valid: {e}"))
}

#[tauri::command]
async fn send_prompt(
    app: AppHandle,
    session_id: String,
    prompt: String,
    settings: AppSettings,
) -> Result<(), String> {
    match settings.mode {
        AgentMode::VpsIneed => run_vps_task(app, session_id, prompt, settings).await,
        AgentMode::LocalDirect => run_local_byok(app, session_id, prompt, settings.byok).await,
    }
}

async fn run_vps_task(
    app: AppHandle,
    session_id: String,
    prompt: String,
    settings: AppSettings,
) -> Result<(), String> {
    let base = settings.vps.endpoint.trim().trim_end_matches('/');
    let ws_base = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        format!("ws://{base}")
    };

    let ws_url = format!("{ws_base}/ws?token={}", settings.vps.token.trim());
    let (mut ws, _) = connect_async(&ws_url)
        .await
        .map_err(|e| format!("Gagal konek ke VPS WebSocket: {e}"))?;

    let req = ClientEnvelope::RunTask {
        session_id: session_id.clone(),
        prompt,
        byok: settings.byok,
    };
    let payload = serde_json::to_string(&req).map_err(|e| e.to_string())?;
    ws.send(Message::Text(payload))
        .await
        .map_err(|e| format!("Gagal mengirim task ke VPS: {e}"))?;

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

async fn run_local_byok(
    app: AppHandle,
    session_id: String,
    prompt: String,
    byok: ByokConfig,
) -> Result<(), String> {
    let api_key = byok.api_key.trim().to_string();
    if api_key.is_empty() {
        let _ = app.emit(
            "agent-event",
            &AgentEvent::Error {
                session_id,
                text: "API key BYOK kosong. Isi dulu di menu Settings.".to_string(),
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

    let model = if byok.model.trim().is_empty() {
        byok.provider.default_model().to_string()
    } else {
        byok.model.clone()
    };

    let client = Client::new();
    let base = byok
        .base_url
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| byok.provider.default_base_url())
        .trim_end_matches('/');

    let resp = if byok.provider == ProviderKind::Anthropic {
        client
            .post(format!("{base}/messages"))
            .header("x-api-key", &api_key)
            .header("anthropic-version", "2023-06-01")
            .json(&json!({
                "model": model,
                "max_tokens": 4096,
                "stream": true,
                "messages": [{ "role": "user", "content": prompt }]
            }))
            .send()
            .await
    } else {
        client
            .post(format!("{base}/chat/completions"))
            .bearer_auth(&api_key)
            .json(&json!({
                "model": model,
                "stream": true,
                "messages": [
                    { "role": "system", "content": "You are ineedbot, a helpful AI agent." },
                    { "role": "user", "content": prompt }
                ]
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
            check_vps_health,
            send_prompt,
        ])
        .run(tauri::generate_context!())
        .expect("error while running ineedbot");
}
