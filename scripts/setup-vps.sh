#!/usr/bin/env bash
set -euo pipefail

WORKDIR="${INEEDBOT_WORKDIR:-$HOME/ineedbot-workspace}"
PORT="${INEEDBOT_PORT:-8787}"
INEED_URL="${INEED_SERVE_URL:-http://127.0.0.1:7777}"
TOKEN="${INEEDBOT_TOKEN:-inb_$(tr -dc 'a-z0-9' </dev/urandom | head -c 20 || date +%s)}"

mkdir -p "$WORKDIR" /tmp
echo "[1/4] Workspace: $WORKDIR"

if command -v ineed >/dev/null 2>&1; then
  if ! curl -sf "$INEED_URL/health" >/dev/null 2>&1; then
    echo "[2/4] Menjalankan ineed serve di background..."
    (cd "$WORKDIR" && nohup ineed serve >/tmp/ineed-serve.log 2>&1 &)
    sleep 2
  else
    echo "[2/4] ineed serve sudah aktif."
  fi
else
  echo "[2/4] Peringatan: 'ineed' CLI belum terpasang. Mode BYOK tetap bisa dipakai."
fi

BIN="${INEEDBOT_BIN:-$(command -v ineedbot-node || echo "$PWD/target/release/ineedbot-node")}"
if [ ! -x "$BIN" ]; then
  echo "[3/4] Binary ineedbot-node belum ditemukan, membangun dengan cargo..."
  cargo build -p ineedbot-node --release
  BIN="$PWD/target/release/ineedbot-node"
fi

echo "[4/4] Menjalankan ineedbot-node di port $PORT..."
pkill -f "ineedbot-node" >/dev/null 2>&1 || true
INEEDBOT_BIND="0.0.0.0:$PORT" INEEDBOT_TOKEN="$TOKEN" INEEDBOT_WORKDIR="$WORKDIR" INEED_SERVE_URL="$INEED_URL" \
  nohup "$BIN" >/tmp/ineedbot-node.log 2>&1 &
sleep 2

IP="$(hostname -I 2>/dev/null | awk '{print $1}' || echo "127.0.0.1")"
echo ""
echo "=== SETUP SELESAI ==="
echo "Health: $(curl -s "http://127.0.0.1:$PORT/health" || echo 'offline')"
echo "Pairing Code (tempel di Quick Setup APK jika pakai domain/HTTPS):"
echo "https://DOMAIN-ANDA|$TOKEN"
echo "Atau lokal/LAN:"
echo "http://$IP:$PORT|$TOKEN"
