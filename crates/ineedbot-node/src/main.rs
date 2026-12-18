mod bridge;
mod device;
mod hand;
mod llm;
mod protocol;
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
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use ineedbot_core::{AgentEvent, ClientEnvelope};
use reqwest::Client;
use serde::Deserialize;
use serde_json::json;
use std::{net::SocketAddr, path::PathBuf, sync::Arc};
use tokio::sync::mpsc;
use tower_http::cors::CorsLayer;
use tracing::{info, warn};

/// `ineedbot-node hand "<tujuan>"`: the same Hand loop as the app, printed to a
/// terminal, with every frame saved so a person can see what the agent saw.
async fn run_hand_cli(goal: String) -> i32 {
    use ineedbot_core::{ByokConfig, ProviderKind};

    let base_url = std::env::var("INEEDBOT_HAND_BASE_URL")
        .ok()
        .or_else(|| std::env::var("ROUTER_BASE_URL").ok())
        .filter(|s| !s.trim().is_empty());
    let api_key = std::env::var("INEEDBOT_HAND_API_KEY")
        .ok()
        .or_else(|| std::env::var("ROUTER_API_KEY").ok())
        .unwrap_or_default();
    let model = std::env::var("INEEDBOT_HAND_MODEL")
        .ok()
        .or_else(|| std::env::var("ROUTER_MODEL").ok())
        .unwrap_or_default();
    if api_key.trim().is_empty() {
        eprintln!("API key model visual kosong: set INEEDBOT_HAND_API_KEY (atau ROUTER_API_KEY)");
        return 2;
    }
    let max_steps = std::env::var("INEEDBOT_HAND_MAX_STEPS")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(20);
    let frames_dir = std::env::var("INEEDBOT_HAND_FRAMES")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("hand-frames"));
    let _ = std::fs::create_dir_all(&frames_dir);

    let workdir = workspace::workspace_dir();
    let device = device::AdbDevice::from_env();
    let model = hand::OpenAiVision::new(
        Client::new(),
        ByokConfig {
            provider: ProviderKind::CustomOpenAi,
            api_key,
            model,
            base_url,
        },
    );
    let run = hand::HandRun {
        session_id: format!("cli-{}", uuid::Uuid::new_v4()),
        goal: goal.clone(),
        max_steps,
        screenshot_every: 1,
        approved: std::env::var("INEEDBOT_HAND_APPROVED").is_ok(),
        vault: store::load_vault(&workdir),
    };

    println!("hand: {goal}");
    println!("perangkat: {}", device.label());
    let (tx, mut rx) = mpsc::channel::<AgentEvent>(64);
    // The terminal client stays attached for the whole run, so this sender is
    // only dropped when the process ends.
    let (_cancel_sender, cancel) = tokio::sync::watch::channel(false);
    let loop_task = tokio::spawn(async move {
        hand::run_hand(&device, &model, &workdir, &run, &tx, cancel).await;
    });

    let mut frames = 0usize;
    let mut exit_code = 0;
    while let Some(event) = rx.recv().await {
        match event {
            AgentEvent::HandFrame {
                image_b64,
                width,
                height,
                ..
            } => {
                frames += 1;
                let file = frames_dir.join(format!("frame-{frames:02}.png"));
                if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(image_b64) {
                    let _ = std::fs::write(&file, bytes);
                    println!("[frame {frames}] {width}x{height} -> {}", file.display());
                }
            }
            AgentEvent::HandStep {
                step, action, note, ..
            } => {
                println!("[langkah {step}] {action} — {note}");
            }
            AgentEvent::Note { text, .. } => println!("[catatan] {text}"),
            AgentEvent::Done {
                text,
                changed,
                aborted,
                ..
            } => {
                println!("\nhasil: {text} (aborted={aborted})");
                for line in changed {
                    println!("  {line}");
                }
            }
            AgentEvent::Error { text, .. } => {
                eprintln!("\nGAGAL: {text}");
                exit_code = 1;
            }
            _ => {}
        }
    }
    let _ = loop_task.await;
    exit_code
}

#[derive(Clone)]
struct AppState {
    http: Client,
    auth_token: String,
    ineed_serve_url: String,
    ineed_serve_token: Option<String>,
    workdir: PathBuf,
    device: Arc<device::AdbDevice>,
}

#[derive(Deserialize)]
struct AuthQuery {
    token: Option<String>,
}

