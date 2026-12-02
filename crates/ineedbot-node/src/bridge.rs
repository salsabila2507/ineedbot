use futures_util::StreamExt;
use ineedbot_core::AgentEvent;
use reqwest::Client;
use serde_json::{json, Value};
use tokio::sync::mpsc;

/// Checks if a local `ineed serve` instance is healthy.
pub async fn check_ineed_health(client: &Client, base_url: &str, token: Option<&str>) -> bool {
    let url = format!("{}/health", base_url.trim_end_matches('/'));
    let mut req = client.get(url);
    if let Some(t) = token.filter(|s| !s.is_empty()) {
        req = req.bearer_auth(t);
    }
    match req.send().await {
        Ok(resp) => resp.status().is_success(),
        Err(_) => false,
    }
}

/// Bridges a task to `ineed serve` (`GET /events` SSE + `POST /task`), translating
/// `ineed` SSE events into `ineedbot_core::AgentEvent`.
pub async fn run_via_ineed_serve(
    client: &Client,
    ineed_url: &str,
    ineed_token: Option<&str>,
    session_id: &str,
    prompt: &str,
    tx: &mpsc::Sender<AgentEvent>,
) -> Result<(), String> {
    let base = ineed_url.trim_end_matches('/');
    let events_url = format!("{base}/events");
    let task_url = format!("{base}/task");

    let mut ev_req = client.get(&events_url);
    if let Some(t) = ineed_token.filter(|s| !s.is_empty()) {
        ev_req = ev_req.bearer_auth(t);
    }
    let ev_resp = ev_req
        .send()
        .await
        .map_err(|e| format!("Tidak bisa terhubung ke ineed serve ({events_url}): {e}"))?;

    if !ev_resp.status().is_success() {
        return Err(format!("ineed serve /events mengembalikan status {}", ev_resp.status()));
    }

    // Submit the task right after subscribing to `/events`.
    let client_clone = client.clone();
    let task_token = ineed_token.map(|s| s.to_string());
    let prompt_owned = prompt.to_string();
    tokio::spawn(async move {
        let mut req = client_clone
            .post(&task_url)
            .json(&json!({ "text": prompt_owned }));
        if let Some(t) = task_token.filter(|s| !s.is_empty()) {
            req = req.bearer_auth(t);
        }
        let _ = req.send().await;
    });

    let mut stream = ev_resp.bytes_stream();
    let mut buffer = String::new();
    let mut current_event = String::new();

    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| format!("SSE stream error: {e}"))?;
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
                let data_str = raw_data.trim();
                let Ok(val) = serde_json::from_str::<Value>(data_str) else {
                    continue;
                };
                match current_event.as_str() {
                    "started" => {
                        let text = val["text"].as_str().unwrap_or(prompt).to_string();
                        let _ = tx
                            .send(AgentEvent::Started {
                                session_id: session_id.to_string(),
                                text,
                            })
                            .await;
                    }
                    "note" => {
                        let text = val["text"].as_str().unwrap_or("").to_string();
                        let _ = tx
                            .send(AgentEvent::Note {
                                session_id: session_id.to_string(),
                                text,
                            })
                            .await;
                    }
                    "tool" => {
                        let name = val["name"].as_str().unwrap_or("tool").to_string();
                        let _ = tx
                            .send(AgentEvent::Tool {
                                session_id: session_id.to_string(),
                                name,
                            })
                            .await;
                    }
                    "text" => {
                        let text = val["text"].as_str().unwrap_or("").to_string();
                        let _ = tx
                            .send(AgentEvent::Text {
                                session_id: session_id.to_string(),
                                text,
                            })
                            .await;
                    }
                    "done" => {
                        let text = val["text"].as_str().unwrap_or("").to_string();
                        let changed = val["changed"]
                            .as_array()
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                                    .collect()
                            })
                            .unwrap_or_default();
                        let aborted = val["aborted"].as_bool().unwrap_or(false);
                        let _ = tx
                            .send(AgentEvent::Done {
                                session_id: session_id.to_string(),
                                text,
                                changed,
                                aborted,
                            })
                            .await;
                        return Ok(());
                    }
                    "error" => {
                        let text = val["text"].as_str().unwrap_or("Unknown error").to_string();
                        let _ = tx
                            .send(AgentEvent::Error {
                                session_id: session_id.to_string(),
                                text,
                            })
                            .await;
                        return Ok(());
                    }
                    _ => {}
                }
            }
        }
    }

    Ok(())
}
