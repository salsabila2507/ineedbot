mod bridge;
mod llm;

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Query, State,
    },
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::get,
    Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use ineedbot_core::{AgentEvent, ClientEnvelope};
use reqwest::Client;
use serde::Deserialize;
use serde_json::json;
use std::{net::SocketAddr, sync::Arc};
use tokio::sync::mpsc;
use tower_http::cors::CorsLayer;
use tracing::{info, warn};

#[derive(Clone)]
struct AppState {
    http: Client,
    auth_token: String,
    ineed_serve_url: String,
    ineed_serve_token: Option<String>,
}

#[derive(Deserialize)]
struct WsAuthQuery {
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

    let state = Arc::new(AppState {
        http: Client::new(),
        auth_token,
        ineed_serve_url,
        ineed_serve_token,
    });

    let app = Router::new()
        .route("/health", get(health_handler))
        .route("/ws", get(ws_handler))
        .layer(CorsLayer::permissive())
        .with_state(state);

    info!("ineedbot-node listening on http://{bind_addr}");
    let listener = tokio::net::TcpListener::bind(bind_addr)
        .await
        .expect("failed to bind TCP listener");
    axum::serve(listener, app).await.expect("server error");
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
        "ineed_connected": ineed_ok
    }))
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    headers: HeaderMap,
    Query(query): Query<WsAuthQuery>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let bearer = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "));

    let provided = bearer.or(query.token.as_deref()).unwrap_or("");
    if provided != state.auth_token {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }

    ws.on_upgrade(move |socket| handle_socket(socket, state))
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
            ClientEnvelope::RunTask {
                session_id,
                prompt,
                byok,
            } => {
                let st = state.clone();
                let tx = ev_tx.clone();
                tokio::spawn(async move {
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
                                    text: format!(
                                        "ineed serve tidak tersedia ({err}), beralih ke BYOK stream..."
                                    ),
                                })
                                .await;
                            llm::stream_byok_completion(&st.http, &session_id, &prompt, &byok, &tx)
                                .await;
                        }
                    } else {
                        llm::stream_byok_completion(&st.http, &session_id, &prompt, &byok, &tx)
                            .await;
                    }
                });
            }
        }
    }

    writer.abort();
}
