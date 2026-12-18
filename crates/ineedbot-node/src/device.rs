//! Android device control over `adb`: screenshots in, one input action at a time out.
//!
//! Every command is bounded (size, time) and every action is checked against the
//! screen size before it runs, so a wrong model answer is rejected instead of
//! being sent to the device.

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use ineedbot_core::VaultEntry;
use serde::{Deserialize, Serialize};
use std::{
    fs::OpenOptions,
    io::Write,
    path::Path,
    process::Stdio,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{io::AsyncReadExt, process::Command, sync::Mutex};

/// Hard cap on one screenshot, so a broken device cannot fill memory. It is
/// enforced while reading: the reader stops (and the adb process is killed) as
/// soon as the next chunk would pass it.
pub const MAX_SCREENSHOT_BYTES: usize = 8 * 1024 * 1024;
const SCREENSHOT_CHUNK: usize = 64 * 1024;
const SCREENSHOT_TIMEOUT: Duration = Duration::from_secs(20);
const ACTION_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_WAIT_MS: u64 = 5_000;
const MAX_SWIPE_MS: u32 = 3_000;
/// The longest text one `type` action may carry. Longer text is rejected before
/// adb runs, because a huge argument fails as `E2BIG` and would look like a dead
/// device rather than a bad action.
pub const MAX_TYPE_CHARS: usize = 4_000;
/// How long a `type` action waits for the field to take input focus before it
/// types anyway. Only the type path waits at all; it stops as soon as the IME
/// reports focus.
const FOCUS_TIMEOUT: Duration = Duration::from_millis(1_500);
const FOCUS_POLL: Duration = Duration::from_millis(60);
/// Last-resort pause for devices whose `dumpsys input_method` carries none of the
/// markers we know.
const FOCUS_FALLBACK: Duration = Duration::from_millis(120);
const AUDIT_MAX_BYTES: u64 = 512_000;
const AUDIT_KEEP_BYTES: usize = 256_000;
/// Serialises the audit write and the trim that follows it, so two runs writing
/// at the same time cannot drop each other's lines.
static AUDIT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

const CREDENTIAL_TARGET_HINTS: [&str; 8] = [
    "password",
    "passwd",
    "passphrase",
    "pin",
    "otp",
    "kata sandi",
    "secret",
    "token",
];

/// One input action. `serde` shape is the shape the model must answer with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    Tap {
        x: u32,
        y: u32,
    },
    Swipe {
        x1: u32,
        y1: u32,
        x2: u32,
        y2: u32,
        #[serde(default = "default_swipe_ms")]
        duration_ms: u32,
    },
    Type {
        text: String,
        /// What the field is for ("search box", "password"), used by the credential guard.
        #[serde(default)]
        target: Option<String>,
        /// The model marks a field sensitive when it is a credential.
        #[serde(default)]
        sensitive: bool,
        /// Where the field is, when the model knows: the tap that focuses it.
        #[serde(default)]
        x: Option<u32>,
        #[serde(default)]
        y: Option<u32>,
    },
    /// Android key name (`KEYCODE_HOME`) or number (`3`).
    Key {
        key: String,
    },
    /// Positive `dy` scrolls the content up (finger moves up), like a wheel-down.
    Scroll {
        #[serde(default)]
        dy: i32,
        #[serde(default)]
        dx: i32,
    },
    Wait {
        #[serde(default = "default_wait_ms")]
        ms: u64,
    },
    /// Model's terminal answer: nothing more to do.
    Done {
        #[serde(default)]
        note: String,
    },
}

fn default_swipe_ms() -> u32 {
    300
}

fn default_wait_ms() -> u64 {
    800
}

