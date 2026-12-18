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
use tokio::sync::{mpsc, watch};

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
{\"type\":\"type\",\"text\":\"<teks>\",\"target\":\"<nama kolom>\",\"x\":<int>,\"y\":<int>,\"sensitive\":<true bila kolom rahasia>}\n\
{\"type\":\"key\",\"key\":\"KEYCODE_HOME|KEYCODE_BACK|KEYCODE_ENTER|KEYCODE_APP_SWITCH\"}\n\
{\"type\":\"scroll\",\"dy\":<int, positif untuk menggulir ke bawah>}\n\
{\"type\":\"wait\",\"ms\":<int>}\n\
{\"type\":\"done\",\"note\":\"<ringkasan hasil>\"}\n\
Untuk type, sertakan x dan y titik kolom: agent mengetuk kolom itu dulu supaya fokus siap sebelum huruf pertama dikirim. \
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

/// Pulls the single action object out of a model answer.
///
/// The answer must be exactly one JSON object, or exactly one fenced block that
/// holds one. Prose around the object, two objects, or an array is an error: a
/// model that describes an action it did *not* choose must never have it run,
/// so nothing is taken out of surrounding text.
pub fn parse_action(raw: &str) -> Result<(Action, String), String> {
    let text = raw.trim();
    if text.is_empty() {
        return Err("jawaban model kosong".to_string());
    }

    let fences = fenced_blocks(text);
    let candidate = match fences.len() {
        0 => text,
        1 => {
            let (outer_start, outer_end, inner) = fences[0];
            let outside = format!("{}{}", &text[..outer_start], &text[outer_end..]);
            if !outside.trim().is_empty() {
                return Err(format!(
                    "jawaban model memuat tulisan di luar blok JSON ({} karakter); hanya satu objek aksi yang diterima",
                    outside.trim().chars().count()
                ));
            }
            inner.trim()
        }
        n => {
            return Err(format!(
                "jawaban model memuat {n} blok kode; hanya satu blok JSON aksi yang diterima"
            ))
        }
    };

    let objects = balanced_objects(candidate);
    let value: Value = match serde_json::from_str::<Value>(candidate) {
        Ok(value) => value,
        Err(err) => {
            if objects.len() > 1 {
                return Err(format!(
                    "jawaban model memuat {} objek JSON; hanya satu aksi per langkah yang diterima",
                    objects.len()
                ));
            }
            return Err(format!(
                "jawaban model bukan satu objek JSON utuh ({err}); jawaban: {}",
                sample(candidate, 160)
            ));
        }
    };
    if value.is_array() {
        return Err(
            "jawaban model berupa array; hanya satu objek aksi yang diterima".to_string(),
        );
    }
    if !value.is_object() {
        return Err(format!(
            "jawaban model bukan objek JSON; jawaban: {}",
            sample(candidate, 160)
        ));
    }

    let thought = value
        .get("thought")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let action_value = match value.get("action") {
        Some(action) if action.is_object() => action.clone(),
        Some(action) if action.is_array() => {
            return Err(format!(
                "jawaban model memuat {} aksi di dalam \"action\"; hanya satu aksi per langkah yang diterima",
                action.as_array().map(Vec::len).unwrap_or(0)
            ))
        }
        Some(_) => {
            return Err("nilai \"action\" pada jawaban model bukan objek aksi".to_string())
        }
        None => value.clone(),
    };

    match serde_json::from_value::<Action>(action_value) {
        Ok(action) => Ok((action, thought)),
        Err(err) => Err(format!(
            "objek aksi tidak dikenali ({err}); jawaban: {}",
            sample(candidate, 160)
        )),
    }
}

fn sample(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// Fenced code blocks as `(start of fence, end of fence, body)`.
fn fenced_blocks(text: &str) -> Vec<(usize, usize, &str)> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while let Some(open) = text[cursor..].find("```") {
        let outer_start = cursor + open;
        let mut body_start = outer_start + 3;
        if text[body_start..].starts_with("json") {
            body_start += 4;
        }
        let Some(close) = text[body_start..].find("```") else {
            break;
        };
        let body_end = body_start + close;
        let outer_end = body_end + 3;
        out.push((outer_start, outer_end, &text[body_start..body_end]));
        cursor = outer_end;
    }
    out
}

/// Every top-level `{...}` group, outermost first. Used to tell a model that
/// answered with one object from one that answered with several.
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

/// The client closed its socket: record it and leave before the next action
/// reaches the device.
async fn cancelled_stop(
    tx: &mpsc::Sender<AgentEvent>,
    workdir: &Path,
    session_id: &str,
    step: u32,
) {
    let record = audit_record(
        session_id,
        step,
        &Action::Wait { ms: 0 },
        "cancelled",
        "koneksi klien terputus",
    );
    append_audit(workdir, &record);
    stop(
        tx,
        session_id,
        "hand dibatalkan: koneksi klien terputus, tidak ada aksi berikutnya yang dijalankan."
            .to_string(),
    )
    .await;
}

/// Runs the loop until the model says `done`, an action fails fatally, a guard
/// rejects the run, the step budget is spent, or the client goes away.
///
/// `cancel` is the socket's liveness: when it flips to `true` (or its sender is
/// dropped) the loop stops before the next screenshot or action, so a phone is
/// never driven without a client watching.
pub async fn run_hand(
    device: &dyn ScreenDevice,
    model: &dyn VisionModel,
    workdir: &Path,
    run: &HandRun,
    tx: &mpsc::Sender<AgentEvent>,
    mut cancel: watch::Receiver<bool>,
) {
    let session_id = run.session_id.clone();
    let max_steps = run.max_steps.clamp(1, MAX_STEPS_LIMIT);
    let every = run.screenshot_every.clamp(1, SCREENSHOT_EVERY_LIMIT);
    // One approval covers one credential `type` action, not the whole run.
    let mut approvals_left = u32::from(run.approved);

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
        if *cancel.borrow() {
            cancelled_stop(tx, workdir, &session_id, step).await;
            return;
        }

        let shot = tokio::select! {
            biased;
            _ = cancel.changed() => None,
            shot = device.screenshot() => Some(shot),
        };
        let Some(shot) = shot else {
            cancelled_stop(tx, workdir, &session_id, step).await;
            return;
        };
        let screen = match shot {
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

        let decided = tokio::select! {
            biased;
            _ = cancel.changed() => None,
            decided = model.decide(ModelPrompt {
                goal: &run.goal,
                screen: &screen,
                history: &history,
            }) => Some(decided),
        };
        let Some(decided) = decided else {
            cancelled_stop(tx, workdir, &session_id, step).await;
            return;
        };
        let answer = match decided {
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
                // The audit keeps the answer's length only: its text can quote the
                // screen or the typed payload.
                let record = audit_record(
                    &session_id,
                    step,
                    &Action::Wait { ms: 0 },
                    "invalid_model_answer",
                    format!(
                        "jawaban model {} karakter tidak bisa diparse",
                        answer.chars().count()
                    )
                    .as_str(),
                );
                append_audit(workdir, &record);
                stop(
                    tx,
                    &session_id,
                    format!(
                        "hand berhenti di langkah {step}: model tidak mengembalikan satu objek JSON aksi yang valid ({err}). Tidak ada aksi yang dijalankan."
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
            if approvals_left == 0 {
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
                        "aksi langkah {step} ditolak: {reason}. Satu persetujuan hanya berlaku untuk satu aksi type sensitif; minta persetujuan baru dari UI ponsel."
                    ),
                )
                .await;
                return;
            }
            approvals_left -= 1;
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

        let acted = tokio::select! {
            biased;
            _ = cancel.changed() => None,
            acted = device.run_action(&action) => Some(acted),
        };
        let Some(acted) = acted else {
            cancelled_stop(tx, workdir, &session_id, step).await;
            return;
        };
        match acted {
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
        /// When set, the first action "closes the client": the cancel flag flips
        /// to true while that action is running.
        cancel_on_action: Mutex<Option<watch::Sender<bool>>>,
    }

    impl FakeDevice {
        fn new() -> Self {
            Self {
                screenshots: Mutex::new(0),
                actions: Mutex::new(vec![]),
                fail_with: None,
                cancel_on_action: Mutex::new(None),
            }
        }

        fn failing(err: DeviceError) -> Self {
            Self {
                fail_with: Some(err),
                ..Self::new()
            }
        }

        fn cancelling(sender: watch::Sender<bool>) -> Self {
            let device = Self::new();
            *device.cancel_on_action.lock().unwrap() = Some(sender);
            device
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
                if let Some(sender) = self.cancel_on_action.lock().unwrap().take() {
                    let _ = sender.send(true);
                }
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
        let (_cancel_sender, cancel) = watch::channel(false);
        collect_with_cancel(device, model, run, cancel).await
    }

    async fn collect_with_cancel(
        device: &dyn ScreenDevice,
        model: &dyn VisionModel,
        run: &HandRun,
        cancel: watch::Receiver<bool>,
    ) -> Vec<AgentEvent> {
        let dir = std::env::temp_dir().join(format!("ineedbot-cu-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (tx, mut rx) = mpsc::channel::<AgentEvent>(64);
        run_hand(device, model, &dir, run, &tx, cancel).await;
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
        // A described action is not an answer: the loop must never run it.
        let raw = "Saya tidak akan menekan {\"type\":\"tap\",\"x\":999,\"y\":888} di situ.";
        let err = parse_action(raw).unwrap_err();
        assert!(err.contains("bukan satu objek JSON utuh"), "{err}");
    }

    #[test]
    fn prose_without_json_is_an_error() {
        let err = parse_action("Saya rasa kita harus membuka Pengaturan dulu.").unwrap_err();
        assert!(err.contains("bukan satu objek JSON utuh"), "{err}");
    }

    #[test]
    fn json_that_is_not_an_action_is_an_error() {
        let err = parse_action(r#"{"say":"halo"}"#).unwrap_err();
        assert!(err.contains("objek aksi tidak dikenali"), "{err}");
        let err = parse_action(r#"{"type":"double_click","x":1,"y":1}"#).unwrap_err();
        assert!(err.contains("objek aksi tidak dikenali"), "{err}");
    }

    #[test]
    fn two_actions_in_one_answer_are_rejected() {
        let raw = "{\"action\":{\"type\":\"tap\",\"x\":11,\"y\":11}}\n{\"action\":{\"type\":\"tap\",\"x\":22,\"y\":22}}";
        let err = parse_action(raw).unwrap_err();
        assert!(err.contains("2 objek JSON"), "{err}");

        let listed = r#"{"action":[{"type":"tap","x":11,"y":11},{"type":"tap","x":22,"y":22}]}"#;
        let err = parse_action(listed).unwrap_err();
        assert!(err.contains("2 aksi"), "{err}");

        let bare = r#"[{"type":"tap","x":11,"y":11}]"#;
        let err = parse_action(bare).unwrap_err();
        assert!(err.contains("berupa array"), "{err}");
    }

    #[test]
    fn text_outside_the_one_fenced_block_is_rejected() {
        let raw = "ini hasilnya:\n```json\n{\"type\":\"tap\",\"x\":5,\"y\":6}\n```\nmohon dilanjutkan";
        let err = parse_action(raw).unwrap_err();
        assert!(err.contains("di luar blok"), "{err}");

        let two_blocks =
            "```json\n{\"type\":\"tap\",\"x\":5,\"y\":6}\n```\n```json\n{\"type\":\"done\"}\n```";
        let err = parse_action(two_blocks).unwrap_err();
        assert!(err.contains("2 blok kode"), "{err}");
    }

    #[test]
    fn a_fence_with_only_the_object_is_accepted() {
        let raw = "```json\n{\"thought\":\"tekan\",\"action\":{\"type\":\"tap\",\"x\":5,\"y\":6}}\n```";
        let (action, thought) = parse_action(raw).unwrap();
        assert_eq!(action, Action::Tap { x: 5, y: 6 });
        assert_eq!(thought, "tekan");

        let plain = r#"{"type":"tap","x":7,"y":8}"#;
        assert_eq!(parse_action(plain).unwrap().0, Action::Tap { x: 7, y: 8 });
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
            errs[0].contains("tidak mengembalikan satu objek JSON aksi yang valid"),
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

    #[tokio::test]
    async fn a_closed_client_stops_the_loop_before_the_next_action() {
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let device = FakeDevice::cancelling(cancel_tx);
        let model = ScriptedModel::new(vec![
            r#"{"type":"tap","x":1,"y":1}"#,
            r#"{"type":"tap","x":2,"y":2}"#,
            r#"{"type":"tap","x":3,"y":3}"#,
            r#"{"type":"done"}"#,
        ]);
        let events = collect_with_cancel(&device, &model, &run(20, false), cancel_rx).await;
        assert_eq!(
            device.actions().len(),
            1,
            "nothing may run after the client closed: {:?}",
            device.actions()
        );
        let errs = errors(&events);
        assert!(errs.iter().any(|e| e.contains("dibatalkan")), "{errs:?}");
    }

    #[tokio::test]
    async fn one_approval_covers_only_one_credential_action() {
        let device = FakeDevice::new();
        let model = ScriptedModel::new(vec![
            r#"{"action":{"type":"type","text":"hunter2","target":"Password"}}"#,
            r#"{"action":{"type":"type","text":"hunter2","target":"Password"}}"#,
            r#"{"action":{"type":"done"}}"#,
        ]);
        let events = collect(&device, &model, &run(5, true)).await;
        assert_eq!(
            device.actions().len(),
            1,
            "the second secret must need a new approval: {:?}",
            device.actions()
        );
        let errs = errors(&events);
        assert!(
            errs.iter().any(|e| e.contains("Satu persetujuan")),
            "{errs:?}"
        );
    }

    #[tokio::test]
    async fn the_audit_records_only_the_length_of_a_bad_answer() {
        let dir = std::env::temp_dir().join(format!("ineedbot-audit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let device = FakeDevice::new();
        let model = ScriptedModel::new(vec!["kata sandi hunter2 ada di layar ini"]);
        let (tx, mut rx) = mpsc::channel::<AgentEvent>(16);
        let (_cancel_sender, cancel) = watch::channel(false);
        run_hand(&device, &model, &dir, &run(2, false), &tx, cancel).await;
        drop(tx);
        while rx.recv().await.is_some() {}
        let audit =
            std::fs::read_to_string(dir.join(".ineedbot_state").join("hand_audit.jsonl")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(audit.contains("invalid_model_answer"), "{audit}");
        assert!(!audit.contains("hunter2"), "audit leaked the answer: {audit}");
        assert!(audit.contains("karakter tidak bisa diparse"), "{audit}");
    }
}
