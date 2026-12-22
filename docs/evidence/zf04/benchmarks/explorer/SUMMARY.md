# ZET Files ZF-04 explorer benchmark results

- Date (UTC): 2026-12-22T13:35:39Z
- Hardware: Intel(R) Core(TM) i5-7300U CPU @ 2.60GHz (4 threads), MemTotal 7998248 kB
- Display: Monitor eDP-1 (ID 0): scale: 1.5 (wayland / Hyprland 0.57.2 built from branch v0.57.2 at commit 11cbc6c577b84ffb1edf4df3fc5b6128c3ae6947 clean (VERSION: bump to 0.57.2).)
- Kernel: 7.3.6-17-omarchy x86_64; filesystem: btrfs (/dev/mapper/root btrfs 247943168 155789576  88974872  64% /home)
- Toolchain: rustc 1.99.1 (58cf8f9c3 2026-10-13); cargo: cargo 1.99.1 (5f94df478 2026-08-27)
- Binary SHA-256: `ccef5eb6adf4c9bb7a4eab3c76253ca6cf11464b0d8109c5729b424c355f6558`
- Cache: not dropped (requires root); run 0 = first run after fixture creation + sync, later runs = warm
- Config isolation: each run gets a fresh temporary `ZET_FILES_CONFIG_DIR`; `--view` selects list or grid without touching the owner's preferences.

## Per-directory per-view results (median of warm runs)

| Entries | View | Runs (warm/first) | Startup first frame ms | First batch ms | First rows presented ms | Listing complete ms | Scroll CPU p50/p95 ms | Scroll total p50/p95 ms | Scroll rebuild p95 ms | Nav first rows ms | Idle CPU % (in-app / ext max) | Idle VmRSS MB / VmHWM MB | Threads |
|---:|:---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000 | grid | 3/1 | 157.942 | 150.434 | 167.803 | 158.615 | 0.676/0.956 | 1.98/3.51 | 0.255 | 8.716 | 0.009 / 0.0 | 71.9 / 74.4 | 21 |
| 10000 | list | 3/1 | 160.092 | 152.643 | 170.27 | 160.618 | 0.763/1.044 | 1.976/3.488 | 0.326 | 11.293 | 0.011 / 0.0 | 72.0 / 74.4 | 21 |
| 100000 | grid | 3/1 | 157.444 | 149.905 | 194.207 | 356.023 | 0.669/1.003 | 1.976/3.465 | 0.249 | 7.593 | 0.01 / 0.0 | 98.4 / 112.6 | 21 |
| 100000 | list | 3/1 | 161.39 | 153.977 | 193.716 | 356.191 | 0.78/1.191 | 2.003/3.4 | 0.372 | 10.272 | 0.011 / 0.0 | 98.6 / 113.3 | 21 |

## First-run (not true cold cache) samples

| Entries | View | Startup ms | First batch ms | First rows ms | Complete ms | Scroll CPU p95 ms | VmHWM MB |
|---:|:---:|---:|---:|---:|---:|---:|---:|
| 10000 | grid | 164.232 | 154.774 | 171.455 | 162.42 | 0.929 | 74.5 |
| 10000 | list | 157.504 | 150.043 | 203.186 | 203.251 | 1.046 | 74.5 |
| 100000 | grid | 157.645 | 149.667 | 192.282 | 356.139 | 1.087 | 112.8 |
| 100000 | list | 181.581 | 173.604 | 214.503 | 369.393 | 1.373 | 114.0 |

## Comparison against ZF-00 baseline (100k entries, warm medians)

| Metric | ZF-00 baseline list | current list | current grid | Grid vs baseline |
|---|---:|---:|---:|---:|
| Startup first frame ms | 146.765 | 161.390 | 157.444 | +7.3% |
| First rows presented ms | 178.204 | 193.716 | 194.207 | +9.0% |
| Listing complete ms | 327.333 | 356.191 | 356.023 | +8.8% |
| Scroll CPU p50 ms | 0.823 | 0.780 | 0.669 | -18.7% |
| Scroll CPU p95 ms | 1.118 | 1.191 | 1.003 | -10.3% |
| Scroll total p50 ms | 2.054 | 2.003 | 1.976 | -3.8% |
| Scroll total p95 ms | 3.459 | 3.400 | 3.465 | +0.2% |
| Scroll rebuild p95 ms | 0.430 | 0.372 | 0.249 | -42.1% |
| Navigation first rows ms | 8.105 | 10.272 | 7.593 | -6.3% |
| Navigation complete ms | 4.668 | 7.284 | 6.096 | +30.6% |
| Idle CPU % (in-app) | 0.009 | 0.011 | 0.010 | +0.0010 pp |
| Idle RSS MB | 87.3 | 98.6 | 98.4 | +12.7% |
| Peak VmHWM MB | 100.6 | 113.3 | 112.6 | +11.9% |

## Target comparison (ZF-04 / charter provisional targets)

| Target | Provisional goal | Measured | Disposition |
|---|---|---|---|
| Warm startup to first frame | < 300 ms | 161.39 ms worst warm median across views and sizes | MET |
| Cold startup to first frame | < 700 ms | not measurable without root page-cache drop; first-run after fixture creation: 10001 grid: 164.232 ms, 10001 list: 157.504 ms, 100001 grid: 157.645 ms, 100001 list: 181.581 ms | UNVERIFIED (cold cache not dropped) |
| First usable 10k batch | < 200 ms | grid: 167.803 ms, list: 170.27 ms (first presented frame with rows, from scan request) | MET |
| p95 input-to-render while scrolling | < 16.7 ms | CPU input-to-submit p95 worst warm median 1.191 ms across list+grid (excludes swapchain acquire/vsync and compositor scanout) | MET (CPU metric) |
| Idle CPU | near zero | in-app max warm median 0.011%; external max sample 0.0% (10 ms tick granularity) over 3 s idle window after 500 ms settle | MET (in-app steady idle < 0.1%) |
| Idle RSS | < 100 MB excluding GPU allocations | idle VmRSS worst 98.8 MB at 100000 entries (list); peak VmHWM during scan 115.8 MB (grid, shared GPU/process mappings included, GPU-only not isolatable) | MET (idle VmRSS) |

Notes: The display is a 1920x1080 monitor at Hyprland scale 1.5 (1280x720 logical); the benchmark window is tiled by Hyprland and the fixture lives on tmpfs. The renderer prefers Mailbox when offered, so `total_ms` covers scene rebuild, acquire, GPU submit and the present call, not compositor scanout; `cpu_input_to_submit_ms` is the input-to-submit CPU work. Grid scroll steps use grid-row pages; scene rebuild stays virtualized to visible cards. Cold-cache startup requires dropping the kernel page cache (root) and remains unverified here. External idle CPU is read from /proc tick counters (10 ms granularity), hence the in-app getrusage figure is the finer steady-state measure.
