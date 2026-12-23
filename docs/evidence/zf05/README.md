# ZF-05 Power Organization evidence

Final candidate binary: `target/release/zet-files`, SHA-256
`238c6f1a3dfd33a3c164faa9d3231457805cf4d812a97792a3f075d65e920a40`
(29,230,128 bytes, built with `cargo build --release --locked --offline` from
the implementation tree `f46718f`; the closure/evidence commit changes docs,
evidence and probe tooling only, and CI rebuilds `--release --locked`).

All captures, probes and benchmarks used disposable fixtures under
`/tmp/zet-zf05-*` with isolated `ZET_FILES_CONFIG_DIR`, `ZET_FILES_STATE_DIR`,
`ZET_FILES_TRASH_DIR` and `ZET_FILES_CACHE_DIR`. Owner files, Trash, cache,
preferences, journal, default handler (`inode/directory=folio.desktop`),
Omarchy/Hyprland configuration and the installed ZF-04-F3 package
(`/usr/bin/zet-files`, SHA-256 `80c22af4…`) were not modified. See
[`probes/environment.txt`](probes/environment.txt) and
[`probes/preservation.txt`](probes/preservation.txt).

## Contents

- [`captures/`](captures) — 13 live `grim` screenshots from the final binary's
  live probe: Places rail before/wheel-down/wheel-up/bottom/touchpad frames,
  Batch Rename ready plan and engine result/Operations receipt, Compare with
  verified content + bounded text diff, Duplicate Finder verified group/cleanup,
  Storage treemap and drilled subdirectory, Smart Collections resolved paths,
  Advanced Recovery proposals. Screenshots are 1280×720 native frames from the
  exact final binary (see environment note on the nested Hyprland fallback
  runner required while the owner's display session was locked).
- [`offscreen/`](offscreen) — 6 deterministic offscreen captures through the
  real wgpu Vulkan renderer at 1440×900 logical @1.5 (2160×1350 pixels) for all
  six workspaces, produced by `tools/capture/run_zf05_captures.sh` with the
  final binary while the owner session was locked.
- [`probes/live-probe-console.txt`](probes/live-probe-console.txt),
  `zf05-live-probe.txt`, `zf05-live-results.json` — final live probe transcript
  and structured results. It verifies rail wheel direction (down reveals later
  collections, up returns to top, bounds clamp, touchpad pixel accumulation,
  explorer non-scroll and modal isolation), Batch Rename preview + real engine
  rename, Commander Compare verified content/diff, Duplicate Finder hardlink
  distinction + explicitly checked Trash cleanup, Storage scan/drill, Smart
  Collections paths/tag/saved-search resolution, and Advanced Recovery batch
  reversal + verified copied-target Trash.
- `probes/{batch-rename,compare,duplicates,storage,collections,recovery}.txt`
  — AT-SPI snapshots of the rendered workspaces/controls/rows/tiles and rail
  entries.
- `tools/probes/zf05_nested_hyprland_probe.sh` (in repository `tools/probes/`)
  — reproducible final-probe runner: real Hyprland 0.57.2 (Wayland backend)
  nested in disposable headless Sway 1.12 at 1280×720, temp config only,
  compatibility shim capping `xdg_wm_base` v6→v5 for Sway; no owner config is
  read/modified. The release binary and all test/probe paths are unchanged.
- [`benchmarks/features/SUMMARY.md`](benchmarks/features/SUMMARY.md) — headless
  production-worker benchmark on a 10,156-entry / 10,152-file disposable
  fixture: duplicate discovery cold 219.3 ms / warm 219.7 ms (2,561 groups,
  hardlinks distinguished), storage scan 41.4/39.8 ms (10,157 nodes; hardlink
  single-counting + sparse accounting), verified directory compare 196.4/198.6
  ms (5,000 entries, 5,000 content-verified), collections filter 18.8/17.6 ms
  (5,000 matched). Page cache not dropped; raw JSON retained.
- [`benchmarks/explorer/SUMMARY.md`](benchmarks/explorer/SUMMARY.md) — shared
  ZF-04/ZF-05 explorer harness, 10k/100k × list/grid × 3 warm + 1 first-run,
  compared with accepted ZF-04 baseline summary: 100k warm medians startup
  151.2/152.0 ms (grid/list, -6.3% vs baseline), first rows 184.4/180.5 ms,
  listing complete 334.5/331.9 ms, scroll CPU p95 1.026/1.323 ms (worst warm
  median 1.412 ms, provisional <16.7 ms gate met), idle in-app CPU 0.009/0.010%,
  idle VmRSS 100.0/100.1 MB and VmHWM 115.2/115.4 MB (slightly above the <100 MB
  provisional idle RSS goal due to the six bounded ZF-05 worker threads; 27
  threads vs 21 baseline). Cold cache remains unverified without root.

## Verification coverage

Local final-tree checks: `cargo fmt --all -- --check`,
`cargo check --workspace --all-targets`,
`cargo clippy --workspace --all-targets -- -D warnings`,
`cargo test --workspace` (**211 tests**: 126 lib units + 85 integration
tests), and `cargo build --release --locked --offline` all pass.

ZF-05 tests cover stale request/event rejection across Batch/Compare/
Duplicates/Storage/Collections/Recovery, chain/cycle/collision batch rename,
non-UTF-8 raw bytes, partial failure/cancel rollback, permission failure,
chains/cycles/fingerprints, symlinks/hardlinks/sparse accounting, duplicate
content verification and safe cleanup rejection, collection schema/persistence/
malformed backups/missing targets/reconciliation, interrupted journal recovery
(existing engine journal tests), partial/cancel recovery refusals, large-
directory worker execution and bounded visible-row rendering (plus the
benchmarks above). Preserved ZF-00..ZF-04 suites remain green.

Required checks are re-run by CI on the exact final commit; the closure report
at `docs/ZF-05-CLOSURE.md` and its vault copy record exact final head and CI
run results.

## Reproduce

```bash
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release --locked --offline

# owner session (when unlocked):
python3 tools/probes/zf05_live_probe.py --binary target/release/zet-files \
  --out docs/evidence/zf05
# locked/display-unavailable fallback used for final evidence:
tools/probes/zf05_nested_hyprland_probe.sh target/release/zet-files docs/evidence/zf05

tools/capture/run_zf05_captures.sh docs/evidence/zf05/offscreen
python3 tools/bench/bench_zf05.py --binary target/release/zet-files \
  --out docs/evidence/zf05/benchmarks/features --files-per-side 5000
python3 tools/bench/run_benchmarks.py --binary target/release/zet-files \
  --out docs/evidence/zf05/benchmarks/explorer --sizes 10000,100000 \
  --views list,grid --warm-runs 3 \
  --baseline-summary docs/evidence/zf04/benchmarks/explorer/summary.json
```

Known limits and honest dispositions are in [`docs/ZF-05-CLOSURE.md`](../../ZF-05-CLOSURE.md):
owner physical-session live acceptance is still pending after the display lock;
the exact final binary live evidence used real Hyprland nested in disposable
headless Sway; cold page-cache startup and physical disk-full/root paths remain
unverified; idle RSS is ~0.2 MB over the provisional 100 MB goal due to the six
bounded ZF-05 worker threads. No ZF-06/AI/remote/background-index/permanent-
deletion/universal-undo feature was added.
