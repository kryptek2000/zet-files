# ZF-02 Safe File Operations Engine — Closure Report

**Status:** implementation + evidence candidate complete; **stopped at
independent audit handoff**. Not merged, installed system-wide, or released.
Owner visual/live acceptance and independent audit remain separate gates and
are not self-granted here.

- Branch: `feat/zf02-safe-file-operations`
- Draft pull request: #5 — https://github.com/kryptek2000/zet-files/pull/5
- Approved baseline: `dc1b7bb9a53919fc49cb299de0a944ae297db753`
  (`origin/main`, accepted ZF-01 merge)
- Final implementation/evidence commit:
  `73f89b0043fb5047dbefa49683d942eddfc54fc8` (this includes the post-conflict
  source-fingerprint hardening fix found during CI hardening, the final
  permission-denial test and fresh final-binary evidence; earlier candidate
  commits `dd2ab922…` / `d050ada7…` were superseded).
- Final closure/CI commit: the follow-up commit containing this report; exact
  final head SHA and exact-head CI run URLs are recorded in the vault copy at
  `/home/bandit/Documents/Obsidian-Vault/OpenCode Chats/ZF-02-CLOSURE.md`.
- Candidate release binary SHA-256:
  `4e788b6a6caeea181cd1b2a34a348214cd18049d081dfc97a47e21f2354ab343`
  (`cargo build --release` from `73f89b0`; CI builds `--release --locked`).

## 1. Architecture

### Authoritative engine (`src/ops/`)

No UI or platform module mutates browsed files directly. Every operation
entry point calls `OperationEngine::submit(OperationRequest)` (or the headless
`--copy-benchmark` diagnostic which drives the same engine):

- `src/ops/mod.rs` — typed operation kind (CreateFile, CreateFolder, Rename,
  Copy, Move, Trash, Restore), conflict policies (`Ask`, `Skip`, `KeepBoth`,
  `ReplaceAuthorized`), job states, progress snapshots, durable receipt types
  and raw-byte hex path codec for journal records.
- `src/ops/engine.rs` — bounded command queue (`sync_channel(64)`), one
  dedicated `zet-files-ops` worker thread, bounded event channel
  (`sync_channel(512)`), throttled progress, cancellation flags, direct
  conflict resolution registry with condvar wakeups, plan/inspect/execute loops
  and reconciliation events. Dropping the UI does not corrupt state; the worker
  uses a single authoritative queue.
- `src/ops/fsops.rs` — low-level no-follow primitives: `lstat` snapshots of
  dev/ino/mode/nlink/size/blocks/times, `renameat2` NOREPLACE/EXCHANGE wrapper,
  exclusive hidden staging names in the destination parent, buffered/sparse
  copy (SEEK_DATA/SEEK_HOLE), hardlink tracking, metadata/xattr preservation,
  recursive no-follow removal of owned staging artifacts, source-node
  verification, and `sync_tree` durability barrier.
- `src/ops/trash.rs` — freedesktop Trash support: `$XDG_DATA_HOME/Trash`
  (`files/` + `info/*.trashinfo`), topdir `.Trash/$uid` or `.Trash-$uid` for
  other volumes, percent-encoded raw-byte `Path=`, UTC `DeletionDate=`,
  collision-safe trash names, mountinfo trash listing, and restore metadata
  parsing. `ZET_FILES_TRASH_DIR` is a diagnostic isolation override.
- `src/ops/journal.rs` — append-only JSONL journal at
  `$XDG_STATE_HOME/zet-files/ops-journal.jsonl` (default
  `~/.local/state/zet-files/`, `ZET_FILES_STATE_DIR` override). Records
  `job_started`, `item_intent` (source/target/staging temp as raw-byte hex),
  `item_result`, and `job_finished` receipts with `sync_data` after each line.
  Startup recovery synthesizes `Interrupted` receipts for unfinished jobs,
  names any retained artifacts, never deletes or modifies ambiguous artifacts,
  and appends recovered receipts once.

### Lifecycle implemented per operation

1. **Plan** — normalize absolute paths, validate names/goal shape, lstat
   sources, measure recursive trees/counts/bytes without following symlinks,
   reject unsupported special files, reject self/descendant copy/move and
   invalid destinations before mutation.
