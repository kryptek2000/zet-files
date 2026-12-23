# ZF-05-F1 Stale-Plan Authorization Repair — Closure Report

**Status:** implementation + regression/benchmark/live evidence complete;
**stopped at independent re-audit handoff**. Not merged, installed
system-wide, released, default-handler switched, or self-audited. Owner
physical-session live acceptance and independent re-audit remain separate
gates.

- Repository: `kryptek2000/zet-files`
- Branch: `feat/zf05-power-organization`
- Audited baseline candidate:
  `8ad925616d9582909368662386f0293050e51cb0` (ZF-05 candidate; audited release
  binary `238c6f1a3dfd33a3c164faa9d3231457805cf4d812a97792a3f075d65e920a40`)
- Repaired candidate release binary SHA-256:
  `2543bc4eb75688f46216697d33f5d23e14e3fc69b64d674e5c4b8b771414665d`
  (29,482,888 bytes; `cargo build --release --locked --offline` from the
  repaired source tree; later commits in this closure add documentation and
  evidence only, not source)
- Draft pull request: #8 — https://github.com/kryptek2000/zet-files/pull/8
  (targets `main`; remains DRAFT/OPEN; not merged)
- Vault closure report:
  `/home/bandit/Documents/Obsidian-Vault/OpenCode Chats/ZF-05-F1-CLOSURE.md`
  (exact final head SHA and exact-head CI run URL/status recorded there once
  the candidate is pushed)
- Evidence directory: `docs/evidence/zf05-f1/`
- Preserved installed package: `/usr/bin/zet-files` remains ZF-04-F3
  `zet-files 0.1.0-1`, SHA-256
  `80c22af42b5a8c64b453ed8104f7923502564d8334e243debb02fd450f81ccc1`;
  default directory handler remains
  `inode/directory=folio.desktop`
- Isolation: all tests, probes, captures and benchmarks used disposable `/tmp`
  fixtures and isolated `ZET_FILES_CONFIG_DIR`, `ZET_FILES_STATE_DIR`,
  `ZET_FILES_TRASH_DIR` and `ZET_FILES_CACHE_DIR`; owner files, Trash, cache,
  journal, preferences and Omarchy/Hyprland configuration were not modified.

## 1. Audit finding and root causes

The independent ZF-05 audit returned **REQUEST CHANGES** on stale-plan
authorization. Its preserved reproduction source/output
(`ZF-05-AUDIT-EVIDENCE/zf05-stale-plan-probe.rs` / `-output.txt`) reported:

```text
OBSERVED  duplicate verification then external replacement: stale plan authorized the mutation
OBSERVED  recovery proposal then changed target: stale plan authorized the mutation
0 case(s) failed
```

The probe reproduced the pre-repair application behavior: workers verified a
plan, then the app reduced that decision to an ordinary path-only
`OperationRequest::trash([path])` or `OperationRequest::rename(...)`. The
authoritative engine revalidated only generic path/source state for the new
request and had no record of *which verification decision* the user approved.
Consequently a path replaced or content-modified after verification could
still be mutated under the stale plan.

Root causes addressed:

1. **Verification/authorization collapse.** Verified worker results
   (duplicate cleanup, recovery proposals, batch preview, compare entries)
   were converted into ordinary path-only requests before reaching
   `src/ops/engine.rs`; the engine could not distinguish an approved verified
   plan from a fresh generic user operation.
2. **Duplicate cleanup set/retention gaps.** The app submitted only selected
   paths and discarded verification rejections. The engine had no set-level
   requirement that the whole selected set was verified, that at least one
   verified byte-equal copy remained outside the selected set, that retained
   copies/targets were revalidated at execution, or that hardlink aliases in
   the same job were handled without self-invalidating link-count/ctime
   changes. Reclaimable estimates also counted the retained copy and could
   double-count hardlinked paths.
3. **Recovery authorization gaps.** Recovery proposals were re-expanded into
   ordinary path rename/move/batch/trash requests. Engine execution was not
   bound to the original journal receipt, target identity, operation-time
   content (including directory descendants), or destination/retained-original
   conditions. Copy reversal checked retention only during planning, so a
   modified/removed retained original or changed target after verification
   was not safely refused. Directory renames/moves were checked by root
   identity/metadata, missing descendant changes. UI/accessibility summaries
   showed original→target metadata rather than the actual reversal direction
   target→original (or copied-target Trash with retained original).
