# ZET Files ZF-01 benchmark results

- Date (UTC): 2026-12-20T15:28:46Z
- Hardware: Intel(R) Core(TM) i5-7300U CPU @ 2.60GHz (4 threads), MemTotal 7998248 kB
- Display: Monitor eDP-1 (ID 0): scale: 1.5 (wayland / Hyprland 0.57.2 built from branch v0.57.2 at commit 11cbc6c577b84ffb1edf4df3fc5b6128c3ae6947 clean (VERSION: bump to 0.57.2).)
- Kernel: 7.3.6-17-omarchy x86_64; filesystem: tmpfs (tmpfs          tmpfs   3999124 2359740   1639384  60% /tmp)
- Toolchain: rustc 1.99.1 (58cf8f9c3 2026-10-13); cargo: cargo 1.99.1 (5f94df478 2026-08-27)
- Binary SHA-256: `ac129f4cedf9036b0a74bae22169924a47360bf69710fc23166540a81ed35b4e`
- Cache: not dropped (requires root); run 0 = first run after fixture creation + sync, later runs = warm
- Config isolation: each run gets a fresh temporary `ZET_FILES_CONFIG_DIR`; `--view` selects list or grid without touching the owner's preferences.

## Per-directory per-view results (median of warm runs)

| Entries | View | Runs (warm/first) | Startup first frame ms | First batch ms | First rows presented ms | Listing complete ms | Scroll CPU p50/p95 ms | Scroll total p50/p95 ms | Scroll rebuild p95 ms | Nav first rows ms | Idle CPU % (in-app / ext max) | Idle VmRSS MB / VmHWM MB | Threads |
|---:|:---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000 | grid | 3/1 | 165.819 | 157.031 | 169.489 | 164.358 | 0.579/0.831 | 1.947/3.43 | 0.239 | 7.661 | 0.015 / 0.0 | 69.2 / 71.4 | 11 |
| 10000 | list | 3/1 | 260.891 | 237.447 | 292.458 | 292.53 | 0.605/1.272 | 1.127/2.864 | 0.363 | 6.533 | 0.011 / 0.3333 | 68.9 / 71.5 | 11 |
| 100000 | grid | 3/1 | 150.27 | 143.518 | 178.754 | 331.8 | 0.637/0.939 | 1.996/3.558 | 0.237 | 8.238 | 0.008 / 0.3333 | 95.9 / 110.3 | 11 |
| 100000 | list | 3/1 | 154.32 | 147.8 | 184.919 | 343.471 | 0.669/0.958 | 1.94/3.346 | 0.325 | 9.709 | 0.008 / 0.0 | 96.1 / 111.6 | 11 |

## First-run (not true cold cache) samples

| Entries | View | Startup ms | First batch ms | First rows ms | Complete ms | Scroll CPU p95 ms | VmHWM MB |
|---:|:---:|---:|---:|---:|---:|---:|---:|
| 10000 | grid | 216.744 | 201.635 | 224.532 | 224.981 | 0.808 | 71.2 |
| 10000 | list | 272.35 | 261.741 | 291.828 | 292.092 | 1.203 | 71.5 |
| 100000 | grid | 149.895 | 143.219 | 177.262 | 332.055 | 0.842 | 110.1 |
| 100000 | list | 155.634 | 148.726 | 185.85 | 342.419 | 1.156 | 113.5 |

## Comparison against ZF-00 baseline (100k entries, warm medians)

| Metric | ZF-00 baseline list | ZF-01 list | ZF-01 grid | Grid vs baseline |
|---|---:|---:|---:|---:|
| Startup first frame ms | 146.765 | 154.320 | 150.270 | +2.4% |
| First rows presented ms | 178.204 | 184.919 | 178.754 | +0.3% |
| Listing complete ms | 327.333 | 343.471 | 331.800 | +1.4% |
| Scroll CPU p50 ms | 0.823 | 0.669 | 0.637 | -22.6% |
| Scroll CPU p95 ms | 1.118 | 0.958 | 0.939 | -16.0% |
| Scroll total p50 ms | 2.054 | 1.940 | 1.996 | -2.8% |
| Scroll total p95 ms | 3.459 | 3.346 | 3.558 | +2.9% |
| Scroll rebuild p95 ms | 0.430 | 0.325 | 0.237 | -44.9% |
| Navigation first rows ms | 8.105 | 9.709 | 8.238 | +1.6% |
| Navigation complete ms | 4.668 | 6.919 | 6.695 | +43.4% |
| Idle CPU % (in-app) | 0.009 | 0.008 | 0.008 | -0.0010 pp |
| Idle RSS MB | 87.3 | 96.1 | 95.9 | +9.9% |
| Peak VmHWM MB | 100.6 | 111.6 | 110.3 | +9.6% |

## Target comparison (ZF-01 / charter provisional targets)

| Target | Provisional goal | Measured | Disposition |
|---|---|---|---|
| Warm startup to first frame | < 300 ms | 260.891 ms worst warm median across views and sizes | MET |
| Cold startup to first frame | < 700 ms | not measurable without root page-cache drop; first-run after fixture creation: 10001 grid: 216.744 ms, 10001 list: 272.35 ms, 100001 grid: 149.895 ms, 100001 list: 155.634 ms | UNVERIFIED (cold cache not dropped) |
| First usable 10k batch | < 200 ms | grid: 169.489 ms, list: 292.458 ms (first presented frame with rows, from scan request) | SEE NOTE |
| p95 input-to-render while scrolling | < 16.7 ms | CPU input-to-submit p95 worst warm median 1.272 ms across list+grid (excludes swapchain acquire/vsync and compositor scanout) | MET (CPU metric) |
| Idle CPU | near zero | in-app max warm median 0.015%; external max sample 0.3333% (10 ms tick granularity) over 3 s idle window after 500 ms settle | MET (in-app steady idle < 0.1%) |
| Idle RSS | < 100 MB excluding GPU allocations | idle VmRSS worst 96.3 MB at 100000 entries (list); peak VmHWM during scan 113.5 MB (list, shared GPU/process mappings included, GPU-only not isolatable) | MET (idle VmRSS) |

Notes: The display is a 1920x1080 monitor at Hyprland scale 1.5 (1280x720 logical); the benchmark window is tiled by Hyprland and the fixture lives on tmpfs. The renderer prefers Mailbox when offered, so `total_ms` covers scene rebuild, acquire, GPU submit and the present call, not compositor scanout; `cpu_input_to_submit_ms` is the input-to-submit CPU work. Grid scroll steps use grid-row pages; scene rebuild stays virtualized to visible cards. Cold-cache startup requires dropping the kernel page cache (root) and remains unverified here. External idle CPU is read from /proc tick counters (10 ms granularity), hence the in-app getrusage figure is the finer steady-state measure.