impl Action {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Action::Done { .. })
    }

    /// Text safe to put in an event, a log line or an audit record: never the payload.
    pub fn summary(&self) -> String {
        match self {
            Action::Tap { x, y } => format!("tap {x},{y}"),
            Action::Swipe {
                x1,
                y1,
                x2,
                y2,
                duration_ms,
            } => {
                format!("swipe {x1},{y1} -> {x2},{y2} ({duration_ms}ms)")
            }
            Action::Type { text, target, .. } => {
                let what = target.as_deref().unwrap_or("input");
                format!("type {what} <{} karakter>", text.chars().count())
            }
            Action::Key { key } => format!("key {key}"),
            Action::Scroll { dx, dy } => format!("scroll {dx},{dy}"),
            Action::Wait { ms } => format!("wait {ms}ms"),
            Action::Done { .. } => "done".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceError {
    /// adb missing, device offline, timeout: the run cannot continue.
    Adb(String),
    /// The model pointed outside the screen; reject and let it try again.
    OutOfBounds(String),
    /// The action itself is malformed (empty text, unknown key name).
    Rejected(String),
}

impl DeviceError {
    pub fn is_fatal(&self) -> bool {
        matches!(self, DeviceError::Adb(_))
    }

    pub fn message(&self) -> &str {
        match self {
            DeviceError::Adb(m) | DeviceError::OutOfBounds(m) | DeviceError::Rejected(m) => m,
        }
    }
}

pub fn b64(bytes: &[u8]) -> String {
    B64.encode(bytes)
}

#[derive(Debug, Clone)]
pub struct Screen {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Read PNG width/height out of the IHDR chunk.
pub fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    if bytes.len() < 24 || bytes[..8] != SIG || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    (w > 0 && h > 0).then_some((w, h))
}

/// `adb exec-out` is binary clean on a modern adb, but a pty in the middle still
/// turns every `\n` into `\r\n`; undo exactly that pair and nothing else.
fn normalize_png(bytes: Vec<u8>) -> Vec<u8> {
    if png_dimensions(&bytes).is_some() || !bytes.windows(2).any(|w| w == b"\r\n") {
        return bytes;
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            out.push(b'\n');
            i += 2;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

pub struct AdbDevice {
    adb: String,
    serial: Option<String>,
    size: Mutex<Option<(u32, u32)>>,
}

impl AdbDevice {
    pub fn from_env() -> Self {
        let adb = std::env::var("INEEDBOT_ADB")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "adb".to_string());
        let serial = std::env::var("INEEDBOT_ADB_SERIAL")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        Self::with_binary(adb, serial)
    }

    pub fn with_binary(adb: impl Into<String>, serial: Option<String>) -> Self {
        Self {
            adb: adb.into(),
            serial,
            size: Mutex::new(None),
        }
    }

    pub fn label(&self) -> String {
        match &self.serial {
            Some(s) => format!("{} -s {s}", self.adb),
            None => format!("{} (perangkat pertama)", self.adb),
        }
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.adb);
        if let Some(serial) = &self.serial {
            cmd.arg("-s").arg(serial);
        }
        cmd.kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }

    async fn spawn(&self, args: &[&str]) -> Result<tokio::process::Child, DeviceError> {
        self.command().args(args).spawn().map_err(|e| {
            DeviceError::Adb(format!(
                "adb tidak bisa dijalankan ({}): {e}",
                self.adb
            ))
        })
    }

    async fn run(
        &self,
        args: &[&str],
        timeout: Duration,
    ) -> Result<std::process::Output, DeviceError> {
        let mut cmd = Command::new(&self.adb);
        if let Some(serial) = &self.serial {
            cmd.arg("-s").arg(serial);
        }
        cmd.args(args).kill_on_drop(true);
        let fut = cmd.output();
        match tokio::time::timeout(timeout, fut).await {
            Ok(Ok(out)) => Ok(out),
            Ok(Err(e)) => Err(DeviceError::Adb(format!(
                "adb tidak bisa dijalankan ({}): {e}",
                self.adb
            ))),
            Err(_) => Err(DeviceError::Adb(format!(
                "adb tidak menjawab dalam {} detik",
                timeout.as_secs()
            ))),
        }
    }

    fn adb_error(&self, what: &str, stderr: &[u8], stdout: &[u8]) -> DeviceError {
        let stderr = String::from_utf8_lossy(stderr);
        let stdout = String::from_utf8_lossy(stdout);
        let detail = if stderr.trim().is_empty() {
            stdout
        } else {
            stderr
        };
        let detail: String = detail.trim().chars().take(300).collect();
        let lower = detail.to_ascii_lowercase();
        if lower.contains("no devices")
            || lower.contains("device not found")
            || lower.contains("device offline")
            || lower.contains("unauthorized")
        {
            return DeviceError::Adb(format!(
                "perangkat Android tidak terhubung ({}) — jalankan `adb devices` dan pastikan emulator-5554 online",
                detail
            ));
        }
        DeviceError::Adb(format!("{what} gagal: {detail}"))
    }

    /// One screenshot, bounded in size and in time. The outer timeout is the hard
    /// stop: it also covers waiting for the pipes to close, which a stray adb
    /// child could otherwise hold forever.
    pub async fn screenshot(&self) -> Result<Screen, DeviceError> {
        let hard_stop = SCREENSHOT_TIMEOUT + Duration::from_secs(2);
        match tokio::time::timeout(hard_stop, self.screencap()).await {
            Ok(result) => result,
            Err(_) => Err(DeviceError::Adb(format!(
                "adb tidak menjawab dalam {} detik",
                SCREENSHOT_TIMEOUT.as_secs()
            ))),
        }
    }

    async fn screencap(&self) -> Result<Screen, DeviceError> {
        let mut child = self.spawn(&["exec-out", "screencap", "-p"]).await?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| DeviceError::Adb("screencap tanpa stdout".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| DeviceError::Adb("screencap tanpa stderr".into()))?;

        // stderr stays small in practice; read it aside so a chatty adb cannot
        // block the child while we are reading stdout.
        let stderr_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = stderr.take(64 * 1024).read_to_end(&mut buf).await;
            buf
        });

        let mut png = Vec::new();
        let mut chunk = vec![0u8; SCREENSHOT_CHUNK];
        let collect = async {
            loop {
                let read = stdout
                    .read(&mut chunk)
                    .await
                    .map_err(|e| DeviceError::Adb(format!("screencap gagal dibaca: {e}")))?;
                if read == 0 {
                    return Ok(());
                }
                if png.len() + read > MAX_SCREENSHOT_BYTES {
                    return Err(DeviceError::Adb(format!(
                        "tangkapan layar melebihi batas {MAX_SCREENSHOT_BYTES} byte"
                    )));
                }
                png.extend_from_slice(&chunk[..read]);
            }
        };
        let read_result = match tokio::time::timeout(SCREENSHOT_TIMEOUT, collect).await {
            Ok(result) => result,
            Err(_) => Err(DeviceError::Adb(format!(
                "adb tidak menjawab dalam {} detik",
                SCREENSHOT_TIMEOUT.as_secs()
            ))),
        };

        // Nothing may outlive the call: kill on any failure (cap or timeout), and
        // reap on success so the exit status is honest.
        let status = match read_result {
            Ok(()) => match tokio::time::timeout(Duration::from_secs(2), child.wait()).await {
                Ok(Ok(status)) => Some(status),
                _ => {
                    let _ = child.start_kill();
                    let _ = child.wait().await;
                    None
                }
            },
            Err(err) => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                return Err(err);
            }
        };
        let stderr = drain(stderr_task).await;

        match status {
            Some(status) if status.success() => {}
            Some(_) => return Err(self.adb_error("screencap", &stderr, &png)),
            None => {
                return Err(DeviceError::Adb(
                    "screencap tidak selesai; perangkat tidak mengirim hasil".into(),
                ))
            }
        }

        if png.is_empty() {
            return Err(DeviceError::Adb(
                "screencap tidak mengembalikan data apa pun".to_string(),
            ));
        }
        let png = normalize_png(png);
        let (width, height) = png_dimensions(&png).ok_or_else(|| {
            DeviceError::Adb("screencap tidak mengembalikan PNG yang valid".into())
        })?;
        let mut size = self.size.lock().await;
        *size = Some((width, height));
        Ok(Screen { png, width, height })
    }

    pub async fn screen_size(&self) -> Option<(u32, u32)> {
        if let Some(size) = *self.size.lock().await {
            return Some(size);
        }
        let out = self
            .run(&["shell", "wm", "size"], ACTION_TIMEOUT)
            .await
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        // "Physical size: 1080x2400" or "Override size: 1080x2340" (the latter wins).
        let mut found = None;
        for line in text.lines() {
            let Some(raw) = line.rsplit(':').next().map(str::trim) else {
                continue;
            };
            let Some((w, h)) = raw.split_once('x') else {
                continue;
            };
            if let (Ok(w), Ok(h)) = (w.trim().parse::<u32>(), h.trim().parse::<u32>()) {
                found = Some((w, h));
            }
        }
        if let Some(size) = found {
            *self.size.lock().await = Some(size);
        }
        found
    }

    async fn input(&self, args: &[&str]) -> Result<(), DeviceError> {
        let mut full = vec!["shell", "input"];
        full.extend_from_slice(args);
        let out = self.run(&full, ACTION_TIMEOUT).await?;
        if !out.status.success() {
            return Err(self.adb_error("input", &out.stderr, &out.stdout));
        }
        Ok(())
    }

    /// Runs one action. Out-of-screen and malformed actions are rejected before
    /// anything reaches the device.
    pub async fn execute(&self, action: &Action) -> Result<String, DeviceError> {
        match action {
            Action::Tap { x, y } => {
                self.check_point(*x, *y).await?;
                self.input(&["tap", &x.to_string(), &y.to_string()]).await?;
                Ok(format!("tap {x},{y}"))
            }
            Action::Swipe {
                x1,
                y1,
                x2,
                y2,
                duration_ms,
            } => {
                self.check_point(*x1, *y1).await?;
                self.check_point(*x2, *y2).await?;
                let ms = (*duration_ms).clamp(100, MAX_SWIPE_MS).to_string();
                self.input(&[
                    "swipe",
                    &x1.to_string(),
                    &y1.to_string(),
                    &x2.to_string(),
                    &y2.to_string(),
                    &ms,
                ])
                .await?;
                Ok(format!("swipe {x1},{y1} -> {x2},{y2}"))
            }
            Action::Type { text, x, y, .. } => self.type_text(text, *x, *y).await,
            Action::Key { key } => {
                let key = key.trim();
                let valid = key
                    .strip_prefix("KEYCODE_")
                    .map(|rest| {
                        !rest.is_empty()
                            && rest
                                .chars()
                                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
                    })
                    .unwrap_or_else(|| !key.is_empty() && key.chars().all(|c| c.is_ascii_digit()));
                if !valid {
                    return Err(DeviceError::Rejected(format!(
                        "nama tombol tidak dikenal: {key} (pakai KEYCODE_HOME atau nomor keycode)"
                    )));
                }
                self.input(&["keyevent", key]).await?;
                Ok(format!("key {key}"))
            }
            Action::Scroll { dx, dy } => {
                let (w, h) = self
                    .screen_size()
                    .await
                    .ok_or_else(|| DeviceError::Adb("ukuran layar tidak diketahui".into()))?;
                if *dy == 0 && *dx == 0 {
                    return Err(DeviceError::Rejected("scroll tanpa arah".into()));
                }
                let (w, h) = (w.max(2) as i32, h.max(2) as i32);
                let (cx, cy) = (w / 2, h / 2);
                // A gesture of `shift` pixels is drawn around the centre, so both
                // ends stay on screen only up to twice the distance from centre to
                // the nearer edge. Nothing is cut in half: the axis keeps its
                // requested travel up to the real screen edge.
                let max_shift_x = 2 * cx.min(w - 1 - cx);
                let max_shift_y = 2 * cy.min(h - 1 - cy);
                let shift_x = (*dx).clamp(-max_shift_x, max_shift_x);
                let shift_y = (*dy).clamp(-max_shift_y, max_shift_y);
                let x1 = (cx - shift_x / 2).clamp(0, w - 1);
                let y1 = (cy - shift_y / 2).clamp(0, h - 1);
                let x2 = (cx + shift_x / 2).clamp(0, w - 1);
                let y2 = (cy + shift_y / 2).clamp(0, h - 1);
                self.input(&[
                    "swipe",
                    &x1.to_string(),
                    &y1.to_string(),
                    &x2.to_string(),
                    &y2.to_string(),
                    "300",
                ])
                .await?;
                Ok(format!("scroll {shift_x},{shift_y}"))
            }
            Action::Wait { ms } => {
                tokio::time::sleep(Duration::from_millis((*ms).min(MAX_WAIT_MS))).await;
                Ok(format!("wait {}ms", (*ms).min(MAX_WAIT_MS)))
            }
            Action::Done { .. } => Ok("selesai".to_string()),
        }
    }

    /// Typing needs the field focused before the first character goes out, or
    /// that character is dropped. Tap the field when we know where it is, wait
    /// for the IME to report a focused connection (bounded), type, then read the
    /// field back and retry once if the text did not land as a whole.
    async fn type_text(
        &self,
        text: &str,
        x: Option<u32>,
        y: Option<u32>,
    ) -> Result<String, DeviceError> {
        if text.trim().is_empty() {
            return Err(DeviceError::Rejected("teks yang diketik kosong".into()));
        }
        let chars = text.chars().count();
        if chars > MAX_TYPE_CHARS {
            return Err(DeviceError::Rejected(format!(
                "teks {chars} karakter melebihi batas {MAX_TYPE_CHARS}"
            )));
        }
        let escaped = adb_text_arg(text);

        self.focus_field(x, y).await?;
        let before = self.focused_field_text().await;
        self.input(&["text", &escaped]).await?;
        let mut after = self.focused_field_text().await;
        let mut attempts = 1;
        let Some(before) = before else {
            // No readable field, so there is nothing to compare against; say so
            // instead of claiming the text landed.
            return Ok(format!("mengetik {chars} karakter (tidak bisa diverifikasi)"));
        };

        if !field_holds(after.as_deref(), &before, text) {
            if let Some(current) = after.as_deref() {
                let added = added_part(current, &before);
                // The usual failure is lost leading characters: the field holds a
                // suffix of what we sent, so delete exactly that and try again.
                let lost = added.chars().count();
                if lost > 0 && text.ends_with(added) && lost < chars {
                    let mut args = vec!["keyevent"; lost + 1];
                    for slot in args.iter_mut().skip(1) {
                        *slot = "KEYCODE_DEL";
                    }
                    self.input(&args).await?;
                }
            }
            self.focus_field(x, y).await?;
            self.input(&["text", &escaped]).await?;
            attempts += 1;
            after = self.focused_field_text().await;
        }

        if !field_holds(after.as_deref(), &before, text) {
            let read = after
                .as_deref()
                .map(|value| value.chars().count())
                .unwrap_or(0);
            return Err(DeviceError::Rejected(format!(
                "teks tidak masuk utuh ke kolom setelah {attempts} percobaan: {chars} karakter dikirim, {read} karakter terbaca di kolom"
            )));
        }
        Ok(format!("mengetik {chars} karakter, terverifikasi"))
    }

    /// Taps the field (when its position is known) and waits until the IME
    /// reports focus, at most `FOCUS_TIMEOUT`, then a short fixed fallback.
    async fn focus_field(&self, x: Option<u32>, y: Option<u32>) -> Result<(), DeviceError> {
        if let (Some(x), Some(y)) = (x, y) {
            self.check_point(x, y).await?;
            self.input(&["tap", &x.to_string(), &y.to_string()]).await?;
        }
        let deadline = Instant::now() + FOCUS_TIMEOUT;
        loop {
            if self.ime_focused().await {
                return Ok(());
            }
            if Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(FOCUS_POLL).await;
        }
        // Devices whose dumpsys has no marker we recognise land here; a short
        // delay is all we add, and only on the type path.
        tokio::time::sleep(FOCUS_FALLBACK).await;
        Ok(())
    }

    async fn ime_focused(&self) -> bool {
        let Ok(out) = self
            .run(&["shell", "dumpsys", "input_method"], ACTION_TIMEOUT)
            .await
        else {
            return false;
        };
        out.status.success() && ime_ready(&String::from_utf8_lossy(&out.stdout))
    }

    /// Text of the focused editable field, read through uiautomator. `None` when
    /// the device cannot report it, in which case nothing is claimed either way.
    async fn focused_field_text(&self) -> Option<String> {
        const DUMP: &str = "/sdcard/ineedbot_ui.xml";
        let dumped = self
            .run(&["shell", "uiautomator", "dump", DUMP], ACTION_TIMEOUT)
            .await
            .ok()?;
        if !dumped.status.success() {
            return None;
        }
        let xml = self.run(&["exec-out", "cat", DUMP], ACTION_TIMEOUT).await.ok()?;
        if !xml.status.success() {
            return None;
        }
        focused_editable_text(&String::from_utf8_lossy(&xml.stdout))
    }

    async fn check_point(&self, x: u32, y: u32) -> Result<(), DeviceError> {
        let Some((w, h)) = self.screen_size().await else {
            return Err(DeviceError::Adb(
                "ukuran layar tidak diketahui, tidak bisa memeriksa koordinat".into(),
            ));
        };
        if x >= w || y >= h {
            return Err(DeviceError::OutOfBounds(format!(
                "koordinat {x},{y} di luar layar {w}x{h}"
            )));
        }
        Ok(())
    }
}

