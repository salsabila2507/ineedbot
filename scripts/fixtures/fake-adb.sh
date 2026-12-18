#!/usr/bin/env bash
# Fake `adb` for tests: appends every call to $FAKE_ADB_LOG and answers the few
# commands the node issues. Screens advance with each input action, so a test
# sees the screen change after a tap.
#
#   FAKE_ADB_LOG    file that receives one line per call   (default ./fake-adb.log)
#   FAKE_ADB_STATE  counter of input actions               (default ./fake-adb.state)
#   FAKE_ADB_MODE   "ok" (default) or "dead" (no device attached)
#   FAKE_ADB_HOME / FAKE_ADB_SETTINGS / FAKE_ADB_ABOUT   PNGs to serve per step
set -u

log="${FAKE_ADB_LOG:-./fake-adb.log}"
state="${FAKE_ADB_STATE:-./fake-adb.state}"
mode="${FAKE_ADB_MODE:-ok}"
here="$(cd "$(dirname "$0")" && pwd)"

printf '%s\n' "$*" >>"$log"

while [ $# -gt 0 ]; do
  case "$1" in
    -s) shift 2 ;;
    *) break ;;
  esac
done

sub="${1:-}"
shift || true

if [ "$mode" = "dead" ]; then
  echo "error: no devices/emulators found" >&2
  exit 1
fi

case "$sub" in
  devices)
    printf 'List of devices attached\nemulator-5554\tdevice\n\n'
    ;;
  wait-for-device)
    exit 0
    ;;
  exec-out)
    step="$(cat "$state" 2>/dev/null || echo 0)"
    png="${FAKE_ADB_HOME:-$here/screen-home.png}"
    if [ "$step" -ge 2 ]; then
      png="${FAKE_ADB_ABOUT:-$here/screen-about.png}"
    elif [ "$step" -ge 1 ]; then
      png="${FAKE_ADB_SETTINGS:-$here/screen-settings.png}"
    fi
    cat "$png"
    ;;
  shell)
    cmd="$*"
    case "$cmd" in
      "wm size")
        printf 'Physical size: 1080x2400\n'
        ;;
      input*)
        step="$(cat "$state" 2>/dev/null || echo 0)"
        echo $((step + 1)) >"$state"
        printf '\n'
        ;;
      *)
        printf '\n'
        ;;
    esac
    ;;
  *)
    echo "fake-adb: perintah tidak dikenal: $sub" >&2
    exit 2
    ;;
esac
