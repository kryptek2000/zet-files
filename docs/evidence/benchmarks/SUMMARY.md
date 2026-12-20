# ZET Files ZF-00B benchmark results

- Date (UTC): 2026-12-20T08:08:45Z
- Hardware: Intel(R) Core(TM) i5-7300U CPU @ 2.60GHz (4 threads), MemTotal 7998248 kB
- Display: Monitor eDP-1 (ID 0): scale: 1.5 (wayland / Hyprland 0.57.2 built from branch v0.57.2 at commit 11cbc6c577b84ffb1edf4df3fc5b6128c3ae6947 clean (VERSION: bump to 0.57.2).)
- Kernel: 7.3.6-17-omarchy x86_64; filesystem: tmpfs (tmpfs          tmpfs   3999124 1164564   2834560  30% /tmp)
- Toolchain: rustc 1.99.1 (58cf8f9c3 2026-10-13); cargo: cargo 1.99.1 (5f94df478 2026-08-27)
- Binary SHA-256: `9ef114a6990203da066526f63eb5bb92d7c2bc07766eb89ca0fe006153a7c5e1`
- Cache: not dropped (requires root); run 0 = first run after fixture creation + sync, later runs = warm

## Per-directory results (median of warm runs)

| Entries | Runs (warm/first) | Startup first frame ms | First batch ms | First rows presented ms | Listing complete ms | Scroll CPU p50/p95 ms | Scroll total p50/p95 ms | Nav first rows ms | Idle CPU % (in-app med / ext max) | Idle VmRSS MB / VmHWM MB (warm median) | Threads |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1000 | 3/1 | 143.341 | 137.119 | 142.48 | 137.189 | 0.82/1.154 | 2.042/3.474 | 11.023 | 0.009 / 0.0 | 66.5 / 70.1 | 11 |
| 10000 | 3/1 | 143.846 | 137.475 | 152.12 | 144.896 | 0.822/1.117 | 2.047/3.446 | 9.312 | 0.009 / 0.0 | 68.4 / 71.5 | 11 |
| 100000 | 3/1 | 146.765 | 140.46 | 178.204 | 327.333 | 0.823/1.118 | 2.054/3.459 | 8.105 | 0.009 / 0.0 | 87.3 / 100.6 | 11 |

## First-run (not true cold cache) samples

| Entries | Startup ms | First batch ms | First rows ms | Complete ms | Scroll CPU p95 ms | VmHWM MB |
|---:|---:|---:|---:|---:|---:|---:|
| 1000 | 193.185 | 185.603 | 190.169 | 185.723 | 1.265 | 70.1 |
| 10000 | 143.861 | 137.492 | 152.008 | 145.304 | 1.162 | 71.6 |
| 100000 | 146.291 | 139.934 | 175.997 | 324.153 | 1.06 | 99.6 |

## Target comparison (ZF-00 G7 / charter provisional targets)

| Target | Provisional goal | Measured | Disposition |
|---|---|---|---|
| Warm startup to first frame | < 300 ms | 146.765 ms worst warm median across 1k–100k | MET |
| Cold startup to first frame | < 700 ms | not measurable without root page-cache drop; first-run after fixture creation: 1001: 193.185 ms, 10001: 143.861 ms, 100001: 146.291 ms | UNVERIFIED (cold cache not dropped) |
| First usable 10k batch | < 200 ms | 152.12 ms (first presented frame with rows, from scan request) | MET |
| p95 input-to-render while scrolling | < 16.7 ms | CPU input-to-submit p95 worst warm median 1.154 ms (excludes swapchain acquire/vsync and compositor scanout) | MET (CPU metric) |
| Idle CPU | near zero | in-app max warm median 0.009%; external max sample 0.0% (10 ms tick granularity) over 3 s idle window after 500 ms settle | MET (in-app steady idle < 0.1%) |
| Idle RSS | < 100 MB excluding GPU allocations | idle VmRSS worst 87.3 MB at 100000 entries; peak VmHWM during scan 100.8 MB (shared GPU/process mappings included, GPU-only not isolatable) | MET (idle VmRSS) |

Notes: The display is a 1920x1080 monitor at Hyprland scale 1.5 (1280x720 logical); the benchmark window is tiled by Hyprland and the fixture lives on tmpfs. The renderer prefers Mailbox when offered, so `total_ms` covers scene rebuild, acquire, GPU submit and the present call, not compositor scanout; `cpu_input_to_submit_ms` is the input-to-submit CPU work. Cold-cache startup requires dropping the kernel page cache (root) and remains unverified here; owner can run the same script after a reboot or `echo 3 > /proc/sys/vm/drop_caches` for a true cold sample. External idle CPU is read from /proc tick counters (10 ms granularity), hence the in-app getrusage figure is the finer steady-state measure.