4. **Batch Rename and Compare stale results.** Batch execution accepted raw
   pairs after preview without an engine-enforced binding to the exact
   confirmed preview sources/identities/content/destinations; path-only
   batch requests remained available. Compare transfers reduced a verified
   content result to source/destination paths, did not bind destination
   parent/target conditions, could run from metadata-only comparisons, and
   rechecked insufficiently after a conflict dialog.
5. **Benchmark evidence label.** The explorer benchmark script hardcoded the
   comparison label `ZF-00 baseline`, so the ZF-05 evidence mislabeled the
   accepted ZF-04 baseline summary as ZF-00.

## 2. Shared typed authorization architecture

### 2.1 Typed preconditions (`src/ops/preconditions.rs`)

A shared module defines serializable, typed authorization attached to the
operation request and checked by the authoritative engine:

- `ContentDigest` / `ContentFingerprint` — bounded raw-byte content
  fingerprints for regular files, recursive directory trees (entries, bytes,
  names, metadata and descendant bytes/depth limits) and symlink targets.
  Directory fingerprints are captured at operation completion and at recovery
  verification, so deep descendant changes are detected even when the root
  directory inode/mtime is unchanged.
- `VerifiedPath` — raw path + identity fingerprint (dev/ino/mode/size/mtime/
  ctime) + content fingerprint. `verify` recaptures identity/content and
  fails on any change. `verify_after_hardlink_trash` allows only the
  link-count/ctime change caused by this job's own earlier Trash of another
  link to the same inode while requiring dev/ino/mode/size/mtime/content
  equality.
- `DestinationCondition` — bound parent identity plus absent target,
  authorized in-plan source target (batch chains/cycles), or verified existing
  destination.
- `BatchRenamePreconditions` — exact preview entries (verified source,
  target, destination condition) and preview digest; `capture` creates them
  during preview.
- `DuplicateCleanupPreconditions` — entire selected set of verified targets
  with group ids/expected digests, plus retained verified equal copies outside
  the set. Shape validation rejects duplicate paths, directories, empty sets,
  retained copies that are also selected, and groups with no retained copy;
  verification rechecks identities/content and byte-equality of every
  retained copy against every selected target, including per-item/prior-trash
  hardlink awareness.
- `RecoveryPreconditions` — receipt job/kind/action binding plus per-item
  original source/target, receipt target identity **and** operation-time
  content fingerprint, verified current target, and destination condition
  (`RestoreTo` with bound destination, or `RetainOriginal` verified
  content-equal original). `verify_receipt_binding` requires the original
  successful journal receipt (with matching target fingerprint and content
  fingerprint); `verify_filesystem` / `verify_item` revalidate targets,
  destination parent/target occupancy and retained originals/descendant
  content. Batch-chain destinations may name other verified targets in the
  same receipt; unrelated existing destinations fail closed.
- `CompareTransferPreconditions` — compare request id, transfer kind, verified
  source, destination folder identity, target path and target condition;
  metadata-only compare entries have no verified content fields and cannot
  produce transfer authorization.
- `OperationPreconditions` — typed sum type attached to
  `OperationRequest::preconditions`, with path normalization for raw-byte
  lexical paths.

Dedicated `OperationKind` variants prevent verified decisions from silently
degrading into ordinary path-only requests:

- `VerifiedDuplicateCleanup`
- `RecoveryRename`, `RecoveryMove`, `RecoveryBatchRename`, `RecoveryTrash`
- verified constructors `batch_rename_verified`, `duplicate_cleanup_verified`,
  `recovery_rename/move/batch_rename/trash`, `verified_compare_copy/move`
- legacy path-only `batch_rename` and path-only recovery operations now fail
  closed; ordinary user Rename/Move/Copy/Trash remain path-based user
  operations as before.

### 2.2 Authoritative engine enforcement (`src/ops/engine.rs`)

`Runner::prepare_preconditions` runs before planning and validates:

- operation kind ↔ precondition type ↔ request raw paths/destination/name;
- shape, digests, source/content identity and destination conditions;
- recovery receipt binding to the durable journal;
- compare kind/source/destination/parent/target conditions.