#[derive(Deserialize)]
struct ActQuery {
    token: Option<String>,
    /// Set once a person approved typing credentials on screen (`true`, `1` or `yes`).
    #[serde(default)]
    approved: Option<String>,
}

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    if let Some(sub) = args.next() {
        if sub == "hand" {
            let goal = args.collect::<Vec<_>>().join(" ");
            if goal.trim().is_empty() {
                eprintln!("pakai: ineedbot-node hand \"buka Pengaturan, masuk About\"");
                std::process::exit(2);
            }
            std::process::exit(run_hand_cli(goal).await);
        }
        eprintln!("perintah tidak dikenal: {sub} (yang tersedia: hand)");
        std::process::exit(2);
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "ineedbot_node=info".into()),
        )
        .init();

    let bind_addr: SocketAddr = std::env::var("INEEDBOT_BIND")
        .unwrap_or_else(|_| {
            let port = std::env::var("INEEDBOT_PORT").unwrap_or_else(|_| "8787".to_string());
            format!("0.0.0.0:{port}")
        })
        .parse()
        .expect("invalid INEEDBOT_BIND");

    let auth_token = std::env::var("INEEDBOT_TOKEN").unwrap_or_else(|_| {
        let generated = format!("inb_{}", uuid::Uuid::new_v4().simple());
        warn!("INEEDBOT_TOKEN not set; generated ephemeral token: {generated}");
        generated
    });

    let ineed_serve_url =
        std::env::var("INEED_SERVE_URL").unwrap_or_else(|_| "http://127.0.0.1:7777".to_string());
    let ineed_serve_token = std::env::var("INEED_SERVE_TOKEN").ok();
    let workdir = workspace::workspace_dir();

    // Auto-start `ineed serve` in the background if local 127.0.0.1:7777 is offline and `ineed` exists.
    {
        let http_check = Client::new();
        let serve_url = ineed_serve_url.clone();
        let serve_token = ineed_serve_token.clone();
        let wd = workdir.clone();
        tokio::spawn(async move {
            // any answer means the process is up: a rejected token is still a running server
            if !bridge::ineed_reachable(&http_check, &serve_url, serve_token.as_deref()).await {
                let started = tokio::process::Command::new("ineed")
                    .arg("serve")
                    .current_dir(&wd)
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .is_ok();
                if started {
                    store::append_node_log(&wd, "[startup] auto-started `ineed serve`");
                }
            }
        });
    }

    let state = Arc::new(AppState {
        http: Client::new(),
        auth_token,
        ineed_serve_url,
        ineed_serve_token,
        workdir: workdir.clone(),
        device: Arc::new(device::AdbDevice::from_env()),
    });

    let app = Router::new()
        .route("/health", get(health_handler))
        .route("/screen", get(screen_handler))
        .route("/act", axum::routing::post(act_handler))
        .route("/ports", get(ports_handler))
        .route("/logs", get(logs_handler))
        .route("/proxy/:port", any(proxy_root_handler))
        .route("/proxy/:port/", any(proxy_root_handler))
        .route("/proxy/:port/*path", any(proxy_path_handler))
        .route("/ws", get(ws_handler))
        .layer(CorsLayer::permissive())
        .with_state(state);

    store::append_node_log(
        &workdir,
        &format!("[startup] ineedbot-node listening on http://{bind_addr}"),
    );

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

