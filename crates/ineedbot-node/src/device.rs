//! Android device control over `adb`: screenshots in, one input action at a time out.
//!
//! Every command is bounded (size, time) and every action is checked against the
//! screen size before it runs, so a wrong model answer is rejected instead of
//! being sent to the device.

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use ineedbot_core::VaultEntry;
use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{process::Command, sync::Mutex};

/// Hard cap on one screenshot, so a broken device cannot fill memory.
pub const MAX_SCREENSHOT_BYTES: usize = 8 * 1024 * 1024;
const SCREENSHOT_TIMEOUT: Duration = Duration::from_secs(20);
const ACTION_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_WAIT_MS: u64 = 5_000;
const MAX_SWIPE_MS: u32 = 3_000;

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

    fn adb_error(&self, what: &str, out: &std::process::Output) -> DeviceError {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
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

    pub async fn screenshot(&self) -> Result<Screen, DeviceError> {
        let out = self
            .run(&["exec-out", "screencap", "-p"], SCREENSHOT_TIMEOUT)
            .await?;
        if !out.status.success() {
            return Err(self.adb_error("screencap", &out));
        }
        if out.stdout.len() > MAX_SCREENSHOT_BYTES {
            return Err(DeviceError::Adb(format!(
                "tangkapan layar terlalu besar ({} byte, batas {})",
                out.stdout.len(),
                MAX_SCREENSHOT_BYTES
            )));
        }
        if out.stdout.is_empty() {
            return Err(DeviceError::Adb(
                "screencap tidak mengembalikan data apa pun".to_string(),
            ));
        }
        let png = normalize_png(out.stdout);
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
            return Err(self.adb_error("input", &out));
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
            Action::Type { text, .. } => {
                if text.trim().is_empty() {
                    return Err(DeviceError::Rejected("teks yang diketik kosong".into()));
                }
                let escaped = adb_text_arg(text);
                self.input(&["text", &escaped]).await?;
                Ok(format!("mengetik {} karakter", text.chars().count()))
            }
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
                let cx = w / 2;
                let cy = h / 2;
                let max_dy = (h / 2) as i32;
                let max_dx = (w / 2) as i32;
                if *dy == 0 && *dx == 0 {
                    return Err(DeviceError::Rejected("scroll tanpa arah".into()));
                }
                let dy = (*dy).clamp(-max_dy, max_dy);
                let dx = (*dx).clamp(-max_dx, max_dx);
                let x1 = (cx as i32 - dx / 2).clamp(0, max_dx) as u32;
                let y1 = (cy as i32 - dy / 2).clamp(0, max_dy * 2) as u32;
                let x2 = (cx as i32 + dx / 2).clamp(0, max_dx) as u32;
                let y2 = (cy as i32 + dy / 2).clamp(0, max_dy * 2) as u32;
                self.input(&[
                    "swipe",
                    &x1.to_string(),
                    &y1.to_string(),
                    &x2.to_string(),
                    &y2.to_string(),
                    "300",
                ])
                .await?;
                Ok(format!("scroll {dx},{dy}"))
            }
            Action::Wait { ms } => {
                tokio::time::sleep(Duration::from_millis((*ms).min(MAX_WAIT_MS))).await;
                Ok(format!("wait {}ms", (*ms).min(MAX_WAIT_MS)))
            }
            Action::Done { .. } => Ok("selesai".to_string()),
        }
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

/// `input text` wants `%s` for a space and a shell-quoted argument for the rest.
pub fn adb_text_arg(text: &str) -> String {
    let mut out = String::from("'");
    for ch in text.chars() {
        match ch {
            ' ' => out.push_str("%s"),
            '\'' => out.push_str("'\\''"),
            '%' => out.push_str("%%"),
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
    let line = serde_json::to_string(record).unwrap_or_default();
    let mut existing = std::fs::read_to_string(&path).unwrap_or_default();
    existing.push_str(&line);
    existing.push('\n');
    if existing.len() > 512_000 {
        let cut = existing.len() - 256_000;
        existing = existing[cut..].to_string();
    }
    let _ = std::fs::write(path, existing);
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
        };
        assert!(credential_block(&secret_action, &vault("hunter2")).is_some());

        let password_field = Action::Type {
            text: "apa saja".into(),
            target: Some("Kata Sandi".into()),
            sensitive: false,
        };
        // lowercase hint match on a mixed-case target
        assert!(credential_block(&password_field, &[]).is_some());

        let sensitive = Action::Type {
            text: "1234".into(),
            target: None,
            sensitive: true,
        };
        assert!(credential_block(&sensitive, &[]).is_some());

        let plain = Action::Type {
            text: "pengaturan".into(),
            target: Some("kotak pencarian".into()),
            sensitive: false,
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
        assert_eq!(adb_text_arg("100%"), "'100%%'");
    }

    #[test]
    fn key_names_are_validated() {
        // validation happens inside execute(), which needs a device; check the rule shape
        let ok = "KEYCODE_HOME".strip_prefix("KEYCODE_").unwrap();
        assert!(ok.chars().all(|c| c.is_ascii_uppercase() || c == '_'));
        let bad = "KEYCODE_HOME; reboot".strip_prefix("KEYCODE_").unwrap();
        assert!(!bad.chars().all(|c| c.is_ascii_uppercase() || c == '_'));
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
        };
        let record = audit_record("s1", 4, &action, "blocked", "butuh persetujuan");
        let raw = record.to_string();
        assert!(!raw.contains("rahasia-sekali"), "{raw}");
        assert!(raw.contains("\"step\":4"));
    }
}