Revalidation hooks execute inside the authoritative worker:

- before rename/copy/move/Trash mutation;
- **after conflict-dialog resolution**, before the final mutation;
- before batch component staging and before each source stage, with source
  identity/content rechecks;
- before Trash publication and before cross-filesystem source removal;
- for multi-target duplicate cleanup, whole-set verification at item 0 and
  per-item verification with prior hardlink-trash tracking at later items.

All verified-operation failures fail closed: no filesystem mutation is
performed, sources/targets are preserved, and the engine emits/journal it as
`JobState::Failed` with accurate item/summary outcomes. Repeating a consumed
or stale recovery authorization fails closed. Single-target successful
Rename/Move/BatchRename/Copy receipts now capture operation-time target
content fingerprints (up to the bounded 128 MiB/entry receipt budget; larger
or unsupported targets record no content fingerprint, making recovery
explicitly unavailable rather than unsafe).

### 2.3 Worker/app/UI integration

- **Duplicate Finder (`src/duplicates.rs`, `src/app.rs`, `src/power.rs`):**
  verification produces set-level `DuplicateEvent::Verified.authorization`;
  the app submits only that authorization when the verified set is nonempty,
  uncancelled and has no rejections. The reclaimable estimate is
  `independent_copies.saturating_sub(1) * size`, excluding the retained copy
  and not double-counting hardlink paths.
- **Recovery (`src/recovery.rs`):** proposals include the journal-bound
  `RecoveryPreconditions`; app dispatch uses the dedicated recovery verified
  requests; `RecoveryProposal::reversal_direction` provides the true
  target→original direction for rename/move/batch reversal and copied
  target→retained original for copy Trash, rendered in UI and AccessKit.
- **Batch Rename (`src/batch_rename.rs`, `src/app.rs`):** preview captures
  `BatchRenamePreconditions` / `authorization`; Apply requires that
  authorization and submits `batch_rename_verified`; stale/replaced/modified
  sources or destinations fail closed; existing staging/rollback/cancel/crash
  recovery paths are preserved.
- **Compare (`src/compare.rs`, `src/app.rs`, `src/ui.rs`):** entries capture
  verified source content and destination-parent/target conditions;
  `transfer_preconditions` builds typed authorization for Copy/Move in either
  direction; metadata-only entries and missing verified fields disable/refuse
  transfer; transfers use `verified_compare_copy/move` and revalidate after
  conflict dialogs.

## 3. Repaired audit reproductions and regression coverage

Dedicated suite: `tests/zf05_f1_preconditions.rs` — **10/10 passing**, using
the production workers and authoritative engine (`full log:
docs/evidence/zf05-f1/probes/zf05-f1-precondition-tests.txt`):

1. `stale_duplicate_cleanup_rejects_replacement_and_same_size_modification` —
   replacement after verification rejected; fresh verification rejects
   replacement; same-size in-place modification rejected; sources preserved,
   isolated Trash empty; reclaimable estimate verified.
2. `duplicate_cleanup_set_handles_hardlinks_multiple_targets_retained_changes_and_queue`
   — all-paths-selected set rejected; multi-target/multi-group set with
   hardlink aliases succeeds; retained hardlink alias survives own-link trash
   ctime/link-count change; whole selected set and retained copies verified.
3. `duplicate_cleanup_retained_copy_removal_and_queued_requests_fail_closed`
   — retained copy modification refused; queued cleanup requests relying on
   each other's target as retained copy cannot both succeed (second fails
   closed, one equal copy remains).
4. `recovery_rename_and_move_stale_actions_fail_closed_and_unchanged_succeed`
   — changed same-size target refused; repeated stale authorization refused;
   destination conflict after verification refused; fresh unchanged rename and
   move reversals succeed.
5. `recovery_batch_and_copy_stale_descendant_changes_fail_closed` — batch
   reversal stale target/repeat refused and fresh chain reversal succeeds;
   copy reversal refuses modified retained original, missing retained original,
   changed copied target, changed directory descendants; fresh unchanged copy
   reversal succeeds and stale repeat fails; directory target changes caught.
6. `recovery_proposal_refuses_directory_descendants_changed_before_verification`
   — deep leaf change with unchanged root inode/metadata refuses proposal
   before any engine action.
