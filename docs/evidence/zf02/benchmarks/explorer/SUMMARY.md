# ZET Files ZF-01 benchmark results

- Date (UTC): 2026-12-20T18:23:12Z
- Hardware: Intel(R) Core(TM) i5-7300U CPU @ 2.60GHz (4 threads), MemTotal 7998248 kB
- Display: Monitor eDP-1 (ID 0): scale: 1.5 (wayland / Hyprland 0.57.2 built from branch v0.57.2 at commit 11cbc6c577b84ffb1edf4df3fc5b6128c3ae6947 clean (VERSION: bump to 0.57.2).)
- Kernel: 7.3.6-17-omarchy x86_64; filesystem: tmpfs (tmpfs          tmpfs   3999124 2374832   1624292  60% /tmp)
- Toolchain: rustc 1.99.1 (58cf8f9c3 2026-10-13); cargo: cargo 1.99.1 (5f94df478 2026-08-27)
- Binary SHA-256: `4e788b6a6caeea181cd1b2a34a348214cd18049d081dfc97a47e21f2354ab343`
- Cache: not dropped (requires root); run 0 = first run after fixture creation + sync, later runs = warm
- Config isolation: each run gets a fresh temporary `ZET_FILES_CONFIG_DIR`; `--view` selects list or grid without touching the owner's preferences.

## Per-directory per-view results (median of warm runs)

| Entries | View | Runs (warm/first) | Startup first frame ms | First batch ms | First rows presented ms | Listing complete ms | Scroll CPU p50/p95 ms | Scroll total p50/p95 ms | Scroll rebuild p95 ms | Nav first rows ms | Idle CPU % (in-app / ext max) | Idle VmRSS MB / VmHWM MB | Threads |
|---:|:---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000 | grid | 3/1 | 141.463 | 134.933 | 155.547 | 155.59 | 0.532/0.848 | 1.119/1.809 | 0.205 | 5.493 | 0.009 / 0.0 | 69.9 / 72.2 | 12 |
| 10000 | list | 3/1 | 151.958 | 143.928 | 169.661 | 169.701 | 0.594/1.055 | 1.093/1.807 | 0.356 | 8.181 | 0.009 / 0.3333 | 69.6 / 72.6 | 12 |
| 100000 | grid | 3/1 | 143.029 | 136.431 | 161.829 | 330.839 | 0.51/0.756 | 1.1/1.738 | 0.234 | 7.389 | 0.009 / 0.3333 | 96.0 / 110.5 | 12 |
| 100000 | list | 3/1 | 151.813 | 144.116 | 172.476 | 338.967 | 0.564/0.872 | 1.087/1.849 | 0.281 | 7.514 | 0.009 / 0.0 | 96.2 / 110.1 | 12 |

## First-run (not true cold cache) samples

| Entries | View | Startup ms | First batch ms | First rows ms | Complete ms | Scroll CPU p95 ms | VmHWM MB |
|---:|:---:|---:|---:|---:|---:|---:|---:|
| 10000 | grid | 144.319 | 137.003 | 158.085 | 158.855 | 0.682 | 72.3 |
| 10000 | list | 205.065 | 192.998 | 219.666 | 219.744 | 1.041 | 72.5 |
| 100000 | grid | 154.274 | 147.184 | 173.757 | 335.452 | 0.858 | 111.3 |
| 100000 | list | 141.142 | 133.898 | 156.063 | 358.289 | 0.824 | 110.6 |

## Comparison against ZF-00 baseline (100k entries, warm medians)

| Metric | ZF-00 baseline list | ZF-01 list | ZF-01 grid | Grid vs baseline |
|---|---:|---:|---:|---:|
| Startup first frame ms | 146.765 | 151.813 | 143.029 | -2.5% |
| First rows presented ms | 178.204 | 172.476 | 161.829 | -9.2% |
| Listing complete ms | 327.333 | 338.967 | 330.839 | +1.1% |
| Scroll CPU p50 ms | 0.823 | 0.564 | 0.510 | -38.0% |
| Scroll CPU p95 ms | 1.118 | 0.872 | 0.756 | -32.4% |
| Scroll total p50 ms | 2.054 | 1.087 | 1.100 | -46.4% |
| Scroll total p95 ms | 3.459 | 1.849 | 1.738 | -49.8% |
| Scroll rebuild p95 ms | 0.430 | 0.281 | 0.234 | -45.6% |
| Navigation first rows ms | 8.105 | 7.514 | 7.389 | -8.8% |
| Navigation complete ms | 4.668 | 5.540 | 5.904 | +26.5% |
| Idle CPU % (in-app) | 0.009 | 0.009 | 0.009 | +0.0000 pp |
| Idle RSS MB | 87.3 | 96.2 | 96.0 | +10.0% |
| Peak VmHWM MB | 100.6 | 110.1 | 110.5 | +9.9% |

## Target comparison (ZF-01 / charter provisional targets)

| Target | Provisional goal | Measured | Disposition |
|---|---|---|---|
| Warm startup to first frame | < 300 ms | 151.958 ms worst warm median across views and sizes | MET |
| Cold startup to first frame | < 700 ms | not measurable without root page-cache drop; first-run after fixture creation: 10001 grid: 144.319 ms, 10001 list: 205.065 ms, 100001 grid: 154.274 ms, 100001 list: 141.142 ms | UNVERIFIED (cold cache not dropped) |
| First usable 10k batch | < 200 ms | grid: 155.547 ms, list: 169.661 ms (first presented frame with rows, from scan request) | MET |
| p95 input-to-render while scrolling | < 16.7 ms | CPU input-to-submit p95 worst warm median 1.055 ms across list+grid (excludes swapchain acquire/vsync and compositor scanout) | MET (CPU metric) |
| Idle CPU | near zero | in-app max warm median 0.009%; external max sample 0.3333% (10 ms tick granularity) over 3 s idle window after 500 ms settle | MET (in-app steady idle < 0.1%) |
| Idle RSS | < 100 MB excluding GPU allocations | idle VmRSS worst 96.7 MB at 100000 entries (list); peak VmHWM during scan 112.2 MB (grid, shared GPU/process mappings included, GPU-only not isolatable) | MET (idle VmRSS) |

Notes: The display is a 1920x1080 monitor at Hyprland scale 1.5 (1280x720 logical); the benchmark window is tiled by Hyprland and the fixture lives on tmpfs. The renderer prefers Mailbox when offered, so `total_ms` covers scene rebuild, acquire, GPU submit and the present call, not compositor scanout; `cpu_input_to_submit_ms` is the input-to-submit CPU work. Grid scroll steps use grid-row pages; scene rebuild stays virtualized to visible cards. Cold-cache startup requires dropping the kernel page cache (root) and remains unverified here. External idle CPU is read from /proc tick counters (10 ms granularity), hence the in-app getrusage figure is the finer steady-state measure.
