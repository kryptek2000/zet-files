# ZF-04 ZET Lens & Commander evidence

Final candidate binary: `target/release/zet-files`, SHA-256
`ccef5eb6adf4c9bb7a4eab3c76253ca6cf11464b0d8109c5729b424c355f6558`
(built with `cargo build --release --locked --offline` from the implementation/
evidence tree; the trailing closure/report commit changes only docs/evidence/
closure text and CI rebuilds `--locked`).

All captures, probes and benchmarks used disposable fixtures under
`/tmp/zet-zf04-*` or `/tmp/opencode/zf04-*` with isolated
`ZET_FILES_CONFIG_DIR`, `ZET_FILES_STATE_DIR`, `ZET_FILES_TRASH_DIR` and
`ZET_FILES_CACHE_DIR`. The owner's personal files, preferences, journal, Trash,
cache, default handler (`inode/directory=folio.desktop`), Omarchy/Hyprland
configuration and installed ZF-03-F1 system package
(`/usr/bin/zet-files`, SHA-256
`ef3f39fa27735a4408d0ec8a01e2d9d2d74e87544caac0d5696d052042d8f275`) were not
modified. See [`probes/environment.txt`](probes/environment.txt).

## Contents

- [`CAPTURES.md`](CAPTURES.md) — 20 deterministic offscreen captures through
  the real wgpu Vulkan renderer at wide/fractional (1.5 + 1.25), 100%, HiDPI
  2.0 and narrow 560×600 layouts, plus 22 live Wayland screenshots from the
  nested wlroots Sway interaction probe.
- [`probes/live-wayland-probe.txt`](probes/live-wayland-probe.txt) — scripted
  nested Wayland transcript: Lens image/zoom/source/Markdown/PDF page 2/audio/
  video, Navigator fuzzy + content + hidden toggle + result activation,
  Command Palette grid-view/list-view/Commander commands, lazy thumbnail cache
  generation, cross-pane copy receipt through the ZF-02 engine, pane switch and
  Commander session restore.
- `probes/live-ops-journal.jsonl`, `live-session-commander.json`,
  `live-session-restored.json`, `live-wayland-app.log`, `live-isolation.txt` —
  raw artifacts from the live probe (copy succeeded 1 done / 0 failed / 120
  bytes; 5 lazy thumbnails cached; no navigator persistent index files).
- [`probes/native-omarchy-session.txt`](probes/native-omarchy-session.txt) and
  `probes/a11y-zf04-native-*.txt` — native launch under the real Omarchy/
  Hyprland session with the Vulkan Intel renderer, AT-SPI Instant Navigator
  dialog/fields/toggles/result, Command Palette dialog/items, native AT-SPI
  click action on the “Toggle ZET Commander” item, Commander pane/divider/action
  nodes, right-pane entries, persisted session and owner-config/default-handler
  unchanged verification.
- [`benchmarks/explorer/SUMMARY.md`](benchmarks/explorer/SUMMARY.md) — repeated
  ZF-04 explorer benchmark (10k/100k × list/grid × 3 warm + 1 first-run, 21
  threads including the bounded ZF-04 workers): 100k warm median startup
  157.4/161.4 ms, first rows 194.2/193.7 ms, scroll CPU p95 1.003/1.191 ms,
  idle in-app CPU 0.010/0.011%, idle VmRSS 98.4/98.6 MB, VmHWM 112.6/113.3 MB;
  all provisional gates met on this run (cold cache still not measurable
  without root).
- [`benchmarks/preview-search/SUMMARY.md`](benchmarks/preview-search/SUMMARY.md) —
  headless production-worker benchmark: isolated Lens preview medians 26.8 ms
  PNG, 20.7 ms JPEG, 12.6 ms SVG, 18.5 ms source, 8.4 ms Markdown/text/WAV,
  69.0 ms PDF, 170.8 ms video poster; 24/24 cold thumbnails in 673.6 ms total
  and 24/24 warm disk-cache hits in 51.8 ms total (24 files / 79,878 B cache);
  Instant Navigator over 6,509 entries: fuzzy median 4.157 ms (80 results),
  content median 37.439 ms (400 results, 1,809,200 content bytes read), no
  truncation, no persistent index.
- [`probes/packaging-verification.txt`](probes/packaging-verification.txt) —
  isolated `makepkg` packaging/install/rollback verification (see below).

## Verification coverage

`cargo fmt --all -- --check`, `cargo check --workspace --all-targets`,
`cargo clippy --workspace --all-targets -- -D warnings`,
`cargo test --workspace` (172 tests) and `cargo build --release --locked` passed
locally on the candidate tree.

- 107 library/unit tests (preserved ZF-00/01/02/03 units plus session Commander
  snapshot coverage);
- 7 ZF-00 fixtures, 3 ZF-01 explorer fixtures;
- 27 ZF-02 operations integration tests, 4 ZF-02 UI tests;
- 9 preserved ZF-03 feature tests, 4 preserved ZF-03 UI tests;
- 6 ZF-04 feature integration tests (`tests/zf04_features.rs`): Lens supported
  types + malformed/oversized/symlink/bounded-source-Markdown rejection,
  stale/cancel preview rejection, Navigator hidden/exclusions/symlink-loop/
  depth/result caps/content match/cancellation/raw non-UTF-8 root, thumbnail
  cache hit/invalidation/memory bounds, independent Commander panes/session
  persistence/cross-pane Copy+Move through the real engine, contextual palette
  catalog/search/PDF zoom;
- 5 ZF-04 UI/a11y fixtures (`tests/zf04_ui.rs`): Commander independent
  panes/divider/focus/ratio/narrow layouts + hit tests, Lens all preview kinds
  wide/narrow + image primitives, Navigator/Palette modal layouts/hit tests,
  grid thumbnail rendering/fallback, AccessKit Commander/Lens/Navigator/
  Palette nodes and stale-token rejection.

Required checks on the exact candidate commit are re-run by CI; exact-head CI
run results are recorded in the closure report.

## Reproduce

```bash
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release --locked
tools/capture/run_zf04_captures.sh docs/evidence/zf04/captures
tools/probes/zf04_live_probe.sh docs/evidence/zf04
tools/probes/zf04_native_probe.sh docs/evidence/zf04/probes
python3 tools/bench/bench_zf04.py --binary target/release/zet-files \
  --out docs/evidence/zf04/benchmarks/preview-search
TMPDIR="$PWD/target" python3 tools/bench/run_benchmarks.py \
  --binary target/release/zet-files \
  --out docs/evidence/zf04/benchmarks/explorer \
  --sizes 10000,100000 --views list,grid --warm-runs 3 \
  --baseline-summary docs/evidence/benchmarks/summary.json
tools/package/verify_packaging.sh
```

Known limits and honest dispositions are documented in the closure report and
README: cold page-cache startup is unverified without root; optional poppler/
ffmpeg decoders are required for PDF/media previews/thumbnails and absence is
reported honestly; the installed ZF-03-F1 system package was intentionally not
replaced; no owner config/default-manager/Hyprland changes were made.
