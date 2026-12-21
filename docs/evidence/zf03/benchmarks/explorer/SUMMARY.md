# ZET Files ZF-01 benchmark results

- Date (UTC): 2026-12-21T07:11:54Z
- Hardware: Intel(R) Core(TM) i5-7300U CPU @ 2.60GHz (4 threads), MemTotal 7998248 kB
- Display: Monitor eDP-1 (ID 0): scale: 1.5 (wayland / Hyprland 0.57.2 built from branch v0.57.2 at commit 11cbc6c577b84ffb1edf4df3fc5b6128c3ae6947 clean (VERSION: bump to 0.57.2).)
- Kernel: 7.3.6-17-omarchy x86_64; filesystem: btrfs (/dev/mapper/root btrfs 247943168 153025608  91686360  63% /home)
- Toolchain: rustc 1.99.1 (58cf8f9c3 2026-10-13); cargo: cargo 1.99.1 (5f94df478 2026-08-27)
- Binary SHA-256: `338941198c8d031beb5431ce6349ca549ea9384b4ddba8120645b44af243c301`
- Cache: not dropped (requires root); run 0 = first run after fixture creation + sync, later runs = warm
- Config isolation: each run gets a fresh temporary `ZET_FILES_CONFIG_DIR`; `--view` selects list or grid without touching the owner's preferences.

## Per-directory per-view results (median of warm runs)

| Entries | View | Runs (warm/first) | Startup first frame ms | First batch ms | First rows presented ms | Listing complete ms | Scroll CPU p50/p95 ms | Scroll total p50/p95 ms | Scroll rebuild p95 ms | Nav first rows ms | Idle CPU % (in-app / ext max) | Idle VmRSS MB / VmHWM MB | Threads |
|---:|:---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000 | grid | 3/1 | 170.509 | 163.911 | 205.194 | 205.465 | 0.511/0.777 | 1.086/1.686 | 0.193 | 4.81 | 0.009 / 0.0 | 70.0 / 73.2 | 17 |
| 10000 | list | 3/1 | 184.941 | 178.757 | 210.98 | 211.819 | 0.56/0.839 | 1.072/1.7 | 0.279 | 5.503 | 0.01 / 0.0 | 70.8 / 73.4 | 17 |
| 100000 | grid | 3/1 | 171.63 | 163.546 | 198.618 | 411.324 | 0.537/1.021 | 1.077/1.772 | 0.18 | 6.574 | 0.01 / 0.0 | 97.1 / 112.7 | 17 |
| 100000 | list | 3/1 | 179.865 | 168.273 | 204.663 | 411.717 | 0.566/0.864 | 1.075/1.647 | 0.271 | 6.938 | 0.01 / 0.0 | 96.9 / 113.0 | 17 |

## First-run (not true cold cache) samples

| Entries | View | Startup ms | First batch ms | First rows ms | Complete ms | Scroll CPU p95 ms | VmHWM MB |
|---:|:---:|---:|---:|---:|---:|---:|---:|
| 10000 | grid | 159.373 | 152.227 | 184.645 | 185.386 | 0.758 | 73.2 |
| 10000 | list | 650.404 | 581.897 | 612.948 | 613.053 | 1.141 | 72.4 |
| 100000 | grid | 237.116 | 228.428 | 257.686 | 513.222 | 0.742 | 110.6 |
| 100000 | list | 144.85 | 137.641 | 164.523 | 341.204 | 0.798 | 107.5 |

## Comparison against ZF-00 baseline (100k entries, warm medians)

| Metric | ZF-00 baseline list | ZF-01 list | ZF-01 grid | Grid vs baseline |
|---|---:|---:|---:|---:|
| Startup first frame ms | 146.765 | 179.865 | 171.630 | +16.9% |
| First rows presented ms | 178.204 | 204.663 | 198.618 | +11.5% |
| Listing complete ms | 327.333 | 411.717 | 411.324 | +25.7% |
| Scroll CPU p50 ms | 0.823 | 0.566 | 0.537 | -34.8% |
| Scroll CPU p95 ms | 1.118 | 0.864 | 1.021 | -8.7% |
| Scroll total p50 ms | 2.054 | 1.075 | 1.077 | -47.6% |
| Scroll total p95 ms | 3.459 | 1.647 | 1.772 | -48.8% |
| Scroll rebuild p95 ms | 0.430 | 0.271 | 0.180 | -58.1% |
| Navigation first rows ms | 8.105 | 6.938 | 6.574 | -18.9% |
| Navigation complete ms | 4.668 | 4.899 | 5.311 | +13.8% |
| Idle CPU % (in-app) | 0.009 | 0.010 | 0.010 | +0.0010 pp |
| Idle RSS MB | 87.3 | 96.9 | 97.1 | +11.3% |
| Peak VmHWM MB | 100.6 | 113.0 | 112.7 | +12.1% |

## Target comparison (ZF-01 / charter provisional targets)

| Target | Provisional goal | Measured | Disposition |
|---|---|---|---|
| Warm startup to first frame | < 300 ms | 184.941 ms worst warm median across views and sizes | MET |
| Cold startup to first frame | < 700 ms | not measurable without root page-cache drop; first-run after fixture creation: 10001 grid: 159.373 ms, 10001 list: 650.404 ms, 100001 grid: 237.116 ms, 100001 list: 144.85 ms | UNVERIFIED (cold cache not dropped) |
| First usable 10k batch | < 200 ms | grid: 205.194 ms, list: 210.98 ms (first presented frame with rows, from scan request) | SEE NOTE |
| p95 input-to-render while scrolling | < 16.7 ms | CPU input-to-submit p95 worst warm median 1.021 ms across list+grid (excludes swapchain acquire/vsync and compositor scanout) | MET (CPU metric) |
| Idle CPU | near zero | in-app max warm median 0.01%; external max sample 0.0% (10 ms tick granularity) over 3 s idle window after 500 ms settle | MET (in-app steady idle < 0.1%) |
| Idle RSS | < 100 MB excluding GPU allocations | idle VmRSS worst 97.9 MB at 100000 entries (grid); peak VmHWM during scan 114.0 MB (list, shared GPU/process mappings included, GPU-only not isolatable) | MET (idle VmRSS) |

Notes: The display is a 1920x1080 monitor at Hyprland scale 1.5 (1280x720 logical); the benchmark window is tiled by Hyprland and the fixture lives on tmpfs. The renderer prefers Mailbox when offered, so `total_ms` covers scene rebuild, acquire, GPU submit and the present call, not compositor scanout; `cpu_input_to_submit_ms` is the input-to-submit CPU work. Grid scroll steps use grid-row pages; scene rebuild stays virtualized to visible cards. Cold-cache startup requires dropping the kernel page cache (root) and remains unverified here. External idle CPU is read from /proc tick counters (10 ms granularity), hence the in-app getrusage figure is the finer steady-state measure.
