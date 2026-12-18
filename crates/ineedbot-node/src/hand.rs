//! Hand: look at the screen, ask a vision model for exactly one action,
//! run it, repeat. Bounded by step count and by per-action timeouts, and every
//! action is audited.

use crate::device::{
    action_kind, append_audit, audit_record, credential_block, Action, AdbDevice, DeviceError,
    Screen,
};
use futures_util::future::BoxFuture;
use ineedbot_core::{AgentEvent, ByokConfig, ProviderKind, VaultEntry};
use reqwest::Client;
use serde_json::{json, Value};
use std::{path::Path, time::Duration};
use tokio::sync::mpsc;

const MODEL_TIMEOUT: Duration = Duration::from_secs(75);
const MAX_STEPS_LIMIT: u32 = 50;
const SCREENSHOT_EVERY_LIMIT: u32 = 20;

/// One look at the screen, with whatever the model needs to decide.
pub struct ModelPrompt<'a> {
    pub goal: &'a str,
    pub screen: &'a Screen,
    pub history: &'a [String],
}

pub trait ScreenDevice: Send + Sync {
    fn screenshot<'a>(&'a self) -> BoxFuture<'a, Result<Screen, DeviceError>>;
    fn run_action<'a>(&'a self, action: &'a Action) -> BoxFuture<'a, Result<String, DeviceError>>;
}

impl ScreenDevice for AdbDevice {
    fn screenshot<'a>(&'a self) -> BoxFuture<'a, Result<Screen, DeviceError>> {
        Box::pin(AdbDevice::screenshot(self))
    }

    fn run_action<'a>(&'a self, action: &'a Action) -> BoxFuture<'a, Result<String, DeviceError>> {
        Box::pin(AdbDevice::execute(self, action))
    }
}

pub trait VisionModel: Send + Sync {
    fn decide<'a>(&'a self, prompt: ModelPrompt<'a>) -> BoxFuture<'a, Result<String, String>>;
}

pub struct OpenAiVision {
    client: Client,
    byok: ByokConfig,
}

impl OpenAiVision {
    pub fn new(client: Client, byok: ByokConfig) -> Self {
        Self { client, byok }
    }
}

const SYSTEM_PROMPT: &str = "Anda mengendalikan layar Android. Pada setiap langkah Anda menerima SATU tangkapan layar dan harus memilih TEPAT SATU aksi.\n\
Jawab HANYA dengan satu objek JSON, tanpa teks lain, tanpa blok kode:\n\
{\"thought\":\"<alasan singkat dalam Bahasa Indonesia>\",\"action\":<aksi>}\n\
Aksi yang boleh dipakai:\n\
{\"type\":\"tap\",\"x\":<int>,\"y\":<int>}\n\
{\"type\":\"swipe\",\"x1\":<int>,\"y1\":<int>,\"x2\":<int>,\"y2\":<int>,\"duration_ms\":<int>}\n\
{\"type\":\"type\",\"text\":\"<teks>\",\"target\":\"<nama kolom>\",\"sensitive\":<true bila kolom rahasia>}\n\
{\"type\":\"key\",\"key\":\"KEYCODE_HOME|KEYCODE_BACK|KEYCODE_ENTER|KEYCODE_APP_SWITCH\"}\n\
{\"type\":\"scroll\",\"dy\":<int, positif untuk menggulir ke bawah>}\n\
{\"type\":\"wait\",\"ms\":<int>}\n\
{\"type\":\"done\",\"note\":\"<ringkasan hasil>\"}\n\
Koordinat dalam piksel layar. Setelah aplikasi dibuka atau halaman berganti, gunakan wait lalu periksa lagi. \
Kirim done segera setelah tujuan pada layar sudah tercapai.";