fn query_flag(raw: Option<&str>) -> bool {
    matches!(
        raw.map(str::trim).map(str::to_ascii_lowercase).as_deref(),
        Some("1" | "true" | "yes" | "on")
    )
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

async fn logs_handler(
    headers: HeaderMap,
    Query(query): Query<AuthQuery>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    if !is_authorized(&headers, query.token.as_deref(), &state.auth_token) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    Json(json!({
        "node_logs": store::read_node_logs(&state.workdir),
        "client_logs": store::read_client_logs(&state.workdir)
    }))
    .into_response()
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

/// `GET /screen`: one PNG of the device screen as base64, plus its size.
async fn screen_handler(
    headers: HeaderMap,
    Query(query): Query<AuthQuery>,
    State(state): State<Arc<AppState>>,
) -> Response {
    if !is_authorized(&headers, query.token.as_deref(), &state.auth_token) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    match state.device.screenshot().await {
        Ok(screen) => Json(json!({
            "ok": true,
            "format": "png",
            "device": state.device.label(),
            "width": screen.width,
            "height": screen.height,
            "bytes": screen.png.len(),
            "image_b64": device::b64(&screen.png),
        }))
        .into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": err.message() })),
        )
            .into_response(),
    }
}

/// `POST /act`: one input action on the device. Coordinates outside the screen
/// and credential typing without approval are refused before adb runs.
async fn act_handler(
    headers: HeaderMap,
    Query(query): Query<ActQuery>,
    State(state): State<Arc<AppState>>,
    body: String,
) -> Response {
    if !is_authorized(&headers, query.token.as_deref(), &state.auth_token) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let action = match serde_json::from_str::<device::Action>(&body) {
        Ok(action) => action,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "ok": false,
                    "error": format!("aksi tidak valid: {err}"),
                    "allowed": ["tap", "swipe", "type", "key", "scroll", "wait", "done"],
                })),
            )
                .into_response();
        }
    };

    if let Some(reason) = device::credential_block(&action, &store::load_vault(&state.workdir)) {
        if !query_flag(query.approved.as_deref()) {
            let record =
                device::audit_record("http", 0, &action, "blocked_credentials", reason.as_str());
            device::append_audit(&state.workdir, &record);
            return (
                StatusCode::FORBIDDEN,
                Json(json!({ "ok": false, "error": reason })),
            )
                .into_response();
        }
        let record =
            device::audit_record("http", 0, &action, "approved_credentials", reason.as_str());
        device::append_audit(&state.workdir, &record);
    }

    match state.device.execute(&action).await {
        Ok(detail) => {
            let record = device::audit_record("http", 0, &action, "ok", detail.as_str());
            device::append_audit(&state.workdir, &record);
            Json(json!({ "ok": true, "action": action.summary(), "result": detail }))
                .into_response()
        }
        Err(err) => {
            let fatal = err.is_fatal();
            let record = device::audit_record(
                "http",
                0,
                &action,
                if fatal { "error" } else { "rejected" },
                err.message(),
            );
            device::append_audit(&state.workdir, &record);
            let status = if fatal {
                StatusCode::BAD_GATEWAY
            } else {
                StatusCode::BAD_REQUEST
            };
            (status, Json(json!({ "ok": false, "error": err.message() }))).into_response()
        }
    }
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
    // Lives exactly as long as this socket: the Hand loop subscribes to it and
    // stops before touching the device once the client is gone.
    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);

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
        let envelope = match protocol::decode_client_message(&raw) {
            Ok(envelope) => envelope,
            Err(ev) => {
                let _ = ev_tx.send(*ev).await;
                continue;
            }
        };

        match envelope {
            ClientEnvelope::Ping => {
                let _ = ev_tx.send(AgentEvent::Pong).await;
            }
            ClientEnvelope::TermExec { cmd, agent_id } => {
                let workdir = workspace::agent_workdir(&state.workdir, agent_id.as_deref());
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
            ClientEnvelope::ListFiles { subpath, agent_id } => {
                let workdir = workspace::agent_workdir(&state.workdir, agent_id.as_deref());
                let entries = workspace::list_workspace_files(&workdir, &subpath);
                let _ = ev_tx.send(AgentEvent::FilesList { subpath, entries }).await;
            }
            ClientEnvelope::ReadFile { path, agent_id } => {
                let workdir = workspace::agent_workdir(&state.workdir, agent_id.as_deref());
                match workspace::read_workspace_file(&workdir, &path) {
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
                }
            }
            ClientEnvelope::ReadAgentMd { agent_id } => {
                let workdir = workspace::agent_workdir(&state.workdir, agent_id.as_deref());
                let content = workspace::read_agent_md(&workdir);
                let _ = ev_tx.send(AgentEvent::AgentMdContent { content }).await;
            }
            ClientEnvelope::WriteAgentMd { content, agent_id } => {
                let workdir = workspace::agent_workdir(&state.workdir, agent_id.as_deref());
                let _ = workspace::write_agent_md(&workdir, &content);
                let _ = ev_tx.send(AgentEvent::AgentMdContent { content }).await;
            }
            ClientEnvelope::ReadMemory { agent_id } => {
                let aid = agent_id
                    .clone()
                    .unwrap_or_else(|| "agent-default".to_string());
                let workdir = workspace::agent_workdir(&state.workdir, agent_id.as_deref());
                let content = workspace::read_memory_md(&workdir);
                let _ = ev_tx
                    .send(AgentEvent::MemoryContent {
                        agent_id: aid,
                        content,
                    })
                    .await;
            }
            ClientEnvelope::WriteMemory { content, agent_id } => {
                let aid = agent_id
                    .clone()
                    .unwrap_or_else(|| "agent-default".to_string());
                let workdir = workspace::agent_workdir(&state.workdir, agent_id.as_deref());
                let _ = workspace::write_memory_md(&workdir, &content);
                let _ = ev_tx
                    .send(AgentEvent::MemoryContent {
                        agent_id: aid,
                        content,
                    })
                    .await;
            }
            ClientEnvelope::ListVault { agent_id } => {
                let all = store::load_vault(&state.workdir);
                let entries = match agent_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(aid) => all
                        .into_iter()
                        .filter(|e| e.scope == "shared" || e.agent_id.as_deref() == Some(aid))
                        .collect(),
                    None => all,
                };
                let _ = ev_tx.send(AgentEvent::VaultList { entries }).await;
            }
            ClientEnvelope::SaveVault { entry } => {
                let mut entries = store::load_vault(&state.workdir);
                if let Some(existing) = entries.iter_mut().find(|e| e.id == entry.id) {
                    *existing = entry;
                } else {
                    entries.push(entry);
                }
                store::save_vault(&state.workdir, &entries);
                let _ = ev_tx.send(AgentEvent::VaultList { entries }).await;
            }
            ClientEnvelope::DeleteVault { id } => {
                let mut entries = store::load_vault(&state.workdir);
                entries.retain(|e| e.id != id);
                store::save_vault(&state.workdir, &entries);
                let _ = ev_tx.send(AgentEvent::VaultList { entries }).await;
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
            ClientEnvelope::BrowserFetch { url, agent_id } => {
                store::append_node_log(&state.workdir, &format!("[browser_fetch] {url}"));
                let agent_dir = workspace::agent_workdir(&state.workdir, agent_id.as_deref());
                let client = state.http.clone();
                let tx = ev_tx.clone();
                tokio::spawn(async move {
                    let ev = fetch_browser_page(&client, &url, &agent_dir).await;
                    let _ = tx.send(ev).await;
                });
            }
            ClientEnvelope::Hand {
                session_id,
                goal,
                max_steps,
                screenshot_every,
                byok,
                approved,
            } => {
                let device = state.device.clone();
                let http = state.http.clone();
                let workdir = state.workdir.clone();
                let vault = store::load_vault(&state.workdir);
                let tx = ev_tx.clone();
                let cancel = cancel_rx.clone();
                tokio::spawn(async move {
                    let model = hand::OpenAiVision::new(http, byok);
                    let run = hand::HandRun {
                        session_id,
                        goal,
                        max_steps,
                        screenshot_every,
                        approved,
                        vault,
                    };
                    hand::run_hand(device.as_ref(), &model, &workdir, &run, &tx, cancel).await;
                });
            }
            ClientEnvelope::UploadClientLogs { logs } => {
                store::save_client_logs(&state.workdir, &logs);
                store::append_node_log(
                    &state.workdir,
                    &format!("[logs] client logs uploaded ({} bytes)", logs.len()),
                );
                let _ = ev_tx
                    .send(AgentEvent::LogsContent {
                        node_logs: store::read_node_logs(&state.workdir),
                        client_logs: store::read_client_logs(&state.workdir),
                    })
                    .await;
            }
            ClientEnvelope::ReadLogs => {
                let _ = ev_tx
                    .send(AgentEvent::LogsContent {
                        node_logs: store::read_node_logs(&state.workdir),
                        client_logs: store::read_client_logs(&state.workdir),
                    })
                    .await;
            }
            ClientEnvelope::RunTask {
                session_id,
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
            } => {
                let st = state.clone();
                let tx = ev_tx.clone();
                tokio::spawn(async move {
                    let agent_dir = workspace::agent_workdir(&st.workdir, agent_id.as_deref());
                    let saved = workspace::save_attachments(&agent_dir, &attachments);
                    let disk_agent_md = workspace::read_agent_md(&agent_dir);
                    let disk_memory = workspace::read_memory_md(&agent_dir);
                    let ports = workspace::list_listening_ports().await;
                    let vault_entries = store::load_vault(&st.workdir);
                    let aid = agent_id.as_deref().unwrap_or("agent-default");
                    let mut composed_prompt = String::new();

                    composed_prompt.push_str("[App & Environment Context]\n");
                    composed_prompt.push_str(&format!("- Agent ID: {aid}\n"));
                    composed_prompt.push_str(&format!(
                        "- Workspace Agent Anda: {}\n",
                        agent_dir.display()
                    ));
                    composed_prompt.push_str("- Anda berjalan di aplikasi mobile ineedbot yang memiliki fitur: Browser in-app per agent, Control computer (Terminal, Files di workspace Anda, Ports & Preview via /proxy/:port/), Memory per agent, dan Vault credential.\n");
                    composed_prompt.push_str("- Pahami bahasa Indonesia santai/singkat (misal 'grop/taruh ke port', 'landing page tadi', 'buka google'). Selalu cek isi workspace atau port aktif secara proaktif sebelum bertanya balik.\n");
                    composed_prompt.push_str("- Jika user meminta membuka situs/URL di browser, sertakan tag `[OPEN_BROWSER:https://...]` di jawaban Anda agar tab Browser APK langsung membukanya.\n");
                    composed_prompt.push_str("- Jika Anda membuat/menjalankan web server atau landing page di suatu port (misal port 8090), WAJIB sertakan tag `[PORT_PREVIEW:8090]` (sesuai port-nya) di jawaban akhir agar chat langsung menampilkan kartu preview visual yang bisa diklik ke Port Preview.\n");
                    composed_prompt.push_str("- Jika ada fakta/preferensi penting yang perlu diingat lintas sesi, tambahkan tag `[MEMORY_ADD:ringkasan singkat]`.\n");
                    composed_prompt.push_str("- Jika Anda butuh credential login (email/username/password/API key) untuk suatu situs/layanan yang belum ada di Vault, JANGAN minta user mengetik password di chat! Emit tag `[VAULT_REQUEST:{\"site\":\"x.com\",\"label\":\"Login X\",\"fields\":[\"username\",\"password\"]}]` agar aplikasi menampilkan kartu form Vault aman untuk diisi user.\n");
                    composed_prompt.push_str(&format!("- Mode Permission: {:?} (approved={}). ATURAN APPROVAL: Jika approved=false dan Mode Permission adalah AlwaysAsk (atau Ask untuk aksi eksternal/sensitif seperti kirim email, POST/publish ke layanan luar, konek layanan baru, atau hapus massal), JANGAN eksekusi aksi eksternal itu dulu! Tulis rancangan/draft aksinya di dalam tag `[ACTION_DRAFT]isi draft atau rencana aksi yang akan dijalankan[/ACTION_DRAFT]` agar user bisa Cancel/Edit/Kirim.\n\n", permission_mode, approved));

                    if !ports.is_empty() {
                        composed_prompt.push_str("[Listening Ports Currently Active]\n");
                        for p in &ports {
                            composed_prompt.push_str(&format!(
                                "- Port {} ({}) -> preview {}\n",
                                p.port, p.process, p.preview_path
                            ));
                        }
                        composed_prompt.push('\n');
                    }

                    let eff_md = if !agent_md.trim().is_empty() {
                        agent_md.trim()
                    } else {
                        disk_agent_md.trim()
                    };
                    if !eff_md.is_empty() {
                        composed_prompt.push_str("[AGENT.md Instructions]\n");
                        composed_prompt.push_str(eff_md);
                        composed_prompt.push_str("\n\n");
                    }

                    let eff_mem = if !memory.trim().is_empty() {
                        memory.trim()
                    } else {
                        disk_memory.trim()
                    };
                    if !eff_mem.is_empty() {
                        composed_prompt.push_str("[Agent Memory]\n");
                        composed_prompt.push_str(eff_mem);
                        composed_prompt.push_str("\n\n");
                    }

                    let mut v_lines: Vec<String> = vault_entries
                        .into_iter()
                        .filter(|e| e.scope == "shared" || e.agent_id.as_deref() == Some(aid))
                        .map(|e| format!("- {} (key: {}, scope: {})", e.label, e.key_name, e.scope))
                        .collect();
                    for h in vault_hints {
                        if !v_lines.contains(&h) {
                            v_lines.push(h);
                        }
                    }
                    if !v_lines.is_empty() {
                        composed_prompt.push_str(
                            "[Vault Credentials Available (jangan tampilkan secret ke chat)]\n",
                        );
                        for line in v_lines {
                            composed_prompt.push_str(&line);
                            composed_prompt.push('\n');
                        }
                        composed_prompt.push('\n');
                    }

                    if !history.is_empty() {
                        composed_prompt.push_str("[Conversation History in This Session]\n");
                        let start = history.len().saturating_sub(14);
                        for msg in &history[start..] {
                            let snippet: String = msg.content.chars().take(1200).collect();
                            composed_prompt.push_str(&format!("{}: {}\n", msg.role, snippet));
                        }
                        composed_prompt.push('\n');
                    }

                    if !saved.is_empty() {
                        composed_prompt.push_str("[Uploaded Attachments in Your Workspace]\n");
                        for line in saved {
                            composed_prompt.push_str("- ");
                            composed_prompt.push_str(&line);
                            composed_prompt.push('\n');
                        }
                        composed_prompt.push('\n');
                    }
                    composed_prompt.push_str("[Current User Message]\n");
                    composed_prompt.push_str(&prompt);
                    run_prompt_pipeline(st, session_id, composed_prompt, byok, tx).await;
                });
            }
        }
    }

    let _ = cancel_tx.send(true);
    writer.abort();
}

