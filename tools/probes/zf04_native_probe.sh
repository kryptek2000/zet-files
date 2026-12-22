#!/usr/bin/env bash
# ZF-04 native Omarchy/Hyprland session probe: launches the final release
# binary under the owner's real Wayland session with isolated config/state/
# Trash/cache, records the Hyprland client + native Vulkan log, opens Instant
# Navigator and Command Palette via verified-focus virtual keyboard, executes
# the palette's "Toggle ZET Commander" item through the native AT-SPI action,
# and dumps the accessible tree. No owner config/default manager is modified
# and no whole-desktop screenshot is taken.
#
# Usage: tools/probes/zf04_native_probe.sh [OUT_DIR]
#   OUT_DIR default: docs/evidence/zf04/probes
# Requires: hyprctl, wtype, gdbus, python3 + AT-SPI, isolated session env.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
BIN="${ZET_FILES_BIN:-$ROOT/target/release/zet-files}"
OUT="${1:-$ROOT/docs/evidence/zf04/probes}"
mkdir -p "$OUT"

for tool in hyprctl wtype gdbus python3; do
  command -v "$tool" >/dev/null || { echo "missing tool: $tool" >&2; exit 1; }
done
[[ -x "$BIN" ]] || { echo "missing release binary: $BIN" >&2; exit 1; }

BASE="$(mktemp -d /tmp/zet-zf04-native.XXXXXX)"
APP_PID=""
cleanup() {
  if [[ -n "$APP_PID" ]]; then
    kill "$APP_PID" 2>/dev/null || true
    for _ in $(seq 1 20); do
      kill -0 "$APP_PID" 2>/dev/null || break
      sleep 0.1
    done
    kill -9 "$APP_PID" 2>/dev/null || true
    wait "$APP_PID" 2>/dev/null || true
  fi
  sleep 0.2
  rm -rf "$BASE"
}
trap cleanup EXIT

mkdir -p "$BASE/config" "$BASE/state" "$BASE/trash" "$BASE/cache"
chmod 700 "$BASE/trash"
python3 "$ROOT/tools/capture/make_zf04_fixture.py" "$BASE/workspace"
WS="$BASE/workspace"
APP_LOG="$BASE/app.log"
OWNER_CFG_BEFORE="$(find "$HOME/.config/zet-files" -maxdepth 1 -type f -exec sha256sum {} + 2>/dev/null | sort | sha256sum | awk '{print $1}')"

