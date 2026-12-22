#!/usr/bin/env bash
# Deterministic ZF-04 offscreen capture suite through the real wgpu renderer
# (Vulkan on the owner's Omarchy session), using disposable fixtures and
# isolated config/state/Trash/cache directories.
#
# Usage: tools/capture/run_zf04_captures.sh [OUT_DIR]
#   OUT_DIR default: docs/evidence/zf04/captures
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
BIN="${ZET_FILES_BIN:-$ROOT/target/release/zet-files}"
OUT="${1:-$ROOT/docs/evidence/zf04/captures}"
FIX="$(mktemp -d /tmp/zet-zf04-capture-fixtures.XXXXXX)"
CFG="$(mktemp -d /tmp/zet-zf04-capture-config.XXXXXX)"
STATE="$(mktemp -d /tmp/zet-zf04-capture-state.XXXXXX)"
TRASH="$(mktemp -d /tmp/zet-zf04-capture-trash.XXXXXX)"
CACHE="$(mktemp -d /tmp/zet-zf04-capture-cache.XXXXXX)"
chmod 700 "$TRASH"
trap 'chmod -R u+rwX "$FIX" 2>/dev/null || true; rm -rf "$FIX" "$CFG" "$STATE" "$TRASH" "$CACHE"' EXIT
mkdir -p "$OUT"

if [[ ! -x "$BIN" ]]; then
  echo "missing release binary: $BIN (run cargo build --release)" >&2
  exit 1
fi

WS="$FIX/Workspace"
python3 "$ROOT/tools/capture/make_zf04_fixture.py" "$WS"

cap() {
  local name="$1"; shift
  echo "--- capture $name"
  env ZET_FILES_CONFIG_DIR="$CFG" ZET_FILES_STATE_DIR="$STATE" \
    ZET_FILES_TRASH_DIR="$TRASH" ZET_FILES_CACHE_DIR="$CACHE" \
    "$BIN" --capture "$OUT/$name.png" "$@" 2>&1 | grep -E "CAPTURE|error" || true
}

# Commander: wide fractional (1.5 + 1.25), 100%-class and HiDPI 2.0, narrow.
cap commander-wide --capture-size 1440x900 --capture-scale 1.5 \
  --capture-commander-right "$WS/Projects" --select-index 4 "$WS/Documents"
cap commander-wide-125pc --capture-size 1280x800 --capture-scale 1.25 \
  --capture-commander-right "$WS/Projects" --select-index 1 "$WS/Documents"
cap commander-wide-200pc --capture-size 1100x760 --capture-scale 2.0 \
  --capture-commander-right "$WS/Projects" "$WS/Documents"
cap commander-narrow --capture-size 560x600 --capture-scale 1.5 \
  --capture-commander-right "$WS/Projects" --select-index 4 "$WS/Documents"

# ZET Lens: wide + narrow, every supported preview kind and honest unsupported.
cap lens-image-wide --capture-size 1440x900 --capture-scale 1.5 \
  --capture-lens --select-index 0 "$WS/Documents/Images"
cap lens-image-narrow --capture-size 560x600 --capture-scale 1.5 \
  --capture-lens --select-index 0 "$WS/Documents/Images"
cap lens-source-wide --capture-size 1440x900 --capture-scale 1.5 \
  --capture-lens --select-index 0 "$WS/Documents/Source"
cap lens-source-100pc --capture-size 1280x720 --capture-scale 1.0 \
  --capture-lens --select-index 0 "$WS/Documents/Source"
cap lens-markdown-wide --capture-size 1440x900 --capture-scale 1.5 \
  --capture-lens --select-index 0 "$WS/Documents/Docs"
cap lens-pdf-page2-wide --capture-size 1440x900 --capture-scale 1.5 \
  --capture-lens --capture-lens-page 2 --select-index 1 "$WS/Documents/Docs"
cap lens-audio-wide --capture-size 1440x900 --capture-scale 1.5 \
  --capture-lens --select-index 1 "$WS/Documents/Media"
if [[ -f "$WS/Documents/Media/clip.mp4" ]]; then
  cap lens-video-wide --capture-size 1440x900 --capture-scale 1.5 \
    --capture-lens --select-index 0 "$WS/Documents/Media"
fi
cap lens-unsupported-wide --capture-size 1440x900 --capture-scale 1.5 \
  --capture-lens --select-index 0 "$WS/Documents/Unsupported"
cap lens-isolation-blocked --capture-size 1440x900 --capture-scale 1.5 \
  --capture-lens --select-index 0 "$WS/Security"

# Instant Navigator: fuzzy names, scoped content search, narrow layout.
cap navigator-fuzzy-wide --capture-size 1440x900 --capture-scale 1.5 \
  --capture-navigator rdm --capture-navigator-root "$WS" "$WS/Documents"
cap navigator-content-wide --capture-size 1440x900 --capture-scale 1.5 \
  --capture-content-search "target content" --capture-navigator-root "$WS" "$WS/Documents"
cap navigator-fuzzy-narrow --capture-size 560x600 --capture-scale 1.5 \
  --capture-navigator rdm --capture-navigator-root "$WS" "$WS/Documents"

# Command Palette: searchable real commands, wide + narrow.
cap palette-wide --capture-size 1440x900 --capture-scale 1.5 \
  --capture-palette commander "$WS/Documents"
cap palette-narrow --capture-size 560x600 --capture-scale 1.5 \
  --capture-palette commander "$WS/Documents"

# Lazy real thumbnails: images + PDF + video poster + fallback icon.
cap thumbnails-grid-wide --view grid --capture-size 1440x900 --capture-scale 1.5 \
  --capture-thumbnails "$WS/Media-Grid"
cap thumbnails-grid-narrow --view grid --capture-size 560x600 --capture-scale 1.5 \
  --capture-thumbnails "$WS/Media-Grid"