async fn capture_chromium_screenshot(url: &str, agent_dir: &std::path::Path) -> Option<String> {
    use base64::{engine::general_purpose::STANDARD as B64, Engine};
    let bins = [
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
        "/usr/bin/google-chrome",
        "chromium",
        "chromium-browser",
        "google-chrome",
    ];
    let bin = bins
        .iter()
        .find(|b| std::path::Path::new(b).exists() || !b.starts_with('/'))
        .copied()?;
    let profile_dir = agent_dir.join("browser_profile");
    let _ = std::fs::create_dir_all(&profile_dir);
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let tmp_png = std::env::temp_dir().join(format!("ineedbot_shot_{ts}.png"));
    let shot_arg = format!("--screenshot={}", tmp_png.display());
    let data_arg = format!("--user-data-dir={}", profile_dir.display());
    let fut = tokio::process::Command::new(bin)
        .args([
            "--headless",
            "--no-sandbox",
            "--disable-gpu",
            "--disable-dev-shm-usage",
            "--hide-scrollbars",
            "--window-size=1280,800",
            "--virtual-time-budget=3500",
            &data_arg,
            &shot_arg,
            url,
        ])
        .output();
    if let Ok(Ok(out)) = tokio::time::timeout(std::time::Duration::from_secs(18), fut).await {
        if out.status.success() || tmp_png.exists() {
            if let Ok(bytes) = std::fs::read(&tmp_png) {
                let _ = std::fs::remove_file(&tmp_png);
                if !bytes.is_empty() {
                    return Some(B64.encode(bytes));
                }
            }
        }
    }
    let _ = std::fs::remove_file(&tmp_png);
    None
}

