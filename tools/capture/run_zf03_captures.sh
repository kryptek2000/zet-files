#!/usr/bin/env bash
# Deterministic ZF-03 offscreen capture suite through the real wgpu renderer
# (Vulkan on the owner's Omarchy session), using disposable fixtures and
# isolated config/state/Trash directories.
#
# Usage: tools/capture/run_zf03_captures.sh [OUT_DIR]
#   OUT_DIR default: docs/evidence/zf03/captures
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
BIN="${ZET_FILES_BIN:-$ROOT/target/release/zet-files}"
OUT="${1:-$ROOT/docs/evidence/zf03/captures}"
FIX="$(mktemp -d /tmp/zet-zf03-capture-fixtures.XXXXXX)"
CFG="$(mktemp -d /tmp/zet-zf03-capture-config.XXXXXX)"
STATE="$(mktemp -d /tmp/zet-zf03-capture-state.XXXXXX)"
TRASH="$(mktemp -d /tmp/zet-zf03-capture-trash.XXXXXX)"
chmod 700 "$TRASH"
trap 'chmod -R u+rwX "$FIX" 2>/dev/null || true; rm -rf "$FIX" "$CFG" "$STATE" "$TRASH"' EXIT
mkdir -p "$OUT"

if [[ ! -x "$BIN" ]]; then
  echo "missing release binary: $BIN (run cargo build --release)" >&2
  exit 1
fi

WS="$FIX/Sid-Workspace"
python3 "$ROOT/tools/capture/make_zf03_fixture.py" "$WS"
python3 - "$WS" "$CFG/bookmarks.json" <<'PY'
import json, pathlib, sys
ws = pathlib.Path(sys.argv[1])
out = pathlib.Path(sys.argv[2])

def enc(p):
    return str(p).encode().hex()

bookmarks = [
    {"id": 1, "label": "Documents", "path": enc(ws / "Documents")},
    {"id": 2, "label": "zet-files", "path": enc(ws / "Projects" / "zet-files")},
    {"id": 3, "label": "Field Laptop (unavailable)", "path": enc(pathlib.Path("/media/sid/field-laptop-missing"))},
]
out.write_text(json.dumps({"version": 1, "bookmarks": bookmarks}, indent=2) + "\n")
PY

cap() {
  local name="$1"; shift
  echo "--- capture $name"
  env ZET_FILES_CONFIG_DIR="$CFG" ZET_FILES_STATE_DIR="$STATE" ZET_FILES_TRASH_DIR="$TRASH" \
    "$BIN" --capture "$OUT/$name.png" "$@" 2>&1 | grep -E "CAPTURE|error" || true
}

# Wide Signature layout at fractional 1.5 scale (2160x1350 pixels).
cap wide-tabs --capture-size 1440x900 --capture-scale 1.5 \
  --capture-tab "$WS/Projects" --capture-tab "$WS/Properties-Demo" "$WS/Documents"
cap wide-tabs-missing --capture-size 1440x900 --capture-scale 1.5 \
  --capture-tab "$WS/Gone-Location" "$WS/Documents"
cap wide-tabs-grid --view grid --capture-size 1440x900 --capture-scale 1.5 \
  --capture-tab "$WS/Projects" "$WS/Documents"
cap wide-search --capture-size 1440x900 --capture-scale 1.5 --capture-search report "$WS/Documents"
cap wide-properties --capture-size 1440x900 --capture-scale 1.5 \
  --capture-properties "$WS/Properties-Demo"
cap wide-archive --capture-size 1440x900 --capture-scale 1.5 \
  --capture-archive "$WS/Archive-Tests/sample.zip" "$WS/Archive-Tests"
cap wide-openwith --capture-size 1440x900 --capture-scale 1.5 \
  --capture-openwith "$WS/Open-With-Demo/Hello Report.txt" "$WS/Open-With-Demo"

# 100% and 200% scaling checks.
cap wide-list-100pc --capture-size 1280x720 --capture-scale 1.0 "$WS/Documents"
cap scale-200pc-tabs --capture-size 1100x760 --capture-scale 2.0 \
  --capture-tab "$WS/Projects" "$WS/Documents"

# Narrow minimum 560x600 logical (840x900 pixels at 1.5 scale).
cap narrow-search --capture-size 560x600 --capture-scale 1.5 \
  --capture-search meeting "$WS/Documents"
cap narrow-openwith --capture-size 560x600 --capture-scale 1.5 \
  --capture-openwith "$WS/Open-With-Demo/Hello Report.txt" "$WS/Open-With-Demo"
cap narrow-properties --capture-size 560x600 --capture-scale 1.5 \
  --capture-properties "$WS/Properties-Demo"
cap narrow-archive --capture-size 560x600 --capture-scale 1.5 \
  --capture-archive "$WS/Archive-Tests/sample.zip" "$WS/Archive-Tests"
