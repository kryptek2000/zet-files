#!/usr/bin/env bash
# ZF-04-F1 focused security repair probe: exercises the final release
# --preview-worker / --thumbnail-worker under kernel Landlock filesystem
# isolation and records replayable rejection of ffmpeg concat sibling,
# symlink and absolute-path external references, PDF decoding under the same
# domain, and fail-closed behavior for an invalid private workspace.
#
# Usage: tools/probes/zf04_f1_isolation_probe.sh [OUT_DIR]
#   OUT_DIR default: docs/evidence/zf04-f1/probes
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
BIN="${ZET_FILES_BIN:-$ROOT/target/release/zet-files}"
OUT="${1:-$ROOT/docs/evidence/zf04-f1/probes}"
mkdir -p "$OUT"
[[ -x "$BIN" ]] || { echo "missing release binary: $BIN" >&2; exit 1; }

BASE="$(mktemp -d /tmp/zet-zf04-f1-probe.XXXXXX)"
trap 'chmod -R u+rwX "$BASE" 2>/dev/null || true; rm -rf "$BASE"' EXIT
WS="$BASE/workspace"
python3 "$ROOT/tools/capture/make_zf04_fixture.py" "$WS"
SEC="$WS/Security"
ln -s secret.wav "$SEC/link.wav"
printf "ffconcat version 1.0\nfile 'link.wav'\n" > "$SEC/evil-link.mp4"
printf "ffconcat version 1.0\nfile '%s/secret.wav'\n" "$SEC" > "$SEC/evil-abs.mp4"
printf "ffconcat version 1.0\nfile 'file://%s/secret.wav'\n" "$SEC" > "$SEC/evil-fileurl.mp4"
mkdir -p "$BASE/work" "$BASE/badwork"
chmod 700 "$BASE/work"
chmod 755 "$BASE/badwork"

{
  echo "== ZF-04-F1 filesystem isolation probe =="
  echo "date_utc=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "binary=$BIN"
  echo "binary_sha256=$(sha256sum "$BIN" | awk '{print $1}')"
  echo "kernel=$(uname -r)"
  echo "landlock_lsm=$(grep -o 'landlock' /sys/kernel/security/lsm 2>/dev/null | head -1 || true)"
  echo "fixture=$WS (disposable; isolated work dirs)"
  echo
  python3 - "$BIN" "$WS" "$BASE/work" "$BASE/badwork" <<'PY'
import json, struct, subprocess, sys
binary, ws, work, badwork = sys.argv[1:5]
def run_worker(flag, path, arg3, arg4=None, extra_env=None):
    cmd = [binary, flag, str(path), str(arg3)]
    if arg4 is not None:
        cmd.append(str(arg4))
    p = subprocess.run(cmd, capture_output=True, env=extra_env)
    out = p.stdout
    header = None
    if len(out) >= 4:
        n = struct.unpack(">I", out[:4])[0]
        if n <= len(out) - 4:
            try:
                header = json.loads(out[4:4 + n])
            except Exception:
                header = {"kind": "undecodable-wire"}
    return p.returncode, header, p.stderr.decode(errors="replace").strip(), len(out)
def summarize(label, rc, h, err, out_len):
    if h is None:
        print(f"{label}: rc={rc} no-wire stdout={out_len} stderr={err[:200]!r}")
        return
    media = h.get("media") or {}
    print(
        f"{label}: rc={rc} kind={h.get('kind')} format={media.get('format')} "
        f"audio_codec={media.get('audio_codec')} video_codec={media.get('video_codec')} "
        f"message={h.get('message')!r} stderr={err[:160]!r}"
    )
# External-reference fixtures through the production hidden worker entrypoint;
# direct invocation also applies the same rlimits/no_new_privs/seccomp/Landlock
# sandbox (ensure_worker_sandbox + restrict_worker_filesystem).
for name in ["evil.mp4", "evil-link.mp4", "evil-abs.mp4", "evil-fileurl.mp4"]:
    rc, h, err, n = run_worker("--preview-worker", ws + "/Security/" + name, 1, work)
    summarize(name, rc, h, err, n)
    assert h is not None and h.get("kind") in ("error", "unsupported"), (name, h)
    assert not (h.get("media") or {}).get("audio_codec"), (name, h)
    assert "secret" not in (h.get("media") or {}).get("format", "")
# Selected input and trusted decoders still work under the same policy.
rc, h, err, n = run_worker("--preview-worker", ws + "/Documents/Media/clip.mp4", 1, work)
summarize("selected-video.mp4", rc, h, err, n)
assert rc == 0 and h and h.get("kind") == "media", h
rc, h, err, n = run_worker("--preview-worker", ws + "/Documents/Docs/report.pdf", 2, work)
summarize("selected-report.pdf-page2", rc, h, err, n)
assert rc == 0 and h and h.get("kind") == "pdf" and h.get("page") == 2, h
# Fail closed when the private workspace is not isolated (world-readable).
rc, h, err, n = run_worker("--preview-worker", ws + "/Documents/README.md", 1, badwork)
summarize("invalid-workspace-preview", rc, h, err, n)
assert h and h.get("kind") == "unsupported" and "Filesystem isolation unavailable" in (h.get("message") or ""), h
rc, h, err, n = run_worker("--thumbnail-worker", ws + "/Media-Grid/card.png", 128, badwork)
summarize("invalid-workspace-thumbnail", rc, h, err, n)
assert rc != 0 and "Filesystem isolation unavailable" in err and n == 0, (rc, err, n)
# Valid thumbnail worker under Landlock emits a bounded RGBA payload.
rc, h, err, n = run_worker("--thumbnail-worker", ws + "/Media-Grid/card.png", 128, work)
print(f"valid-thumbnail: rc={rc} payload_bytes={n} stderr={err[:120]!r}")
assert rc == 0 and n > 8, (rc, n, err)
PY
  echo
  echo "isolation_mechanism=Landlock filesystem ruleset (selected input exact file read-only, private 0700 workspace writable/output, trusted runtime dirs read/execute) + rlimits + no_new_privs + network-denying seccomp + process group"
} | tee "$OUT/f1-isolation-probe.txt"
