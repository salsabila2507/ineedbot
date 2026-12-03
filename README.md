# ineedbot

Aplikasi Android AI agent & remote coding assistant berbasis **Rust + Tauri v2**, terhubung ke **ineedbot-node** (gateway Rust di VPS/server Linux) dan **ineed** (`ineedcodes`), serta mendukung mode **Lokal (BYOK)** langsung dari HP tanpa VPS.

## Fitur Utama

- **Dual Mode (`Lokal` & `Cloud`)**:
  - **Lokal (BYOK)**: Chat AI langsung dari HP ke provider LLM (OpenAI-compatible / Anthropic) menggunakan API key, model, dan `Base URL` sendiri tanpa perlu VPS. Mendukung `AGENT.md` serta lampiran gambar, teks, dan ringkasan isi `.zip`.
  - **Cloud (VPS)**: Terhubung via WebSocket ke `ineedbot-node` di server untuk menjalankan agent coding `ineed` (`ineedcodes`) lengkap dengan akses workspace server.
- **Control Computer dari HP** (mode Cloud):
  - **Terminal**: Eksekusi perintah shell di workspace server.
  - **Files**: Jelajah dan baca file workspace di server, plus ekstraksi aman lampiran `.zip`.
  - **Ports & Preview**: Scan port yang sedang listening di server dan buka preview web lewat reverse proxy `/proxy/:port/`.
- **Automasi & Kustomisasi**:
  - **Agents & `AGENT.md`**: Profil agen, 13 avatar pixel-art bawaan (`hood-0.png`..`hood-12.png`), dan sinkronisasi instruksi `AGENT.md`.
  - **Schedule, Workflows & Marketplace Skills**: Manajemen jadwal tugas, workflow, dan daftar skill dari server.
  - **Thread History & Search**: Riwayat percakapan, pencarian thread, rendering Markdown + tombol Copy, dan indikator langkah (`Thought · N steps`).

## Struktur Workspace

- `crates/ineedbot-core`: Protokol bersama (`AgentMode::Lokal | Cloud`, `CloudProfile`, `AgentProfile`, `AttachmentPayload`, `PortInfo`, `WorkspaceEntry`, `ScheduleJob`, `WorkflowDef`, `SkillItem`, `ClientEnvelope`, `AgentEvent`).
- `crates/ineedbot-node`: Gateway Rust + Axum (HTTP/WebSocket) untuk VPS/Linux yang menjembatani APK ↔ `ineed serve` (`GET /events` SSE + `POST /task`) dengan fallback streaming BYOK, plus endpoint `/health`, `/ws`, dan `/proxy/:port/`.
- `apps/ineedbot-app`: Aplikasi Tauri v2 (Android APK) beserta UI web (`dist/`) dan backend Rust (`src-tauri/`).
- `.github/workflows/build.yml`: Pipeline GitHub Actions untuk test Rust, build `ineedbot-node` (Linux x64), dan build Android ARM64 APK.

---

## Setup di VPS / Server Linux (Non-InstaBox)

### 1. Siapkan `ineed` & `ineedbot-node`
- Pasang `ineed` (`ineedcodes`) di server dan konfigurasi provider/model/API key-nya.
- Build `ineedbot-node` di server (atau ambil artifact `build-vps-node` dari GitHub Actions):
  ```bash
  cargo build -p ineedbot-node --release
  ```
  Binary berada di `target/release/ineedbot-node`.

### 2. Jalankan `ineed serve` (port `7777`)
Jalankan di folder workspace server:
```bash
mkdir -p /data/home/ineedbot
cd /data/home/ineedbot
ineed serve
```
*(Jika `ineed serve` tidak dijalankan, `ineedbot-node` tetap aktif untuk Terminal/Files/Ports dan fallback BYOK, tetapi status `ineed_connected` bernilai `false`.)*

