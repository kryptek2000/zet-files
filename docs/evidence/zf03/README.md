# ZF-03 Everyday File Manager Replacement evidence

> ZF-03-F1 repair note: these captures, probes and benchmark artifacts were
> recorded on the ZF-03 candidate binary `33894119…`. The focused device/
> archive safety repairs and new deterministic regression tests in ZF-03-F1
> are documented in [`../../ZF-03-F1-CLOSURE.md`](../../ZF-03-F1-CLOSURE.md);
> UI, architecture and accepted performance dispositions are unchanged.

Final candidate binary: `target/release/zet-files`, SHA-256
`338941198c8d031beb5431ce6349ca549ea9384b4ddba8120645b44af243c301`
(built from the implementation/evidence commits; the trailing closure/report
commit changes only docs/evidence/closure text and CI rebuilds `--locked`).

All probes used disposable fixtures under `/tmp/zet-zf03-*` or
`/tmp/opencode/zf03-*` with isolated `ZET_FILES_CONFIG_DIR`,
`ZET_FILES_STATE_DIR` and `ZET_FILES_TRASH_DIR`; the owner's personal files,
preferences, journal, Trash, default handler and Omarchy/Hyprland configuration
were not modified (`~/.config/zet-files` and `~/.local/state/zet-files` remain
absent; default `inode/directory` handler remains `folio.desktop`).

## Contents

- [`captures/CAPTURES.md`](captures/CAPTURES.md) — 13 deterministic offscreen
  captures through the real wgpu Vulkan renderer at wide/fractional/100%/200%
  and narrow layouts, plus 17 live Wayland screenshots from the nested
  wlroots Sway interaction probe.
- [`probes/live-wayland-probe.txt`](probes/live-wayland-probe.txt) — full
  scripted live Wayland transcript (tabs, session restore, missing location,
  bookmarks add/rename/reorder/remove, search hidden-file respect, Open With,
  properties including symlink info, archive browse/extract/conflict Keep
  Both/unsafe rejection, engine journal receipts).
- `probes/live-session-restored.json`, `live-bookmarks-final.json`,
  `live-archive-ops-journal.jsonl`, `live-wayland-app.log` — raw artifacts from
  the live Wayland probe.
- [`probes/native-omarchy-session.txt`](probes/native-omarchy-session.txt) and
  [`probes/a11y-zf03-native.txt`](probes/a11y-zf03-native.txt) — real native
  Omarchy/Hyprland session launch of the final binary (isolated config/state/
  Trash, native Vulkan renderer, `org.zetfiles.ZetFiles` client) and native
  AT-SPI action/tree transcript showing toolbar, tab list, places rail with
  bookmark availability (`Bookmark Documents: available`, `Bookmark Field
  Laptop (unavailable): unavailable`), real mounted/unmounted devices
  (`/dev/mapper/root`, `/dev/sda1`, `/dev/sda`, `/dev/sda2`), and the quick
  search entry. The owner's Omarchy session lock screen was active
  (`omarchy-shell lock isLocked` = true), so whole-desktop `grim` captured only
  the lock overlay and is not presented as app evidence; interactive
  screenshots come from the nested Wayland probe and offscreen native Vulkan
  captures.
- [`probes/environment.txt`](probes/environment.txt) — final binary hash,
  toolchain, Omarchy/Hyprland, monitor/scale, GPU, handler isolation.
- [`probes/packaging-verification.txt`](probes/packaging-verification.txt) —
  two isolated `makepkg` runs: deterministic source tarball
  `7ef94cc…`/final hash recorded below, packaged binary hash, package contents,
  desktop validation, isolated extract/install/theme smoke and rollback.
- [`benchmarks/COPY-1GB.md`](benchmarks/COPY-1GB.md) — final-binary warm 1 GiB
  copy comparison (3 runs, SHA-256 verified after every copy): engine median
  **6941.8 ms (147.5 MiB/s)** vs native `cp --reflink=never --preserve`
  **5582.3 ms (183.4 MiB/s)**; ratio 1.244 on this shared host (earlier runs
  varied substantially; raw per-run values retained without smoothing).
- [`benchmarks/explorer/SUMMARY.md`](benchmarks/explorer/SUMMARY.md) — repeated
  10k/100k list+grid explorer benchmark on the final binary: 100k scroll CPU
  p95 0.864 ms (list) / 1.021 ms (grid), total p95 1.647 / 1.772 ms, rebuild
  p95 0.271 / 0.180 ms; warm idle VmRSS 96.9 / 97.1 MB, peak VmHWM 113.0 /
  112.7 MB. First-run startup/idle samples varied on the shared host (raw JSON
  retained; cold page cache was not dropped).

## Verification coverage

`cargo test --workspace` passed **158 tests** at the ZF-03 candidate (161 after the ZF-03-F1 regression tests):

- 106 library/unit tests (core ZF-00/01/02 plus new `bookmarks`, `session`,
  `fs::search`, `fs::properties`, `platform::apps`, `platform::devices`,
  `ops::archive` and engine extraction tests);
