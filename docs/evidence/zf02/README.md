# ZF-02 Safe File Operations Engine evidence

Final candidate binary: `target/release/zet-files`, SHA-256
`4e788b6a6caeea181cd1b2a34a348214cd18049d081dfc97a47e21f2354ab343`
(built from the implementation commits before the closure/report commit; the
trailing closure commit changes only docs/evidence/closure text and CI rebuilds
with `--locked`).

All probes used disposable fixtures under `/tmp/opencode/zf02-*` and isolated
`ZET_FILES_CONFIG_DIR`, `ZET_FILES_STATE_DIR` and `ZET_FILES_TRASH_DIR`; the
owner's personal files, preferences, state journal and Trash were not touched
(verified `~/.config/zet-files` absent; unrelated owner Trash entry untouched).

## Contents

- [`captures/CAPTURES.md`](captures/CAPTURES.md) — 53 captures: 29 deterministic
  offscreen explorer/state renders plus 24 live Hyprland screenshots covering
  New File, New Folder, Rename, Copy/Paste, cut/move, conflict dialogs (Keep
  Both and Replace; Skip/all covered by tests), Trash view and restore, external
  clipboard URI paste, incoming drag-and-drop copy, active progress center,
  cancellation, crash recovery toast/receipts, and restored receipts.
- [`probes/operations-probes.txt`](probes/operations-probes.txt) — detailed
  live operation transcript and observed filesystem/UI outcomes.
- [`probes/live-transcript.txt`](probes/live-transcript.txt), `live-session-*.log`
  — raw command outcomes/status logs for the final binary.
- [`probes/live-ops-journal.jsonl`](probes/live-ops-journal.jsonl) — real
  durable journal containing started/intent/result/finished/recovered records.
- [`probes/a11y-zf02-*.txt`](probes/) — runtime AT-SPI tree dumps (operations
  center, menu with new actions, New Folder dialog) and accessibility action
  results; AT-SPI runtime flag reset to `false` after probes.
- [`probes/environment.txt`](probes/environment.txt) — final binary hash,
  Omarchy 4.6.1 (`/usr/share/omarchy/version` legacy marker 4.0.0.alpha),
  Hyprland 0.57.2, monitor/scale, GPU/Mesa, journal/Trash paths and isolation.
- [`benchmarks/COPY-1GB.md`](benchmarks/COPY-1GB.md) — 1 GiB copy benchmark
  (warm, btrfs): 3 runs per method with SHA-256 verification after every copy.
  Engine median **10609.7 ms (96.5 MiB/s)**, native `cp --reflink=never
  --preserve` median **11513.9 ms (88.9 MiB/s)**; ratio 0.921 (engine within
  8% wall time while also journaling and preserving metadata). High run-to-run
  variance on this shared integrated machine is recorded in the JSON.
- [`benchmarks/explorer/SUMMARY.md`](benchmarks/explorer/SUMMARY.md) — repeated
  10k/100k list+grid explorer benchmark on the final binary (isolated config):
  100k scroll CPU p95 0.872 ms (list) / 0.756 ms (grid), total p95 1.849 /
  1.738 ms, rebuild p95 0.281 / 0.234 ms; idle VmRSS 96.2 / 96.0 MB; peak VmHWM
  110.1 / 110.5 MB. Individual startup/idle samples varied on the shared host
  (100k grid startup 143.0 ms, 10k list first rows 169.7 ms, max external idle
  tick sample 0.3333%); the raw JSON and summary are reported without
  smoothing.

## Verification coverage

`cargo test --workspace` passes 105 tests: 77 library/unit tests (including
journal crash recovery), 7 preserved ZF-00 fixtures, 3 preserved ZF-01
explorer fixtures, 14 ZF-02 operations integration tests and 4 ZF-02 UI
scene/layout/a11y tests. Operations tests cover create/rename/copy/move/trash/
restore, all conflict choices and apply-to-remaining, raw non-UTF-8 names,
nested directories, symlinks (never followed), hardlink preservation, sparse
file preservation, special-file rejection, recursive self-copy rejection,
same-filesystem and cross-filesystem moves (/tmp vs /dev/shm or project btrfs),
metadata/xattr preservation, mid-transfer cancel, injected ENOSPC, simulated
publication race, source-changed detection, destination-changed Replace
rejection, permission-denied destination/source handling, Trash freedesktop
`.trashinfo`/restore conflicts/cross-fs path, and journal recovery leaving
ambiguous artifacts untouched.

## Reproduce

```bash
tools/capture/run_zf02_captures.sh docs/evidence/zf02/captures
python3 tools/bench/bench_copy.py --binary target/release/zet-files \
  --out docs/evidence/zf02/benchmarks --runs 3
python3 tools/bench/run_benchmarks.py --binary target/release/zet-files \
  --out docs/evidence/zf02/benchmarks/explorer --sizes 10000,100000 \
  --views list,grid --warm-runs 3 --baseline-summary docs/evidence/benchmarks/summary.json
```

Cold page-cache copy/startup, X11/other compositors, real disk-full (unit test
uses a deterministic injected ENOSPC), removable-device mount/trash, and
elevated-privilege operations remain unverified/not implemented by design.