### 3. Jalankan `ineedbot-node` (port `8787`)
Konfigurasi environment variables:
- `INEEDBOT_BIND`: alamat bind server (default `0.0.0.0:8787`)
- `INEEDBOT_TOKEN`: token autentikasi untuk koneksi APK (wajib diset; jika kosong akan dibuat token acak tiap restart)
- `INEEDBOT_WORKDIR`: folder kerja untuk Terminal, Files, Uploads, dan `AGENT.md`
- `INEED_SERVE_URL`: URL `ineed serve` (default `http://127.0.0.1:7777`)
- `INEED_SERVE_TOKEN`: token opsional jika `ineed serve` memakai autentikasi

Contoh menjalankan langsung:
```bash
INEEDBOT_BIND="0.0.0.0:8787" \
INEEDBOT_TOKEN="ganti-dengan-token-rahasia" \
INEEDBOT_WORKDIR="/data/home/ineedbot" \
INEED_SERVE_URL="http://127.0.0.1:7777" \
./target/release/ineedbot-node
```

Verifikasi lokal di server:
```bash
curl http://127.0.0.1:8787/health
```
Pastikan respons mengembalikan `"ok": true` dan `"ineed_connected": true`.

### 4. Contoh `systemd` Service (Opsional)
Simpan sebagai `/etc/systemd/system/ineedbot-node.service`:
```ini
[Unit]
Description=ineedbot-node gateway
After=network.target

[Service]
Type=simple
WorkingDirectory=/data/home/ineedbot
Environment=INEEDBOT_BIND=0.0.0.0:8787
Environment=INEEDBOT_TOKEN=ganti-dengan-token-rahasia
Environment=INEEDBOT_WORKDIR=/data/home/ineedbot
Environment=INEED_SERVE_URL=http://127.0.0.1:7777
ExecStart=/usr/local/bin/ineedbot-node
Restart=always
RestartSec=3

[Install]
WantedBy=multi-user.target
```
Aktifkan dengan:
```bash
sudo systemctl daemon-reload
sudo systemctl enable --now ineedbot-node
```

### 5. Expose ke HTTPS / WebSocket (`wss://`)
Agar APK dapat terhubung dengan aman dari internet, bungkus `127.0.0.1:8787` dengan HTTPS + WebSocket:
- **Menggunakan Caddy** (`/etc/caddy/Caddyfile`):
  ```caddy
  bot.domainkamu.com {
      reverse_proxy 127.0.0.1:8787
  }
  ```
- **Menggunakan Cloudflare Tunnel** (tanpa perlu buka port firewall):
  ```bash
  cloudflared tunnel --url http://127.0.0.1:8787
  ```

---

## Cara Pakai di APK Android

### Koneksi Mode Cloud (VPS)
1. Buka **Server settings** di aplikasi `ineedbot`.
2. Pada bagian **Cloud**, isi:
   - **Endpoint**: URL HTTPS server Anda (misal `https://bot.domainkamu.com`)
   - **Token**: nilai `INEEDBOT_TOKEN` yang diset di server
3. Simpan lalu ubah mode ke **Cloud**.

### Koneksi Mode Lokal (Tanpa VPS)
1. Pastikan mode berada di **Lokal**.
2. Buka **Server settings**, isi **Provider**, **API Key**, **Model**, dan **Base URL** (jika memakai endpoint custom).
3. Gunakan untuk chat langsung dari HP *(menu Terminal, Files, Ports, Schedule, Workflows, dan Marketplace membutuhkan `ineedbot-node` di VPS)*.

---

## Build & Install APK

- **Via GitHub Actions**: push ke branch `main` untuk menjalankan `.github/workflows/build.yml` (`test-rust`, `build-vps-node`, dan `build-android-apk`).
- **Build Lokal** (butuh Android SDK, NDK, dan JDK):
  ```bash
  cd apps/ineedbot-app
  npm install
  npm run android:init
  npm run android:build
  ```
- **Install ke HP via ADB**:
  ```bash
  adb install -r apk-release/ineedbot-arm64-release.apk
  ```
  Jika `adb install` streamed ditolak oleh perangkat tertentu:
  ```bash
  adb push apk-release/ineedbot-arm64-release.apk /data/local/tmp/ineedbot.apk
  adb shell pm install -r /data/local/tmp/ineedbot.apk
  adb shell rm -f /data/local/tmp/ineedbot.apk
  ```