/// Whether `dumpsys input_method` reports a field that can take text. Different
/// Android versions print different markers, so any one of them is enough.
pub fn ime_ready(dumpsys: &str) -> bool {
    const MARKERS: [&str; 5] = [
        "mInputShown=true",
        "isInputViewShown=true",
        "mServedInputConnection=android",
        "mServedInputConnection=com",
        "mCurFocusedWindow=Window{",
    ];
    MARKERS.iter().any(|marker| dumpsys.contains(marker))
}

/// Text of the focused `EditText` inside a `uiautomator dump` document.
pub fn focused_editable_text(xml: &str) -> Option<String> {
    for node in xml.split("<node").skip(1) {
        let Some(end) = node.find('>') else {
            continue;
        };
        let attrs = &node[..end];
        if !attrs.contains(r#"focused="true""#) || !attrs.contains("EditText") {
            continue;
        }
        let value = attribute(attrs, "text")?;
        return Some(xml_unescape(&value));
    }
    None
}

fn attribute(attrs: &str, name: &str) -> Option<String> {
    let needle = format!(r#"{name}=""#);
    let start = attrs.find(&needle)? + needle.len();
    let rest = &attrs[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn xml_unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#10;", "\n")
        .replace("&amp;", "&")
}

/// What the field gained, given what it held before.
fn added_part<'a>(after: &'a str, before: &str) -> &'a str {
    after.strip_prefix(before).unwrap_or(after)
}