impl VisionModel for OpenAiVision {
    fn decide<'a>(&'a self, prompt: ModelPrompt<'a>) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            let api_key = self.byok.api_key.trim();
            if api_key.is_empty() {
                return Err("API key BYOK kosong; hand butuh kunci model visual".to_string());
            }
            let override_base = self
                .byok
                .base_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if self.byok.provider == ProviderKind::Anthropic && override_base.is_none() {
                return Err(
                    "hand memakai endpoint OpenAI-compatible; untuk provider Anthropic isi base_url yang kompatibel OpenAI"
                        .to_string(),
                );
            }
            let base = override_base
                .unwrap_or_else(|| self.byok.provider.default_base_url())
                .trim_end_matches('/');
            let model = if self.byok.model.trim().is_empty() {
                self.byok.provider.default_model().to_string()
            } else {
                self.byok.model.clone()
            };
            let url = format!("{base}/chat/completions");

            let history = if prompt.history.is_empty() {
                "Belum ada aksi.".to_string()
            } else {
                prompt.history.join("\n")
            };
            let user_text = format!(
                "Tujuan: {}\nUkuran layar: {}x{}\nLangkah sebelumnya:\n{}\nPilih satu aksi JSON sekarang.",
                prompt.goal, prompt.screen.width, prompt.screen.height, history
            );
            let image_url = format!(
                "data:image/png;base64,{}",
                crate::device::b64(&prompt.screen.png)
            );

            let body = json!({
                "model": model,
                "temperature": 0,
                "max_tokens": 600,
                "stream": false,
                "messages": [
                    { "role": "system", "content": SYSTEM_PROMPT },
                    { "role": "user", "content": [
                        { "type": "text", "text": user_text },
                        { "type": "image_url", "image_url": { "url": image_url } }
                    ]}
                ]
            });

            let resp = self
                .client
                .post(&url)
                .bearer_auth(api_key)
                .timeout(MODEL_TIMEOUT)
                .json(&body)
                .send()
                .await
                .map_err(|e| format!("gagal menghubungi model visual: {e}"))?;

            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                let sample: String = text.chars().take(400).collect();
                return Err(format!(
                    "model visual menolak permintaan ({status}): {sample}"
                ));
            }
            let value: Value = serde_json::from_str(&text)
                .map_err(|e| format!("respons model bukan JSON ({e})"))?;
            value["choices"][0]["message"]["content"]
                .as_str()
                .map(str::to_string)
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| "respons model tidak berisi content".to_string())
        })
    }
}

/// What a run needs besides the device and the model.
pub struct HandRun {
    pub session_id: String,
    pub goal: String,
    pub max_steps: u32,
    pub screenshot_every: u32,
    pub approved: bool,
    pub vault: Vec<VaultEntry>,
}

/// Pulls the single action object out of a model answer. Nothing is guessed: an
/// answer without a parseable action is an error.
pub fn parse_action(raw: &str) -> Result<(Action, String), String> {
    let text = raw.trim();
    let mut candidates: Vec<&str> = Vec::new();
    for block in fenced_blocks(text) {
        candidates.push(block);
    }
    candidates.push(text);
    for object in balanced_objects(text) {
        candidates.push(object);
    }

    for candidate in candidates {
        let Ok(value) = serde_json::from_str::<Value>(candidate.trim()) else {
            continue;
        };
        let (action_value, thought) = match value.get("action") {
            Some(action) if action.is_object() => (
                action.clone(),
                value
                    .get("thought")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            ),
            _ => (
                value.clone(),
                value
                    .get("thought")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            ),
        };
        if let Ok(action) = serde_json::from_value::<Action>(action_value) {
            return Ok((action, thought));
        }
    }

    let sample: String = text.chars().take(240).collect();
    Err(format!(
        "tidak ada objek aksi JSON yang valid; jawaban model: {sample}"
    ))
}

fn fenced_blocks(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("```") {
        let after = &rest[start + 3..];
        let after = after.strip_prefix("json").unwrap_or(after);
        match after.find("```") {
            Some(end) => {
                out.push(after[..end].trim());
                rest = &after[end + 3..];
            }
            None => break,
        }
    }
    out
}

/// Every top-level `{...}` group, outermost first, so a JSON object embedded in
/// prose still parses.
fn balanced_objects(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut start = None;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (i, b) in bytes.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if *b == b'\\' {
                escaped = true;
            } else if *b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' => {
                if depth == 0 {
                    start = Some(i);
                }
                depth += 1;
            }
            b'}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    if let Some(s) = start.take() {
                        out.push(&text[s..=i]);
                    }
                }
            }
            _ => {}
        }
    }
    out
}

