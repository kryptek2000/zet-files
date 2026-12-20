#!/usr/bin/env bash
# Deterministic ZF-02 native capture suite (offscreen target through the real
# wgpu renderer, real directory metadata, real Omarchy palettes). Screenshots
# come from the release binary, never mocked, and ZET_FILES_CONFIG_DIR points
# at a disposable directory so owner preferences are never read or written.
#
# Usage: tools/capture/run_zf02_captures.sh [OUT_DIR] [DIRECTORY]
#   OUT_DIR   default: docs/evidence/zf02/captures
#   DIRECTORY default: repository root (real files)
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
BIN="${ZET_FILES_BIN:-$ROOT/target/release/zet-files}"
OUT="${1:-$ROOT/docs/evidence/zf02/captures}"
DIR="${2:-$ROOT}"
CAT="${ZET_FILES_THEME_CATPPUCCIN:-/usr/share/omarchy/themes/catppuccin}"
LATTE="${ZET_FILES_THEME_LATTE:-/usr/share/omarchy/themes/catppuccin-latte}"
FIX="$(mktemp -d /tmp/zet-zf01-capture-fixtures.XXXXXX)"
CFG="$(mktemp -d /tmp/zet-zf02-capture-config.XXXXXX)"
STATE="$(mktemp -d /tmp/zet-zf02-capture-state.XXXXXX)"
TRASH="$(mktemp -d /tmp/zet-zf02-capture-trash.XXXXXX)"
trap 'chmod -R u+rwX "$FIX" 2>/dev/null || true; rm -rf "$FIX" "$CFG" "$STATE" "$TRASH"' EXIT
mkdir -p "$OUT"

if [[ ! -x "$BIN" ]]; then
  echo "missing release binary: $BIN (run cargo build --release)" >&2
  exit 1
fi

# Disposable fixtures for state captures.
mkdir -p "$FIX/empty" "$FIX/locked" "$FIX/hostile" "$FIX/only-hidden"
touch "$FIX/only-hidden/.secret"
python3 - "$FIX" <<'PY'
import os, sys
fix = sys.argv[1]
hd = os.path.join(fix, "hostile").encode()
def touch(name, data=b"x"):
    with open(hd + b"/" + name, "wb") as f:
        f.write(data)
touch("日本語のファイル.md".encode(), b"# Unicode\n")
touch("café résumé.txt".encode(), b"x")
touch("with space.txt".encode(), b"hello world\n" * 20)
touch(("very-long-name-" + "segment-" * 18 + ".txt").encode(), b"long")
touch(b"line\nbreak\tname.txt", b"x")
touch(b"bad\xffname\xfe.bin", b"\x00\x01\x02")
touch(b"plain.txt", b"hello\n")
os.symlink("../does-not-exist", os.path.join(fix, "hostile", "broken-link"))
os.symlink(os.path.join(fix, "empty"), os.path.join(fix, "hostile", "link-to-empty-dir"))
os.chmod(os.path.join(fix, "locked"), 0o000)
PY

# Visible index of README.md matching the default sort (folders first,
# hidden dotfiles filtered) so captures select the real README row/card.
README_INDEX="$(python3 - "$DIR" <<'PY'
import os, sys
d = sys.argv[1]
entries = [n for n in os.listdir(d) if not n.startswith('.')]
dirs = sorted([n for n in entries if os.path.isdir(os.path.join(d, n))], key=lambda s: s.lower())
files = sorted([n for n in entries if not os.path.isdir(os.path.join(d, n))], key=lambda s: s.lower())
ordered = dirs + files
print(ordered.index('README.md') if 'README.md' in ordered else min(5, len(ordered) - 1))
PY
)"
SEL="${ZET_FILES_CAPTURE_INDEX:-$README_INDEX}"

cap() {
  local name="$1"; shift
  echo "--- capture $name"
  ZET_FILES_CONFIG_DIR="$CFG" ZET_FILES_STATE_DIR="$STATE" ZET_FILES_TRASH_DIR="$TRASH" "$BIN" --capture "$OUT/$name.png" "$@" 2>&1 | grep -E "CAPTURE|error" || true
}

# Wide Signature layouts on installed dark and light Omarchy themes.
ZET_FILES_THEME_DIR="$CAT" cap wide-grid-catppuccin-dark --view grid --capture-size 1440x900 --capture-scale 1.5 --select-index "$SEL" "$DIR"
ZET_FILES_THEME_DIR="$CAT" cap wide-list-catppuccin-dark --view list --capture-size 1440x900 --capture-scale 1.5 --select-index "$SEL" "$DIR"
ZET_FILES_THEME_DIR="$LATTE" cap wide-grid-catppuccin-light --view grid --capture-size 1440x900 --capture-scale 1.5 --select-index "$SEL" "$DIR"
ZET_FILES_THEME_DIR="$LATTE" cap wide-list-catppuccin-light --view list --capture-size 1440x900 --capture-scale 1.5 --select-index "$SEL" "$DIR"
# Wide layout on the owner's actual current Omarchy theme (live adapter).
ZET_FILES_THEME_DIR= cap wide-grid-current-omarchy --view grid --capture-size 1440x900 --capture-scale 1.5 --select-index "$SEL" "$DIR"
# Signature fallback when the theme is missing.
ZET_FILES_THEME_DIR="$FIX/no-such-theme" cap wide-grid-signature-fallback --view grid --capture-size 1440x900 --capture-scale 1.5 --select-index "$SEL" "$DIR"