/// Whether the field now holds the text we sent. `None` means the device could
/// not be read, which is not a failure.
fn field_holds(after: Option<&str>, before: &str, text: &str) -> bool {
    match after {
        None => true,
        Some(after) => added_part(after, before).contains(text) || after.contains(text),
    }
}

/// A killed adb can leave a grandchild holding its stderr pipe, so the drain is
/// bounded too: a stuck pipe must never outlive the call that started it.
async fn drain(task: tokio::task::JoinHandle<Vec<u8>>) -> Vec<u8> {
    match tokio::time::timeout(Duration::from_secs(1), task).await {
        Ok(Ok(buf)) => buf,
        _ => Vec::new(),
    }
}

/// `adb shell` joins its arguments with spaces and hands the result to the
/// device shell, so every word that reaches it is quoted here, once.
///
/// `input` reads `%` + `s` as a space and leaves every other `%` alone (see
/// `InputShellCommand.sendText`), so a literal `%` is passed through unchanged:
/// doubling it would type `%%` on the device.
pub fn adb_text_arg(text: &str) -> String {
    let mut out = String::from("'");
    for ch in text.chars() {
        match ch {
            ' ' => out.push_str("%s"),
            '\'' => out.push_str("'\\''"),
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// Why a `type` action must not run without the person's approval, or `None`.
/// Never returns or logs the text itself.
pub fn credential_block(action: &Action, vault: &[VaultEntry]) -> Option<String> {
    let Action::Type {
        text,
        target,
        sensitive,
        ..
    } = action
    else {
        return None;
    };
    if *sensitive {
        return Some("model menandai kolom ini sensitif (sensitive=true)".to_string());
    }
    if let Some(target) = target {
        let lower = target.to_ascii_lowercase();
        if CREDENTIAL_TARGET_HINTS
            .iter()
            .any(|hint| lower.contains(hint))
        {
            return Some(format!("kolom bertanda kredensial: {target}"));
        }
    }
    for entry in vault {
        let secret = entry.secret.trim();
        if secret.len() >= 4 && text.contains(secret) {
            return Some(format!("teks berisi secret Vault \"{}\"", entry.label));
        }
    }
    None
}

/// One audit line: what ran, when, and how it ended — without the typed payload.
pub fn audit_record(
    session_id: &str,
    step: u32,
    action: &Action,
    outcome: &str,
    detail: &str,
) -> serde_json::Value {
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    serde_json::json!({
        "at": at,
        "session_id": session_id,
        "step": step,
        "action": action.summary(),
        "action_type": action_kind(action),
        "outcome": outcome,
        "detail": detail,
    })
}

pub fn action_kind(action: &Action) -> &'static str {
    match action {
        Action::Tap { .. } => "tap",
        Action::Swipe { .. } => "swipe",
        Action::Type { .. } => "type",
        Action::Key { .. } => "key",
        Action::Scroll { .. } => "scroll",
        Action::Wait { .. } => "wait",
        Action::Done { .. } => "done",
    }
}

pub fn append_audit(workdir: &Path, record: &serde_json::Value) {
    let dir = workdir.join(".ineedbot_state");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("hand_audit.jsonl");
    let mut line = serde_json::to_string(record).unwrap_or_default();
    line.push('\n');
    let _guard = AUDIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = file.write_all(line.as_bytes());
    }
    trim_audit(&path);
}

/// Keeps the audit under its cap without touching anything else: the file is
/// only rewritten once it passes `AUDIT_MAX_BYTES`, and the cut always lands on
/// a line start, never inside a multi-byte character.
fn trim_audit(path: &Path) {
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    if meta.len() <= AUDIT_MAX_BYTES {
        return;
    }
    let Ok(existing) = std::fs::read_to_string(path) else {
        return;
    };
    let keep = existing.len().saturating_sub(AUDIT_KEEP_BYTES);
    let start = line_start_from(&existing, keep);
    let tmp = path.with_extension("jsonl.tmp");
    if std::fs::write(&tmp, &existing[start..]).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

/// First line start at or after `at`, moved off any byte that is not a character
/// boundary.
fn line_start_from(text: &str, at: usize) -> usize {
    let mut i = at.min(text.len());
    while i < text.len() && !text.is_char_boundary(i) {
        i += 1;
    }
    match text[i..].find('\n') {
        Some(pos) => i + pos + 1,
        None => i,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault(secret: &str) -> Vec<VaultEntry> {
        vec![VaultEntry {
            id: "v1".into(),
            label: "Gmail".into(),
            key_name: "SMTP_PASS".into(),
            secret: secret.into(),
            scope: "shared".into(),
            agent_id: None,
        }]
    }

    #[test]
    fn action_json_roundtrip() {
        let action: Action = serde_json::from_str(r#"{"type":"tap","x":12,"y":34}"#).unwrap();
        assert_eq!(action, Action::Tap { x: 12, y: 34 });

        let done: Action = serde_json::from_str(r#"{"type":"done","note":"selesai"}"#).unwrap();
        assert!(done.is_terminal());

        let swipe: Action =
            serde_json::from_str(r#"{"type":"swipe","x1":1,"y1":2,"x2":3,"y2":4}"#).unwrap();
        assert!(matches!(
            swipe,
            Action::Swipe {
                duration_ms: 300,
                ..
            }
        ));
    }

    #[test]
    fn unknown_action_type_is_rejected() {
        let err = serde_json::from_str::<Action>(r#"{"type":"click","x":1,"y":1}"#);
        assert!(err.is_err());
    }

    #[test]
    fn summary_never_leaks_typed_text() {
        let action = Action::Type {
            text: "hunter2-rahasia".into(),
            target: Some("password".into()),
            sensitive: true,
        x: None,
        y: None,
        };
        let summary = action.summary();
        assert!(!summary.contains("hunter2"));
        assert!(summary.contains("password"));
    }

    #[test]
    fn credential_guard_flags_vault_secrets_and_password_fields() {
        let secret_action = Action::Type {
            text: "login hunter2".into(),
            target: None,
            sensitive: false,
        x: None,
        y: None,
        };
        assert!(credential_block(&secret_action, &vault("hunter2")).is_some());

        let password_field = Action::Type {
            text: "apa saja".into(),
            target: Some("Kata Sandi".into()),
            sensitive: false,
        x: None,
        y: None,
        };
        // lowercase hint match on a mixed-case target
        assert!(credential_block(&password_field, &[]).is_some());

        let sensitive = Action::Type {
            text: "1234".into(),
            target: None,
            sensitive: true,
        x: None,
        y: None,
        };
        assert!(credential_block(&sensitive, &[]).is_some());

        let plain = Action::Type {
            text: "pengaturan".into(),
            target: Some("kotak pencarian".into()),
            sensitive: false,
        x: None,
        y: None,
        };
        assert!(credential_block(&plain, &vault("hunter2")).is_none());
    }

    #[test]
    fn png_dimensions_are_read_from_the_header() {
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&1080u32.to_be_bytes());
        png.extend_from_slice(&2400u32.to_be_bytes());
        assert_eq!(png_dimensions(&png), Some((1080, 2400)));
        assert_eq!(png_dimensions(b"bukan png"), None);
    }

    #[test]
    fn crlf_mangled_screenshots_are_repaired() {
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&720u32.to_be_bytes());
        png.extend_from_slice(&1280u32.to_be_bytes());
        let mut mangled = Vec::new();
        for b in png {
            if b == b'\n' {
                mangled.push(b'\r');
            }
            mangled.push(b);
        }
        assert_eq!(png_dimensions(&mangled), None);
        assert_eq!(png_dimensions(&normalize_png(mangled)), Some((720, 1280)));
    }

    #[test]
    fn text_is_shell_quoted_with_percent_s_spaces() {
        assert_eq!(adb_text_arg("buka pengaturan"), "'buka%spengaturan'");
        assert_eq!(adb_text_arg("it's fine"), "'it'\\''s%sfine'");
        assert_eq!(adb_text_arg("a;rm -rf /"), "'a;rm%s-rf%s/'");
        assert_eq!(adb_text_arg("100%"), "'100%'");
        assert_eq!(adb_text_arg(" --version"), "'%s--version'");
    }

    #[cfg(unix)]
    struct FakeAdb {
        dir: std::path::PathBuf,
        log: std::path::PathBuf,
    }

    #[cfg(unix)]
    impl FakeAdb {
        /// A stand-in `adb` that records every call and then runs `body`.
        fn with_body(body: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("ineedbot-adb-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            let log = dir.join("adb.log");
            let script = dir.join("adb.sh");
            let text = format!(
                "#!/usr/bin/env bash\nprintf '%s\\n' \"$*\" >> '{}'\n{}",
                log.display(),
                body
            );
            std::fs::write(&script, text).unwrap();
            let mut perms = std::fs::metadata(&script).unwrap().permissions();
            std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
            std::fs::set_permissions(&script, perms).unwrap();
            Self { dir, log }
        }

        fn with_screen_size() -> Self {
            Self::with_body(
                "case \"$*\" in\n  *'wm size'*) printf 'Physical size: 1080x2400\\n' ;;\nesac\n",
            )
        }

        fn device(&self) -> AdbDevice {
            AdbDevice::with_binary(self.dir.join("adb.sh").display().to_string(), None)
        }

        fn calls(&self) -> Vec<String> {
            std::fs::read_to_string(&self.log)
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect()
        }
    }

    #[cfg(unix)]
    impl Drop for FakeAdb {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn typed_text_reaches_adb_as_one_quoted_argument() {
        let fake = FakeAdb::with_screen_size();
        let text = "it's; rm -rf / $(reboot)";
        fake.device()
            .execute(&Action::Type {
                text: text.into(),
                target: None,
                sensitive: false,
            x: None,
            y: None,
            })
            .await
            .expect("type must run");
        let sent: Vec<String> = fake
            .calls()
            .into_iter()
            .filter(|call| call.contains("input text"))
            .collect();
        assert_eq!(
            sent,
            vec!["shell input text 'it'\\''s;%srm%s-rf%s/%s$(reboot)'".to_string()],
            "the whole text must stay a single, quoted argument"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_percent_sign_is_passed_through_once() {
        let fake = FakeAdb::with_screen_size();
        fake.device()
            .execute(&Action::Type {
                text: "diskon 100%".into(),
                target: None,
                sensitive: false,
            x: None,
            y: None,
            })
            .await
            .expect("type must run");
        let sent: Vec<String> = fake
            .calls()
            .into_iter()
            .filter(|call| call.contains("input text"))
            .collect();
        assert_eq!(
            sent,
            vec!["shell input text 'diskon%s100%'".to_string()],
            "input replaces %s with a space and leaves a lone % alone"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn scroll_travels_the_requested_distance_across_the_screen() {
        let fake = FakeAdb::with_screen_size();
        let device = fake.device();

        device
            .execute(&Action::Scroll { dx: 800, dy: 0 })
            .await
            .unwrap();
        assert_eq!(
            fake.calls().last().unwrap(),
            "shell input swipe 140 1200 940 1200 300",
            "dx=800 must move 800 px across the middle, not 270 px in the left half"
        );

        device
            .execute(&Action::Scroll { dx: 0, dy: 1000 })
            .await
            .unwrap();
        assert_eq!(
            fake.calls().last().unwrap(),
            "shell input swipe 540 700 540 1700 300"
        );

        // An oversized request stops at the screen edge instead of leaving it.
        device
            .execute(&Action::Scroll { dx: 0, dy: 5000 })
            .await
            .unwrap();
        let last = fake.calls().last().unwrap().clone();
        let points: Vec<i32> = last
            .split(' ')
            .filter_map(|part| part.parse::<i32>().ok())
            .collect();
        assert!(
            points[0] >= 0 && points[1] >= 0 && points[2] < 1080 && points[3] < 2400,
            "{last}"
        );
        assert!(points[3] > points[1], "a positive dy must move down: {last}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn text_longer_than_the_cap_is_rejected_without_running_adb() {
        let fake = FakeAdb::with_screen_size();
        let err = fake
            .device()
            .execute(&Action::Type {
                text: "a".repeat(MAX_TYPE_CHARS + 1),
                target: None,
                sensitive: false,
            x: None,
            y: None,
            })
            .await
            .expect_err("must be rejected");
        assert!(!err.is_fatal(), "{}", err.message());
        assert!(err.message().contains("melebihi batas"), "{}", err.message());
        assert!(fake.calls().is_empty(), "{:?}", fake.calls());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn key_names_are_validated_before_adb_runs() {
        let fake = FakeAdb::with_screen_size();
        let device = fake.device();
        let err = device
            .execute(&Action::Key {
                key: "KEYCODE_HOME; reboot".into(),
            })
            .await
            .expect_err("must be rejected");
        assert!(
            err.message().contains("nama tombol tidak dikenal"),
            "{}",
            err.message()
        );
        assert!(fake.calls().is_empty(), "{:?}", fake.calls());

        device
            .execute(&Action::Key {
                key: "KEYCODE_HOME".into(),
            })
            .await
            .unwrap();
        assert_eq!(
            fake.calls().last().unwrap(),
            "shell input keyevent KEYCODE_HOME"
        );
    }

    /// A fake adb with a text field: tapping focuses it, `dumpsys` reports the
    /// focus, uiautomator reports the field, and `input text` appends to it.
    #[cfg(unix)]
    fn keyboard_adb(drop_first_char: bool) -> FakeAdb {
        let body = format!(
            r#"dir="$(dirname "$0")"
touch "$dir/focus" "$dir/text"
case "$*" in
  *"dumpsys input_method"*)
    if [ "$(cat "$dir/focus")" = "1" ]; then
      printf 'mInputShown=true\nmServedInputConnection=android.view.inputmethod.InputConnectionImpl@1\n'
    else
      printf 'mInputShown=false\nmServedInputConnection=null\n'
    fi ;;
  *'wm size'*) printf 'Physical size: 1080x2400\n' ;;
  *"uiautomator dump"*) echo "UI hierchary dumped to: /sdcard/ineedbot_ui.xml" ;;
  *"exec-out cat"*) printf '<hierarchy><node class="android.widget.EditText" text="%s" focused="true"/></hierarchy>\n' "$(cat "$dir/text")" ;;
  *"input tap"*) echo 1 > "$dir/focus" ;;
  *"input text"*)
    arg="${{@: -1}}"
    value=$(printf '%s' "$arg" | sed -e "s/'\\\\''/'/g" -e "s/%s/ /g" -e "s/^'//" -e "s/'$//")
    n=$(( $(cat "$dir/attempts" 2>/dev/null || echo 0) + 1 ))
    echo "$n" > "$dir/attempts"
    if [ {drop_first_char} = true ] && [ "$n" -le 1 ]; then value="${{value:1}}"; fi
    printf '%s' "$value" >> "$dir/text" ;;
  *"input keyevent"*)
    n=$(printf '%s' "$*" | grep -o KEYCODE_DEL | wc -l)
    current="$(cat "$dir/text")"
    keep=$(( ${{#current}} - n )); [ $keep -lt 0 ] && keep=0
    printf '%s' "${{current:0:$keep}}" > "$dir/text" ;;
esac
"#,
            drop_first_char = if drop_first_char { "true" } else { "false" }
        );
        FakeAdb::with_body(&body)
    }

    #[cfg(unix)]
    fn field_text(fake: &FakeAdb) -> String {
        std::fs::read_to_string(fake.dir.join("text")).unwrap_or_default()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn typing_retries_once_when_the_first_character_is_dropped() {
        // The field is focused by the tap, but the first text call still loses a
        // character, exactly as the phone did when the IME was not ready.
        let fake = keyboard_adb(true);
        let detail = fake
            .device()
            .execute(&Action::Type {
                text: "Andi Uji".into(),
                target: Some("nama".into()),
                sensitive: false,
                x: Some(540),
                y: Some(700),
            })
            .await
            .expect("the retry must recover the text");

        assert_eq!(field_text(&fake), "Andi Uji", "field holds {:?}", field_text(&fake));
        assert!(detail.contains("terverifikasi"), "{detail}");
        let sent = fake
            .calls()
            .iter()
            .filter(|call| call.contains("input text"))
            .count();
        assert_eq!(sent, 2, "exactly one retry: {:?}", fake.calls());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn typing_taps_the_field_before_it_sends_text() {
        let fake = keyboard_adb(false);
        fake.device()
            .execute(&Action::Type {
                text: "Andi Uji".into(),
                target: None,
                sensitive: false,
                x: Some(540),
                y: Some(700),
            })
            .await
            .expect("type must run");

        let calls = fake.calls();
        let tap = calls
            .iter()
            .position(|call| call.contains("input tap 540 700"))
            .expect("the field must be tapped");
        let text = calls
            .iter()
            .position(|call| call.contains("input text"))
            .expect("text must be sent");
        assert!(tap < text, "tap must come first: {calls:?}");
        assert!(
            calls.iter().any(|call| call.contains("dumpsys input_method")),
            "focus is polled before typing: {calls:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn typing_stops_waiting_as_soon_as_focus_is_ready() {
        let fake = keyboard_adb(false);
        let started = std::time::Instant::now();
        fake.device()
            .execute(&Action::Type {
                text: "halo".into(),
                target: None,
                sensitive: false,
                x: Some(10),
                y: Some(20),
            })
            .await
            .expect("type must run");
        assert!(
            started.elapsed() < std::time::Duration::from_millis(900),
            "a focused field must not cost the whole timeout: {:?}",
            started.elapsed()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn typing_gives_up_waiting_after_the_focus_timeout() {
        // dumpsys never reports focus: the wait is bounded, and the text is still
        // sent (the verification is what catches a bad result).
        let fake = FakeAdb::with_body(
            "case \"$*\" in\n\
             *'dumpsys input_method'*) printf 'mInputShown=false\\nmServedInputConnection=null\\n' ;;\n\
             *'uiautomator dump'*) : ;;\n\
             *'exec-out cat'*) printf '<hierarchy/>\\n' ;;\n\
             esac\n",
        );
        let started = std::time::Instant::now();
        let detail = fake
            .device()
            .execute(&Action::Type {
                text: "halo".into(),
                target: None,
                sensitive: false,
                x: None,
                y: None,
            })
            .await
            .expect("type must still run");
        let elapsed = started.elapsed();
        assert!(
            elapsed >= std::time::Duration::from_millis(1_400),
            "must wait for focus first: {elapsed:?}"
        );
        assert!(
            elapsed < std::time::Duration::from_millis(3_500),
            "the wait must be bounded: {elapsed:?}"
        );
        assert!(detail.contains("tidak bisa diverifikasi"), "{detail}");
        assert!(fake
            .calls()
            .iter()
            .any(|call| call.contains("input text")));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn other_actions_do_not_wait_for_focus() {
        let fake = keyboard_adb(false);
        let started = std::time::Instant::now();
        fake.device()
            .execute(&Action::Tap { x: 100, y: 200 })
            .await
            .expect("tap must run");
        assert!(
            started.elapsed() < std::time::Duration::from_millis(250),
            "a tap must not inherit the typing pause: {:?}",
            started.elapsed()
        );
        assert!(
            !fake.calls().iter().any(|call| call.contains("dumpsys")),
            "no focus polling outside the type path: {:?}",
            fake.calls()
        );
    }

    #[test]
    fn ime_markers_are_recognised_across_android_versions() {
        assert!(ime_ready("  mInputShown=true\n"));
        assert!(ime_ready("isInputViewShown=true"));
        assert!(ime_ready(
            "mServedInputConnection=android.view.inputmethod.InputConnectionImpl@9"
        ));
        assert!(!ime_ready("mInputShown=false\nmServedInputConnection=null\n"));
        assert!(!ime_ready(""));
    }

    #[test]
    fn the_focused_editable_field_is_read_from_the_dump() {
        let xml = r#"<hierarchy><node class="android.widget.EditText" text="" focused="false"/><node class="android.widget.EditText" text="Andi Uji" focused="true"/><node class="android.widget.Button" text="Simpan" focused="true"/></hierarchy>"#;
        assert_eq!(focused_editable_text(xml).as_deref(), Some("Andi Uji"));
        let escaped = r#"<hierarchy><node class="android.widget.EditText" text="a &amp; b" focused="true"/></hierarchy>"#;
        assert_eq!(focused_editable_text(escaped).as_deref(), Some("a & b"));
        assert_eq!(focused_editable_text("<hierarchy/>"), None);
    }

    #[test]
    fn a_lost_leading_character_is_detected() {
        assert!(!field_holds(Some("ndi Uji"), "", "Andi Uji"));
        assert!(field_holds(Some("Andi Uji"), "", "Andi Uji"));
        assert!(field_holds(Some("Mr. Andi Uji"), "Mr. ", "Andi Uji"));
        assert!(field_holds(None, "", "Andi Uji"));
        assert_eq!(added_part("ndi Uji", ""), "ndi Uji");
        assert_eq!(added_part("Mr. Andi", "Mr. "), "Andi");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_screenshot_stops_at_the_cap_and_kills_adb() {
        let fake = FakeAdb::with_body(
            "case \"$*\" in\n\
             *exec-out*)\n\
             \x20 i=0\n\
             \x20 while [ $i -lt 400 ]; do\n\
             \x20   head -c 262144 /dev/zero\n\
             \x20   i=$((i+1))\n\
             \x20   printf '%s\\n' \"$i\" > \"$(dirname \"$0\")/chunks\"\n\
             \x20   sleep 0.01\n\
             \x20 done ;;\n\
             esac\n",
        );
        let started = std::time::Instant::now();
        let err = fake.device().screenshot().await.expect_err("must be capped");
        assert!(err.is_fatal());
        assert!(
            err.message().contains("melebihi batas"),
            "{}",
            err.message()
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "the cap must bite long before the producer finishes: {:?}",
            started.elapsed()
        );

        let chunk_file = fake.dir.join("chunks");
        let seen = std::fs::read_to_string(&chunk_file).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let later = std::fs::read_to_string(&chunk_file).unwrap();
        assert_eq!(seen, later, "adb was not killed after the cap");
        let chunks: u32 = seen.trim().parse().unwrap();
        assert!(chunks < 400, "read the whole 100 MB stream: {chunks} chunks");
    }

    #[test]
    fn the_audit_cut_never_splits_a_character_or_a_line() {
        let block = format!("{}{}\n", "x".repeat(40), "🔑 kata sandi");
        let text = block.repeat(80);
        for at in 0..text.len() {
            let start = line_start_from(&text, at);
            assert!(
                text.is_char_boundary(start),
                "offset {at} landed inside a character"
            );
            assert!(
                start == text.len() || text[..start].ends_with('\n'),
                "offset {at} did not land on a line start"
            );
            assert!(start >= at);
        }
    }

    #[test]
    fn concurrent_audit_writes_do_not_lose_lines() {
        let dir = std::env::temp_dir().join(format!("ineedbot-audit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut writers = Vec::new();
        for worker in 0..4 {
            let dir = dir.clone();
            writers.push(std::thread::spawn(move || {
                for step in 0..50u32 {
                    let record =
                        audit_record(&format!("t{worker}"), step, &Action::Wait { ms: 0 }, "ok", "tap");
                    append_audit(&dir, &record);
                }
            }));
        }
        for writer in writers {
            writer.join().unwrap();
        }
        let raw =
            std::fs::read_to_string(dir.join(".ineedbot_state").join("hand_audit.jsonl")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(raw.lines().count(), 200, "concurrent writes lost lines");
    }

    #[tokio::test]
    async fn a_missing_adb_binary_is_a_fatal_device_error() {
        let device = AdbDevice::with_binary("/nonexistent/adb-binary", None);
        let err = device.screenshot().await.expect_err("must fail");
        assert!(err.is_fatal());
        assert!(
            err.message().contains("adb tidak bisa dijalankan"),
            "{}",
            err.message()
        );
    }

    #[tokio::test]
    async fn out_of_screen_taps_are_rejected_before_adb_runs() {
        // `true` exits 0 and prints nothing, so `wm size` yields no size and the
        // coordinate check fails closed instead of tapping blindly.
        let device = AdbDevice::with_binary("true", None);
        let err = device
            .execute(&Action::Tap { x: 10, y: 10 })
            .await
            .expect_err("must not tap");
        assert!(err.message().contains("ukuran layar tidak diketahui"));
    }

    #[tokio::test]
    async fn empty_type_is_rejected_without_touching_the_device() {
        let device = AdbDevice::with_binary("/nonexistent/adb-binary", None);
        let err = device
            .execute(&Action::Type {
                text: "   ".into(),
                target: None,
                sensitive: false,
            x: None,
            y: None,
            })
            .await
            .expect_err("must fail");
        assert!(!err.is_fatal(), "{}", err.message());
    }

    #[test]
    fn audit_records_do_not_contain_the_typed_text() {
        let action = Action::Type {
            text: "rahasia-sekali".into(),
            target: Some("password".into()),
            sensitive: true,
        x: None,
        y: None,
        };
        let record = audit_record("s1", 4, &action, "blocked", "butuh persetujuan");
        let raw = record.to_string();
        assert!(!raw.contains("rahasia-sekali"), "{raw}");
        assert!(raw.contains("\"step\":4"));
    }
}
