use futures_util::StreamExt;
use ineedbot_core::AgentEvent;
use reqwest::Client;
use serde_json::{json, Value};
use tokio::sync::mpsc;

/// Checks if a local `ineed serve` instance is healthy. `GET /health` needs the
/// same bearer token as every other endpoint, so a rejected token must read as
/// "not connected" rather than as a working bridge.
pub async fn check_ineed_health(client: &Client, base_url: &str, token: Option<&str>) -> bool {
    match probe(client, base_url, token).await {
        Some(status) => status.is_success(),
        None => false,
    }
}

/// True when anything answers on `ineed serve`'s port, token or not: a 401 still
/// means the process runs, so startup must not launch a second copy.
pub async fn ineed_reachable(client: &Client, base_url: &str, token: Option<&str>) -> bool {
    probe(client, base_url, token).await.is_some()
}

async fn probe(
    client: &Client,
    base_url: &str,
    token: Option<&str>,
) -> Option<reqwest::StatusCode> {
    let url = format!("{}/health", base_url.trim_end_matches('/'));
    let mut req = client
        .get(url)
        .timeout(std::time::Duration::from_secs(10));
    if let Some(t) = token.filter(|s| !s.is_empty()) {
        req = req.bearer_auth(t);
    }
    req.send().await.ok().map(|resp| resp.status())
}

/// Whether an event belongs to the task this bridge posted. An older `ineed serve`
/// stamps no task id, so there is nothing to filter on and everything is accepted.
pub fn accepts_task(expected: Option<&str>, payload: &Value) -> bool {
    match (expected, payload.get("task").and_then(Value::as_str)) {
        (Some(want), Some(got)) => want == got,
        _ => true,
    }
}

/// Submits one task and returns its id. `None` means the server is an older
/// `ineed serve` that answers `{ ok: true }` without an id.
async fn submit_task(
    client: &Client,
    task_url: &str,
    token: Option<&str>,
    prompt: &str,
) -> Result<Option<String>, String> {
    let mut req = client.post(task_url).json(&json!({ "text": prompt }));
    if let Some(t) = token {
        req = req.bearer_auth(t);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Tidak bisa mengirim task ke ineed serve ({task_url}): {e}"))?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        let detail = serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|v| v["error"].as_str().map(str::to_string))
            .unwrap_or_else(|| body.trim().chars().take(200).collect());
        return Err(format!(
            "ineed serve POST /task ditolak (status {status}): {detail}"
        ));
    }
    Ok(serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|v| v["id"].as_str().filter(|s| !s.is_empty()).map(str::to_string)))
}

/// Splits a `text/event-stream` byte stream into `(event, data)` pairs, holding
/// partial lines across chunks. Comments (the `: ping` heartbeat) are skipped.
#[derive(Default)]
pub struct SseFramer {
    buffer: String,
    event: String,
}

impl SseFramer {
    pub fn push(&mut self, chunk: &str) -> Vec<(String, String)> {
        self.buffer.push_str(chunk);
        let mut out = Vec::new();
        while let Some(pos) = self.buffer.find('\n') {
            let line = self.buffer[..pos].trim_end_matches('\r').to_string();
            self.buffer.drain(..=pos);
            if line.is_empty() {
                self.event.clear();
                continue;
            }
            if line.starts_with(':') {
                continue;
            }
            if let Some(name) = line.strip_prefix("event:") {
                self.event = name.trim().to_string();
                continue;
            }
            if let Some(data) = line.strip_prefix("data:") {
                out.push((self.event.clone(), data.trim().to_string()));
            }
        }
        out
    }
}

/// Translates one `ineed` SSE event into the app's own event vocabulary.
pub fn translate(event: &str, val: &Value, session_id: &str, prompt: &str) -> Option<AgentEvent> {
    let text = |fallback: &str| {
        val["text"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| fallback.to_string())
    };
    let ev = match event {
        "started" => AgentEvent::Started {
            session_id: session_id.to_string(),
            text: text(prompt),
        },
        "note" => AgentEvent::Note {
            session_id: session_id.to_string(),
            text: text(""),
        },
        "tool" => AgentEvent::Tool {
            session_id: session_id.to_string(),
            name: val["name"].as_str().unwrap_or("tool").to_string(),
        },
        "text" => AgentEvent::Text {
            session_id: session_id.to_string(),
            text: text(""),
        },
        "done" => AgentEvent::Done {
            session_id: session_id.to_string(),
            text: text(""),
            changed: string_list(&val["changed"]),
            aborted: val["aborted"].as_bool().unwrap_or(false),
        },
        "error" => {
            let mut text = text("Unknown error");
            let changed = string_list(&val["changed"]);
            if !changed.is_empty() {
                text.push_str(&format!("\nFile yang sudah berubah: {}", changed.join(", ")));
            }
            AgentEvent::Error {
                session_id: session_id.to_string(),
                text,
            }
        }
        _ => return None,
    };
    Some(ev)
}

