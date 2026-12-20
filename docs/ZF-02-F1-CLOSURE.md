# ZF-02-F1 Targeted Filesystem Safety Repair — Closure Report

**Status:** implementation + regression verification complete; **stopped at
independent audit handoff**. Not merged, installed system-wide, released, or
self-accepted. The prior independent audit verdict (REQUEST CHANGES) and its
single data-loss blocker are the baseline for this repair pass.

- Repository: `kryptek2000/zet-files`
- Existing draft PR: #5 — https://github.com/kryptek2000/zet-files/pull/5
- Branch: `feat/zf02-safe-file-operations`
- Repair baseline: `7d3b898e1265451606a8846d02917caee5784cc8`
- Independent audit report: `/home/bandit/Documents/Obsidian-Vault/OpenCode Chats/ZF-02-INDEPENDENT-AUDIT.md`
- Implementation/regression commit:
  `7788ce4ae3a22dde79ba6272d5540f5b103f6129`
  ("Repair sparse cancellation and targeted filesystem safety gaps")
- Final closure/docs commit: the follow-up commit containing this report;
  exact final head SHA and exact-head CI run URLs are recorded in the vault
  copy at `/home/bandit/Documents/Obsidian-Vault/OpenCode Chats/ZF-02-F1-CLOSURE.md`.
- Candidate release binary SHA-256:
  `bfb8a595726b1ffa6e073e252b55ef10857f9c9b29569b711d5c2e158448532a`
  (`cargo build --release --locked` from `7788ce4`; this closure follow-up is
  docs-only.)

## 1. Confirmed root cause (audit blocker)

The auditor reproduced silent corruption and data loss when cancelling a
sparse-file copy/move:

1. `copy_sparse` in `src/ops/fsops.rs` returned `bool`, where `true` meant
   "sparse copy succeeded". Its early cancellation checks returned `true`
   (`if cancel() { return true; }`).
2. `copy_regular_to_file` treated `copy_sparse(...) == true` as success and
   skipped the buffered-copy/error path. A cancellation was therefore treated
   as a completed sparse copy.
3. The short-copy validation at the end of `copy_regular_to_file` was guarded
   by `written_total != expected.size && !sparse`, so the sparse path never
   validated completeness; the destination had the right length via
   `ftruncate` but missing data regions were holes/zeros.
4. `cross_fs_transfer` called `publish_temp` without a post-staging
   cancellation check. For a cross-filesystem move it then ran `sync_tree` and
   `verify_and_remove_source_nodes`, publishing the corrupt destination as
   `Succeeded` and deleting the complete source.

The existing test suite cancelled only a dense file (buffered path) and copied
a sparse file only to completion, so it missed the sparse-cancellation path.

## 2. Repaired behavior

All changes are targeted repairs inside the existing `src/ops/` engine, journal,
Trash and accessibility modules; no new architecture or runtime dependency was
introduced.

### 2.1 Sparse-copy cancellation and honest commit semantics

- `copy_sparse` now returns `Result<SparseCopyOutcome, String>` with explicit
  `Copied`, `Unsupported`, and `Cancelled` outcomes. Cancellation is never
  `Copied` and never falls through to the buffered fallback.
- Only genuinely unsupported `SEEK_DATA`/`SEEK_HOLE` operations return
  `Unsupported`; the destination is truncated, cancellation is rechecked, and
  the buffered copy restarts from offset 0. Injected ENOSPC, I/O errors,
  unexpected EOF, and other failures return `Err` instead of silently
  retrying/falling back.
- Sparse writes loop until all bytes are written, recheck cancellation before
  each write/chunk, and preserve progress accounting for holes and data.
- Cancellation is checked after staging and immediately before destination
  publication, and again after destination durability sync and immediately
  before cross-filesystem source removal (including cross-filesystem Trash).
- Defined commit/cancellation semantics:
  - **Before publication:** remove only the owned staging artifact, preserve
    the source, and report `Cancelled` (with target/source untouched).
  - **After publication for a copy** (publication is the copy commit point):
    retain the complete destination and report the actual success outcome with
    an explicit note that cancellation arrived after complete publication.
  - **After publication but before source removal for move/restore/trash:**
    retain the complete published destination (and Trash metadata) **and**
    preserve the source, reporting `Cancelled` with explicit notes. This is
    never reported as a successful move or as an incomplete transfer.
  - **Once source removal has started:** the removal sequence is completed (or
    fails honestly); a late cancellation observed afterward adds a note that
    the operation had already committed. No partial-removal state is claimed
    as success.
