# ZF-03-F1 Focused Device and Archive Safety Repair — Closure Report

**Status:** implementation + regression verification complete; **stopped at
targeted independent audit handoff**. Not merged, installed system-wide,
released, or self-accepted. The independent ZF-03 audit notes are the baseline
for this focused repair pass.

- Repository: `kryptek2000/zet-files`
- Existing draft pull request: #6 — https://github.com/kryptek2000/zet-files/pull/6
- Branch: `feat/zf03-everyday-replacement`
- Repair baseline: `ac15a78ad8df9a9c4ba70588f22942e425b7eb54`
- Independent audit report:
  `/home/bandit/Documents/Obsidian-Vault/OpenCode Chats/ZF-03-INDEPENDENT-AUDIT.md`
- Implementation/regression commit:
  `3bb34f2632d67bf2f557a79bc6f2b3c4dbf5af08`
  ("Repair device-operation serialization and bound ZIP central directory")
- Final closure/docs commit / exact candidate head: follow-up commit containing
  this report; exact final head SHA and exact-head CI run URLs are recorded in
  the vault copy at
  `/home/bandit/Documents/Obsidian-Vault/OpenCode Chats/ZF-03-F1-CLOSURE.md`.
- Candidate release binary SHA-256:
  `3131f31fc208325986a562c8235d0a592d7cfbb185a9e89ea7cfad53a73359b2`
  (`cargo build --release --locked --offline` from `3bb34f2`; the closure
  follow-up is docs-only and CI rebuilds `--release --locked`).

## 1. Confirmed audit defects

1. **Device/operation serialization race (nonblocking safety hardening).**
   `can_eject_device` checked only `state.ops.active` and pending conflicts,
   while `ops.active` was populated only on the first `JobUpdate` worker event.
   A successfully queued operation was therefore invisible to the unmount/eject
   guard until the worker updated the UI. Conversely, a pending unmount/eject
   did not block new operation submissions, so a device action in flight could
   overlap a newly submitted operation.
2. **Unbounded ZIP central-directory allocation.** `parse_zip_raw` validated the
   EOCD `cd_size` only against the archive length and then allocated
   `vec![0u8; cd_size]` in one block. A crafted ZIP declaring a multi-GiB
   central directory could cause a large allocation/OOM before entry parsing.
   Oversized or malformed central directories must be rejected safely before
   allocation, extraction or mutation.
3. **Closure documentation inaccuracies.** The session-path validation statement
   claimed absolute locations without `..` components were required, while the
   decoder actually accepts non-empty absolute paths without NUL bytes (plus the
   synthetic Trash marker) and does not reject/normalize `..`. Benchmark prose
   also needed to reflect the actual ZF-03 table/raw figures instead of stale
   ZF-01/ZF-02 figures.

## 2. Repairs implemented

### 2.1 Bidirectional, synchronous operation/device serialization

- `OpsUiState` now tracks a `submitted: HashSet<u64>` of job ids accepted by the
  engine and not yet finished, including jobs still queued before their first
  `JobUpdate`. Helpers `register_submitted`, `finish_job` (removes from both
  `active` and `submitted`) and `has_pending_jobs` centralize the invariant.
- `AppState::submit_operation(engine, request)` is now the single submission
  path used by the application:
  - rejects synchronously, before calling the engine, when
    `device_action_blocks_operation_submission(state)` is true (pending
    unmount/eject);
  - calls `OperationEngine::submit` and only after `Ok(job_id)` registers the
    id synchronously via `register_submitted`;
  - on engine rejection (e.g. full queue/disconnected worker) returns the error
    without registering anything or mutating state;
  - `submit_op` and the Trash restore loop both route through this method;
    no direct `self.ops.submit` call remains in the app.
- `DevicesUiState` now records both the pending request id and action kind
  (`action_pending` + `action_pending_kind`). `begin_action` reserves the
  single device-action slot synchronously (rejecting overlapping device
  requests), `finish_action` clears it only for the matching request id, and
  `action_in_flight` / `unmount_or_eject_pending` expose fail-closed guards.
- `request_device_action` now:
  - rejects newly requested device actions while any device action is in flight;
  - rejects unmount/eject via `can_eject_device`, which checks queued/submitted
    jobs, active jobs, pending conflicts and pending device actions;
  - reserves the action slot before dispatch and clears it through
    `finish_action(id)` if `DeviceClient::action` rejects (worker busy/
    unavailable), so a submission failure never leaves the state stuck;
  - processes `DeviceEvent::ActionResult` through the same matching-id
    `finish_action` cleanup for both success and failure, ignores stale results
    for older ids without disturbing the current pending action, and refreshes
    devices afterward.
- Operation `JobFinished` now calls `OpsUiState::finish_job(receipt.job_id)`,
  clearing synchronous tracking for succeeded, failed and cancelled jobs alike.
  Rejected submissions never register a job, and pending unmount/eject actions
  block new filesystem operations until their matching completion/failure
  result clears the slot.

### 2.2 Explicit ZIP central-directory memory limit

- Added public `MAX_ZIP_CENTRAL_DIRECTORY_SIZE = 16 MiB` in
  `src/ops/archive.rs`.
- `parse_zip_raw` rejects an EOCD-declared central directory larger than this
  cap **before** seeking, reading or allocating the central-directory buffer,
  with an explicit error naming the declared size and limit.
