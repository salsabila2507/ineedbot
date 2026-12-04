#!/usr/bin/env bash
set -euo pipefail

WORKDIR="${INEEDBOT_WORKDIR:-$HOME/ineedbot-workspace}"
PORT="${INEEDBOT_PORT:-8787}"
INEED_URL="${INEED_SERVE_URL:-http://127.0.0.1:7777}"
CONF_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/ineedbot"
ENV_FILE="$CONF_DIR/env"

mkdir -p "$WORKDIR" "$CONF_DIR" "$HOME/.local/bin" /tmp

# Reuse existing token across restarts unless explicitly overridden
if [ -n "${INEEDBOT_TOKEN:-}" ]; then
  TOKEN="$INEEDBOT_TOKEN"
elif [ -f "$ENV_FILE" ] && grep -q '^INEEDBOT_TOKEN=' "$ENV_FILE"; then
  TOKEN="$(grep '^INEEDBOT_TOKEN=' "$ENV_FILE" | head -n1 | cut -d= -f2-)"
else
  TOKEN="inb_$(tr -dc 'a-z0-9' </dev/urandom | head -c 20 || date +%s)"
fi

echo "[1/4] Workspace: $WORKDIR"

BIN_SRC="${INEEDBOT_BIN:-$(command -v ineedbot-node || echo "$PWD/target/release/ineedbot-node")}"
if [ ! -x "$BIN_SRC" ]; then
  if [ ! -f "$PWD/Cargo.toml" ]; then
    SRC_DIR="$HOME/.local/share/ineedbot-src"
    echo "[2/4] Repo belum ada di $PWD, mengambil source ke $SRC_DIR..."
    if [ -d "$SRC_DIR/.git" ]; then
      git -C "$SRC_DIR" pull --ff-only
    else
      git clone --depth 1 https://github.com/salsabila2507/ineedbot.git "$SRC_DIR"
    fi
    cd "$SRC_DIR"
  else
    echo "[2/4] Building ineedbot-node..."
  fi
  cargo build -p ineedbot-node --release
  BIN_SRC="$PWD/target/release/ineedbot-node"
fi

BIN_DEST="$HOME/.local/bin/ineedbot-node"
if [ "$BIN_SRC" != "$BIN_DEST" ]; then
  cp -f "$BIN_SRC" "$BIN_DEST"
  chmod +x "$BIN_DEST"
fi

cat > "$ENV_FILE" <<EOF
INEEDBOT_BIND=0.0.0.0:$PORT
INEEDBOT_PORT=$PORT
INEEDBOT_TOKEN=$TOKEN
INEEDBOT_WORKDIR=$WORKDIR
INEED_SERVE_URL=$INEED_URL
EOF

echo "[3/4] Menyiapkan auto-start service..."
SERVICE_STARTED=0
if command -v systemctl >/dev/null 2>&1 && systemctl --user status >/dev/null 2>&1; then
  mkdir -p "$HOME/.config/systemd/user"
  cat > "$HOME/.config/systemd/user/ineedbot-node.service" <<EOF
[Unit]
Description=ineedbot-node server
After=network.target

[Service]
EnvironmentFile=$ENV_FILE
ExecStart=$BIN_DEST
Restart=always
RestartSec=3

[Install]
WantedBy=default.target
EOF
  systemctl --user daemon-reload
  systemctl --user enable --now ineedbot-node.service
  SERVICE_STARTED=1
elif command -v crontab >/dev/null 2>&1; then
  CRON_LINE="@reboot . $ENV_FILE && export INEEDBOT_BIND INEEDBOT_PORT INEEDBOT_TOKEN INEEDBOT_WORKDIR INEED_SERVE_URL && nohup $BIN_DEST >/tmp/ineedbot-node.log 2>&1 &"
  (crontab -l 2>/dev/null | grep -v "ineedbot-node" || true; echo "$CRON_LINE") | crontab -
fi

if [ "$SERVICE_STARTED" -eq 0 ]; then
  echo "[4/4] Menjalankan ineedbot-node di background (port $PORT)..."
  pkill -f "ineedbot-node" >/dev/null 2>&1 || true
  set -a
  # shellcheck disable=SC1090
  . "$ENV_FILE"
  set +a
  nohup "$BIN_DEST" >/tmp/ineedbot-node.log 2>&1 &
  sleep 2
else
  echo "[4/4] Service systemd user ineedbot-node aktif."
  sleep 2
fi

IP="$(hostname -I 2>/dev/null | awk '{print $1}' || echo "127.0.0.1")"
echo ""
echo "=== SETUP SELESAI (AUTO-START AKTIF) ==="
echo "Health: $(curl -s "http://127.0.0.1:$PORT/health" || echo 'offline')"
echo "Pairing Code (tempel di Quick Setup APK jika pakai domain/HTTPS):"
echo "https://DOMAIN-ANDA|$TOKEN"
echo "Atau lokal/LAN:"
echo "http://$IP:$PORT|$TOKEN"