7. `batch_rename_source_replacement_and_compare_conflict_revalidation` — batch
   source replacement (new inode same content) and same-size content change
   refused; path-only batch request refused; Compare source modified during
   conflict dialog then Replace refused; compare source replacement refused;
   metadata-only compare transfer refused; unchanged verified compare transfer
   succeeds.
8. `queue_delay_revalidates_duplicate_cleanup_before_execution` — deterministic
   `TestFaults.batch_rename_delay` blocks the single engine worker while a
   verified cleanup waits in queue; target modified before queued cleanup
   starts → Failed, source preserved, Trash empty.
9. `missing_or_tampered_preconditions_fail_closed_and_journal_accurate` —
   missing authorization on verified cleanup kind refused; tampered
   authorization/raw path refused; journal contains accurate `Failed`
   receipts (never `Succeeded`); missing recovery authorization refused.
10. `recovery_preview_reports_actual_reversal_direction` — rename proposal
    reports `new → old`; copy proposal reports copied target Trash with
    retained original (no misleading reverse arrow).

Deterministic fault injection used where practical: conflict-dialog
interposition (`drive_conflict_replace_then_modify`), engine
`batch_rename_delay` queue delay, isolated `ZET_FILES_*` dirs, and production
workers/engine. Original audit baseline failure reproduction is preserved in
`docs/evidence/zf05-f1/probes/audit-reproduction.txt` and mapped to the
repaired tests above.

Earlier ZF-05 suites were updated to submit verified batch/recovery requests
and fixtures; existing ZF-04-F3 package/default-handler state and all ZF-00..05
behavior/tests remain.

## 4. Validation and evidence

Final validation (`docs/evidence/zf05-f1/probes/validation.txt`, full test log
`probes/full-workspace-tests.txt`):

- `cargo fmt --all -- --check` — PASS
- `cargo check --offline --workspace --all-targets` — PASS
- `cargo clippy --offline --workspace --all-targets -- -D warnings` — PASS
  (0 errors/warnings; large enum variants boxed structurally, manual
  `Option::map` replaced)
- `cargo test --offline --workspace -- --test-threads=1` — **221 tests pass,
  0 failed**:
  - 126 library unit tests; 7 ZF-00 fixtures; 3 ZF-01 explorer
  - 27 ZF-02 operations; 4 ZF-02 UI
  - 9 ZF-03 features; 4 ZF-03 UI
  - 3 ZF-04-F1 isolation; 4 ZF-04-F2; 3 ZF-04-F3; 6 ZF-04 features; 5 ZF-04 UI
  - **10 ZF-05-F1 preconditions**; 6 ZF-05 features; 4 ZF-05 operations
- `cargo build --release --locked --offline` — PASS; release binary SHA-256
  `2543bc4eb75688f46216697d33f5d23e14e3fc69b64d674e5c4b8b771414665d`
  (29,482,888 bytes). No source/manifest file is newer than the release
  binary.

### 4.1 Live native/rendered probe (final binary)

The owner physical Hyprland session was system-locked at final capture time
(`omarchy-shell lock isLocked=true`, DPMS off), so the exact final binary was
resolved through `tools/probes/zf05_nested_hyprland_probe.sh`: **real Hyprland
0.57.2** nested headlessly in disposable sway with temp-only config and
isolated app dirs, at 1280×720. Recorded **2026-12-23T05:19:48Z** against
binary SHA-256 `2543bc4e…`:

- Places rail wheel direction, bounds clamp, touchpad-style pixel scroll,
  explorer isolation and modal isolation passed; `rail wheel verification OK`.
- Batch Rename preview/apply through the verified engine succeeded.
- Compare verified content and diff view with Commander worked.
- Duplicate Finder distinguished hardlinks; checked duplicate cleanup moved
  only verified duplicate to isolated Trash; captured summary shows the
  corrected conservative reclaimable estimate **3.8 KiB** (retained copy
  excluded).
- Storage treemap/scan, Smart Collections explicit/tag/filter resolution
  worked.
- Advanced Recovery showed actual reversal directions in UI/AT-SPI
  (`reverse renamed_alpha.txt → alpha.txt`, and Trash copied target with
  retained original) and reversed batch/copy actions through the verified
  engine.

