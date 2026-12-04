---
name: ineedbot-setup
description: Automatic VPS/server setup, persistent service installation, and pairing guide when given the ineedbot repository (for ineed.codes / AI coding agents).
---

# ineedbot VPS & Mobile Pairing Skill

When the user gives you the `ineedbot` repository on a Linux VPS, InstaBox VM, or local server and asks you to set it up, run it, or connect it to the `ineedbot` Android app, follow these steps automatically without asking the user to run manual setup commands.

## 1. Run the Automated Setup Script
From the repository root, run:
```bash
bash scripts/setup-vps.sh
```
This script automatically:
- Builds `ineedbot-node` in release mode (`cargo build -p ineedbot-node --release`) and installs it to `~/.local/bin/ineedbot-node`.
- Generates and persists a permanent `INEEDBOT_TOKEN` (`inb_...`) in `~/.config/ineedbot/env` (reused across restarts unless `INEEDBOT_TOKEN` is explicitly passed).
- Registers `ineedbot-node` as a persistent `systemd --user` service (with `Restart=always`), or a `@reboot` cron fallback if `systemd` is unavailable.
- At startup, `ineedbot-node` automatically checks `INEED_SERVE_URL` (default `http://127.0.0.1:7777`) and launches `ineed serve` in the background if `ineed` is installed and port `7777` is offline.

## 2. Verify Everything Is Healthy
Check both endpoints:
```bash
curl -s http://127.0.0.1:8787/health
curl -s http://127.0.0.1:7777/health
```
Expected `ineedbot-node` health output:
`{"ineed_connected":true,"node_version":"0.1.0","ok":true,"workdir":"..."}`

Also verify headless Chromium is available for `Browser -> VPS Reader` screenshots:
```bash
command -v chromium || command -v chromium-browser || command -v google-chrome
```

## 3. Give the User the 1-Line Pairing Code
Read `INEEDBOT_TOKEN` from `~/.config/ineedbot/env`, determine the public HTTPS URL for port `8787` (e.g. `https://8787-<machine>.instabox.tech` on InstaBox, or `http://<server-ip>:8787` on LAN), and give the user **one clean pairing line** to paste into **Setup Cepat** in the `ineedbot` APK:
```text
https://<your-8787-domain>|<INEEDBOT_TOKEN>
```
If the user only wants to connect directly to `ineed serve` (chat only, without `ineedbot-node`), they can paste their `ineed serve` URL directly into **Setup Cepat** (`https://<your-7777-domain>`).

## 4. Troubleshooting & Logs
- View `ineedbot-node` logs: `curl -s -H "Authorization: Bearer $INEEDBOT_TOKEN" "http://127.0.0.1:8787/logs?source=both&lines=50"`
- Restart service (systemd): `systemctl --user restart ineedbot-node`
- Build Android APK: push to `main` (GitHub Actions `.github/workflows` builds `test-rust`, `build-vps-node`, and `build-android-apk`).