2. **Inspect** — plan results fill closed byte/item totals; operation emits
   Planning/Running snapshots. Per-item plan errors remain recorded as Failed
   outcomes rather than silently dropping work.
3. **Authorize** — UI actions are explicit; conflict policy defaults to Ask.
   Replace is never the default and is only selected by the conflict dialog,
   explicit `ReplaceAuthorized` API, or a previously authorized apply-to-all
   decision.
4. **Revalidate** — immediately before staging/publishing/renaming, the engine
   rechecks destination folders, source dev/ino/type identity and file
   fingerprints, again after any conflict prompt. Sources are verified unchanged
   during every copy; a changed source aborts without publishing destination.
5. **Execute** — create/copy stages to hidden sibling `.zet-staging-*`
   artifacts (files 0600 initially, dirs 0700); directories recurse with
   symlinks copied as links and special files rejected. Same-filesystem moves
   use atomic rename; normal publication uses `renameat2(RENAME_NOREPLACE)`;
   authorized Replace verifies destination fingerprint then atomically
   exchanges via `renameat2(RENAME_EXCHANGE)`, verifies the old destination,
   and removes only that exchanged artifact. Cross-filesystem moves/restores/
   trash copy, publish, fsync the destination tree/parents, verify source
   snapshots, then remove sources. Failures/cancellation clean our own staging
   and preserve the source; partial results are itemized.
6. **Record** — per-item outcomes (`Succeeded`, `Skipped`, `KeptBoth`,
   `Replaced`, `Failed`, `Cancelled`, `Interrupted`) plus bytes/errors/notes
   and job-level receipts persisted before and after mutation.
7. **Reconcile** — JobFinished triggers rescan/re-list of the affected current
   folder or Trash view, preserves/restores selection where valid, selects a
   newly created/copied destination, and refreshes Inspector/status via the
   normal path. Non-modal Operations center and journal recovery expose
   progress, cancel, failure details and persistent receipts.

### Native UI integration

- Context menus extended with New File, New Folder, Paste, Cut, Copy, Rename,
  Move to Trash, Restore; Trash entries expose restore-only actions. Every item
  works (no inert actions).
- New File / New Folder / Rename modal dialogs with editable name field,
  validation (empty, `/`, NUL, `.`, `..`, same-name rename), inline error,
  keyboard buttons and focus.
- Conflict modal shows source/target, Replace / Skip / Keep Both / Cancel Job,
  apply-to-remaining checkbox (`A`); Esc cancels the job safely.
- Operations center (status bar button + `Ctrl+J`): active progress with job
  kind/state, item counts, bytes, current path/bar, Cancel; recent durable
  receipts with success/skip/cancel/fail counts and failure details. It is
  **non-modal** so navigation, selection, rendering and scrolling continue
  while jobs run; conflict dialogs remain modal until resolved.
- Trash rail place navigates to a synthetic Trash view backed by the real
  freedesktop trash listing; Inspector shows original path/date; Restore uses
  the shared engine and conflict resolution. No permanent delete/Empty Trash.
- Internal clipboard Cut/Copy/Paste uses the engine; Cut+paste becomes Move,
  Copy+paste stays Copy; successful cuts clear the internal clipboard.
  `Ctrl+C`/`Ctrl+X` also publish bounded/standard URI-list+plain clipboard data
  for cooperating apps without advertising cross-app move. External URI-list/
  plain clipboard Paste is read with existing 64 KiB/256-entry caps and copied
  through the engine. Incoming DnD now copies into the current directory via
  the engine (bounded payload caps; honest rejection toasts for oversized/
  excess-entry payloads). Outgoing DnD remains read-only Copy-only.
- New Trace/Trash/Cut/Paste/FilePlus/FolderPlus/Restore/Activity icons added to
  the existing embedded SVG atlas (atlas layout updated for >32 line icons).
- AccessKit exposes Operations button/panel/cancel/close, modal dialog roles,
  text field value/error, conflict choices + apply-all, Trash rail cleanup
  label, menu actions, and all new controls; AT-SPI runtime flag was reset.

## 2. Safety requirements matrix

