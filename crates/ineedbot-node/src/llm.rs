use futures_util::StreamExt;
use ineedbot_core::{AgentEvent, ByokConfig, ProviderKind};
use reqwest::Client;
use serde_json::{json, Value};
use tokio::sync::mpsc;

/// Streams a direct BYOK LLM chat completion (used in LocalDirect mode or when `ineed serve` is offline).
pub async fn stream_byok_completion(
    client: &Client,
    session_id: &str,
    prompt: &str,
    byok: &ByokConfig,
    tx: &mpsc::Sender<AgentEvent>,
) {
    let _ = tx
        .send(AgentEvent::Started {
            session_id: session_id.to_string(),
            text: prompt.to_string(),
        })
        .await;

    let api_key = byok.api_key.trim();
    if api_key.is_empty() {
        let _ = tx
            .send(AgentEvent::Error {
                session_id: session_id.to_string(),
                text: "API key BYOK belum diisi. Buka Settings lalu masukkan API key Anda."
                    .to_string(),
            })
            .await;
        return;
    }

    let model = if byok.model.trim().is_empty() {
        byok.provider.default_model().to_string()
    } else {
        byok.model.clone()
    };

    if byok.provider == ProviderKind::Anthropic {
        stream_anthropic(client, session_id, prompt, api_key, &model, byok.base_url.as_deref(), tx)
            .await;
        return;
    }

    let base = byok
        .base_url
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| byok.provider.default_base_url())
        .trim_end_matches('/');

    let url = format!("{base}/chat/completions");
    let body = json!({
        "model": model,
        "stream": true,
        "messages": [
            { "role": "system", "content": "You are ineedbot, a concise, capable AI assistant." },
            { "role": "user", "content": prompt }
        ]
    });

    let resp = match client
        .post(&url)
        .bearer_auth(api_key)
        .json(&body)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            let _ = tx
                .send(AgentEvent::Error {
                    session_id: session_id.to_string(),
                    text: format!("Gagal menghubungi provider: {e}"),
                })
                .await;
            return;
        }
    };

    if !resp.status().is_success() {
        let status = resp.status();
        let err_text = resp.text().await.unwrap_or_default();
        let _ = tx
            .send(AgentEvent::Error {
                session_id: session_id.to_string(),
                text: format!("Provider error ({status}): {err_text}"),
            })
            .await;
        return;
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
                if let Some(delta) = val["choices"][0]["delta"]["content"].as_str() {
                    if !delta.is_empty() {
                        full_text.push_str(delta);
                        let _ = tx
                            .send(AgentEvent::Text {
                                session_id: session_id.to_string(),
                                text: delta.to_string(),
                            })
                            .await;
                    }
                }
            }
        }
    }

    let _ = tx
        .send(AgentEvent::Done {
            session_id: session_id.to_string(),
            text: full_text,
            changed: vec![],
            aborted: false,
        })
        .await;
}

async fn stream_anthropic(
    client: &Client,
    session_id: &str,
    prompt: &str,
    api_key: &str,
    model: &str,
    base_url: Option<&str>,
    tx: &mpsc::Sender<AgentEvent>,
) {
    let base = base_url
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("https://api.anthropic.com/v1")
        .trim_end_matches('/');
    let url = format!("{base}/messages");

    let body = json!({
        "model": model,
        "max_tokens": 4096,
        "stream": true,
        "messages": [
            { "role": "user", "content": prompt }
        ]
    });

    let resp = match client
        .post(&url)
        .header("x-api-key", api_key)
        .header("anthropic-version", "2023-06-01")
        .json(&body)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            let _ = tx
                .send(AgentEvent::Error {
                    session_id: session_id.to_string(),
                    text: format!("Gagal menghubungi Anthropic: {e}"),
                })
                .await;
            return;
        }
    };

    if !resp.status().is_success() {
        let status = resp.status();
        let err_text = resp.text().await.unwrap_or_default();
        let _ = tx
            .send(AgentEvent::Error {
                session_id: session_id.to_string(),
                text: format!("Anthropic error ({status}): {err_text}"),
            })
            .await;
        return;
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
            if let Ok(val) = serde_json::from_str::<Value>(data.trim()) {
                if val["type"].as_str() == Some("content_block_delta") {
                    if let Some(delta) = val["delta"]["text"].as_str() {
                        full_text.push_str(delta);
                        let _ = tx
                            .send(AgentEvent::Text {
                                session_id: session_id.to_string(),
                                text: delta.to_string(),
                            })
                            .await;
                    }
                }
            }
        }
    }

    let _ = tx
        .send(AgentEvent::Done {
            session_id: session_id.to_string(),
            text: full_text,
            changed: vec![],
            aborted: false,
        })
        .await;
}
