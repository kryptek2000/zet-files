# ZF-00B benchmark harness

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
