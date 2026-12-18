#!/usr/bin/env bash
# Fake `adb` for tests: appends every call to $FAKE_ADB_LOG and answers the few
# commands the node issues. Screens advance with each input action, so a test
# sees the screen change after a tap.
#
#   FAKE_ADB_LOG    file that receives one line per call   (default ./fake-adb.log)
#   FAKE_ADB_STATE  counter of input actions               (default ./fake-adb.state)
#   FAKE_ADB_MODE   "ok" (default) or "dead" (no device attached)
#   FAKE_ADB_HOME / FAKE_ADB_SETTINGS / FAKE_ADB_ABOUT   PNGs to serve per step
#
# Text field behaviour, used by the typing checks:
#
#   FAKE_ADB_IME        "ready" (default: a tap focuses the field at once),
#                       "never" (focus is never reported) or "later" (ready only
#                       on the third poll, like a slow keyboard)
#   FAKE_ADB_DROP_FIRST "1" makes the very first `input text` lose its first
#                       character, as a phone does when the IME is not ready.
#
# The field's current text lives in "$FAKE_ADB_STATE.text".
set -u

log="${FAKE_ADB_LOG:-./fake-adb.log}"
state="${FAKE_ADB_STATE:-./fake-adb.state}"
mode="${FAKE_ADB_MODE:-ok}"
ime="${FAKE_ADB_IME:-ready}"
drop_first="${FAKE_ADB_DROP_FIRST:-0}"
here="$(cd "$(dirname "$0")" && pwd)"
focus="$state.focus"
field="$state.text"
polls="$state.polls"
attempts="$state.attempts"
: >>"$field"
: >>"$focus"
: >>"$polls"
: >>"$attempts"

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

focused() {
  case "$ime" in
    never)
      return 1
      ;;
    later)
      n=$(($(cat "$polls" 2>/dev/null || echo 0) + 1))
      echo "$n" >"$polls"
      [ "$n" -gt 2 ]
      ;;
    *)
      [ "$(cat "$focus" 2>/dev/null)" = "1" ]
      ;;
  esac
}

case "$sub" in
  devices)
    printf 'List of devices attached\nemulator-5554\tdevice\n\n'
    ;;
  wait-for-device)
    exit 0
    ;;
  exec-out)
    case "$*" in
      *screencap*)
        step="$(cat "$state" 2>/dev/null || echo 0)"
        png="${FAKE_ADB_HOME:-$here/screen-home.png}"
        if [ "$step" -ge 2 ]; then
          png="${FAKE_ADB_ABOUT:-$here/screen-about.png}"
        elif [ "$step" -ge 1 ]; then
          png="${FAKE_ADB_SETTINGS:-$here/screen-settings.png}"
        fi
        cat "$png"
        ;;
      *ineedbot_ui.xml*)
        printf '<hierarchy><node class="android.widget.EditText" text="%s" focused="true"/></hierarchy>\n' "$(cat "$field")"
        ;;
      *)
        printf '\n'
        ;;
    esac
    ;;
  shell)
    cmd="$*"
    case "$cmd" in
      "wm size")
        printf 'Physical size: 1080x2400\n'
        ;;
      "dumpsys input_method")
        if focused; then
          printf 'mInputShown=true\nmServedInputConnection=android.view.inputmethod.InputConnectionImpl@1\n'
        else
          printf 'mInputShown=false\nmServedInputConnection=null\n'
        fi
        ;;
      uiautomator*)
        printf 'UI hierchary dumped to: /sdcard/ineedbot_ui.xml\n'
        ;;
      input*)
        step="$(cat "$state" 2>/dev/null || echo 0)"
        echo $((step + 1)) >"$state"
        case "$cmd" in
          "input tap "*)
            echo 1 >"$focus"
            ;;
          "input text "*)
            arg="${@: -1}"
            value=$(printf '%s' "$arg" | sed -e "s/'\\\\''/'/g" -e "s/%s/ /g" -e "s/^'//" -e "s/'$//")
            n=$(($(cat "$attempts" 2>/dev/null || echo 0) + 1))
            echo "$n" >"$attempts"
            if [ "$drop_first" = "1" ] && [ "$n" -le 1 ]; then
              value="${value:1}"
            fi
            printf '%s' "$value" >>"$field"
            ;;
          "input keyevent "*)
            n=$(printf '%s' "$*" | grep -o KEYCODE_DEL | wc -l)
            current="$(cat "$field")"
            keep=$((${#current} - n))
            [ "$keep" -lt 0 ] && keep=0
            printf '%s' "${current:0:$keep}" >"$field"
            ;;
        esac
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