- Regression fixtures use the auditor's 192 MiB sparse shape (64 MiB leading
  hole, 96 MiB `0xA5` data, 32 MiB trailing hole), verify sparse content
  block-by-block, and cancel deterministically after observed progress:
  `sparse_copy_cancel_is_not_success_and_preserves_source` and
  `sparse_cross_filesystem_move_cancel_preserves_source_and_never_deletes_it`.
  Post-publication semantics are covered by
  `post_publish_cancel_preserves_source_and_reports_completed_destination` and
  `late_cancel_after_copy_publication_keeps_complete_destination`.

### 2.2 Failed Replace rollback retains ambiguous artifacts

- `publish_temp` now returns a structured `PublishFailure` with a
  `retain_temp` flag. If the post-exchange verification detects an external
  change and the exchange-back rollback fails, the error reports both the
  target and retained staging path and marks the failure as retained; callers
  no longer delete that staging artifact.
- `rename_with_conflict` applies the same exchange-back failure handling and
  reports both the target and original source path as ambiguous retained
  artifacts instead of deleting anything.
- Create/copy/move/restore/trash publish-error paths skip `remove_any` when
  retention is required and surface a `Failed` receipt with manual-review
  notes.
- Covered by `failed_replace_rollback_retains_ambiguous_artifacts_and_reports_paths`
  and `failed_rename_replace_rollback_retains_ambiguous_artifacts`.

### 2.3 Self-copy onto the same file identity rejected

- Planning rejects Copy/Move when the destination's `lstat` is the same
  device/inode/type as the source (same path, hardlink alias, or bind-mounted
  same object), before any conflict prompt or mutation.
- Execution repeats the same identity check immediately before planning the
  conflict/publication. Existing directory self-copy/descendant rejection is
  preserved.
- Covered by `self_copy_onto_same_file_identity_is_rejected`.

### 2.4 Source removal hardened against external substitution

- `verify_and_remove_source_nodes` still pre-verifies all snapshots before
  deleting anything, then **re-stats every node immediately before each
  unlink/rmdir**.
- Regular files/symlinks must match identity and unchanged metadata; hardlink
  siblings removed by this operation are tracked so our own `nlink`/`ctime`
  changes are expected while unexpected links/changes are rejected; directories
  must still be the same directory object and `remove_dir` refuses unexpected
  leftover entries. A substituted or modified object is retained and reported.
- Covered by `source_removal_rechecks_each_node_and_refuses_substituted_objects`
  (using the documented test seam to substitute a node after pre-verification)
  and the existing cross-filesystem hardlink move fixture.

### 2.5 Trash directory ownership, permissions and ancestor safety

- `trash.rs` now validates Trash paths fail-closed:
  - absolute paths with no `..` components;
  - every existing ancestor must be a real directory, not a symlink;
  - Trash root and `files/`/`info/` must be real directories owned by the
    current effective UID with exactly owner-only `0700` permissions;
  - new directories are created component-by-component without following
    symlinks (`create_dirs_nofollow` plus `DirBuilder::mode(0700)`), never
    chmodding an existing foreign/insecure directory.
- Topdir `.Trash/$uid` candidates require a real sticky `.Trash` directory and
  secure owned `0700` user child; `.Trash-$uid` is created/validated the same
  way; invalid candidates fall back to the validated home Trash. `list_trash`
  validates roots, skips unsafe mount candidates, and fails closed with a
  clear error when the diagnostic override is unsafe. Restore validates the
  Trash root before touching anything.
- Covered by `trash_directories_are_validated_for_ownership_permissions_and_symlink_ancestors`,
  `trash_operation_fails_closed_for_unsafe_layout_without_touching_source`,
  and unit test `private_trash_directory_rejects_foreign_owner`.

### 2.6 Revision-aware accessibility actions for menus and breadcrumbs

- Context-menu item accessibility node IDs now encode a hash token over the
  menu's monotonic revision, directory generation, and content revision plus
  the item index. `ContextMenuState` carries the per-open revision;
  `resolve_menu_action` rejects stale menu opens and stale content revisions.
- Breadcrumb accessibility node IDs now encode a hash token over the
  navigation generation, crumb set length, and raw crumb-path set plus the
  index. `resolve_crumb_action` validates against the current state/layout and
  rejects stale nodes after navigation or crumb-set/layout changes.
