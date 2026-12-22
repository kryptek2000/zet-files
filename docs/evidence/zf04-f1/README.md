# ZF-04-F1 Focused Preview Isolation Repair evidence

Repair baseline: `d56a4bce4998f7fe3cef16227b4d49a9a6d78569` (ZF-04 candidate).
Repair candidate binary: `target/release/zet-files`, SHA-256
`18ffceffd6b365e3e3f08e0eef975e7708fd988f0bd976a4dcd5227674c2ae7e`
(`cargo build --release --locked --offline`).

All probes/captures/benchmarks used disposable fixtures and isolated
`ZET_FILES_CONFIG_DIR`, `ZET_FILES_STATE_DIR`, `ZET_FILES_TRASH_DIR` and
`ZET_FILES_CACHE_DIR`. Owner config/Trash/cache/default handler (`folio.desktop`)
and installed ZF-03-F1 `/usr/bin/zet-files` (`ef3f39fa…`) were unchanged.

## Repair evidence

- [`probes/f1-isolation-probe.txt`](probes/f1-isolation-probe.txt) — replayable
  release-worker transcript on Linux with Landlock LSM available:
  - ffmpeg ffconcat sibling reference (`evil.mp4` → `secret.wav`) rejected with
    `Permission denied`; no secret stream metadata (`format`/`audio_codec`
    absent) vs pre-repair worker which opened it and reported `format: concat`,
    `audio_codec: pcm_s16le`.
  - ffmpeg ffconcat symlink reference (`evil-link.mp4` → `link.wav` → `secret.wav`)
    rejected with `Permission denied`.
  - ffmpeg ffconcat absolute path and `file://` URL references rejected
    (`Operation not permitted`/`Unsafe file name`) and blocked by the same
    Landlock policy as verified directly by the unit sandbox test.
  - Selected normal video (`clip.mp4`) preview/poster and selected PDF page 2
    still decode successfully under the same Landlock domain.
  - Invalid world-readable workspace fails closed: preview worker emits an
    honest `unsupported` wire notice `"Filesystem isolation unavailable: private
    workspace permissions are not owner-only; preview refused"`; thumbnail
    worker exits nonzero with no payload.
  - Valid thumbnail worker under Landlock emits a bounded payload.
- [`captures/lens-isolation-blocked.png`](captures/lens-isolation-blocked.png) —
  offscreen native Vulkan Lens capture showing the crafted concat media refused
  with `Permission denied` (no secret file decoded).
- [`captures/live/live-commander-right.png`](captures/live/live-commander-right.png)
  and `live-commander.png` — live Wayland capture evidence for directional
  Commander controls: left active shows `Copy →`/`Move →`; right active shows
  `← Copy`/`← Move` pointing at the destination (left) pane, with matching
  AccessKit labels.
- [`captures/`](captures/) — full 21-capture offscreen suite (20 preserved
  ZF-04 captures + `lens-isolation-blocked.png`) and 22 live Wayland screenshots
  regenerated from the repaired binary, confirming Lens image/audio/video/PDF,
  Navigator, palette, thumbnails, Commander copy/session restore still work.
- [`probes/native-omarchy-session.txt`](probes/native-omarchy-session.txt) and
  `a11y-zf04-native-*.txt` — native Omarchy/Hyprland Vulkan probe rerun on the
  repaired binary; palette AT-SPI action toggled Commander, accessible transfer
  labels reflect right-destination, owner config/default handler unchanged.
- [`benchmarks/concurrency/SUMMARY.md`](benchmarks/concurrency/SUMMARY.md) —
  nested headless Wayland concurrent sample (10 ms interval, 1,174 samples,
  13.78 s) while Commander dual panes, 9 visible large-image thumbnails and a
  Lens preview were active: peak combined RSS 457.7 MB (app 208.1 MB + child
  workers peak 145.2 MB), peak app threads 28, descendant processes 2, peak
  concurrent preview/thumbnail workers 1/1, 54 samples with preview+thumbnail
  concurrently and dual-pane Commander enabled; observed worker limits
  (RLIMIT_CPU 6 s, RLIMIT_AS 1,536 MiB, RLIMIT_FSIZE 32 MiB, RLIMIT_NOFILE 64,
  RLIMIT_CORE 0), `Seccomp=2`/`Seccomp_filters=1`, `NoNewPrivs=1`. Nested Sway
  uses software GL llvmpipe, so app RSS includes software GL allocations and is
  not directly comparable to the native Vulkan idle-RSS benchmark; this is one
  focused resource sample, not a performance optimization claim.
- [`probes/environment.txt`](probes/environment.txt) — hashes, kernel/Landlock,
  decoders, isolation hashes and owner package/default-handler state.

## Regression coverage

`tests/zf04_f1_isolation.rs` adds 3 integration tests and `src/preview.rs`
adds 1 Linux unit test (total **176 tests**):
- Landlock child-process enforcement: selected input read allowed, private
  workdir write/read allowed, sibling and absolute-path reads denied, symlink
  target read denied, write outside workdir denied (`PermissionDenied`).
- ffmpeg concat sibling/symlink/absolute/file-URL references rejected through
  the production `PreviewClient`.
- PDF and thumbnail worker isolation (PDF works under same domain; malicious
  concat video preview/thumbnail fail with no decoded sibling data).
- Fail-closed invalid private workspace for preview (unsupported wire notice)
  and thumbnail (nonzero/no payload) workers.
- Commander directional labels (`Copy →`/`Move →` for left active;
  `← Copy`/`← Move` for right active) and contextual AccessKit labels.

Reproduce:

```bash
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace -- --test-threads=1
cargo build --release --locked --offline
tools/probes/zf04_f1_isolation_probe.sh docs/evidence/zf04-f1/probes
tools/capture/run_zf04_captures.sh docs/evidence/zf04-f1/captures
tools/probes/zf04_live_probe.sh docs/evidence/zf04-f1
tools/probes/zf04_native_probe.sh docs/evidence/zf04-f1/probes
python3 tools/bench/bench_zf04_f1_concurrency.py \
  --binary target/release/zet-files --out docs/evidence/zf04-f1/benchmarks/concurrency
```