# Hidden files shown + multi-selection + Inspector summary.
ZET_FILES_THEME_DIR="$CAT" cap wide-grid-hidden-catppuccin --view grid --show-hidden --capture-size 1440x900 --capture-scale 1.5 --select-index 0 "$DIR"
ZET_FILES_THEME_DIR="$CAT" cap wide-grid-multi-catppuccin --view grid --capture-size 1440x900 --capture-scale 1.5 --select-indices "0,1,$SEL" "$DIR"
ZET_FILES_THEME_DIR="$CAT" cap wide-list-multi-catppuccin --view list --capture-size 1440x900 --capture-scale 1.5 --select-indices "$SEL,0,1" "$DIR"
ZET_FILES_THEME_DIR="$LATTE" cap wide-grid-multi-light --view grid --capture-size 1440x900 --capture-scale 1.5 --select-indices "0,1,$SEL" "$DIR"

# Context menus (entry and empty area), dark and light.
ZET_FILES_THEME_DIR="$CAT" cap wide-grid-menu-entry --view grid --capture-size 1440x900 --capture-scale 1.5 --select-index "$SEL" --capture-menu entry "$DIR"
ZET_FILES_THEME_DIR="$CAT" cap wide-list-menu-empty --view list --capture-size 1440x900 --capture-scale 1.5 --select-index "$SEL" --capture-menu empty "$DIR"
ZET_FILES_THEME_DIR="$LATTE" cap wide-list-menu-entry-light --view list --capture-size 1440x900 --capture-scale 1.5 --select-index "$SEL" --capture-menu entry "$DIR"

# Fractional scaling checks at 100%, 150%, 200%.
ZET_FILES_THEME_DIR="$CAT" cap scale-100-grid --view grid --capture-size 1440x900 --capture-scale 1.0 --select-index "$SEL" "$DIR"
ZET_FILES_THEME_DIR="$CAT" cap scale-200-grid --view grid --capture-size 1100x760 --capture-scale 2.0 --select-index "$SEL" "$DIR"

# Narrow tile 760x860 and minimum window 560x600.
ZET_FILES_THEME_DIR="$CAT" cap narrow-760x860-grid --view grid --capture-size 760x860 --capture-scale 1.5 --select-index "$SEL" "$DIR"
ZET_FILES_THEME_DIR="$LATTE" cap narrow-760x860-grid-light --view grid --capture-size 760x860 --capture-scale 1.5 --select-index "$SEL" "$DIR"
ZET_FILES_THEME_DIR="$CAT" cap narrow-760x860-list --view list --capture-size 760x860 --capture-scale 1.5 --select-index "$SEL" "$DIR"
ZET_FILES_THEME_DIR="$CAT" cap narrow-560x600-grid-minimum --view grid --capture-size 560x600 --capture-scale 1.5 --select-index 0 "$DIR"
ZET_FILES_THEME_DIR="$CAT" cap narrow-560x600-list-minimum --view list --capture-size 560x600 --capture-scale 1.5 --select-index 0 "$DIR"
ZET_FILES_THEME_DIR="$CAT" cap narrow-grid-inspector-overlay --view grid --capture-size 760x860 --capture-scale 1.5 --select-index "$SEL" --overlay inspector "$DIR"
ZET_FILES_THEME_DIR="$CAT" cap narrow-grid-rail-overlay --view grid --capture-size 760x860 --capture-scale 1.5 --select-index "$SEL" --overlay rail "$DIR"

# Distinct states: empty, hidden-only, permission denied, missing path, hostile names.
ZET_FILES_THEME_DIR="$CAT" cap state-empty-grid --view grid --capture-size 1000x760 --capture-scale 1.5 "$FIX/empty"
ZET_FILES_THEME_DIR="$CAT" cap state-empty-list --view list --capture-size 1000x760 --capture-scale 1.5 "$FIX/empty"
ZET_FILES_THEME_DIR="$CAT" cap state-hidden-only-grid --view grid --capture-size 1000x760 --capture-scale 1.5 "$FIX/only-hidden"
ZET_FILES_THEME_DIR="$CAT" cap state-permission-denied-grid --view grid --capture-size 1000x760 --capture-scale 1.5 "$FIX/locked"
ZET_FILES_THEME_DIR="$CAT" cap state-missing-list --view list --capture-size 1000x760 --capture-scale 1.5 "$FIX/does-not-exist"
ZET_FILES_THEME_DIR="$CAT" cap state-hostile-names-grid --view grid --capture-size 1440x900 --capture-scale 1.5 --select-index 6 "$FIX/hostile"
ZET_FILES_THEME_DIR="$CAT" cap state-hostile-names-list --view list --capture-size 1440x900 --capture-scale 1.5 --select-index 6 "$FIX/hostile"
echo "ZF-02 explorer captures written to $OUT (isolated config/state/trash; read-safe; no mutations)"