| Requirement | Implementation / evidence |
|---|---|
| All mutations through authoritative engine | App/menu/keyboard/clipboard/DnD call `OperationEngine`; only capture PNG, benchmark JSON and preference writes use direct IO outside browsed paths (`src/app.rs` audit). |
| Never silently overwrite | Default `Ask`; tests for Ask Skip/KeepBoth/Replace/apply-all, explicit `ReplaceAuthorized`; live KeepBoth/Replace conflict dialogs. |
| Ask/Skip/Keep Both/Replace | Conflict enum + modal; integration test `conflict_choices_for_copy_skip_keepboth_replace_and_ask`; live conflict captures. |
| Revalidate source/destination immediately before mutation | Rechecks before staging, after conflict wait, and at publish; destination fingerprint must be unchanged for Replace; tests for source changed in-place/replaced, destination changed in-place, racing destination, and live crash. |
| Stale context/a11y action identities | Conflict/menu/row targets resolved against current raw names/selection; row NodeIds encode generation+content revision (ZF-01 preserved) and engine revalidates at execution. |
| Raw-byte/non-UTF-8 names | Raw `OsString`/hex journal/percent-encoded trash paths; live and integration tests rename/trash/restore raw names; xattrs/sparse/hardlink tests include raw child names. |
| Never follow symlinks | `lstat`/`O_NOFOLLOW`, traversal treats symlinks as links; symlink-to-dir copied as link only; recursive loops impossible; tests cover dangling/link-to-dir. |
| Prevent self-copy / move into descendant | Plan rejects lexical/canonical within-source destinations; tests copy and move into child rejected without mutation. |
| Safe temp + atomic publication | Hidden sibling staging, `renameat2` NOREPLACE/EXCHANGE; publication race test preserves external racer; cleanup only owned staging. |
| Cross-fs move durable before source removal | Copy → publish → `sync_tree` + fsync parent → verify source node identities → post-order source removal; failure/cancel preserves source; tests `/tmp` vs `/dev/shm` and btrfs tmpdirs. |
| Preserve source on copy/publication failure | Tests: injected ENOSPC, read-only dest, unreadable source, racing destination, source changed mid-copy, permission failures all keep source intact and leave no staging. |
| Collisions, external changes, cancellation | Conflict choices, racing target, modified source/dest during conflict, cancellation during copy (delayed chunk test + live 800 MiB cancel), discarded stale results via job/generation identity. |
| Hardlinks/sparse/special types | Hardlink map preserves links within an operation (dest inodes equal); sparse copy preserves holes (`blocks*512 < len`, tail verified); FIFO rejected before mutation; sockets/devices rejected by same kind check. |
| Record partial outcomes accurately | Per-item outcomes/bytes/errors/notes; cross-fs publication with source-removal failure reports `Failed` item noting destination intact + source state; cancelled items counted separately in receipts/UI. |
| No advertised undo/recovery beyond guarantee | No undo UI; journal note states not a backup; recovery only reports interrupted receipts/artifacts. |
| No automatic cleanup of ambiguous recovery artifacts | Live SIGKILL left 218 MB `.zet-staging-file-*`; recovery reported path and artifact remained unchanged; unit test asserts artifact/target untouched. |
| No elevated privilege / no permanent deletion | No root helpers; Trash only; no Empty Trash/permanent-delete UI/API. |

## 3. Validation

On final implementation/evidence commit `73f89b0` / closure follow-up
(release code unchanged by the closure report commit):

```bash
cargo fmt --all -- --check                         # pass
cargo check --workspace --all-targets              # pass
cargo clippy --workspace --all-targets -- -D warnings  # pass (local 1.99.1 + CI 1.100)
cargo test --workspace                             # pass: 105 tests
cargo build --release                              # pass
```

Test breakdown: 77 lib/unit tests (including journal recovery + ZF-00/01
core), 7 preserved ZF-00 fixtures, 3 preserved ZF-01 explorer fixtures, 14
ZF-02 operations integration tests (`tests/zf02_ops.rs`), 4 ZF-02 UI/a11y
fixtures (`tests/zf02_ui.rs`). Operations coverage includes create/rename/
copy/move/trash/restore, recursive trees, metadata/mode/mtime/xattr,
hardlinks/sparse/raw names, symlinks-not-followed, special-file rejection,
self-copy rejection, all conflict paths, apply-to-remaining, source/destination
mutation while waiting, mid-transfer cancel, injected ENOSPC, publication race,
permission-denied source/destination, same-fs/cross-fs moves/trash/restore,
and crash journal recovery leaving artifacts untouched.