- Before allocation it also validates that `cd_size` is at least `46 × entries`
  (preventing undersized/truncated directory declarations), computes the central
  directory end with checked arithmetic and requires it to end no later than
  the EOCD file offset (not merely the file length). Existing checks for
  multi-disk/ZIP64, >4096 entries, entry bounds/signatures/record lengths and
  truncation remain in force.
- Rejection happens during archive listing/planning, so no extraction staging,
  destination mutation or journal mutation occurs. Supported-format and
  archive-limit documentation (`README.md`,
  `docs/ZF-03-DESKTOP-INTEGRATION.md`) now records the 16 MiB central-directory
  cap.

### 2.3 Deterministic regression tests

- `tests/zf03_features.rs::device_actions_and_operation_submissions_are_serialized_synchronously`
  uses a real `OperationEngine` and `AppState` with disposable fixtures to
  verify:
  - an accepted operation is visible to `can_eject_device` immediately, before
    any worker `JobUpdate` or event processing;
  - a pending unmount blocks a new operation synchronously, returning an error
    without registering a job or creating/mutating the destination;
  - a pending eject blocks submissions equivalently;
  - overlapping device actions are rejected; stale result ids do not clear the
    active pending slot; matching completion/failure cleanup restores
    `can_eject_device` and submission availability;
  - a submitted job that finishes `Failed` cleans synchronous tracking and
    unblocks ejection.
- `src/ops/archive.rs::zip_oversized_and_malformed_central_directory_are_rejected_before_allocation`
  verifies with a sparse file that a declared central directory one byte over
  the cap is rejected with the memory-limit error before allocation, plus
  malformed central-directory bounds (overlapping EOCD) and truncated
  directory-size rejection.
- `tests/zf03_features.rs::oversized_zip_central_directory_is_rejected_without_extraction_or_mutation`
  drives the real engine `ExtractArchive` request against an oversized sparse
  ZIP: receipt is `Failed` with the central-directory memory-limit message,
  destination remains empty and the archive remains intact.

### 2.4 Closure documentation corrections

- `docs/ZF-03-CLOSURE.md` §1.1 now accurately states the decoder accepts the
  synthetic Trash marker or non-empty absolute paths without NUL bytes and does
  not reject/normalize `..` (app-owned config, low risk).
- `docs/ZF-03-CLOSURE.md` §4 now states the actual ZF-03 warm medians:
  10k first rows **205.2 ms grid / 211.0 ms list** (above the provisional
  <200 ms target), 100k first rows **198.6 / 204.7 ms** (~11% above ZF-02's
  recorded 178.8/184.9 ms), warm startup **170.5–184.9 ms** at 10k and
  **171.6–179.9 ms** at 100k (~14–17% above ZF-02's recorded ~143–151 ms), and
  explicitly supersedes stale ZF-01/ZF-02 prose figures; scroll/rebuild remain
  within accepted dispositions and the warm-start/first-row target gap remains
  an owner disposition gate.

## 3. Validation and preserved behavior

Implemented on top of repair baseline `ac15a78` without UI changes,
architectural rewrite, general performance optimization or ZF-04 work. Existing
functionality and accepted performance dispositions remain preserved; existing
ZF-03 captures/probes/benchmarks remain the baseline evidence for unchanged UI
and performance (noted in `docs/evidence/zf03/README.md`).

On implementation/regression tree `3bb34f2`:

```bash
cargo fmt --all -- --check                            # pass
cargo check --workspace --all-targets                 # pass
cargo clippy --workspace --all-targets -- -D warnings # pass (no issues)
cargo test --workspace                                # pass: 161 tests
cargo build --release --locked --offline              # pass
```

Test breakdown (**161 total**): 107 library/unit tests (including the new ZIP
central-directory regression), 7 ZF-00, 3 ZF-01, 27 ZF-02 operations, 4 ZF-02
UI, 9 ZF-03 feature integration tests (including the two new device/archive
repairs), and 4 ZF-03 UI/a11y fixtures. Release binary SHA-256:
`3131f31fc208325986a562c8235d0a592d7cfbb185a9e89ea7cfad53a73359b2`.
No default handler, owner config, Trash, Omarchy/Hyprland configuration or
packaging recipe was changed; system-wide install/release remain unperformed.

Exact-head CI on the final closure commit is verified by
`.github/workflows/ci.yml` (fmt, check, clippy with `-D warnings`, tests,
`--release --locked`, headless theme fallback smoke); exact final head SHA and
run URLs are recorded in the vault closure copy.

## 4. Scope and handoff

Other nonblocking audit notes were intentionally left out of this focused repair
scope (for example `Hidden=true` desktop entries, `.Trash` parent ownership,
PKGBUILD distribution checksum pinning, capture per-file hashes, archive
per-entry re-read cost, path-based TOCTOU and general performance work).
Physical removable-device mount/unmount/eject was not exercised on owner
hardware; device behavior remains covered by classification/state tests,
injected runner tests and fail-closed guards, and ZIP central directories above
16 MiB are rejected by design.

This candidate is ready for **targeted independent audit** of the two repairs
and documentation corrections. No merge, system installation, default-manager
change, release or ZF-04 start was performed.
