mod bridge;
mod llm;
mod store;
mod workspace;

use axum::{
    body::Body,
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path as AxumPath, Query, Request, State,
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{any, get},
    Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use ineedbot_core::{AgentEvent, ClientEnvelope};
use reqwest::Client;
use serde::Deserialize;
use serde_json::json;
use std::{net::SocketAddr, path::PathBuf, sync::Arc};
use tokio::sync::mpsc;
use tower_http::cors::CorsLayer;
use tracing::{info, warn};

#[derive(Clone)]
struct AppState {
    http: Client,
    auth_token: String,
    ineed_serve_url: String,
    ineed_serve_token: Option<String>,
    workdir: PathBuf,
}

#[derive(Deserialize)]
struct AuthQuery {
    token: Option<String>,
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "ineedbot_node=info".into()),
        )
        .init();

    let bind_addr: SocketAddr = std::env::var("INEEDBOT_BIND")
        .unwrap_or_else(|_| "0.0.0.0:8787".to_string())
        .parse()
        .expect("invalid INEEDBOT_BIND");

    let auth_token = std::env::var("INEEDBOT_TOKEN").unwrap_or_else(|_| {
        let generated = format!("inb_{}", uuid::Uuid::new_v4().simple());
        warn!("INEEDBOT_TOKEN not set; generated ephemeral token: {generated}");
        generated
    });

    let ineed_serve_url = std::env::var("INEED_SERVE_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:7777".to_string());
    let ineed_serve_token = std::env::var("INEED_SERVE_TOKEN").ok();
    let workdir = workspace::workspace_dir();

    let state = Arc::new(AppState {
        http: Client::new(),
        auth_token,
        ineed_serve_url,
        ineed_serve_token,
        workdir: workdir.clone(),
    });

    let app = Router::new()
        .route("/health", get(health_handler))
        .route("/ports", get(ports_handler))
        .route("/proxy/:port", any(proxy_root_handler))
        .route("/proxy/:port/", any(proxy_root_handler))
        .route("/proxy/:port/*path", any(proxy_path_handler))
        .route("/ws", get(ws_handler))
        .layer(CorsLayer::permissive())
        .with_state(state);

    info!(
        "ineedbot-node listening on http://{bind_addr} (workdir: {})",
        workdir.display()
    );
    let listener = tokio::net::TcpListener::bind(bind_addr)
        .await
        .expect("failed to bind TCP listener");
    axum::serve(listener, app).await.expect("server error");
}

fn is_authorized(headers: &HeaderMap, query_token: Option<&str>, expected: &str) -> bool {
    let bearer = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "));
    bearer.or(query_token).unwrap_or("") == expected
}

async fn health_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let ineed_ok = bridge::check_ineed_health(
        &state.http,
        &state.ineed_serve_url,
        state.ineed_serve_token.as_deref(),
    )
    .await;

    Json(json!({
        "ok": true,
        "node_version": env!("CARGO_PKG_VERSION"),
        "ineed_connected": ineed_ok,
        "workdir": state.workdir.display().to_string()
    }))
}

async fn ports_handler(
    headers: HeaderMap,
    Query(query): Query<AuthQuery>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    if !is_authorized(&headers, query.token.as_deref(), &state.auth_token) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let ports = workspace::list_listening_ports().await;
    Json(json!({ "ports": ports })).into_response()
}

async fn proxy_root_handler(
    AxumPath(port): AxumPath<u16>,
    Query(query): Query<AuthQuery>,
    State(state): State<Arc<AppState>>,
    req: Request,
) -> Response {
    proxy_forward(port, "", query.token.as_deref(), state, req).await
}

async fn proxy_path_handler(
    AxumPath((port, path)): AxumPath<(u16, String)>,
    Query(query): Query<AuthQuery>,
    State(state): State<Arc<AppState>>,
    req: Request,
) -> Response {
    proxy_forward(port, &path, query.token.as_deref(), state, req).await
}

async fn proxy_forward(
    port: u16,
    path: &str,
    query_token: Option<&str>,
    state: Arc<AppState>,
    req: Request,
) -> Response {
    if !is_authorized(req.headers(), query_token, &state.auth_token) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }

    let suffix = if path.is_empty() {
        String::new()
    } else {
        format!("/{}", path.trim_start_matches('/'))
    };
    let target_url = format!("http://127.0.0.1:{port}{suffix}");
    let method = req.method().clone();
    let body_bytes = match axum::body::to_bytes(req.into_body(), 10 * 1024 * 1024).await {
        Ok(b) => b,
        Err(e) => return (StatusCode::BAD_REQUEST, format!("invalid body: {e}")).into_response(),
    };

    match state
        .http
        .request(method, &target_url)
        .body(body_bytes)
        .send()
        .await
    {
        Ok(resp) => {
            let status = resp.status();
            let content_type = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("text/html; charset=utf-8")
                .to_string();
            let bytes = resp.bytes().await.unwrap_or_default();
            Response::builder()
                .status(status)
                .header(axum::http::header::CONTENT_TYPE, content_type)
                .body(Body::from(bytes))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            format!("Port {port} tidak merespons: {e}"),
        )
            .into_response(),
    }
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    headers: HeaderMap,
    Query(query): Query<AuthQuery>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    if !is_authorized(&headers, query.token.as_deref(), &state.auth_token) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }

    ws.on_upgrade(move |socket| handle_socket(socket, state))
}

