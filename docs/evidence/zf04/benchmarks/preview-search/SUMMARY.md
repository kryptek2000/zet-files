# ZET Files ZF-04 preview / thumbnail / Instant Navigator benchmark

- Date (UTC): 2026-12-22T13:37:13Z
- Hardware: Intel(R) Core(TM) i5-7300U CPU @ 2.60GHz (4 threads), MemTotal 7998248 kB
- Kernel: 7.3.6-17-omarchy x86_64; fixture filesystem: `tmpfs`
- Toolchain: rustc 1.99.1 (58cf8f9c3 2026-10-13); cargo: cargo 1.99.1 (5f94df478 2026-08-27)
- Binary SHA-256: `ccef5eb6adf4c9bb7a4eab3c76253ca6cf11464b0d8109c5729b424c355f6558`
- Decoders: pdfinfo `pdfinfo version 26.11.0`; pdftoppm `pdftoppm version 26.11.0`; ffprobe `ffprobe version n9.1 Copyright (c) 2007-2026 the FFmpeg developers`; ffmpeg `ffmpeg version n9.1 Copyright (c) 2000-2026 the FFmpeg developers`
- Isolation: disposable fixture + fresh ZET_FILES_CONFIG_DIR/STATE_DIR/TRASH_DIR/CACHE_DIR under temp dir
- Cache: not dropped (requires root); preview runs repeat 3x and thumbnails record cold + warm cache hits
- Binary-reported limits: preview child timeout 8 s, address-space cap 1610612736 B, max image pixels 12000000, max text bytes 2097152; thumbnail disk cap 512 files / 16777216 B; navigator depth 12, entries 50000, bytes 67108864, results 500, workers 2.

## ZET Lens isolated preview worker (3 requests per file)

| File | Bytes | Kind | Runs ms | Median ms | Min/Max ms | Result |
|---|---:|---|---:|---:|---:|---|
| clip.mp4 | 180982 | Video | 170.839, 174.689, 170.579 | 170.839 | 170.579/174.689 | ok |
| guide.md | 78960 | Markdown | 8.255, 8.397, 8.477 | 8.397 | 8.255/8.477 | ok |
| image.png | 27872 | Image | 26.783, 27.245, 25.066 | 26.783 | 25.066/27.245 | ok |
| notes.txt | 122000 | Text | 8.242, 8.600, 8.373 | 8.373 | 8.242/8.6 | ok |
| photo.jpg | 61854 | Image | 20.643, 25.397, 20.664 | 20.664 | 20.643/25.397 | ok |
| report.pdf | 1161 | PDF | 69.027, 68.985, 68.505 | 68.985 | 68.505/69.027 | ok |
| source.rs | 90300 | Source | 18.529, 18.766, 16.712 | 18.529 | 16.712/18.766 | ok |
| tone.wav | 160044 | Audio | 8.419, 8.417, 8.613 | 8.419 | 8.417/8.613 | ok |
| vector.svg | 311 | Image | 12.622, 14.578, 12.548 | 12.622 | 12.548/14.578 | ok |

## Lazy thumbnails (cold generation + warm disk-cache hit)

- Candidates: 24; cold ok 24/24 in 673.579 ms total (median 8.499 ms/file); warm ok 24/24 with 24/24 disk-cache hits in 51.817 ms total (median 2.212 ms/file); cache after run: 24 files / 79878 B.

## Instant Navigator (bounded recursive worker, no persistent index)

| Mode | Runs | Total ms (runs) | Median total ms | Median first batch ms | Median first progress ms | Results | Entries scanned | Bytes scanned | Truncated |
|---|---:|---|---:|---:|---:|---:|---:|---:|---|
| fuzzy | 3 | 4.306, 4.147, 4.157 | 4.157 | 2.066 | 2.064 | 80 | 6509 | 0 | none |
| content | 3 | 37.442, 37.427, 37.439 | 37.439 | 4.129 | 2.065 | 400 | 6509 | 1809200 | none |

Reliability notes: preview and thumbnail decodes run through the isolated child workers (RLIMIT CPU/AS/FSIZE/NOFILE/CORE, no_new_privs, network-denying seccomp, direct argv external decoders with file-only protocol whitelist) and the production bounded channels; the Navigator walks the explicit root fresh with 2 workers, hidden/exclusion filtering, depth/entry/byte/result caps and no persistent index. These are headless worker/search timings on the shared host, not a GPU render or cold-page-cache claim.
