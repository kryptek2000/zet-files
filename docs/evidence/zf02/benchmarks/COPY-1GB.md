# ZF-02 1 GiB copy benchmark: operation engine vs native cp

- Date (UTC): 2026-12-20T18:07:22Z
- Binary: `/home/bandit/Projects/zet-files/target/release/zet-files` (SHA-256 `a1e18a81a664011f3e76a693b4c14ee3c775b40c224d80bcdadf6506a334e1b3`)
- Source: `1024 MiB` pseudo-random file, SHA-256 `d212fda27c7ad59135679b7864fa364440e62b655f67db70250a4237dcae9549`; verified identical after every copy.
- Filesystem: btrfs (/dev/mapper/root btrfs 247943168 150503740  94015524  62% /home)
- Host: Intel(R) Core(TM) i5-7300U CPU @ 2.60GHz / 7.3.6-17-omarchy / Linux-7.3.6-17-omarchy-x86_64-with-glibc2.44
- Cache: not dropped; source + previous runs may be in page cache (warm comparison)
- Isolated state/config/trash per run; no owner files touched.

| Method | Runs | Median wall ms | Median MiB/s | Min ms | Max ms | Hash verified |
|---|---:|---:|---:|---:|---:|---|
| ZF-02 engine copy | 3 | 9505.436 | 107.73 | 6622.74 | 16652.889 | yes (3/3) |
| native cp --reflink=never --preserve | 3 | 13373.812 | 76.57 | 9632.769 | 15256.104 | yes (3/3) |

Engine/native wall-time ratio (median): 0.711 (1.0 = equal).

Notes: warm page-cache comparison on the project btrfs filesystem; engine copies include journal intents/results and metadata (mode, times, ownership best-effort, xattrs); baseline cp uses `--reflink=never --preserve=mode,timestamps`. No cold-cache or cross-filesystem claim is made by this table.