- The app accessibility click handler only navigates/invokes through the
  resolvers; stale actions are ignored and mark the frame dirty.
- Covered by
  `context_menu_nodes_expose_actions_and_validate_current_menu` and
  `stale_breadcrumb_actions_are_rejected_by_revision_and_layout`.

### 2.7 Durable journal intent before mutation and exposed persistence failures

- New `create_temp_{file,dir,symlink}_with_prepare` helpers and staged-copy
  callbacks persist the `ItemIntent` record (including the planned staging
  path) before the staging artifact is created for Create, Copy/Move, Restore,
  and cross-filesystem Trash. Rename, same-filesystem moves, same-filesystem
  Trash and same-filesystem Restore persist intent before their atomic
  mutation or Trash metadata write.
- `journal_intent` now returns `Result` and every caller aborts before mutation
  on failure; staging creation is not attempted when intent persistence fails.
- `ItemResult` append failures are added to both the item notes and receipt
  notes; `JobFinished` persistence failures are added to the returned receipt's
  notes as well as internal notes. Journal-open/job-lock/JobStarted failures
  still abort before mutation and report the reason.
- Covered by `journal_intent_persistence_failure_aborts_before_mutation` and
  `item_result_and_final_receipt_persistence_failures_are_exposed` using
  deterministic journal-call fault injection.

### 2.8 Concurrent application instances and journal integrity

- Job IDs now seed from high-resolution time mixed with PID and a per-process
  engine sequence, so simultaneously spawned instances do not collide.
- Journal appends acquire an exclusive advisory `flock` on the journal, write
  one complete JSONL buffer (with rollback on failed/short write), and
  `sync_data`; readers use a shared lock. A truncated crash line is repaired
  with a newline under the lock before recovery appends.
- Each active job holds a per-job advisory lock file in the state directory
  (`.ops-job-locks/<job_id>.lock`) from before the job starts until after its
  final receipt attempt. Recovery holds the journal lock while snapshotting,
  then probes each unfinished job's lock: a live lock is skipped (an active
  instance's job is never falsely recovered as `Interrupted`); an unlocked
  stale lock is claimed, its receipt persisted, and the stale file removed
  after recovery. All other ambiguous recovery artifacts remain untouched.
- Covered by journal unit tests
  `active_job_lock_prevents_false_recovery_until_released`,
  `stale_unlocked_job_lock_is_recovered_and_removed`, and
  `concurrent_journal_appends_remain_whole_lines`, plus integration
  `concurrent_engine_instances_have_unique_ids_and_do_not_false_recover_active_jobs`.

### 2.9 Fail-closed atomic no-overwrite publication

- `rename_noreplace` no longer falls back to a racy check-then-`fs::rename` on
  `ENOSYS`. Unsupported kernels/filesystems (`ENOSYS`/`ENOTSUP`/`EOPNOTSUPP`)
  return an explicit `Unsupported` error and leave source and destination
  untouched; exchange publication already fails closed.
- Covered by `ops::fsops::tests::rename_noreplace_fails_closed_when_atomic_rename_unavailable`.

### 2.10 Hygiene

- Removed the tautological `!existing_stat.same_object(&existing_stat)` check in
  `plan_conflict`; real destination revalidation before atomic replacement
  remains in `publish_temp`/`rename_with_conflict`.

## 3. Verification and regression evidence

Executed on implementation commit `7788ce4` (before the docs-only closure
follow-up) with disposable temporary fixtures and isolated
`ZET_FILES_STATE_DIR` / `ZET_FILES_TRASH_DIR` settings:

| Command | Result |
|---|---|
| `cargo fmt --all -- --check` | clean |
| `cargo check --workspace --all-targets` | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | clean, no issues |
| `cargo test --workspace` | **124 passed, 0 failed**: 83 lib/unit + 7 ZF-00 + 3 ZF-01 + 27 ZF-02 ops + 4 ZF-02 UI |
| `cargo build --release --locked` | succeeded |
| `sha256sum target/release/zet-files` | `bfb8a595726b1ffa6e073e252b55ef10857f9c9b29569b711d5c2e158448532a` |

New/expanded regression tests:

- Sparse cancellation fixtures and byte validation:
  `sparse_copy_cancel_is_not_success_and_preserves_source`,
  `sparse_cross_filesystem_move_cancel_preserves_source_and_never_deletes_it`,
  `post_publish_cancel_preserves_source_and_reports_completed_destination`,
  `late_cancel_after_copy_publication_keeps_complete_destination`.
