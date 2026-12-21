# ZF-02 1 GiB copy benchmark: operation engine vs native cp

- Date (UTC): 2026-12-21T07:11:52Z
- Binary: `/home/bandit/Projects/zet-files/target/release/zet-files` (SHA-256 `338941198c8d031beb5431ce6349ca549ea9384b4ddba8120645b44af243c301`)
- Source: `1024 MiB` pseudo-random file, SHA-256 `4cf438d217a71e60141ff25a7f75043037823549d6c09ccfa438b967cfec09e4`; verified identical after every copy.
- Filesystem: btrfs (/dev/mapper/root btrfs 247943168 154068180  90637676  63% /home)
- Host: Intel(R) Core(TM) i5-7300U CPU @ 2.60GHz / 7.3.6-17-omarchy / Linux-7.3.6-17-omarchy-x86_64-with-glibc2.44
- Cache: not dropped; source + previous runs may be in page cache (warm comparison)
- Isolated state/config/trash per run; no owner files touched.

| Method | Runs | Median wall ms | Median MiB/s | Min ms | Max ms | Hash verified |
|---|---:|---:|---:|---:|---:|---|
| ZF-02 engine copy | 3 | 6941.821 | 147.51 | 6312.164 | 8165.504 | yes (3/3) |
| native cp --reflink=never --preserve | 3 | 5582.292 | 183.44 | 3631.743 | 6189.996 | yes (3/3) |

Engine/native wall-time ratio (median): 1.244 (1.0 = equal).

Notes: warm page-cache comparison on the project btrfs filesystem; engine copies include journal intents/results and metadata (mode, times, ownership best-effort, xattrs); baseline cp uses `--reflink=never --preserve=mode,timestamps`. No cold-cache or cross-filesystem claim is made by this table.
