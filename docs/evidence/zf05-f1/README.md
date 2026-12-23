# ZF-05-F1 verification/authorization binding repair evidence

Baseline audited candidate: `8ad925616d9582909368662386f0293050e51cb0`
(binary `238c6f1a…`). Repaired candidate release binary SHA-256:
`2543bc4eb75688f46216697d33f5d23e14e3fc69b64d674e5c4b8b771414665d`
(29,482,888 bytes; `cargo build --release --locked --offline`).

- [`probes/audit-reproduction.txt`](probes/audit-reproduction.txt) — original
  auditor failure reproductions and the repaired production tests that now fail
  safely; distinguishes ordinary path-based user operations from the dedicated
  verified operation kinds/preconditions.
- [`probes/zf05-f1-precondition-tests.txt`](probes/zf05-f1-precondition-tests.txt)
  — 10/10 production-engine regression tests passing.
- [`probes/live-probe-console.txt`](probes/live-probe-console.txt),
  `zf05-live-results.json`, `zf05-live-probe.txt` — final-binary live probe
  (real Hyprland 0.57.2 nested headlessly because the owner display session was
  locked at capture time) verifying rail, Batch Rename, Compare, Duplicates,
  Storage, Smart Collections and Advanced Recovery end-to-end through the
  engine with isolated fixtures.
- [`captures/`](captures) — 13 final-binary live screenshots. Duplicates now
  reports conservative reclaimable estimate **3.8 KiB** for two independent
  copies + one hardlink (retained copy excluded), and Recovery shows actual
  reversal direction (`reverse renamed_alpha.txt → alpha.txt`, etc.).
- [`probes/validation.txt`](probes/validation.txt) and
  [`probes/full-workspace-tests.txt`](probes/full-workspace-tests.txt) —
  final fmt/check/clippy/release/full-workspace-test record (221 tests across
  the workspace, including the 10 dedicated ZF-05-F1 tests).
- [`probes/environment.txt`](probes/environment.txt),
  [`probes/preservation.txt`](probes/preservation.txt) — environment,
  isolation and owner/package/config preservation record.
- [`benchmarks/features/SUMMARY.md`](benchmarks/features/SUMMARY.md) — headless
  production-worker benchmark on 10,156 entries with the repaired binary
  (duplicate discovery 214.7/212.1 ms, storage 43.6/39.4 ms, verified compare
  366.3/380.4 ms including typed transfer fingerprints, collections 16.3/17.7 ms).
- [`benchmarks/explorer/SUMMARY.md`](benchmarks/explorer/SUMMARY.md) — explorer
  regression benchmark vs accepted ZF-04 baseline with **corrected ZF-04
  baseline label** (100k warm medians list/grid: startup 167.1/157.7 ms, first
  rows 200.7/186.5 ms, scroll CPU p95 1.440/0.963 ms, idle RSS 100.5/100.5 MB,
  VmHWM 115.1/115.7 MB; warm startup/first usable 10k/p95 CPU gates met; idle
  RSS remains marginally over the <100 MB provisional target as disclosed).
- Full closure report: `docs/ZF-05-F1-CLOSURE.md` and vault
  `/home/bandit/Documents/Obsidian-Vault/OpenCode Chats/ZF-05-F1-CLOSURE.md`.