- Failed Replace rollback retention:
  `failed_replace_rollback_retains_ambiguous_artifacts_and_reports_paths`,
  `failed_rename_replace_rollback_retains_ambiguous_artifacts`.
- Self-copy identity rejection:
  `self_copy_onto_same_file_identity_is_rejected`.
- Source-removal substitution guard and hardlink move:
  `source_removal_rechecks_each_node_and_refuses_substituted_objects`;
  cross-filesystem hardlink assertions in
  `move_same_filesystem_and_cross_filesystem_preserve_tree`.
- Trash directory safety:
  `trash_directories_are_validated_for_ownership_permissions_and_symlink_ancestors`,
  `trash_operation_fails_closed_for_unsafe_layout_without_touching_source`,
  `ops::trash::tests::private_trash_directory_rejects_foreign_owner`.
- Stale a11y actions:
  `context_menu_nodes_expose_actions_and_validate_current_menu`,
  `stale_breadcrumb_actions_are_rejected_by_revision_and_layout`.
- Journal intent/persistence failures:
  `journal_intent_persistence_failure_aborts_before_mutation`,
  `item_result_and_final_receipt_persistence_failures_are_exposed`.
- Concurrent journal instances:
  `concurrent_engine_instances_have_unique_ids_and_do_not_false_recover_active_jobs`,
  `ops::journal::tests::active_job_lock_prevents_false_recovery_until_released`,
  `ops::journal::tests::stale_unlocked_job_lock_is_recovered_and_removed`,
  `ops::journal::tests::concurrent_journal_appends_remain_whole_lines`.
- Fail-closed atomic publication:
  `ops::fsops::tests::rename_noreplace_fails_closed_when_atomic_rename_unavailable`.

Exact-head CI was run on the final closure commit (see the vault closure copy
for the exact final head SHA and CI run URLs); PR #5 remains draft.

## 4. Scope and preserved behavior

- Only `src/ops/{engine,fsops,journal,trash}.rs`, `src/platform/a11y.rs`,
  `src/state.rs`, `src/app.rs`, `src/ui.rs` (menu revision test literal), and
  the affected tests changed. ZF-00/ZF-01 explorer functionality, the ZF-02
  UI/dialogs/Operations center/Trash view, native rendering, and Signature
  Edition visuals were not redesigned. No new dependencies or architecture
  were added.
- No ZF-03 features were started. No Omarchy/Hyprland configuration, owner
  files, owner preferences/state/Trash, default file-manager setting, merge,
  installation, or release was touched.

## 5. Remaining limitations / deferred items (honest)

- Residual path-based TOCTOU: final components use `lstat`/`O_NOFOLLOW` and are
  revalidated immediately before publication/removal, but ancestors and the
  tiny gap between re-stat and `rename`/`unlink`/`open` are not yet anchored
  with directory file descriptors/`openat2`. This was a nonblocking future
  hardening item in the audit; no claim of full race elimination is made.
- Physical disk exhaustion was not induced; ENOSPC behavior remains verified by
  deterministic injected write failure (including sparse behavior returning an
  error rather than falling back). Cold page-cache copy/benchmark behavior
  remains unverified; the ZF-02 performance evidence from the prior candidate
  was not re-benchmarked for this targeted safety repair, and no new
  performance claim is made.
- Journal retention/compaction policy remains deferred. Recovery still reads
  the full journal and scans unfinished job state; the per-job lock directory
  leaves an empty `.ops-job-locks/` directory, and stale lock files from
  crashed jobs are removed only when that job is recovered.
- Deferred audit niceties not required by this repair pass: same-filesystem
  Trash directory fsync errors remain ignored best-effort rather than surfaced;
  sparse fallback does not add a receipt note; ACL/SELinux/immutable attributes,
  removable/network filesystems, X11/other compositors, and elevated actions
  remain unverified/out of scope as previously documented.
- ZF-02's established boundaries remain: no permanent delete/Empty Trash, no
  undo/recovery overclaim, journal is receipts not backup, no elevated GUI, no
  external cross-app move advertising, and `winit` remains pinned per ADR 0001.

## 6. Handoff

ZF-02-F1 is ready for **independent audit** at the final closure commit. No
merge, system installation, default-handler change, release, or ZF-03 work was
performed. The auditor should re-run the mandatory sparse-cancel reproduction
and the full checks on the exact final head, and verify the regression tests
and safety repairs against `src/ops/`.
