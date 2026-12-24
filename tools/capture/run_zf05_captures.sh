#!/usr/bin/env bash
# Deterministic ZF-05 Power Organization offscreen capture suite through the
# real wgpu renderer (Vulkan on the owner's Omarchy session), using disposable
# fixtures and isolated config/state/Trash/cache. All output is fallback/fast
# visual coverage; native Hyprland interaction evidence is produced separately
# by tools/probes/zf05_live_probe.py.
#
# Usage: tools/capture/run_zf05_captures.sh [OUT_DIR]
#   OUT_DIR default: docs/evidence/zf05/offscreen
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
BIN="${ZET_FILES_BIN:-$ROOT/target/release/zet-files}"
OUT="${1:-$ROOT/docs/evidence/zf05/offscreen}"
FIX="$(mktemp -d /tmp/zet-zf05-capture-fixtures.XXXXXX)"
CFG="$(mktemp -d /tmp/zet-zf05-capture-config.XXXXXX)"
STATE="$(mktemp -d /tmp/zet-zf05-capture-state.XXXXXX)"
TRASH="$(mktemp -d /tmp/zet-zf05-capture-trash.XXXXXX)"
CACHE="$(mktemp -d /tmp/zet-zf05-capture-cache.XXXXXX)"
chmod 700 "$TRASH"
trap 'chmod -R u+rwX "$FIX" 2>/dev/null || true; rm -rf "$FIX" "$CFG" "$STATE" "$TRASH" "$CACHE"' EXIT
mkdir -p "$OUT"

if [[ ! -x "$BIN" ]]; then
  echo "missing release binary: $BIN (run cargo build --release)" >&2
  exit 1
fi

python3 - "$FIX" "$CFG" <<'PY'
import json, os, sys
from pathlib import Path
root = Path(sys.argv[1])
cfg = Path(sys.argv[2])
left = root / "left"
right = root / "right"
for d in (left, right, left / "sub", right / "sub"):
    d.mkdir(parents=True, exist_ok=True)
(left / "alpha.txt").write_text("alpha line\nsecond alpha line\n")
(right / "alpha.txt").write_text("alpha line\nsecond alpha lime\n")
(left / "beta.txt").write_text("beta line\n")
(right / "beta.txt").write_text("beta line\n")
(left / "diff.txt").write_text("left content 123\n")
(right / "diff.txt").write_text("right contnt 123\n")
(left / "gamma.txt").write_text("gamma line\n")
(right / "right-only.txt").write_text("right only\n")
(left / "sub" / "nested.txt").write_text("nested left\n")
(right / "sub" / "nested.txt").write_text("nested right\n")
dup = b"duplicate-block" * 256
(left / "dup-a.bin").write_bytes(dup)
(left / "dup-b.bin").write_bytes(dup)
os.link(left / "dup-a.bin", left / "hardlink.bin")
(left / "large.bin").write_bytes(b"L" * 65536)
with open(left / "sparse.bin", "wb") as f:
    f.seek(1024 * 1024 - 1)
    f.write(b"\0")
(left / "recover-source.txt").write_text("recover me\n")

def h(path: Path) -> str:
    return os.fsencode(str(path)).hex()

def flt(**kw):
    base = {"name_contains": "", "extension": "", "min_size": None, "max_size": None,
            "modified_after_ms": None, "modified_before_ms": None}
    base.update(kw)
    return base

metadata = {
    "schema_version": 1,
    "collections": [
        {"id": "col-fav", "name": "Favorites", "paths": [h(left / "alpha.txt"), h(left / "beta.txt")],
         "roots": [], "filter": {}, "created_ms": 1},
        {"id": "col-text", "name": "Text project", "paths": [], "roots": [h(left)],
         "filter": flt(extension="txt"), "created_ms": 2},
    ],
    "tags": [{"name": "Important", "paths": [h(left / "gamma.txt")]}],
    "saved_searches": [
        {"id": "srch-1", "name": "Text files", "roots": [h(left)], "filter": flt(extension="txt"), "created_ms": 3}
    ],
    "updated_ms": 3,
}
(cfg / "collections.json").write_text(json.dumps(metadata, indent=2) + "\n")
PY

ENVV=(env ZET_FILES_CONFIG_DIR="$CFG" ZET_FILES_STATE_DIR="$STATE" \
  ZET_FILES_TRASH_DIR="$TRASH" ZET_FILES_CACHE_DIR="$CACHE")

# Populate a real copy receipt in the isolated operation journal for Recovery.
"${ENVV[@]}" "$BIN" --copy-benchmark "$FIX/left/recover-source.txt" \
  --copy-benchmark-dest "$FIX/right" >/dev/null 2>&1

cap() {
  local name="$1"; shift
  echo "--- capture $name"
  "${ENVV[@]}" "$BIN" --capture "$OUT/$name.png" --capture-size 1440x900 \
    --capture-scale 1.5 "$@" 2>&1 | grep -E "CAPTURE|error" || true
}

cap batch-rename --select-indices 0,1 --capture-power batch "$FIX/left"
cap compare --capture-commander --capture-commander-right "$FIX/right" \
  --capture-power compare "$FIX/left"
cap duplicates --capture-power duplicates "$FIX/left"
cap storage --capture-power storage "$FIX/left"
cap collections --capture-power collections "$FIX/left"
cap recovery --capture-power recovery "$FIX/left"
