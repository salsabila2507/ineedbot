# ineedbot

AI Agent mobile APK (**Tauri v2 + Rust**) yang ringan untuk semua orang, terhubung ke **ineedbot-node** (Rust Gateway di VPS) dan **ineedcodes** (`ineed`).

## Struktur Workspace
- `crates/ineedbot-core`: Protokol bersama (BYOK provider config, custom avatar, VPS profile, streaming `AgentEvent`).
- `crates/ineedbot-node`: Server/gateway Rust untuk VPS (Tencent Cloud) yang menjembatani WebSocket APK ↔ `ineed serve` (`POST /task`, `GET /events`) dan fallback BYOK.
- `apps/ineedbot-app`: Aplikasi Tauri v2 (Android APK + Desktop) dengan UI ala OpenBot, custom avatar, BYOK settings, dan switcher mode `Local` / `VPS`.

## Menjalankan di VPS (Tencent Cloud)
1. Pastikan `ineed` (`ineedcodes`) sudah terpasang dan jalankan:
   ```bash
   ineed serve
   ```
2. Jalankan gateway `ineedbot-node`:
   ```bash
   INEEDBOT_TOKEN="token-rahasia-anda" cargo run -p ineedbot-node --release
   ```

## Build APK Android
- **Via GitHub Actions (hemat storage PC):** push repo ini ke GitHub, workflow `.github/workflows/build.yml` akan otomatis menguji Rust workspace dan membuild `ineedbot-node` (Linux x64) serta Android `.apk`.
- **Lokal:** pastikan Android SDK + NDK + JDK terpasang, lalu di `apps/ineedbot-app`:
  ```bash
  npm install
  npm run android:init
  npm run android:build
  ```
