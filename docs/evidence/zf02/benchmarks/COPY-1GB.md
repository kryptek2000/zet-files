# ZF-02 1 GiB copy benchmark: operation engine vs native cp

- Date (UTC): 2026-12-20T18:23:11Z
- Binary: `/home/bandit/Projects/zet-files/target/release/zet-files` (SHA-256 `4e788b6a6caeea181cd1b2a34a348214cd18049d081dfc97a47e21f2354ab343`)
- Source: `1024 MiB` pseudo-random file, SHA-256 `bc14585257c2c88a2b05dae557c4cc2ebcb5d495811f1c764d87180b693021f0`; verified identical after every copy.
- Filesystem: btrfs (/dev/mapper/root btrfs 247943168 149789376  94728544  62% /home)
- Host: Intel(R) Core(TM) i5-7300U CPU @ 2.60GHz / 7.3.6-17-omarchy / Linux-7.3.6-17-omarchy-x86_64-with-glibc2.44
- Cache: not dropped; source + previous runs may be in page cache (warm comparison)
- Isolated state/config/trash per run; no owner files touched.

| Method | Runs | Median wall ms | Median MiB/s | Min ms | Max ms | Hash verified |
|---|---:|---:|---:|---:|---:|---|
| ZF-02 engine copy | 3 | 10609.721 | 96.52 | 8052.694 | 11481.72 | yes (3/3) |
| native cp --reflink=never --preserve | 3 | 11513.939 | 88.94 | 9586.478 | 12247.53 | yes (3/3) |

Engine/native wall-time ratio (median): 0.921 (1.0 = equal).

Notes: warm page-cache comparison on the project btrfs filesystem; engine copies include journal intents/results and metadata (mode, times, ownership best-effort, xattrs); baseline cp uses `--reflink=never --preserve=mode,timestamps`. No cold-cache or cross-filesystem claim is made by this table.