async fn fetch_browser_page(
    client: &reqwest::Client,
    raw_url: &str,
    agent_dir: &std::path::Path,
) -> AgentEvent {
    let url = if raw_url.starts_with("http://") || raw_url.starts_with("https://") {
        raw_url.trim().to_string()
    } else {
        format!("https://{}", raw_url.trim())
    };
    let shot_fut = capture_chromium_screenshot(&url, agent_dir);
    let http_fut = client
        .get(&url)
        .header(
            reqwest::header::USER_AGENT,
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 Chrome/125.0 Safari/537.36",
        )
        .timeout(std::time::Duration::from_secs(15))
        .send();

    let (screenshot_base64, http_res) = tokio::join!(shot_fut, http_fut);
    match http_res {
        Ok(resp) => {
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
                screenshot_base64,
            }
        }
        Err(e) => {
            if screenshot_base64.is_some() {
                AgentEvent::BrowserPage {
                    url: url.clone(),
                    title: url,
                    status: 200,
                    text_preview: "(Halaman dirender via Chromium)".to_string(),
                    html_preview: String::new(),
                    screenshot_base64,
                }
            } else {
                AgentEvent::Error {
                    session_id: "browser".into(),
                    text: format!("Gagal membuka {url}: {e}"),
                }
            }
        }
    }
}

fn extract_html_title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<title")?;
    let gt = lower[start..].find('>')? + start + 1;
    let end = lower[gt..].find("</title>")? + gt;
    let title = html[gt..end].trim();
    if title.is_empty() {
        None
    } else {
        Some(title.to_string())
    }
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
