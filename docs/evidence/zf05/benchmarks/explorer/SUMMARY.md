# ZET Files ZF-04 explorer benchmark results

- Date (UTC): 2026-12-23T00:02:21Z
- Hardware: Intel(R) Core(TM) i5-7300U CPU @ 2.60GHz (4 threads), MemTotal 7998248 kB
- Display: Monitor eDP-1 (ID 0): scale: 1.5 (wayland / Hyprland 0.57.2 built from branch v0.57.2 at commit 11cbc6c577b84ffb1edf4df3fc5b6128c3ae6947 clean (VERSION: bump to 0.57.2).)
- Kernel: 7.3.6-17-omarchy x86_64; filesystem: tmpfs (tmpfs          tmpfs   3999124 1371420   2627704  35% /tmp)
- Toolchain: rustc 1.99.1 (58cf8f9c3 2026-10-13); cargo: cargo 1.99.1 (5f94df478 2026-08-27)
- Binary SHA-256: `238c6f1a3dfd33a3c164faa9d3231457805cf4d812a97792a3f075d65e920a40`
- Cache: not dropped (requires root); run 0 = first run after fixture creation + sync, later runs = warm
- Config isolation: each run gets a fresh temporary `ZET_FILES_CONFIG_DIR`; `--view` selects list or grid without touching the owner's preferences.

## Per-directory per-view results (median of warm runs)

| Entries | View | Runs (warm/first) | Startup first frame ms | First batch ms | First rows presented ms | Listing complete ms | Scroll CPU p50/p95 ms | Scroll total p50/p95 ms | Scroll rebuild p95 ms | Nav first rows ms | Idle CPU % (in-app / ext max) | Idle VmRSS MB / VmHWM MB | Threads |
|---:|:---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000 | grid | 3/1 | 153.972 | 146.157 | 161.435 | 154.107 | 0.816/1.047 | 2.04/2.257 | 0.411 | 11.382 | 0.009 / 0.0 | 73.1 / 75.4 | 27 |
| 10000 | list | 3/1 | 164.57 | 156.56 | 172.305 | 163.764 | 0.948/1.412 | 2.062/2.329 | 0.514 | 12.016 | 0.011 / 0.0 | 73.6 / 75.7 | 27 |
| 100000 | grid | 3/1 | 151.244 | 143.809 | 184.395 | 334.46 | 0.796/1.026 | 2.001/2.239 | 0.415 | 10.714 | 0.009 / 0.0 | 100.0 / 115.2 | 27 |
| 100000 | list | 3/1 | 151.988 | 143.999 | 180.508 | 331.903 | 0.941/1.323 | 2.04/2.322 | 0.6 | 12.052 | 0.01 / 0.0 | 100.1 / 115.4 | 27 |

## First-run (not true cold cache) samples

| Entries | View | Startup ms | First batch ms | First rows ms | Complete ms | Scroll CPU p95 ms | VmHWM MB |
|---:|:---:|---:|---:|---:|---:|---:|---:|
| 10000 | grid | 158.676 | 151.378 | 166.543 | 159.728 | 1.052 | 75.3 |
| 10000 | list | 152.041 | 144.543 | 162.469 | 152.761 | 1.288 | 75.2 |
| 100000 | grid | 153.315 | 145.924 | 181.828 | 328.135 | 1.025 | 114.1 |
| 100000 | list | 150.375 | 142.9 | 185.347 | 333.395 | 1.224 | 114.5 |

## Comparison against ZF-00 baseline (100k entries, warm medians)

| Metric | ZF-00 baseline list | current list | current grid | Grid vs baseline |
|---|---:|---:|---:|---:|
| Startup first frame ms | 161.390 | 151.988 | 151.244 | -6.3% |
| First rows presented ms | 193.716 | 180.508 | 184.395 | -4.8% |
| Listing complete ms | 356.191 | 331.903 | 334.460 | -6.1% |
| Scroll CPU p50 ms | 0.780 | 0.941 | 0.796 | +2.1% |
| Scroll CPU p95 ms | 1.191 | 1.323 | 1.026 | -13.9% |
| Scroll total p50 ms | 2.003 | 2.040 | 2.001 | -0.1% |
| Scroll total p95 ms | 3.400 | 2.322 | 2.239 | -34.1% |
| Scroll rebuild p95 ms | 0.372 | 0.600 | 0.415 | +11.6% |
| Navigation first rows ms | 10.272 | 12.052 | 10.714 | +4.3% |
| Navigation complete ms | 7.284 | 8.630 | 8.469 | +16.3% |
| Idle CPU % (in-app) | 0.011 | 0.010 | 0.009 | -0.0020 pp |
| Idle RSS MB | 98.6 | 100.1 | 100.0 | +1.4% |
| Peak VmHWM MB | 113.3 | 115.4 | 115.2 | +1.6% |

## Target comparison (ZF-04 / charter provisional targets)

| Target | Provisional goal | Measured | Disposition |
|---|---|---|---|
| Warm startup to first frame | < 300 ms | 164.57 ms worst warm median across views and sizes | MET |
| Cold startup to first frame | < 700 ms | not measurable without root page-cache drop; first-run after fixture creation: 10001 grid: 158.676 ms, 10001 list: 152.041 ms, 100001 grid: 153.315 ms, 100001 list: 150.375 ms | UNVERIFIED (cold cache not dropped) |
| First usable 10k batch | < 200 ms | grid: 161.435 ms, list: 172.305 ms (first presented frame with rows, from scan request) | MET |
| p95 input-to-render while scrolling | < 16.7 ms | CPU input-to-submit p95 worst warm median 1.412 ms across list+grid (excludes swapchain acquire/vsync and compositor scanout) | MET (CPU metric) |
| Idle CPU | near zero | in-app max warm median 0.011%; external max sample 0.0% (10 ms tick granularity) over 3 s idle window after 500 ms settle | MET (in-app steady idle < 0.1%) |
| Idle RSS | < 100 MB excluding GPU allocations | idle VmRSS worst 100.2 MB at 100000 entries (grid); peak VmHWM during scan 115.6 MB (list, shared GPU/process mappings included, GPU-only not isolatable) | UNMET/SEE NOTE |

Notes: The display is a 1920x1080 monitor at Hyprland scale 1.5 (1280x720 logical); the benchmark window is tiled by Hyprland and the fixture lives on tmpfs. The renderer prefers Mailbox when offered, so `total_ms` covers scene rebuild, acquire, GPU submit and the present call, not compositor scanout; `cpu_input_to_submit_ms` is the input-to-submit CPU work. Grid scroll steps use grid-row pages; scene rebuild stays virtualized to visible cards. Cold-cache startup requires dropping the kernel page cache (root) and remains unverified here. External idle CPU is read from /proc tick counters (10 ms granularity), hence the in-app getrusage figure is the finer steady-state measure.
