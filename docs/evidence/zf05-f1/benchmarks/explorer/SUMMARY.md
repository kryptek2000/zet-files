# ZET Files ZF-04 explorer benchmark results

- Date (UTC): 2026-12-23T05:23:19Z
- Hardware: Intel(R) Core(TM) i5-7300U CPU @ 2.60GHz (4 threads), MemTotal 7998248 kB
- Display: Monitor eDP-1 (ID 0): scale: 1.5 (wayland / Hyprland 0.57.2 built from branch v0.57.2 at commit 11cbc6c577b84ffb1edf4df3fc5b6128c3ae6947 clean (VERSION: bump to 0.57.2).)
- Kernel: 7.3.6-17-omarchy x86_64; filesystem: tmpfs (tmpfs          tmpfs   3999124 1869188   2129936  47% /tmp)
- Toolchain: rustc 1.99.1 (58cf8f9c3 2026-10-13); cargo: cargo 1.99.1 (5f94df478 2026-08-27)
- Binary SHA-256: `2543bc4eb75688f46216697d33f5d23e14e3fc69b64d674e5c4b8b771414665d`
- Cache: not dropped (requires root); run 0 = first run after fixture creation + sync, later runs = warm
- Config isolation: each run gets a fresh temporary `ZET_FILES_CONFIG_DIR`; `--view` selects list or grid without touching the owner's preferences.

## Per-directory per-view results (median of warm runs)

| Entries | View | Runs (warm/first) | Startup first frame ms | First batch ms | First rows presented ms | Listing complete ms | Scroll CPU p50/p95 ms | Scroll total p50/p95 ms | Scroll rebuild p95 ms | Nav first rows ms | Idle CPU % (in-app / ext max) | Idle VmRSS MB / VmHWM MB | Threads |
|---:|:---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000 | grid | 3/1 | 157.593 | 150.169 | 166.047 | 157.585 | 0.819/1.043 | 2.017/2.254 | 0.447 | 11.256 | 0.01 / 0.3333 | 73.8 / 75.7 | 27 |
| 10000 | list | 3/1 | 157.584 | 149.909 | 166.711 | 157.636 | 0.977/1.263 | 2.043/2.36 | 0.574 | 12.826 | 0.009 / 0.0 | 74.0 / 75.8 | 27 |
| 100000 | grid | 3/1 | 157.728 | 149.933 | 186.509 | 335.687 | 0.794/0.963 | 2.01/2.235 | 0.408 | 10.806 | 0.01 / 0.0 | 100.5 / 115.7 | 27 |
| 100000 | list | 3/1 | 167.067 | 159.506 | 200.712 | 380.913 | 0.946/1.44 | 2.047/2.306 | 0.547 | 11.235 | 0.01 / 0.0 | 100.5 / 115.1 | 27 |

## First-run (not true cold cache) samples

| Entries | View | Startup ms | First batch ms | First rows ms | Complete ms | Scroll CPU p95 ms | VmHWM MB |
|---:|:---:|---:|---:|---:|---:|---:|---:|
| 10000 | grid | 158.975 | 151.429 | 165.961 | 159.38 | 0.971 | 76.0 |
| 10000 | list | 184.262 | 176.744 | 192.334 | 183.752 | 1.341 | 75.7 |
| 100000 | grid | 157.46 | 150.067 | 190.574 | 343.401 | 1.035 | 114.6 |
| 100000 | list | 180.022 | 172.058 | 222.089 | 378.089 | 1.479 | 117.8 |

## Comparison against ZF-04 baseline (100k entries, warm medians)

| Metric | ZF-04 baseline list | current list | current grid | Grid vs baseline |
|---|---:|---:|---:|---:|
| Startup first frame ms | 161.390 | 167.067 | 157.728 | -2.3% |
| First rows presented ms | 193.716 | 200.712 | 186.509 | -3.7% |
| Listing complete ms | 356.191 | 380.913 | 335.687 | -5.8% |
| Scroll CPU p50 ms | 0.780 | 0.946 | 0.794 | +1.8% |
| Scroll CPU p95 ms | 1.191 | 1.440 | 0.963 | -19.1% |
| Scroll total p50 ms | 2.003 | 2.047 | 2.010 | +0.3% |
| Scroll total p95 ms | 3.400 | 2.306 | 2.235 | -34.3% |
| Scroll rebuild p95 ms | 0.372 | 0.547 | 0.408 | +9.7% |
| Navigation first rows ms | 10.272 | 11.235 | 10.806 | +5.2% |
| Navigation complete ms | 7.284 | 7.704 | 8.480 | +16.4% |
| Idle CPU % (in-app) | 0.011 | 0.010 | 0.010 | -0.0010 pp |
| Idle RSS MB | 98.6 | 100.5 | 100.5 | +1.9% |
| Peak VmHWM MB | 113.3 | 115.1 | 115.7 | +2.2% |

## Target comparison (ZF-04 / charter provisional targets)

| Target | Provisional goal | Measured | Disposition |
|---|---|---|---|
| Warm startup to first frame | < 300 ms | 167.067 ms worst warm median across views and sizes | MET |
| Cold startup to first frame | < 700 ms | not measurable without root page-cache drop; first-run after fixture creation: 10001 grid: 158.975 ms, 10001 list: 184.262 ms, 100001 grid: 157.46 ms, 100001 list: 180.022 ms | UNVERIFIED (cold cache not dropped) |
| First usable 10k batch | < 200 ms | grid: 166.047 ms, list: 166.711 ms (first presented frame with rows, from scan request) | MET |
| p95 input-to-render while scrolling | < 16.7 ms | CPU input-to-submit p95 worst warm median 1.44 ms across list+grid (excludes swapchain acquire/vsync and compositor scanout) | MET (CPU metric) |
| Idle CPU | near zero | in-app max warm median 0.01%; external max sample 0.3333% (10 ms tick granularity) over 3 s idle window after 500 ms settle | MET (in-app steady idle < 0.1%) |
| Idle RSS | < 100 MB excluding GPU allocations | idle VmRSS worst 100.7 MB at 100000 entries (list); peak VmHWM during scan 117.8 MB (list, shared GPU/process mappings included, GPU-only not isolatable) | UNMET/SEE NOTE |

Notes: The display is a 1920x1080 monitor at Hyprland scale 1.5 (1280x720 logical); the benchmark window is tiled by Hyprland and the fixture lives on tmpfs. The renderer prefers Mailbox when offered, so `total_ms` covers scene rebuild, acquire, GPU submit and the present call, not compositor scanout; `cpu_input_to_submit_ms` is the input-to-submit CPU work. Grid scroll steps use grid-row pages; scene rebuild stays virtualized to visible cards. Cold-cache startup requires dropping the kernel page cache (root) and remains unverified here. External idle CPU is read from /proc tick counters (10 ms granularity), hence the in-app getrusage figure is the finer steady-state measure.