exec > >(tee "$OUT/native-omarchy-session.txt") 2>&1
{
  echo "== ZF-04 native Omarchy session probe =="
  echo "date_utc=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "binary=$BIN"
  echo "binary_sha256=$(sha256sum "$BIN" | awk '{print $1}')"
  echo "os=Omarchy"
  echo "omarchy_version_file=$(cat /usr/share/omarchy/version 2>/dev/null || true)"
  echo "hyprland=$(hyprctl version 2>/dev/null | head -1)"
  echo "monitor=$(hyprctl monitors 2>/dev/null | grep -E '^Monitor|^[[:space:]]+scale:' | tr '\n' ' ')"
  echo "default_inode_directory=$(xdg-mime query default inode/directory 2>/dev/null || true)"
  echo "isolation=ZET_FILES_CONFIG_DIR/STATE_DIR/TRASH_DIR/CACHE_DIR under $BASE"
  echo

  ZET_FILES_CONFIG_DIR="$BASE/config" ZET_FILES_STATE_DIR="$BASE/state" \
    ZET_FILES_TRASH_DIR="$BASE/trash" ZET_FILES_CACHE_DIR="$BASE/cache" \
    "$BIN" "$WS/Documents" >> "$APP_LOG" 2>&1 &
  APP_PID=$!

  FOCUSED=0
  for _ in $(seq 1 80); do
    if hyprctl clients 2>/dev/null | grep -q "class: org.zetfiles.ZetFiles"; then
      hyprctl dispatch focuswindow class:org.zetfiles.ZetFiles >/dev/null 2>&1 || true
      sleep 0.5
      if hyprctl activewindow 2>/dev/null | grep -q "class: org.zetfiles.ZetFiles"; then
        FOCUSED=1
        break
      fi
    fi
    sleep 0.15
  done
  echo "-- hyprctl client entry --"
  hyprctl clients 2>/dev/null | awk '/^Window .* -> /{w=$0} /class: org.zetfiles.ZetFiles/{found=1} found{print} /^$/{if(found) exit}'
  echo "focused_for_input=$FOCUSED"
  if [[ "$FOCUSED" != 1 ]]; then
    echo "native probe aborted: isolated app window could not be focused; no keyboard input sent"
    cat "$APP_LOG" | tail -20
    exit 1
  fi
  sleep 2.0
  echo
  echo "-- native Vulkan renderer log (isolated config/state/trash/cache) --"
  head -8 "$APP_LOG"
  echo

  # Runtime AT-SPI enable (not persisted; no Omarchy config change).
  gdbus call --session --dest org.a11y.Bus --object-path /org/a11y/bus \
    --method org.freedesktop.DBus.Properties.Set org.a11y.Status IsEnabled '<true>' >/dev/null 2>&1 || true

  ensure_focus() {
    if ! hyprctl activewindow 2>/dev/null | grep -q "class: org.zetfiles.ZetFiles"; then
      hyprctl dispatch focuswindow class:org.zetfiles.ZetFiles >/dev/null 2>&1 || true
      sleep 0.25
    fi
    hyprctl activewindow 2>/dev/null | grep -q "class: org.zetfiles.ZetFiles"
  }
  send_keys() {
    if ! ensure_focus; then
      echo "refusing to send keys: isolated window could not be focused" >&2
      return 1
    fi
    wtype -s 220 "$@"
  }
  type_text() {
    if ! ensure_focus; then
      echo "refusing to type: isolated window could not be focused" >&2
      return 1
    fi
    wtype -s 260 -d 45 "$1"
  }

  echo "-- initial native AT-SPI tree (depth 4) --"
  python3 "$ROOT/tools/probes/a11y_probe.py" --max-depth 4 \
    > "$OUT/a11y-zf04-native-initial.txt" 2>&1 || true
  head -45 "$OUT/a11y-zf04-native-initial.txt"
  echo

  # Instant Navigator via verified-focus keyboard.
  send_keys -M ctrl -k p -m ctrl; sleep 0.4
  type_text "rdm"; sleep 1.2
  echo "-- native AT-SPI Instant Navigator tree --"
  python3 "$ROOT/tools/probes/a11y_probe.py" --max-depth 7 \
    > "$OUT/a11y-zf04-native-navigator.txt" 2>&1 || true
  grep -E "Instant Navigator|Navigator search|Fuzzy names|Hidden files|filename match|list item|Search mode|list box|dialog" \
    "$OUT/a11y-zf04-native-navigator.txt" | head -30 || true
  send_keys -k Escape; sleep 0.4

  # Command Palette via keyboard, then execute a real palette item through
  # the native AT-SPI click action.
  send_keys -M ctrl -M shift -k p -m shift -m ctrl; sleep 0.4
  type_text "commander"; sleep 0.7
  echo "-- native AT-SPI Command Palette tree --"
  python3 "$ROOT/tools/probes/a11y_probe.py" --max-depth 6 \
    > "$OUT/a11y-zf04-native-palette.txt" 2>&1 || true
  grep -E "Command Palette|palette search|Toggle ZET Commander|Layout|Ctrl" \
    "$OUT/a11y-zf04-native-palette.txt" | head -20 || true
  echo "-- native AT-SPI click action on palette item 'Toggle ZET Commander' --"
  python3 "$ROOT/tools/probes/a11y_probe.py" --click-role "list item" \
    --click-name "Toggle ZET Commander" --wait 1.5 \
    > "$OUT/a11y-zf04-native-commander-action.txt" 2>&1 || true
  head -18 "$OUT/a11y-zf04-native-commander-action.txt"
  sleep 1.2
  echo "-- native AT-SPI Commander tree --"
  python3 "$ROOT/tools/probes/a11y_probe.py" --max-depth 6 \
    > "$OUT/a11y-zf04-native-commander.txt" 2>&1 || true
  grep -E "Commander|pane|divider|Copy selection|Move selection|Folder|Text document" \
    "$OUT/a11y-zf04-native-commander.txt" | head -40 || true
  echo
  echo "-- session.json after native palette+Commander actions --"
  python3 - "$BASE/config/session.json" <<'PY'
import json, sys
d = json.load(open(sys.argv[1]))
c = d.get("commander")
print("commander_enabled=", bool(c and c.get("enabled")), "tabs=", len(d.get("tabs", [])))
if c:
    print("left=", bytes.fromhex(c["left"]["path"]).decode())
    print("right=", bytes.fromhex(c["right"]["path"]).decode())
PY
  echo "-- native renderer log tail --"
  tail -6 "$APP_LOG"
  OWNER_CFG_AFTER="$(find "$HOME/.config/zet-files" -maxdepth 1 -type f -exec sha256sum {} + 2>/dev/null | sort | sha256sum | awk '{print $1}')"
  echo "owner_config_zet_files_unchanged=$([[ "$OWNER_CFG_BEFORE" == "$OWNER_CFG_AFTER" ]] && echo yes || echo no)"
  echo "default_inode_directory_after=$(xdg-mime query default inode/directory 2>/dev/null || true)"
}