async fn run_prompt_pipeline(
    st: Arc<AppState>,
    session_id: String,
    prompt: String,
    byok: ineedbot_core::ByokConfig,
    tx: mpsc::Sender<AgentEvent>,
) {
    let ineed_up = bridge::check_ineed_health(
        &st.http,
        &st.ineed_serve_url,
        st.ineed_serve_token.as_deref(),
    )
    .await;

    if ineed_up {
        if let Err(err) = bridge::run_via_ineed_serve(
            &st.http,
            &st.ineed_serve_url,
            st.ineed_serve_token.as_deref(),
            &session_id,
            &prompt,
            &tx,
        )
        .await
        {
            let _ = tx
                .send(AgentEvent::Note {
                    session_id: session_id.clone(),
                    text: format!("ineed serve tidak tersedia ({err}), beralih ke BYOK stream..."),
                })
                .await;
            llm::stream_byok_completion(&st.http, &session_id, &prompt, &byok, &tx).await;
        }
    } else {
        llm::stream_byok_completion(&st.http, &session_id, &prompt, &byok, &tx).await;
    }
}

async fn handle_socket(socket: WebSocket, state: Arc<AppState>) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (ev_tx, mut ev_rx) = mpsc::channel::<AgentEvent>(128);

    let ineed_ok = bridge::check_ineed_health(
        &state.http,
        &state.ineed_serve_url,
        state.ineed_serve_token.as_deref(),
    )
    .await;

    let _ = ev_tx
        .send(AgentEvent::Ready {
            node_version: env!("CARGO_PKG_VERSION").to_string(),
            ineed_connected: ineed_ok,
        })
        .await;

    let writer = tokio::spawn(async move {
        while let Some(ev) = ev_rx.recv().await {
            if let Ok(text) = serde_json::to_string(&ev) {
                if ws_tx.send(Message::Text(text)).await.is_err() {
                    break;
                }
            }
        }
    });

    while let Some(Ok(msg)) = ws_rx.next().await {
        let Message::Text(raw) = msg else { continue };
        let Ok(envelope) = serde_json::from_str::<ClientEnvelope>(&raw) else {
            continue;
        };

        match envelope {
            ClientEnvelope::Ping => {
                let _ = ev_tx.send(AgentEvent::Pong).await;
            }
            ClientEnvelope::TermExec { cmd } => {
                let workdir = state.workdir.clone();
                let tx = ev_tx.clone();
                tokio::spawn(async move {
                    let (stdout, stderr, exit_code) = workspace::exec_shell(&workdir, &cmd).await;
                    let _ = tx
                        .send(AgentEvent::TermOutput {
                            stdout,
                            stderr,
                            exit_code,
                        })
                        .await;
                });
            }
            ClientEnvelope::ListPorts => {
                let tx = ev_tx.clone();
                tokio::spawn(async move {
                    let ports = workspace::list_listening_ports().await;
                    let _ = tx.send(AgentEvent::PortsList { ports }).await;
                });
            }
            ClientEnvelope::ListFiles { subpath } => {
                let entries = workspace::list_workspace_files(&state.workdir, &subpath);
                let _ = ev_tx
                    .send(AgentEvent::FilesList { subpath, entries })
                    .await;
            }
            ClientEnvelope::ReadFile { path } => match workspace::read_workspace_file(&state.workdir, &path) {
                Ok(content) => {
                    let _ = ev_tx.send(AgentEvent::FileContent { path, content }).await;
                }
                Err(err) => {
                    let _ = ev_tx
                        .send(AgentEvent::Error {
                            session_id: "file".into(),
                            text: err,
                        })
                        .await;
                }
            },
            ClientEnvelope::ReadAgentMd => {
                let content = workspace::read_agent_md(&state.workdir);
                let _ = ev_tx.send(AgentEvent::AgentMdContent { content }).await;
            }
            ClientEnvelope::WriteAgentMd { content } => {
                let _ = workspace::write_agent_md(&state.workdir, &content);
                let _ = ev_tx.send(AgentEvent::AgentMdContent { content }).await;
            }
            ClientEnvelope::ListSchedules => {
                let jobs = store::load_schedules(&state.workdir);
                let _ = ev_tx.send(AgentEvent::SchedulesList { jobs }).await;
            }
            ClientEnvelope::SaveSchedule { job } => {
                let mut jobs = store::load_schedules(&state.workdir);
                if let Some(existing) = jobs.iter_mut().find(|j| j.id == job.id) {
                    *existing = job;
                } else {
                    jobs.push(job);
                }
                store::save_schedules(&state.workdir, &jobs);
                let _ = ev_tx.send(AgentEvent::SchedulesList { jobs }).await;
            }
            ClientEnvelope::DeleteSchedule { id } => {
                let mut jobs = store::load_schedules(&state.workdir);
                jobs.retain(|j| j.id != id);
                store::save_schedules(&state.workdir, &jobs);
                let _ = ev_tx.send(AgentEvent::SchedulesList { jobs }).await;
            }
            ClientEnvelope::ListWorkflows => {
                let workflows = store::load_workflows(&state.workdir);
                let _ = ev_tx.send(AgentEvent::WorkflowsList { workflows }).await;
            }
            ClientEnvelope::SaveWorkflow { workflow } => {
                let mut workflows = store::load_workflows(&state.workdir);
                if let Some(existing) = workflows.iter_mut().find(|w| w.id == workflow.id) {
                    *existing = workflow;
                } else {
                    workflows.push(workflow);
                }
                store::save_workflows(&state.workdir, &workflows);
                let _ = ev_tx.send(AgentEvent::WorkflowsList { workflows }).await;
            }
            ClientEnvelope::RunWorkflow {
                id,
                session_id,
                byok,
            } => {
                let workflows = store::load_workflows(&state.workdir);
                if let Some(wf) = workflows.into_iter().find(|w| w.id == id) {
                    let prompt = format!(
                        "Jalankan workflow `{}` secara berurutan:\n{}",
                        wf.name,
                        wf.steps
                            .iter()
                            .enumerate()
                            .map(|(i, s)| format!("{}. {}", i + 1, s))
                            .collect::<Vec<_>>()
                            .join("\n")
                    );
                    tokio::spawn(run_prompt_pipeline(
                        state.clone(),
                        session_id,
                        prompt,
                        byok,
                        ev_tx.clone(),
                    ));
                }
            }
            ClientEnvelope::ListSkills => {
                let skills = store::builtin_skills();
                let _ = ev_tx.send(AgentEvent::SkillsList { skills }).await;
            }
            ClientEnvelope::BrowserFetch { url } => {
                let client = state.http.clone();
                let tx = ev_tx.clone();
                tokio::spawn(async move {
                    let ev = fetch_browser_page(&client, &url).await;
                    let _ = tx.send(ev).await;
                });
            }
            ClientEnvelope::RunTask {
                session_id,
                prompt,
                byok,
                agent_md,
                attachments,
            } => {
                let st = state.clone();
                let tx = ev_tx.clone();
                tokio::spawn(async move {
                    let saved = workspace::save_attachments(&st.workdir, &attachments);
                    let mut composed_prompt = String::new();
                    if !agent_md.trim().is_empty() {
                        composed_prompt.push_str("[AGENT.md Instructions]\n");
                        composed_prompt.push_str(agent_md.trim());
                        composed_prompt.push_str("\n\n");
                    }
                    if !saved.is_empty() {
                        composed_prompt.push_str("[Uploaded Attachments]\n");
                        for line in saved {
                            composed_prompt.push_str("- ");
                            composed_prompt.push_str(&line);
                            composed_prompt.push('\n');
                        }
                        composed_prompt.push('\n');
                    }
                    composed_prompt.push_str(&prompt);
                    run_prompt_pipeline(st, session_id, composed_prompt, byok, tx).await;
                });
            }
        }
    }

    writer.abort();
}

