# ZF-00B / ZF-01..04 benchmark harness

`run_benchmarks.py` generates disposable directories with 1 000, 10 000 and
100 000 empty files (plus a `sub/` directory with 100 files for the nested
navigation phase) under the system temp directory, runs the release binary
in `--benchmark-json` mode, samples `/proc/<pid>/status` and
`/proc/<pid>/stat` during the 3 s idle window, and writes:

- `<out>/raw-<entries>-<label>.json` — one JSON per run with in-app timings,
- `<out>/summary.json` — hardware/method plus per-size warm medians/first run,
- `<out>/SUMMARY.md` — tables and target comparison.

In-app phases per run:

1. Start at the fixture directory; record `startup.first_frame_ms`
   (process start → first presented frame), listing first batch / first
   presented frame containing rows / completion latency from the scan request,
   batch count, maximum batch size and bounded queue capacity.
2. Idle for 3 s in `ControlFlow::WaitUntil` (no redraws, no polling); measure
   CPU with `getrusage` and externally from `/proc`. External harness also
   records VmRSS, VmHWM and thread count at `BENCH idle_start`/`idle_end`.
3. 120 synchronous page-scroll steps alternating direction every 15 steps,
   calling the same rebuild/render path as interactive scrolling; record
   total, CPU input-to-submit, scene rebuild, renderer prepare/submit and
   swapchain acquire wait distributions (p50/p95/p99/max).
4. Navigate to `<fixture>/sub` by the normal generation-tagged navigation
   path and record first batch / first rows presented / completion latency;
   navigate if the parent contains a regular file is not benchmarked here.

Usage:

```bash
cargo build --release --locked
python3 tools/bench/run_benchmarks.py --out docs/evidence/benchmarks --warm-runs 3
```

The harness requires a live Wayland session with a tiled window (it was run
on the owner's Hyprland workspace). It never modifies browsed files: fixtures
are disposable `.txt`/`.md` files created and removed by the script. Page
cache is not dropped (root required), so run 0 is labelled `first-run`, not
true cold cache.

## ZF-04 preview / thumbnail / Instant Navigator benchmark

`bench_zf04.py` creates a disposable fixture (`preview/`, `thumbs/`, `search/`),
runs the release binary with `--benchmark-zf04-json <out> <fixture>` using the
production `PreviewClient`, `ThumbnailClient` and `NavigatorClient` workers,
isolated config/state/Trash/cache, and writes `raw.json`, `summary.json` and
`SUMMARY.md`. It measures:

- isolated Lens preview worker latency per supported type (images, SVG, source,
  Markdown, text, PDF, WAV, optional video) over repeated requests;
- lazy thumbnail cold generation and warm metadata-keyed disk-cache hits for
  images/PDF/video plus cache file count/bytes;
- bounded Instant Navigator fuzzy filename and scoped content search over a
  nested fixture with hidden/excluded noise (time to first batch/progress,
  total, results, scanned entries/bytes, truncation).

```bash
cargo build --release --locked
python3 tools/bench/bench_zf04.py --binary target/release/zet-files \
  --out docs/evidence/zf04/benchmarks/preview-search
```

It is headless (no compositor/GPU claim) and does not drop the kernel page
cache; raw run values are retained without smoothing.

## ZF-04-F1 concurrent resource sample

`bench_zf04_f1_concurrency.py` launches the release app under a disposable
nested headless Sway session with a heavy image grid folder and a heavy parent
folder for the inactive Commander pane, samples `/proc` for the app and all
descendant workers at 10 ms intervals while opening Lens and toggling Commander,
and writes `raw.json`/`summary.json`/`SUMMARY.md` with peak combined/app/worker
RSS, threads, concurrent preview+thumbnail workers, observed child limits and
seccomp/no_new_privs status. It uses software GL llvmpipe and is a focused
resource sample, not a general performance optimization claim.

## ZF-05 feature-worker benchmark

`bench_zf05.py` creates a disposable fixture (~10k entries with 5,000 files per
compare side, duplicate pairs, hardlinks, sparse files and a symlink), runs the
release binary with `--benchmark-zf05-json <out> <fixture>` using the production
`DuplicateClient`, `StorageClient`, `CompareClient` and `CollectionClient`
workers, and writes `zf05-workers.json`, `zf05-workers-summary.json` and
`SUMMARY.md`:

```bash
cargo build --release --locked
python3 tools/bench/bench_zf05.py --binary target/release/zet-files \
  --out docs/evidence/zf05/benchmarks/features --files-per-side 5000
```

It measures cold (first request) and warm repeat latency for size→hash→byte
duplicate discovery with hardlink separation, storage scan (logical vs allocated
with hardlink/sparse accounting), verified-content directory compare, and
collections filter resolution. It is headless and does not drop page cache;
explorer responsiveness against the accepted baseline is measured separately
with `run_benchmarks.py --baseline-summary docs/evidence/zf04/benchmarks/explorer/summary.json`.
