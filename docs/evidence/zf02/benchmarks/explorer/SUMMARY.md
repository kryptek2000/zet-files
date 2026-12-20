# ZET Files ZF-01 benchmark results

- Date (UTC): 2026-12-20T18:07:31Z
- Hardware: Intel(R) Core(TM) i5-7300U CPU @ 2.60GHz (4 threads), MemTotal 7998248 kB
- Display: Monitor eDP-1 (ID 0): scale: 1.5 (wayland / Hyprland 0.57.2 built from branch v0.57.2 at commit 11cbc6c577b84ffb1edf4df3fc5b6128c3ae6947 clean (VERSION: bump to 0.57.2).)
- Kernel: 7.3.6-17-omarchy x86_64; filesystem: tmpfs (tmpfs          tmpfs   3999124 2366268   1632856  60% /tmp)
- Toolchain: rustc 1.99.1 (58cf8f9c3 2026-10-13); cargo: cargo 1.99.1 (5f94df478 2026-08-27)
- Binary SHA-256: `a1e18a81a664011f3e76a693b4c14ee3c775b40c224d80bcdadf6506a334e1b3`
- Cache: not dropped (requires root); run 0 = first run after fixture creation + sync, later runs = warm
- Config isolation: each run gets a fresh temporary `ZET_FILES_CONFIG_DIR`; `--view` selects list or grid without touching the owner's preferences.

## Per-directory per-view results (median of warm runs)

| Entries | View | Runs (warm/first) | Startup first frame ms | First batch ms | First rows presented ms | Listing complete ms | Scroll CPU p50/p95 ms | Scroll total p50/p95 ms | Scroll rebuild p95 ms | Nav first rows ms | Idle CPU % (in-app / ext max) | Idle VmRSS MB / VmHWM MB | Threads |
|---:|:---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000 | grid | 3/1 | 154.077 | 147.378 | 159.786 | 154.64 | 0.632/0.92 | 1.946/3.38 | 0.253 | 8.994 | 0.009 / 1.0 | 69.9 / 72.1 | 12 |
| 10000 | list | 3/1 | 226.951 | 217.533 | 248.114 | 249.356 | 0.541/0.82 | 1.092/1.839 | 0.274 | 5.852 | 0.015 / 0.0 | 70.2 / 72.4 | 12 |
| 100000 | grid | 3/1 | 207.636 | 198.634 | 228.101 | 451.767 | 0.583/1.082 | 1.111/2.571 | 0.234 | 8.236 | 0.008 / 0.0 | 96.2 / 110.1 | 12 |
| 100000 | list | 3/1 | 154.111 | 147.186 | 182.93 | 341.559 | 0.685/0.868 | 1.938/3.336 | 0.297 | 9.797 | 0.26 / 0.6666 | 96.5 / 112.0 | 12 |

## First-run (not true cold cache) samples

| Entries | View | Startup ms | First batch ms | First rows ms | Complete ms | Scroll CPU p95 ms | VmHWM MB |
|---:|:---:|---:|---:|---:|---:|---:|---:|
| 10000 | grid | 155.362 | 148.345 | 160.479 | 155.826 | 0.954 | 72.1 |
| 10000 | list | 247.854 | 239.605 | 266.298 | 266.383 | 0.958 | 72.4 |
| 100000 | grid | 161.414 | 154.148 | 193.717 | 350.65 | 1.287 | 110.4 |
| 100000 | list | 147.216 | 141.094 | 183.082 | 332.31 | 0.939 | 110.4 |

## Comparison against ZF-00 baseline (100k entries, warm medians)

| Metric | ZF-00 baseline list | ZF-01 list | ZF-01 grid | Grid vs baseline |
|---|---:|---:|---:|---:|
| Startup first frame ms | 146.765 | 154.111 | 207.636 | +41.5% |
| First rows presented ms | 178.204 | 182.930 | 228.101 | +28.0% |
| Listing complete ms | 327.333 | 341.559 | 451.767 | +38.0% |
| Scroll CPU p50 ms | 0.823 | 0.685 | 0.583 | -29.2% |
| Scroll CPU p95 ms | 1.118 | 0.868 | 1.082 | -3.2% |
| Scroll total p50 ms | 2.054 | 1.938 | 1.111 | -45.9% |
| Scroll total p95 ms | 3.459 | 3.336 | 2.571 | -25.7% |
| Scroll rebuild p95 ms | 0.430 | 0.297 | 0.234 | -45.6% |
| Navigation first rows ms | 8.105 | 9.797 | 8.236 | +1.6% |
| Navigation complete ms | 4.668 | 6.714 | 6.561 | +40.6% |
| Idle CPU % (in-app) | 0.009 | 0.260 | 0.008 | -0.0010 pp |
| Idle RSS MB | 87.3 | 96.5 | 96.2 | +10.2% |
| Peak VmHWM MB | 100.6 | 112.0 | 110.1 | +9.5% |

## Target comparison (ZF-01 / charter provisional targets)

| Target | Provisional goal | Measured | Disposition |
|---|---|---|---|
| Warm startup to first frame | < 300 ms | 226.951 ms worst warm median across views and sizes | MET |
| Cold startup to first frame | < 700 ms | not measurable without root page-cache drop; first-run after fixture creation: 10001 grid: 155.362 ms, 10001 list: 247.854 ms, 100001 grid: 161.414 ms, 100001 list: 147.216 ms | UNVERIFIED (cold cache not dropped) |
| First usable 10k batch | < 200 ms | grid: 159.786 ms, list: 248.114 ms (first presented frame with rows, from scan request) | SEE NOTE |
| p95 input-to-render while scrolling | < 16.7 ms | CPU input-to-submit p95 worst warm median 1.082 ms across list+grid (excludes swapchain acquire/vsync and compositor scanout) | MET (CPU metric) |
| Idle CPU | near zero | in-app max warm median 0.26%; external max sample 1.0% (10 ms tick granularity) over 3 s idle window after 500 ms settle | SEE NOTE |
| Idle RSS | < 100 MB excluding GPU allocations | idle VmRSS worst 96.7 MB at 100000 entries (grid); peak VmHWM during scan 112.6 MB (list, shared GPU/process mappings included, GPU-only not isolatable) | MET (idle VmRSS) |

Notes: The display is a 1920x1080 monitor at Hyprland scale 1.5 (1280x720 logical); the benchmark window is tiled by Hyprland and the fixture lives on tmpfs. The renderer prefers Mailbox when offered, so `total_ms` covers scene rebuild, acquire, GPU submit and the present call, not compositor scanout; `cpu_input_to_submit_ms` is the input-to-submit CPU work. Grid scroll steps use grid-row pages; scene rebuild stays virtualized to visible cards. Cold-cache startup requires dropping the kernel page cache (root) and remains unverified here. External idle CPU is read from /proc tick counters (10 ms granularity), hence the in-app getrusage figure is the finer steady-state measure.