async fn fetch_browser_page(client: &reqwest::Client, raw_url: &str) -> AgentEvent {
    let url = if raw_url.starts_with("http://") || raw_url.starts_with("https://") {
        raw_url.trim().to_string()
    } else {
        format!("https://{}", raw_url.trim())
    };
    let resp = match client
        .get(&url)
        .header(reqwest::header::USER_AGENT, "ineedbot-browser/0.1")
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            return AgentEvent::Error {
                session_id: "browser".into(),
                text: format!("Gagal membuka {url}: {e}"),
            }
        }
    };
    let status = resp.status().as_u16();
    let final_url = resp.url().to_string();
    let body = resp.text().await.unwrap_or_default();
    let title = extract_html_title(&body).unwrap_or_else(|| final_url.clone());
    let text_preview = strip_html_tags(&body).chars().take(6000).collect();
    let html_preview = body.chars().take(120_000).collect();
    AgentEvent::BrowserPage {
        url: final_url,
        title,
        status,
        text_preview,
        html_preview,
    }
}

fn extract_html_title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<title")?;
    let gt = lower[start..].find('>')? + start + 1;
    let end = lower[gt..].find("</title>")? + gt;
    let title = html[gt..end].trim();
    if title.is_empty() { None } else { Some(title.to_string()) }
}

fn strip_html_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len().min(8192));
    let mut in_tag = false;
    let mut last_space = true;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                if !last_space {
                    out.push(' ');
                    last_space = true;
                }
            }
            c if !in_tag => {
                if c.is_whitespace() {
                    if !last_space {
                        out.push(' ');
                        last_space = true;
                    }
                } else {
                    out.push(c);
                    last_space = false;
                }
            }
            _ => {}
        }
    }
    out.trim().to_string()
}