async fn send(tx: &mpsc::Sender<AgentEvent>, ev: AgentEvent) {
    let _ = tx.send(ev).await;
}

async fn stop(tx: &mpsc::Sender<AgentEvent>, session_id: &str, text: String) {
    send(
        tx,
        AgentEvent::Error {
            session_id: session_id.to_string(),
            text,
        },
    )
    .await;
}

/// Runs the loop until the model says `done`, an action fails fatally, a guard
/// rejects the run, or the step budget is spent.
pub async fn run_hand(
    device: &dyn ScreenDevice,
    model: &dyn VisionModel,
    workdir: &Path,
    run: &HandRun,
    tx: &mpsc::Sender<AgentEvent>,
) {
    let session_id = run.session_id.clone();
    let max_steps = run.max_steps.clamp(1, MAX_STEPS_LIMIT);
    let every = run.screenshot_every.clamp(1, SCREENSHOT_EVERY_LIMIT);

    send(
        tx,
        AgentEvent::Started {
            session_id: session_id.clone(),
            text: run.goal.clone(),
        },
    )
    .await;

    let mut history: Vec<String> = Vec::new();
    let mut executed: Vec<String> = Vec::new();

    for step in 1..=max_steps {
        let screen = match device.screenshot().await {
            Ok(screen) => screen,
            Err(err) => {
                let record = audit_record(
                    &session_id,
                    step,
                    &Action::Wait { ms: 0 },
                    "error",
                    err.message(),
                );
                append_audit(workdir, &record);
                stop(
                    tx,
                    &session_id,
                    format!("hand berhenti: {}. {}", err.message(), adb_hint()),
                )
                .await;
                return;
            }
        };

        if step == 1 || step % every == 0 {
            send(
                tx,
                AgentEvent::HandFrame {
                    session_id: session_id.clone(),
                    image_b64: crate::device::b64(&screen.png),
                    width: screen.width,
                    height: screen.height,
                },
            )
            .await;
        }

        let answer = match model
            .decide(ModelPrompt {
                goal: &run.goal,
                screen: &screen,
                history: &history,
            })
            .await
        {
            Ok(answer) => answer,
            Err(err) => {
                stop(
                    tx,
                    &session_id,
                    format!("hand berhenti di langkah {step}: {err}"),
                )
                .await;
                return;
            }
        };

        let (action, thought) = match parse_action(&answer) {
            Ok(parsed) => parsed,
            Err(err) => {
                let record = audit_record(
                    &session_id,
                    step,
                    &Action::Wait { ms: 0 },
                    "invalid_model_answer",
                    err.as_str(),
                );
                append_audit(workdir, &record);
                stop(
                    tx,
                    &session_id,
                    format!(
                        "hand berhenti di langkah {step}: model tidak mengembalikan JSON aksi yang valid ({err}). Tidak ada aksi yang dijalankan."
                    ),
                )
                .await;
                return;
            }
        };

        send(
            tx,
            AgentEvent::HandStep {
                session_id: session_id.clone(),
                step,
                action: action.summary(),
                note: thought.clone(),
            },
        )
        .await;

        if let Some(reason) = credential_block(&action, &run.vault) {
            if !run.approved {
                let record = audit_record(
                    &session_id,
                    step,
                    &action,
                    "blocked_credentials",
                    reason.as_str(),
                );
                append_audit(workdir, &record);
                stop(
                    tx,
                    &session_id,
                    format!(
                        "aksi langkah {step} ditolak: {reason}. Setujui dulu (approved=true) sebelum mengetik kredensial."
                    ),
                )
                .await;
                return;
            }
            let record = audit_record(
                &session_id,
                step,
                &action,
                "approved_credentials",
                reason.as_str(),
            );
            append_audit(workdir, &record);
        }

        if action.is_terminal() {
            let Action::Done { note } = &action else {
                unreachable!()
            };
            let summary = if note.trim().is_empty() {
                format!("Selesai dalam {step} langkah.")
            } else {
                note.clone()
            };
            let final_screen = device.screenshot().await.ok();
            if let Some(screen) = final_screen {
                send(
                    tx,
                    AgentEvent::HandFrame {
                        session_id: session_id.clone(),
                        image_b64: crate::device::b64(&screen.png),
                        width: screen.width,
                        height: screen.height,
                    },
                )
                .await;
            }
            let record = audit_record(&session_id, step, &action, "done", summary.as_str());
            append_audit(workdir, &record);
            send(
                tx,
                AgentEvent::Done {
                    session_id: session_id.clone(),
                    text: summary,
                    changed: executed,
                    aborted: false,
                },
            )
            .await;
            return;
        }

        match device.run_action(&action).await {
            Ok(detail) => {
                let record = audit_record(&session_id, step, &action, "ok", detail.as_str());
                append_audit(workdir, &record);
                executed.push(format!("{}. {} — {detail}", step, action.summary()));
                history.push(format!("langkah {step}: {} ({detail})", action.summary()));
            }
            Err(err) if err.is_fatal() => {
                let record = audit_record(&session_id, step, &action, "error", err.message());
                append_audit(workdir, &record);
                stop(
                    tx,
                    &session_id,
                    format!(
                        "hand berhenti di langkah {step}: {}. {}",
                        err.message(),
                        adb_hint()
                    ),
                )
                .await;
                return;
            }
            Err(err) => {
                let record = audit_record(&session_id, step, &action, "rejected", err.message());
                append_audit(workdir, &record);
                send(
                    tx,
                    AgentEvent::Note {
                        session_id: session_id.clone(),
                        text: format!("aksi {} ditolak: {}", action_kind(&action), err.message()),
                    },
                )
                .await;
                history.push(format!(
                    "langkah {step}: {} ditolak ({})",
                    action.summary(),
                    err.message()
                ));
            }
        }
    }

    let record = audit_record(
        &session_id,
        max_steps,
        &Action::Wait { ms: 0 },
        "step_limit",
        "batas langkah tercapai",
    );
    append_audit(workdir, &record);
    send(
        tx,
        AgentEvent::Done {
            session_id: session_id.clone(),
            text: format!("Batas {max_steps} langkah tercapai tanpa aksi done; agent berhenti."),
            changed: executed,
            aborted: true,
        },
    )
    .await;
}