Exact-head CI: the final commit containing this report is verified by the CI
workflow (fmt, check, clippy, test, `--release --locked` build, theme smoke);
exact final head SHA and run URLs are recorded in the vault closure copy and
draft PR #5. CI hardening caught two things in earlier candidate commits: a
Rust-1.100 clippy lint in a test-only range loop (fixed in `d050ada`) and, on
fast CI tmpfs, an inode-reuse race where source replacement kept the same
dev/ino while changing size/time; `73f89b0` now revalidates the full
source fingerprint (size/mtime/ctime) after conflict waits and during
directory copy finalization, with regression tests. No unresolved known CI
failures remain in the candidate.

## 4. Benchmarks (final binary `4e788b6a…`)

### 1 GiB copy comparison vs native `cp` (warm btrfs, 3 runs each)

Harness: `tools/bench/bench_copy.py --runs 3`; 1024 MiB pseudo-random source
on `/home` btrfs; SHA-256 verified identical after every copy; isolated
`ZET_FILES_STATE_DIR/CONFIG/TRASH` per run; destination removed between runs;
page cache not dropped (warm comparison, noisy shared host). Raw JSON:
`docs/evidence/zf02/benchmarks/copy-1gb.json`; table:
`COPY-1GB.md`.

| Method | Runs | Median ms | Median MiB/s | Min ms | Max ms | SHA verified |
|---|---:|---:|---:|---:|---:|---|
| ZF-02 engine copy (journal + metadata) | 3 | 10609.721 | 96.52 | 8052.694 | 11481.720 | 3/3 |
| `cp --reflink=never --preserve=mode,timestamps` | 3 | 11513.939 | 88.94 | 9586.478 | 12247.530 | 3/3 |

Engine/native median wall-time ratio: **0.921** (1.0 = equal). The engine is
within ~8% of native `cp` wall time while also journaling every item and
preserving mode/timestamps/ownership-best-effort/xattrs; earlier repeated
samples on the shared host showed wide run-to-run variance that is retained in
the evidence JSON. Cold-cache and cross-filesystem throughput comparisons are
not claimed.

### Repeated explorer benchmark (10k/100k list + grid, final binary)

Harness: `tools/bench/run_benchmarks.py --sizes 10000,100000 --views list,grid
--warm-runs 3 --baseline-summary docs/evidence/benchmarks/summary.json`, fresh
isolated config/state/trash per run. Raw JSON/SUMMARY in
`docs/evidence/zf02/benchmarks/explorer/`.

| Entries | View | Startup ms | First rows ms | Scroll CPU p50/p95 ms | Scroll total p50/p95 ms | Rebuild p95 ms | Idle VmRSS / VmHWM MB |
|---:|:---:|---:|---:|---:|---:|---:|---:|
| 10000 | list | 151.958 | 169.661 | 0.594/1.055 | 1.093/1.807 | 0.356 | 69.6 / 72.6 |
| 10000 | grid | 141.463 | 155.547 | 0.532/0.848 | 1.119/1.809 | 0.205 | 69.9 / 72.2 |
| 100000 | list | 151.813 | 172.476 | 0.564/0.872 | 1.087/1.849 | 0.281 | 96.2 / 110.1 |
| 100000 | grid | 143.029 | 161.829 | 0.510/0.756 | 1.100/1.738 | 0.234 | 96.0 / 110.5 |

All warm median idle in-app CPU samples were 0.009% (external 10 ms tick max
0.3333%); 100k scroll CPU p95 is below 0.9 ms in both views (input-to-submit
excludes vsync/compositor scanout), total p95 below 1.85 ms, and memory remains
under 97 MB idle RSS / 111 MB peak VmHWM. 100k scroll/rebuild are equal or
better than the accepted ZF-00/ZF-01 baseline despite added dialogs, progress
overlay and operations engine. Some startup/idle samples vary with host load
across repeated runs; raw values are retained. Live large-transfer
cancellation + progress tests confirm jobs stay off the UI event loop and the
non-modal center allows navigation/selection/rendering/scrolling during work.