Artifacts: `docs/evidence/zf05-f1/captures/` (13 final-binary screenshots),
`probes/` (AT-SPI snapshots, console transcript, results JSON,
`live-probe-console.txt`, `zf05-live-results.json`, `zf05-live-probe.txt`),
`environment.txt`, `preservation.txt`, indexed in
`docs/evidence/zf05-f1/README.md`.

### 4.2 Benchmarks and baseline label correction

`tools/bench/run_benchmarks.py` now derives `baseline_label` from the supplied
baseline summary path instead of hardcoding `ZF-00 baseline`, and records it
in `summary.json`. The previously generated ZF-05 explorer summary and JSON
were corrected from `ZF-00 baseline` to `ZF-04 baseline`.

- **Feature workers** (`benchmarks/features/SUMMARY.md`, final binary,
  isolated 10,156-entry fixture, page cache not dropped, cold/warm ms):
  duplicate discovery 214.7/212.1 (2,561 groups; corrected conservative
  reclaimable estimate 10,218,152 B; hardlinks distinguished), storage
  43.6/39.4, verified compare 366.3/380.4 (5,000 entries content-verified,
  now with typed transfer fingerprints), collections filter 16.3/17.7; all
  four cold+warm queries completed in 1,296.7 ms worker-process wall time.
- **Explorer regression** (`benchmarks/explorer/SUMMARY.md`, final binary,
  10k/100k × list/grid × 3 warm + 1 first-run, host Hyprland on isolated
  empty workspace 2 for 1280×720 geometry then restored workspace 4,
  comparison labeled **ZF-04 baseline**): 100k warm medians list/grid startup
  167.067/157.728 ms (baseline list 161.390), first rows 200.712/186.509 ms
  (baseline 193.716), listing complete 380.913/335.687 ms (baseline 356.191),
  scroll CPU p95 1.440/0.963 ms, idle in-app CPU 0.010%, idle VmRSS
  100.5/100.5 MB, VmHWM 115.1/115.7 MB. Warm startup and 10k first-usable
  gates met; idle RSS remains marginally above the provisional <100 MB goal
  (disclosed as unmet/see-note); cold page-cache startup unverified (requires
  root).

## 5. Residual races and honest limits

- **Final-check/syscall TOCTOU:** POSIX pathname mutations cannot be made
  atomic with the preceding validation without kernel/transactional or
  handle-based primitives beyond this design. Preconditions are revalidated
  immediately before mutation (and after conflict dialogs/queue waits), but a
  concurrent external process that swaps bytes or paths between the last
  check and the mutating syscall remains a residual race. Such operations
  require a fresh approved plan; stale/subsequent reuse fails closed.
- **Fingerprint bounds/non-cryptographic digest:** fingerprints are bounded
  (512 MiB hash budget, 200k entries, depth 256; receipt capture additionally
  declines regular files >128 MiB and stops on budget) and use a deterministic
  128-bit non-cryptographic digest for change detection, not an adversarial
  cryptographic MAC. Duplicate retained-copy checks additionally perform full
  byte equality. Unsupported/special files and over-budget targets fail
  closed; recovery for legacy receipts lacking operation-time content
  fingerprints or for >128 MiB targets is explicitly unavailable.
- **Recovery remains narrow:** journal-bound reversal only for successful
  Rename/Move/BatchRename/Copy with captured fingerprints; not universal
  undo/backup, does not restore Trash contents, and refuses changed/occupied/
  unsupported targets. Compare remains read-only; diffs bounded; binary
  equality only. Duplicate Finder never auto-selects/auto-deletes. Storage has
  no persistent index. Smart Collections metadata stays in app-owned JSON.
- **Evidence environment:** final live probe used nested real Hyprland while
  the owner display was locked; cold page-cache startup not measured; GPU-only
  memory not isolated; physical owner-session acceptance remains for owner/
  independent re-audit.

## 6. Handoff

The repaired candidate is committed and pushed to the existing draft PR #8
(branch `feat/zf05-power-organization`); it remains unmerged. Exact final head
SHA, exact-head CI run URL/status and final evidence copies are recorded in
the vault closure report. No merge, system install, release,
default-handler/keybinding change or ZF-06 work was performed. Candidate stops
here for independent re-audit.
