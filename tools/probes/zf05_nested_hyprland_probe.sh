#!/usr/bin/env bash
# ZF-05 live probe fallback runner: real Hyprland 0.57.2 (Wayland backend)
# nested inside a disposable headless Sway compositor. This exercises the same
# production release binary, hyprctl, wtype, zf-pointer, grim and AT-SPI paths
# as the owner-session probe when the owner's Hyprland session is locked or
# otherwise unavailable. It never touches owner config/state/Trash/cache.
#
# Compatibility note: Hyprland 0.57 requests xdg_wm_base v6 while Sway 1.11
# advertises v5; a small LD_PRELOAD shim (compiled in the temp dir) caps only
# that registry bind version to v5 for the nested Hyprland process. The probe
# itself and the tested release binary are unchanged.
#
# Usage: tools/probes/zf05_nested_hyprland_probe.sh [BINARY] [OUT_DIR]
#   BINARY default: target/release/zet-files
#   OUT_DIR default: docs/evidence/zf05
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
BIN="${1:-$ROOT/target/release/zet-files}"
OUT="${2:-$ROOT/docs/evidence/zf05}"
PTR="$ROOT/tools/zf-pointer/target/release/zf-pointer"
for tool in sway swaymsg Hyprland hyprctl wtype grim gcc python3; do
  command -v "$tool" >/dev/null || { echo "missing tool: $tool" >&2; exit 1; }
done
[[ -x "$BIN" ]] || { echo "missing release binary: $BIN" >&2; exit 1; }
[[ -x "$PTR" ]] || { echo "missing zf-pointer: $PTR" >&2; exit 1; }

# Short runtime path is required for Hyprland IPC Unix socket length limits.
BASE="$(mktemp -d /tmp/zh.XXXXXX)"
rm -rf "$BASE"; mkdir -p "$BASE/rt"; chmod 700 "$BASE/rt"
cat > "$BASE/sway.conf" <<'EOF'
output * resolution 1280x720
xwayland disable
focus_follows_mouse yes
default_border none
gaps inner 0
gaps outer 0
EOF
cat > "$BASE/nested.lua" <<'LUA'
hl.monitor({ output = "", mode = "preferred", position = "auto", scale = 1 })
hl.config({ general = { gaps_in = 0, gaps_out = 0, border_size = 0 }, decoration = { rounding = 0 }, misc = { disable_hyprland_logo = true } })
hl.env("XCURSOR_SIZE", "24")
hl.permission("/usr/(bin|local/bin)/grim", "screencopy", "allow")
LUA
cat > "$BASE/cap_xdg.c" <<'C'
#define _GNU_SOURCE
#include <dlfcn.h>
#include <stdint.h>
#include <string.h>
#include <wayland-client.h>
typedef struct wl_proxy *(*real_fn)(struct wl_proxy *, uint32_t, const struct wl_interface *, uint32_t, uint32_t, union wl_argument *);
struct wl_proxy *wl_proxy_marshal_array_flags(struct wl_proxy *proxy, uint32_t opcode, const struct wl_interface *interface, uint32_t version, uint32_t flags, union wl_argument *args) {
    static real_fn real = NULL;
    if (!real) real = (real_fn)dlsym(RTLD_NEXT, "wl_proxy_marshal_array_flags");
    const struct wl_interface *piface = wl_proxy_get_interface(proxy);
    if (piface == &wl_registry_interface && opcode == 0 && args && args[1].s && strcmp(args[1].s, "xdg_wm_base") == 0) {
        if (version > 5) version = 5;
        if (args[2].u > 5) args[2].u = 5;
    }
    return real(proxy, opcode, interface, version, flags, args);
}
C
gcc -shared -fPIC -O2 -o "$BASE/cap_xdg.so" "$BASE/cap_xdg.c" -ldl
export XDG_RUNTIME_DIR="$BASE/rt" WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 \
  WLR_RENDERER=gles2 WLR_HEADLESS_OUTPUTS=1 LIBGL_ALWAYS_SOFTWARE=1
setsid sway -c "$BASE/sway.conf" > "$BASE/sway.log" 2>&1 &
SPID=$!
HPID=""
cleanup() {
  [[ -n "${SWAYSOCK:-}" && -S "${SWAYSOCK:-}" ]] && swaymsg -s "$SWAYSOCK" exit >/dev/null 2>&1 || true
  [[ -n "$HPID" ]] && kill -TERM "$HPID" 2>/dev/null || true
  kill -TERM -"$SPID" 2>/dev/null || true
  sleep 0.4
  rm -rf "$BASE"
}
trap cleanup EXIT
SOCK=""
for _ in $(seq 1 100); do
  SOCK=$(ls "$BASE/rt"/sway-ipc.*.sock 2>/dev/null | head -1 || true)
  [[ -n "$SOCK" ]] && break
  sleep 0.1
done
[[ -n "$SOCK" && -S "$SOCK" ]] || { echo "sway failed to start" >&2; cat "$BASE/sway.log" >&2; exit 1; }
export SWAYSOCK="$SOCK"
SWD=$(basename "$(ls "$BASE/rt"/wayland-* 2>/dev/null | head -1)")
setsid env -u HYPRLAND_INSTANCE_SIGNATURE XDG_RUNTIME_DIR="$BASE/rt" \
  WAYLAND_DISPLAY="$SWD" HYPRLAND_NO_SD_NOTIFY=1 LD_PRELOAD="$BASE/cap_xdg.so" \
  Hyprland --config "$BASE/nested.lua" > "$BASE/hypr.log" 2>&1 &
HPID=$!
SIG=""
for _ in $(seq 1 100); do
  SIG=$(find "$BASE/rt/hypr" -mindepth 1 -maxdepth 1 -type d -printf '%f\n' 2>/dev/null | head -1 || true)
  [[ -n "$SIG" ]] && break
  sleep 0.1
done
[[ -n "$SIG" ]] || { echo "nested Hyprland failed to start" >&2; tail -30 "$BASE/hypr.log" >&2; exit 1; }
NWD=""
for _ in $(seq 1 100); do
  for f in "$BASE/rt"/wayland-*; do
    n=$(basename "$f" 2>/dev/null || true)
    if [[ -n "$n" && "$n" != "$SWD" && -S "$f" ]]; then NWD="$n"; fi
  done
  [[ -n "$NWD" ]] && break
  sleep 0.1
done
[[ -n "$NWD" ]] || { echo "nested Wayland socket missing" >&2; ls -la "$BASE/rt" >&2; exit 1; }
swaymsg -s "$SOCK" '[app_id="aquamarine"] fullscreen enable' >/dev/null 2>&1 || true
sleep 0.8
export XDG_RUNTIME_DIR="$BASE/rt"
export WAYLAND_DISPLAY="$NWD"
export HYPRLAND_INSTANCE_SIGNATURE="$SIG"
mkdir -p "$OUT/probes" "$OUT/captures"
CONSOLE="$OUT/probes/live-probe-console.txt"
python3 "$ROOT/tools/probes/zf05_live_probe.py" --binary "$BIN" --pointer "$PTR" \
  --out "$OUT" 2>&1 | tee "$CONSOLE"