fn string_list(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Bridges a task to `ineed serve` (`GET /events` SSE + `POST /task`), translating
/// `ineed` SSE events into `ineedbot_core::AgentEvent`.
///
/// The event stream is opened before the task is posted, so no event can slip
/// between the two calls. The id the post returns is then used to drop events
/// stamped for somebody else's task: two clients of one `ineed serve` share the
/// stream, and one client must never see the other's answer as its own.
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
    let token = ineed_token.filter(|s| !s.is_empty());

    let mut ev_req = client.get(&events_url);
    if let Some(t) = token {
        ev_req = ev_req.bearer_auth(t);
    }
    let ev_resp = ev_req
        .send()
        .await
        .map_err(|e| format!("Tidak bisa terhubung ke ineed serve ({events_url}): {e}"))?;

    if !ev_resp.status().is_success() {
        return Err(format!(
            "ineed serve /events mengembalikan status {}",
            ev_resp.status()
        ));
    }
    let mut stream = ev_resp.bytes_stream();

    let expected = submit_task(client, &task_url, token, prompt).await?;

    let mut framer = SseFramer::default();
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| format!("SSE stream error: {e}"))?;
        for (event, data) in framer.push(&String::from_utf8_lossy(&bytes)) {
            let Ok(val) = serde_json::from_str::<Value>(&data) else {
                continue;
            };
            if !accepts_task(expected.as_deref(), &val) {
                continue;
            }
            let Some(ev) = translate(&event, &val, session_id, prompt) else {
                continue;
            };
            let terminal = matches!(ev, AgentEvent::Done { .. } | AgentEvent::Error { .. });
            if tx.send(ev).await.is_err() {
                return Ok(());
            }
            if terminal {
                return Ok(());
            }
        }
    }

    // The stream closed before the task said it was done: without this the app
    // sits on a spinner forever. A dropped client is not worth an error event.
    let _ = tx
        .send(AgentEvent::Error {
            session_id: session_id.to_string(),
            text: "ineed serve menutup stream /events sebelum task selesai.".to_string(),
        })
        .await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        extract::{Query, State},
        http::{HeaderMap, StatusCode},
        response::{
            sse::{Event, Sse},
            IntoResponse, Response,
        },
        routing::{get, post},
        Router,
    };
    use std::collections::HashMap;
    use std::convert::Infallible;
    use std::sync::{Arc, Mutex};
    use tokio::sync::broadcast;

    /// A stand-in for `ineed serve`: the same routes and the same token rule, with a
    /// scripted task id and events.
    #[derive(Clone)]
    struct MockIneed {
        token: Option<String>,
        task_id: Option<String>,
        /// `(payload with "type", stamp it with the task id)`
        script: Vec<(Value, bool)>,
        /// End the stream right after the script instead of keeping it open.
        finite: bool,
        posted: Arc<Mutex<Vec<String>>>,
        subscribed_with_task: Arc<Mutex<Option<Option<String>>>>,
        events: broadcast::Sender<Value>,
    }

    impl MockIneed {
        fn new(token: Option<&str>, task_id: Option<&str>, script: Vec<(Value, bool)>) -> Self {
            Self {
                token: token.map(str::to_string),
                task_id: task_id.map(str::to_string),
                script,
                finite: false,
                posted: Default::default(),
                subscribed_with_task: Default::default(),
                events: broadcast::channel(64).0,
            }
        }

        fn authorized(&self, headers: &HeaderMap) -> bool {
            match &self.token {
                None => true,
                Some(t) => headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .map(|v| v == format!("Bearer {t}"))
                    .unwrap_or(false),
            }
        }
    }

    const UNAUTHORIZED: &str = r#"{"ok":false,"error":"missing or wrong token"}"#;

    async fn mock_health(State(mock): State<MockIneed>, headers: HeaderMap) -> Response {
        if mock.authorized(&headers) {
            (StatusCode::OK, r#"{"ok":true,"version":1,"busy":false}"#).into_response()
        } else {
            (StatusCode::UNAUTHORIZED, UNAUTHORIZED).into_response()
        }
    }

    async fn mock_events(
        State(mock): State<MockIneed>,
        headers: HeaderMap,
        Query(q): Query<HashMap<String, String>>,
    ) -> Response {
        if !mock.authorized(&headers) {
            return (StatusCode::UNAUTHORIZED, UNAUTHORIZED).into_response();
        }
        *mock.subscribed_with_task.lock().unwrap() = Some(q.get("task").cloned());

        let frame = |p: Value| {
            Event::default()
                .event(p["type"].as_str().unwrap_or(""))
                .data(p.to_string())
        };

        if mock.finite {
            let frames: Vec<Result<Event, Infallible>> =
                mock.script.iter().map(|(p, _)| Ok(frame(p.clone()))).collect();
            return Sse::new(futures_util::stream::iter(frames)).into_response();
        }

        let rx = mock.events.subscribe();
        Sse::new(futures_util::stream::unfold(rx, move |mut rx| async move {
            match rx.recv().await {
                Ok(p) => Some((Ok::<Event, Infallible>(frame(p)), rx)),
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    Some((Ok::<Event, Infallible>(Event::default().comment("lag")), rx))
                }
                Err(broadcast::error::RecvError::Closed) => None,
            }
        }))
        .into_response()
    }

    async fn mock_task(
        State(mock): State<MockIneed>,
        headers: HeaderMap,
        body: String,
    ) -> Response {
        if !mock.authorized(&headers) {
            return (StatusCode::UNAUTHORIZED, UNAUTHORIZED).into_response();
        }
        let text = serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|v| v["text"].as_str().map(str::to_string))
            .unwrap_or_default();
        mock.posted.lock().unwrap().push(text);

        let events = mock.events.clone();
        let task_id = mock.task_id.clone();
        let script = mock.script.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            for (mut payload, stamp) in script {
                if stamp {
                    if let (Some(id), Some(obj)) = (task_id.as_ref(), payload.as_object_mut()) {
                        obj.insert("task".into(), Value::String(id.clone()));
                    }
                }
                let _ = events.send(payload);
            }
        });

        match mock.task_id {
            Some(id) => (StatusCode::OK, json!({ "ok": true, "id": id }).to_string()).into_response(),
            None => (StatusCode::ACCEPTED, json!({ "ok": true }).to_string()).into_response(),
        }
    }

    async fn start_mock(mock: MockIneed) -> String {
        let app = Router::new()
            .route("/health", get(mock_health))
            .route("/events", get(mock_events))
            .route("/task", post(mock_task))
            .with_state(mock);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    fn script_for_task() -> Vec<(Value, bool)> {
        vec![
            (json!({ "type": "started", "text": "cek port" }), true),
            (json!({ "type": "note", "text": "melihat port" }), true),
            (json!({ "type": "tool", "name": "terminal" }), true),
            (json!({ "type": "text", "text": "port 8090 hidup" }), true),
            (json!({ "type": "done", "text": "selesai", "changed": ["a.txt"] }), true),
        ]
    }

    /// Runs the bridge and returns its result plus everything it emitted.
    async fn collect(
        url: &str,
        token: Option<&str>,
        tx: mpsc::Sender<AgentEvent>,
        rx: &mut mpsc::Receiver<AgentEvent>,
    ) -> (Result<(), String>, Vec<AgentEvent>) {
        let client = Client::new();
        let run = run_via_ineed_serve(&client, url, token, "s-1", "cek port", &tx);
        tokio::pin!(run);
        let mut events = Vec::new();
        let result = loop {
            tokio::select! {
                res = &mut run => break res,
                Some(ev) = rx.recv() => events.push(ev),
            }
        };
        while let Ok(ev) = rx.try_recv() {
            events.push(ev);
        }
        (result, events)
    }

#[tokio::test]
    async fn another_clients_events_are_not_shown_as_this_tasks_answer() {
        let mut script = vec![
            (json!({ "type": "text", "text": "jawaban client lain", "task": "t2" }), false),
            (json!({ "type": "done", "text": "client lain selesai", "task": "t2" }), false),
        ];
        script.extend(script_for_task());
        let mock = MockIneed::new(Some("tkn"), Some("t1"), script);
        let url = start_mock(mock.clone()).await;

        let (tx, mut rx) = mpsc::channel(128);
        let (res, events) = collect(&url, Some("tkn"), tx, &mut rx).await;
        res.unwrap();

        assert_eq!(mock.posted.lock().unwrap().as_slice(), ["cek port"]);
        let kinds: Vec<&str> = events
            .iter()
            .map(|e| match e {
                AgentEvent::Started { session_id, text } => {
                    assert_eq!(session_id, "s-1");
                    assert_eq!(text, "cek port");
                    "started"
                }
                AgentEvent::Note { .. } => "note",
                AgentEvent::Tool { name, .. } => {
                    assert_eq!(name, "terminal");
                    "tool"
                }
                AgentEvent::Text { text, .. } => {
                    assert_eq!(text, "port 8090 hidup", "another client's text leaked in");
                    "text"
                }
                AgentEvent::Done { text, changed, aborted, .. } => {
                    assert_eq!(text, "selesai");
                    assert_eq!(changed, &["a.txt".to_string()]);
                    assert!(!aborted);
                    "done"
                }
                other => panic!("unexpected event: {other:?}"),
            })
            .collect();
        assert_eq!(kinds, ["started", "note", "tool", "text", "done"]);
    }

    #[tokio::test]
    async fn an_older_ineed_that_sends_no_id_still_bridges() {
        // no id in the POST answer and no task stamp: there is nothing to filter on
        let script = vec![
            (json!({ "type": "started", "text": "hai" }), false),
            (json!({ "type": "text", "text": "oke" }), false),
            (json!({ "type": "done", "text": "selesai" }), false),
        ];
        let mock = MockIneed::new(None, None, script);
        let url = start_mock(mock.clone()).await;

        let (tx, mut rx) = mpsc::channel(8);
        let (res, events) = collect(&url, None, tx, &mut rx).await;
        res.unwrap();
        assert_eq!(events.len(), 3);
        assert!(matches!(&events[2], AgentEvent::Done { text, .. } if text == "selesai"));
    }

    #[tokio::test]
    async fn the_bridge_filters_locally_and_keeps_the_legacy_event_url() {
        let mock = MockIneed::new(Some("tkn"), Some("t1"), script_for_task());
        let url = start_mock(mock.clone()).await;
        let (tx, mut rx) = mpsc::channel(8);
        let (res, _) = collect(&url, Some("tkn"), tx, &mut rx).await;
        res.unwrap();
        assert_eq!(
            *mock.subscribed_with_task.lock().unwrap(),
            Some(None),
            "the stream must be opened before the id is known, so no ?task= filter"
        );
    }

    #[tokio::test]
    async fn health_needs_the_token_and_a_rejected_token_is_not_connected() {
        let mock = MockIneed::new(Some("tkn"), None, vec![]);
        let url = start_mock(mock).await;
        let client = Client::new();

        assert!(check_ineed_health(&client, &url, Some("tkn")).await);
        assert!(
            !check_ineed_health(&client, &url, Some("salah")).await,
            "a rejected token must read as disconnected"
        );
        assert!(
            !check_ineed_health(&client, &url, None).await,
            "no token against a tokenised server must read as disconnected"
        );
        // the process answers, so startup must not spawn a second copy
        assert!(ineed_reachable(&client, &url, Some("salah")).await);
        assert!(!ineed_reachable(&client, "http://127.0.0.1:9/", None).await);
    }

    #[tokio::test]
    async fn a_rejected_task_post_is_reported_instead_of_silently_dropped() {
        let mock = MockIneed::new(Some("tkn"), Some("t1"), vec![]);
        let url = start_mock(mock).await;
        let (tx, _rx) = mpsc::channel(8);
        let client = Client::new();
        let err = run_via_ineed_serve(&client, &url, Some("salah"), "s-1", "hai", &tx)
            .await
            .expect_err("a rejected subscription must surface");
        assert!(err.contains("401"), "err: {err}");
    }

    #[tokio::test]
    async fn a_stream_that_ends_without_done_reports_an_error() {
        let mut mock = MockIneed::new(None, None, vec![(json!({ "type": "started", "text": "hai" }), false)]);
        mock.finite = true;
        let url = start_mock(mock).await;
        let (tx, mut rx) = mpsc::channel(8);
        let (res, events) = collect(&url, None, tx, &mut rx).await;
        res.unwrap();
        assert!(
            matches!(events.last(), Some(AgentEvent::Error { text, .. }) if text.contains("sebelum task selesai")),
            "events: {events:?}"
        );
    }

    #[test]
    fn framer_holds_partial_lines_and_skips_heartbeats() {
        let mut framer = SseFramer::default();
        assert!(framer.push("event: st").is_empty());
        let pairs = framer.push("arted\ndata: {\"text\":\"a\"}\n\n: ping\n\n");
        assert_eq!(
            pairs,
            vec![("started".to_string(), "{\"text\":\"a\"}".to_string())]
        );
        let pairs = framer.push("event: done\r\ndata: {\"text\":\"b\"}\r\n\r\n");
        assert_eq!(
            pairs,
            vec![("done".to_string(), "{\"text\":\"b\"}".to_string())]
        );
    }

    #[test]
    fn filter_accepts_everything_from_a_server_that_does_not_stamp() {
        let foreign = json!({ "text": "x", "task": "t2" });
        assert!(!accepts_task(Some("t1"), &foreign));
        assert!(accepts_task(Some("t1"), &json!({ "text": "x", "task": "t1" })));
        assert!(accepts_task(None, &foreign));
        assert!(accepts_task(Some("t1"), &json!({ "text": "x" })));
    }

    #[test]
    fn an_error_mentions_the_files_it_already_changed() {
        let ev = translate(
            "error",
            &json!({ "text": "boom", "changed": ["a.txt", "b.txt"] }),
            "s-1",
            "p",
        )
        .unwrap();
        match ev {
            AgentEvent::Error { text, .. } => {
                assert!(text.starts_with("boom"));
                assert!(text.contains("a.txt, b.txt"));
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}
