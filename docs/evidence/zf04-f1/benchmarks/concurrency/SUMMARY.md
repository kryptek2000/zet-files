# ZF-04-F1 concurrent preview / thumbnail / dual-pane resource sample

- Date (UTC): 2026-12-22T16:25:47Z
- Binary SHA-256: `18ffceffd6b365e3e3f08e0eef975e7708fd988f0bd976a4dcd5227674c2ae7e`
- Environment: Linux-7.3.6-17-omarchy-x86_64-with-glibc2.44; kernel 7.3.6-17-omarchy; nested headless Sway (sway version 1.12); WGPU_BACKEND=gl (llvmpipe software GL under headless wlroots)
- Isolation: disposable fixture and ZET_FILES_CONFIG_DIR/STATE_DIR/TRASH_DIR/CACHE_DIR under temp dir
- Fixture: {'media_images': 12, 'media_dimensions': '3200x2400 PNG', 'parent_filler_files': 900, 'dual_pane_commander_enabled': True, 'thumbnail_cache_files': 9}
- Samples (10 ms interval): 1174; elapsed 13.78 s

| Metric | Measured |
|---|---:|
| Peak combined RSS (app + descendant workers) | 457.7 MB |
| Peak app RSS / VmHWM | 208.1 / 208.1 MB |
| Peak child worker RSS / VmHWM | 145.2 / 145.2 MB |
| Peak app threads / descendant processes | 28 / 2 |
| Peak concurrent preview / thumbnail workers | 1 / 1 |
| Samples with preview + thumbnail concurrently | 54 |
| Samples with dual-pane Commander + active workers | 54 |
| Commander enabled / thumbnail cache files | True / 9 |

Worker observations (first observed child limits/status):
- thumbnail: max_concurrent=1 peak_rss=145.2 MB peak_hwm=145.2 MB Seccomp=2 Seccomp_filters=1 NoNewPrivs=1 limits={'Max cpu time': {'soft': '6', 'hard': '6'}, 'Max file size': {'soft': '33554432', 'hard': '33554432'}, 'Max core file size': {'soft': '0', 'hard': '0'}, 'Max open files': {'soft': '64', 'hard': '64'}, 'Max address space': {'soft': '1610612736', 'hard': '1610612736'}}
- preview: max_concurrent=1 peak_rss=145.2 MB peak_hwm=145.2 MB Seccomp=2 Seccomp_filters=1 NoNewPrivs=1 limits={'Max cpu time': {'soft': '6', 'hard': '6'}, 'Max file size': {'soft': '33554432', 'hard': '33554432'}, 'Max core file size': {'soft': '0', 'hard': '0'}, 'Max open files': {'soft': '64', 'hard': '64'}, 'Max address space': {'soft': '1610612736', 'hard': '1610612736'}}

Notes: nested headless Sway uses software GL llvmpipe, so the app RSS includes software GPU/GL
allocations and is not directly comparable to the native Vulkan idle-RSS benchmark. Values are a
single concurrent resource sample for the focused repair, not a general performance optimization claim.