fn adb_hint() -> &'static str {
    "Pastikan `adb devices` menampilkan perangkat (mis. emulator-5554) dan adb bisa dijalankan dari server ini."
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct FakeDevice {
        screenshots: Mutex<usize>,
        actions: Mutex<Vec<String>>,
        fail_with: Option<DeviceError>,
    }

    impl FakeDevice {
        fn new() -> Self {
            Self {
                screenshots: Mutex::new(0),
                actions: Mutex::new(vec![]),
                fail_with: None,
            }
        }

        fn failing(err: DeviceError) -> Self {
            Self {
                fail_with: Some(err),
                ..Self::new()
            }
        }

        fn actions(&self) -> Vec<String> {
            self.actions.lock().unwrap().clone()
        }
    }

    impl ScreenDevice for FakeDevice {
        fn screenshot<'a>(&'a self) -> BoxFuture<'a, Result<Screen, DeviceError>> {
            Box::pin(async move {
                if let Some(ref err) = self.fail_with {
                    if matches!(err, DeviceError::Adb(_)) {
                        return Err(err.clone());
                    }
                }
                *self.screenshots.lock().unwrap() += 1;
                Ok(fake_screen())
            })
        }

        fn run_action<'a>(
            &'a self,
            action: &'a Action,
        ) -> BoxFuture<'a, Result<String, DeviceError>> {
            Box::pin(async move {
                self.actions.lock().unwrap().push(action.summary());
                if let Some(ref err) = self.fail_with {
                    if !matches!(err, DeviceError::Adb(_)) {
                        return Err(err.clone());
                    }
                }
                Ok(format!("ok {}", action.summary()))
            })
        }
    }

    struct ScriptedModel {
        answers: Mutex<Vec<String>>,
        calls: Mutex<usize>,
    }

    impl ScriptedModel {
        fn new(answers: Vec<&str>) -> Self {
            Self {
                answers: Mutex::new(answers.into_iter().map(str::to_string).collect()),
                calls: Mutex::new(0),
            }
        }
    }

    impl VisionModel for ScriptedModel {
        fn decide<'a>(&'a self, _prompt: ModelPrompt<'a>) -> BoxFuture<'a, Result<String, String>> {
            Box::pin(async move {
                *self.calls.lock().unwrap() += 1;
                let mut answers = self.answers.lock().unwrap();
                if answers.is_empty() {
                    return Err("model kehabisan jawaban pada skrip uji".to_string());
                }
                Ok(answers.remove(0))
            })
        }
    }

    fn fake_screen() -> Screen {
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&1080u32.to_be_bytes());
        png.extend_from_slice(&2400u32.to_be_bytes());
        Screen {
            png,
            width: 1080,
            height: 2400,
        }
    }

    fn run(max_steps: u32, approved: bool) -> HandRun {
        HandRun {
            session_id: "cu-test".into(),
            goal: "buka Pengaturan".into(),
            max_steps,
            screenshot_every: 1,
            approved,
            vault: vec![VaultEntry {
                id: "v".into(),
                label: "Mail".into(),
                key_name: "PASS".into(),
                secret: "hunter2".into(),
                scope: "shared".into(),
                agent_id: None,
            }],
        }
    }

    async fn collect(
        device: &dyn ScreenDevice,
        model: &dyn VisionModel,
        run: &HandRun,
    ) -> Vec<AgentEvent> {
        let dir = std::env::temp_dir().join(format!("ineedbot-cu-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (tx, mut rx) = mpsc::channel::<AgentEvent>(64);
        run_hand(device, model, &dir, run, &tx).await;
        drop(tx);
        let mut events = vec![];
        while let Some(ev) = rx.recv().await {
            events.push(ev);
        }
        let _ = std::fs::remove_dir_all(&dir);
        events
    }

    fn errors(events: &[AgentEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Error { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn parses_a_fenced_action_with_thought() {
        let raw = "```json\n{\"thought\":\"tekan ikon\",\"action\":{\"type\":\"tap\",\"x\":5,\"y\":6}}\n```";
        let (action, thought) = parse_action(raw).unwrap();
        assert_eq!(action, Action::Tap { x: 5, y: 6 });
        assert_eq!(thought, "tekan ikon");
    }

    #[test]
    fn parses_an_action_object_inside_prose() {
        let raw = "Saya akan menekan tombol. {\"type\":\"key\",\"key\":\"KEYCODE_HOME\"} selesai.";
        let (action, _) = parse_action(raw).unwrap();
        assert_eq!(
            action,
            Action::Key {
                key: "KEYCODE_HOME".into()
            }
        );
    }

    #[test]
    fn prose_without_json_is_an_error() {
        let err = parse_action("Saya rasa kita harus membuka Pengaturan dulu.").unwrap_err();
        assert!(err.contains("tidak ada objek aksi JSON"), "{err}");
    }

    #[test]
    fn json_that_is_not_an_action_is_an_error() {
        let err = parse_action(r#"{"say":"halo"}"#).unwrap_err();
        assert!(err.contains("tidak ada objek aksi JSON"), "{err}");
        let err = parse_action(r#"{"type":"double_click","x":1,"y":1}"#).unwrap_err();
        assert!(err.contains("tidak ada objek aksi JSON"), "{err}");
    }

    #[tokio::test]
    async fn a_non_json_answer_stops_the_run_without_running_anything() {
        let device = FakeDevice::new();
        let model = ScriptedModel::new(vec!["Saya akan membuka Pengaturan."]);
        let events = collect(&device, &model, &run(5, false)).await;
        assert!(device.actions().is_empty(), "no action may run");
        let errs = errors(&events);
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(
            errs[0].contains("tidak mengembalikan JSON aksi yang valid"),
            "{}",
            errs[0]
        );
        assert!(events
            .iter()
            .any(|e| matches!(e, AgentEvent::HandFrame { .. })));
    }

    #[tokio::test]
    async fn done_ends_the_loop_cleanly() {
        let device = FakeDevice::new();
        let model = ScriptedModel::new(vec![
            r#"{"thought":"buka pengaturan","action":{"type":"tap","x":100,"y":200}}"#,
            r#"{"thought":"sudah di About","action":{"type":"done","note":"Menu About terbuka."}}"#,
        ]);
        let events = collect(&device, &model, &run(5, false)).await;
        assert_eq!(device.actions(), vec!["tap 100,200".to_string()]);
        let steps = events
            .iter()
            .filter(|e| matches!(e, AgentEvent::HandStep { .. }))
            .count();
        assert_eq!(steps, 2);
        match events.last().unwrap() {
            AgentEvent::Done { aborted, text, .. } => {
                assert!(!aborted);
                assert!(text.contains("About"), "{text}");
            }
            other => panic!("last event must be done, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn the_step_budget_stops_an_endless_loop() {
        let device = FakeDevice::new();
        let model = ScriptedModel::new(vec![
            r#"{"type":"tap","x":1,"y":1}"#,
            r#"{"type":"tap","x":2,"y":2}"#,
            r#"{"type":"tap","x":3,"y":3}"#,
            r#"{"type":"tap","x":4,"y":4}"#,
        ]);
        let events = collect(&device, &model, &run(3, false)).await;
        assert_eq!(device.actions().len(), 3);
        match events.last().unwrap() {
            AgentEvent::Done { aborted, .. } => assert!(aborted),
            other => panic!("expected done, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn typing_a_vault_secret_without_approval_is_blocked() {
        let device = FakeDevice::new();
        let model = ScriptedModel::new(vec![
            r#"{"action":{"type":"type","text":"hunter2","target":"Password"}}"#,
        ]);
        let events = collect(&device, &model, &run(3, false)).await;
        assert!(device.actions().is_empty());
        let errs = errors(&events);
        assert!(
            errs[0].contains("bertanda kredensial") || errs[0].contains("secret Vault"),
            "{}",
            errs[0]
        );
    }

    #[tokio::test]
    async fn approved_credential_typing_runs_and_stays_out_of_the_events() {
        let device = FakeDevice::new();
        let model = ScriptedModel::new(vec![
            r#"{"action":{"type":"type","text":"hunter2","target":"Password"}}"#,
            r#"{"action":{"type":"done"}}"#,
        ]);
        let events = collect(&device, &model, &run(3, true)).await;
        assert_eq!(device.actions().len(), 1);
        let raw = serde_json::to_string(&events).unwrap();
        assert!(!raw.contains("hunter2"), "secret leaked into events");
    }

    #[tokio::test]
    async fn an_out_of_screen_action_is_reported_and_the_loop_continues() {
        let device = FakeDevice::failing(DeviceError::OutOfBounds(
            "koordinat 5000,5000 di luar layar 1080x2400".into(),
        ));
        let model = ScriptedModel::new(vec![
            r#"{"type":"tap","x":5000,"y":5000}"#,
            r#"{"type":"done","note":"berhenti"}"#,
        ]);
        let events = collect(&device, &model, &run(4, false)).await;
        assert!(errors(&events).is_empty(), "{:?}", errors(&events));
        assert!(events
            .iter()
            .any(|e| matches!(e, AgentEvent::Note { text, .. } if text.contains("di luar layar"))));
        match events.last().unwrap() {
            AgentEvent::Done { aborted, .. } => assert!(!aborted),
            other => panic!("expected done, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_dead_adb_stops_the_run_with_a_clear_error() {
        let device =
            FakeDevice::failing(DeviceError::Adb("perangkat Android tidak terhubung".into()));
        let model = ScriptedModel::new(vec!["{}"]);
        let events = collect(&device, &model, &run(4, false)).await;
        let errs = errors(&events);
        assert_eq!(errs.len(), 1);
        assert!(errs[0].contains("adb devices"), "{}", errs[0]);
    }
}