## 5. Evidence index

All evidence is under `docs/evidence/zf02/` (indexed in `README.md`):

- 53 captures: 29 deterministic offscreen wgpu captures + 24 live compositor
  screenshots from final binary `4e788b6a…` covering initial wide list, empty
  menu, New File/Folder/Rename dialogs and receipts, copy toast/receipt,
  conflict dialogs with Keep Both and Replace, Trash receipt/view/restore
  menu/restore receipt/empty state, external clipboard URI paste receipt, live
  GTK4 DnD copy, active 800 MiB copy progress, cancelled receipt, SIGKILL crash
  recovery toast/receipt, and recovered journal receipts.
- `probes/operations-probes.txt` + `live-transcript.txt` + `live-session-*.log`
  — exact observed live outcomes and isolation details.
- `probes/live-ops-journal.jsonl` — real journal lines including crash recovery.
- `probes/a11y-zf02-*.txt` — AT-SPI trees for Operations center, post-ZF-02
  context menu, New Folder dialog; probe action results; Trash label
  `Trash: Trash`; `IsEnabled` reset false.
- `probes/environment.txt` — binary SHA, Omarchy 4.6.1 vs legacy version marker,
  Hyprland 0.57.2, GPU/scale, journal/Trash locations and isolation.
- Approved reference PNGs untouched (grid
  `8097f7d456b86fb7ba0fbf932d3f24ca9e4fdfa1354c1bd4bdf04ae949fb22c0`, list
  `579c1751a93fff3c3a97381dfc4fcc0e6a8097dc71c473dc78010eb361a67adf`).
- Owner preferences/state/Trash were never used; after probes
  `~/.config/zet-files` is absent and `~/.local/state/zet-files` is absent;
  unrelated pre-existing owner Trash entry was untouched.

## 6. Limitations / unverified (honest)

- Independent audit and owner live/visual acceptance are pending.
- Physical disk exhaustion was not induced (requires root/loop device);
  ENOSPC behavior is verified by deterministic injected write failure in the
  engine, not real full-volume hardware. Cold page-cache copy/startup remains
  unverified.
- Cross-filesystem tests use `/tmp` tmpfs, `/dev/shm` tmpfs and the project
  btrfs filesystem; removable media, network mounts, disconnect mid-transfer and
  unusual filesystems are unverified. Topdir Trash listing scans
  `/proc/self/mountinfo`; owner's real Trash was not exercised (override used).
- Permission-denied tests run as non-root; root/capability/ACL/SELinux/immutable
  attribute edge cases are not claimed. Ownership/xattrs are best-effort and
  notes report failures. New folders are created with conservative owner-only
  `0700` mode; copied items preserve source mode/times/xattrs where supported.
- Journal recovery is not a backup or rollback: it reports interrupted jobs and
  retained staging artifacts but deliberately never deletes ambiguous
  artifacts; real disk-full/metadata corruption of the journal itself is only
  handled by ignoring malformed/truncated lines.
- No permanent deletion/Empty Trash by assignment design. No undo UI or
  cross-operation rollback is advertised. No elevated-privilege actions.
- ZF-03+ features (tabs, bookmarks/history session restore, quick/recursive
  search, MIME open-with, mounts/devices, archives, previews, packaging,
  default-manager switch) are intentionally not started.
- Files are not opened/previewed; only folders open. Symlinked directories are
  not entered from list. Hardlink preservation is within one operation; links
  to outside files copy content. Sparse preservation depends on SEEK_DATA/HOLE
  support (falls back to regular copy, still safe). Special files rejected.
- Cross-app cut/move clipboard semantics are not advertised; outgoing DnD is
  Copy-only without custom icon. `winit 0.31.0-beta.5` pre-release remains
  pinned per ADR 0001; X11/other compositors and system fallback fonts retain
  prior ZF-01 limitations.

## 7. Handoff

ZF-02 implementation, evidence, draft PR #5 and exact-head CI are ready for
**independent audit**. No merge, system installation, default-handler change,
or release was performed. The auditor should review the safety matrix against
`src/ops/`, inspect captures/probes/journal/benchmarks, run the required checks
on the exact PR head, and report findings separately.