- 7 preserved ZF-00 fixtures, 3 preserved ZF-01 explorer fixtures;
- 27 preserved ZF-02 operations integration tests, 4 preserved ZF-02 UI tests;
- 7 ZF-03 feature integration tests (`tests/zf03_features.rs`): archive
  engine success/conflict/rejection/cancel/decompression limits, raw-safe
  hidden-aware stale-rejecting search, async properties directory size,
  honest external launch failures/terminal rejection, removed-device failure
  and active-operation ejection guard, operation target retention across tab
  switches;
- 4 ZF-03 UI/a11y fixtures (`tests/zf03_ui.rs`): tab bar layout/hit/a11y/stale
  rejection, bookmarks/recents/devices rail + context menus, quick search
  UI/filter/a11y, Open With/Properties/Archive modals and narrow layout.

Required checks on the exact pushed commit:

```bash
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release --locked
```

Local verification passed on final binary
`338941198c8d031beb5431ce6349ca549ea9384b4ddba8120645b44af243c301`;
exact-head CI results are recorded in the closure report / vault copy.

## Packaging verification

`tools/package/verify_packaging.sh` runs `desktop-file-validate`, builds a
deterministic sorted source tarball from the current tree (excluding
`target/`, `.git`, `tools/zf-pointer/target` and `__pycache__`), builds a real
`makepkg` package in a disposable directory under git-ignored `target/` using
`cargo build --release --locked --offline` with path remapping, checks the
expected `/usr/bin/zet-files`, desktop entry, icon, README and
`DESKTOP-INTEGRATION.md` payload, extracts into a disposable root (no system
install), validates the packaged desktop entry, runs isolated `--version`,
`--print-theme` fallback and size/theme smoke checks with throwaway
config/state/Trash, then removes the extracted root and temporary tree and
verifies rollback.

Two consecutive isolated runs at the implementation tree produced identical
source tarball SHA-256
`7a8153927e434e5c1d8ed94454e6fecd46b6afe6eaf945f13172d44ca52a01b4`
and identical packaged binary SHA-256
`030ff36c73d837a209f9623f4effcf944b24dc0afde0dfe35092d313d27e74e1`.
The outer package container SHA-256 differed between the two disposable work
directories (`5656eb68…` vs `73feb7d0…`) because `makepkg` metadata embeds the
build-directory path; the payload list, desktop validation, isolated
`zet-files 0.1.0 --version`, theme/size smoke and rollback/removal checks were
identical and passed. The recorded tarball hash is for that verified tree;
subsequent evidence-index/closure doc-only commits do not change application
source or the compiled binary.

The package recipe does not touch `/usr`, `~/.config`, Omarchy/Hyprland
configuration or the default handler.

## Reproduce

```bash
tools/capture/run_zf03_captures.sh docs/evidence/zf03/captures
tools/probes/zf03_live_probe.sh docs/evidence/zf03
python3 tools/bench/bench_copy.py --binary target/release/zet-files \
  --out docs/evidence/zf03/benchmarks --runs 3
TMPDIR="$PWD/target" python3 tools/bench/run_benchmarks.py \
  --binary target/release/zet-files \
  --out docs/evidence/zf03/benchmarks/explorer \
  --sizes 10000,100000 --views list,grid --warm-runs 3 \
  --baseline-summary docs/evidence/benchmarks/summary.json
tools/package/verify_packaging.sh
```

The live probe requires `sway`, `swaymsg`, `grim`, `wtype` and the probe-only
`tools/zf-pointer` release helper; it runs in a nested headless Wayland
compositor (software GL llvmpipe) and writes only to disposable directories.

## Honest limitations / unverified

- Cold page-cache startup/copy was not measured (requires root page-cache drop).
- Physical disk-full/ENOSPC was not induced; deterministic injected failures
  and permission-denied tests cover the engine paths. Physical removable-device
  mount/unmount/eject was intentionally not exercised on owner hardware; device
  discovery is real/read-only in native evidence and busy/auth-denied/removed/
  active-operation guards are covered by tests and fail-closed classification.
- X11 and other compositors remain unverified; nested Wayland used llvmpipe
  software GL while offscreen/native Omarchy probes used the real Vulkan Intel
  renderer.
- Archive support is bounded to TAR (ustar/GNU/PAX), TAR.GZ/TGZ and ZIP
  (stored/deflate, non-ZIP64, unencrypted); 7z/RAR/xz/zstd tar, encrypted/
  multi-disk/ZIP64 archives and special/symlink/hardlink entries are rejected.
- Open With rejects `Terminal=true` apps; rare desktop Exec field codes beyond
  the documented subset are ignored. Property sizing is bounded and reports
  partial/inaccessible results.
- Journal remains durable receipts, not backup/undo; recovery never
  auto-deletes ambiguous artifacts; permanent deletion/Empty Trash and ZF-04+
  features remain out of scope.
- The packaging source tarball hash is deterministic for a fixed working tree
  and the extracted packaged binary is reproducible across disposable build
  paths (`--remap-path-prefix`); the outer `.pkg.tar.zst` container hash can
  vary with `makepkg` build-directory metadata. Closure/report doc-only
  commits after the evidence commit do not change application source.
