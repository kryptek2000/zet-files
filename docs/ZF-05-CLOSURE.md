# ZF-05 Power Organization — Closure Report

**Status:** implementation + regression/benchmark/rendered/evidence candidate
complete; **stopped at independent audit handoff**. Not merged, installed
system-wide, released, default-handler switched, or self-audited. Owner
physical-session live acceptance and independent audit remain separate gates.

- Repository: `kryptek2000/zet-files`
- Branch: `feat/zf05-power-organization`
- Approved baseline: `0254ed05fdaf970679cfc3fca3e6244b07b84f05`
  (accepted ZF-04-F3 main; installed ZF-04-F3 package preserved)
- Repository rule authorization commit:
  `3d7a69c` ("Authorize ZF-05 Power Organization milestone in repository rules")
- Implementation/tooling commit:
  `f46718fbb5b73913d1e8e2baa41914a99b537d2e`
  ("Implement ZF-05 Power Organization workspaces, workers and rail scroll repair")
- Evidence/closure/tooling follow-up commit: the commit adding this report and
  `docs/evidence/zf05/`; exact final head SHA and exact-head CI run URL/status
  are recorded in the vault closure copy at
  `/home/bandit/Documents/Obsidian-Vault/OpenCode Chats/ZF-05-CLOSURE.md`
- Draft pull request: #8 — https://github.com/kryptek2000/zet-files/pull/8
  (targets `main`; remains DRAFT/OPEN; not merged)
- Candidate release binary SHA-256:
  `238c6f1a3dfd33a3c164faa9d3231457805cf4d812a97792a3f075d65e920a40`
  (29,230,128 bytes; `cargo build --release --locked --offline` from the
  implementation tree `f46718f`; final follow-up changes docs/evidence/probes
  only and CI rebuilds `--release --locked`)
- Vault closure report:
  `/home/bandit/Documents/Obsidian-Vault/OpenCode Chats/ZF-05-CLOSURE.md`
- Vault visual evidence:
  `/home/bandit/Documents/Obsidian-Vault/OpenCode Chats/ZF-05-EVIDENCE/`
- Preserved installed system package: `/usr/bin/zet-files` remains ZF-04-F3
  `zet-files 0.1.0-1`, SHA-256
  `80c22af42b5a8c64b453ed8104f7923502564d8334e243debb02fd450f81ccc1`;
  default directory handler remains `inode/directory=folio.desktop`.
- Isolation: every test, capture, probe and benchmark used disposable `/tmp`
  fixtures and isolated `ZET_FILES_CONFIG_DIR`, `ZET_FILES_STATE_DIR`,
  `ZET_FILES_TRASH_DIR`, `ZET_FILES_CACHE_DIR`; owner files, Trash, cache,
  journal, preferences and Omarchy/Hyprland configuration were not modified.

## 1. Architecture and implementation

ZF-00 through ZF-04 behavior, the native winit + wgpu + cosmic-text + AccessKit
architecture, raw-byte path identity, Signature Edition visual language and the
authoritative `src/ops/` mutation engine are preserved. No independent
filesystem mutation path was added. No background whole-disk index, AI,
remote/SFTP/Git/ZF-06 feature, permanent deletion/Empty Trash, elevated helper
or universal undo was added.

### 1.1 Unified Power Organization workspace

`src/power.rs` defines the ZF-05 UI state models, input/field editing and
stale-event-validated event application; `src/ui.rs` renders one cohesive
modal Power Organization workspace with six tabs (Batch Rename, Compare,
Duplicates, Storage, Collections, Recovery), responsive from 560×600 upward,
with hit-tested controls/fields/rows/treemap tiles. Command Palette adds
contextual Organize commands; `Tab`/`Shift+Tab` cycle tabs, arrows navigate
rows, Enter activates the selected action, Esc closes. AccessKit exposes the
workspace dialog, tabs, controls, fields, rows, storage tiles and Smart
Collections rail entries. `src/app.rs` owns bounded coalesced-wake clients,
request-id generation, cancellation on close, and isolated state/collections
reconciliation.

### 1.2 ZET Batch Rename

- `src/batch_rename.rs` is a byte-safe planner using raw bytes/`regex::bytes`:
  find/replace (literal or optional regex), prefix/suffix, sequential numbering
  (start/padding/before/after extension), filename case conversion, extension
  transform, live dry-run preview and per-item Ready/Unchanged/InvalidName/
  Collision/TargetExists classification. Non-UTF-8 names stay byte-exact.
- `OperationKind::BatchRename` and `OperationRequest::batch_rename` in
  `src/ops/` execute explicit plans only with no silent overwrites. Connected
  source/target chain/cycle components are executed through two-phase sibling
  temp staging and atomic rollback per component; pending conflicts use the
  normal Ask policy (`Skip`/`Keep Both` etc.), partial results are honest, and
  receipts capture per-target `RecoveryFingerprint` plus journal fields.
- Worker: bounded `BatchRenameClient` command/result queues, coalesced wake,
  cancellation and request-id/generation validation; cancellation during
  staged chains rolls back to original paths.

### 1.3 ZET Compare

- `src/compare.rs` implements read-only side-by-side directory comparison with
  identical/changed/left-only/right-only/unknown classification using
  metadata and optional content verification, bounded text diffs, binary
  equality without fake text diffs, honest partial/cancelled/unknown status,
  symlink/non-regular handling and bounded traversal.
- `CompareClient` streams progress/batches/finished with request-id validation
  and cancellation. UI integrates with Commander left/right panes and offers
  explicit Copy L→R / Move L→R / Copy R→L / Move R→L actions that construct
  ordinary engine copy/move requests (normal conflict/revalidation/journal
  path); compare itself never mutates.

### 1.4 Duplicate Finder

- `src/duplicates.rs` scans only explicit roots, skips symlinks, groups by size
  then hashes and byte-verifies content equality; distinguishes hardlinked
  paths from independent copies and computes a conservative reclaimable
  estimate without auto-selecting files.
- Cleanup revalidates original device/inode/type/size/hash/content equality and
  that an equal sibling still remains; only explicitly checked verified copies
  are submitted to Trash through the engine. No auto-delete or permanent
  deletion path exists. Bounded `DuplicateClient` supports cancel/stale
  rejection and verify events.

### 1.5 Storage Intelligence

- `src/storage.rs` performs a bounded cancellable scoped scan (no persistent or
  background index), never follows symlinks, respects filesystem boundaries
  when enabled, counts hardlinked inodes once for unique logical/allocated
  totals while reporting apparent/vs logical/vs allocated sizes, reports sparse
  savings, file types and honest partial errors.
- UI renders a hierarchical treemap with bounded visible tiles, drill-down/Up
  and Reveal in Explorer, largest files/folders and file-type breakdown.
  `StorageClient` is bounded with coalesced wake/cancel/request-id checks.

### 1.6 Smart Collections

- `src/collections.rs` defines app-owned schema-v1 `collections.json` with
  raw-byte hex paths, collections (explicit paths or reusable filters), custom
  tags and saved searches, atomic save, malformed/schema-version backup
  preservation and path-reference reconciliation after engine receipts (rename,
  move, batch rename, trash). User files never receive metadata writes.
- `CollectionClient` resolves explicit paths/tag paths/filter roots in bounded
  cancellable batches with stale request rejection and honest missing-target/
  partial status. Places rail shows `Smart Collections…`, collections, tags and
  saved searches with accessible buttons; missing targets are shown honestly
  rather than silently dropped.

### 1.7 Advanced Recovery

- `src/recovery.rs` plans narrow journal-backed reversal only for successful
  Rename, Move, BatchRename and Copy receipts, requiring captured target
  fingerprints; it verifies target identity/content and destination conditions
  (original path free/parent folder, copy source still content-equal, directory
  tree equality) and refuses changed/occupied/unsupported/predates-receipt
  cases honestly. Directory copy equality is bounded/no-follow.
- Proposals are explicit; execution goes through the authoritative engine
  (reverse rename/move/batch or Trash verified copied targets with normal
  conflict handling). Recovery is not universal undo and preserves the separate
  Trash restore flow; ambiguous artifacts are never auto-deleted. Bounded
  `RecoveryClient` validates request ids and cancellation.

### 1.8 Places rail wheel repair

- `src/state.rs` adds `WheelTarget`/`wheel_target` priority (modal isolation →
  Lens → Rail → Explorer), shared `wheel_scroll_units` normalization and
  `rail_wheel_scroll` using `RAIL_WHEEL_STEP=38.0` with clamping to
  `0..=rail_max_scroll`.
- `src/app.rs` routes wheel input over the docked rail with the same sign and
  touchpad/pixel accumulation as the explorer/Lens and consumes it there so
  the explorer beneath never scrolls. Direction is now correct (wheel down /
  negative winit dy advances rail content forward/down to later rows; wheel up
  reverses toward top), bounds clamp, and modals/palette/Navigator/dialogs
  isolate input. `tools/zf-pointer` adds `scroll-pixel <down|up> <value>
  [count]` using `AxisSource::Finger` continuous deltas for touchpad verification.

### 1.9 Accessibility, tests and safety boundaries

- `src/platform/a11y.rs` exposes Power workspace panel/tabs/controls/fields/
  rows/treemap tiles and rail collection/tag/saved-search entries.
- Tests cover stale request ids/events (planner, Compare, Duplicates, Storage,
  Collections, Recovery), rename collisions/chains/cycles/non-UTF-8/permissions/
  partial/cancel rollback, symlinks/hardlinks/sparse files, permission failures,
  partial/cancel/interrupted journal recovery, duplicate verification and safe
  cleanup refusal, collection persistence/malformed backups/missing targets/
  reconciliation, wheel routing/normalization/direction/bounds/modal isolation,
  large-directory worker+virtualized rendering responsiveness, all six
  workspaces wide/narrow layout/hit-testing and AT-SPI/rail integration.
- Hard safety rules remain: never overwrite silently; `ConflictPolicy::Ask`
  default; source identity/unchanged revalidation; no symlink following;
  special files rejected; hidden sibling staging with crash-ambiguous artifact
  preservation; cross-filesystem move publish/fsync then remove; no
  self-copy/descendant move; freedesktop Trash only; no elevated GUI actions.

## 2. Required validation

Run on the final source tree:

- `cargo fmt --all -- --check` — pass
- `cargo check --workspace --all-targets` — pass
- `cargo clippy --workspace --all-targets -- -D warnings` — pass
- `cargo test --workspace` — **211 tests pass**:
  - 126 library unit tests
  - 7 ZF-00 fixtures, 3 ZF-01 explorer
  - 27 ZF-02 operations, 4 ZF-02 UI
  - 9 ZF-03 features, 4 ZF-03 UI
  - 3 ZF-04-F1 isolation, 4 ZF-04-F2, 3 ZF-04-F3
  - 6 ZF-04 features, 5 ZF-04 UI
  - 6 ZF-05 features, 4 ZF-05 operations
- `cargo build --release --locked --offline` — pass; binary SHA-256
  `238c6f1a3dfd33a3c164faa9d3231457805cf4d812a97792a3f075d65e920a40`.
- Exact-final-head CI on the pushed closure/evidence commit is recorded in the
  vault closure copy once complete.

## 3. Live native / rendered evidence

### 3.1 Exact final binary live probe

Reproduce (owner-session probe when unlocked):

```bash
python3 tools/probes/zf05_live_probe.py \
  --binary target/release/zet-files --out docs/evidence/zf05
```

Final evidence was recorded at **2026-12-23T00:16:34Z** against release binary
SHA-256 `238c6f1a…`. At that time the owner's physical Hyprland display session
was system-locked (`omarchy-shell lock isLocked=true`, engaged
2026-12-22T23:51:37Z; DPMS off; `activewindow` none), so pixel focus, input and
locked-frame capture on the physical session were not possible without
bypassing the owner's screen lock, which was not attempted. The exact final
binary was therefore exercised by
`tools/probes/zf05_nested_hyprland_probe.sh`: **real Hyprland 0.57.2** (same
compositor executable, Wayland backend) nested in a disposable headless Sway
1.12 output at 1280×720, temp-only config, isolated app dirs; a temp
`LD_PRELOAD` shim caps only `xdg_wm_base` v6→v5 for Sway compatibility. The
release binary, `hyprctl`, `wtype` virtual keyboard, `zf-pointer` virtual
pointer (including touchpad-style pixel scroll), `grim` screencopy and real
AT-SPI actions are unchanged. The sequence was:

- **Places rail wheel checks**: initial visible collection buttons `[]`; wheel
  down reveals later rows `Collection 07..16`, `Text project`, `#Important`,
  `Text files`; wheel up 40 returns to top `[]`; extra up clamps; wheel down 80
  reaches the end and extra down clamps; `scroll-pixel` touchpad accumulation
  reveals later rows; explorer item list unchanged (`explorer_unchanged=true`);
  palette modal isolation (`modal_isolated=true`). `rail wheel verification OK`.
- **Batch Rename**: selected `alpha.txt`/`beta.txt`, set Prefix `renamed_`, live
  preview showed 2 Ready; explicit Confirm Rename submitted through the engine;
  `renamed_alpha.txt` and `renamed_beta.txt` created, originals absent;
  Operations/receipt frame captured.
- **Compare with Commander**: Commander left/right dirs compared with verified
  content ON; 15 total / 2 identical / 2 changed / 8 left-only / 3 right-only /
  0 unknown / 2 content verified; `diff.txt` selected with bounded text diff
  (`- left content 123`, `+ right contnt 123`).
- **Duplicate Finder**: scanned fixture; hardlink `hardlink.bin` distinguished
  from independent copies; explicitly checked `dup-b.bin` verified and moved to
  isolated Trash; `dup-a.bin` and `hardlink.bin` still present.
- **Storage Intelligence**: real scoped report rendered (logical 1.1 MiB,
  allocated 96.0 KiB, sparse saved 1020 KiB, hardlink duplicate 1, 0 FS skips);
  treemap drilled into `sub`.
- **Smart Collections**: Favorites explicit paths resolved renamed files;
  `Tags` showed `Important` resolved `gamma.txt`; `Saved Searches` resolved
  `Text files` to `beta.txt` (and other matching fixture `.txt` files) via the
  filter worker.
- **Advanced Recovery**: batch rename receipt verified and reversed through the
  engine (`alpha.txt`/`beta.txt` restored, renamed files absent); a second run
  verified the real copy receipt and trashed `recover-source.txt` only in the
  isolated Trash; source retained.

Artifacts: `docs/evidence/zf05/captures/` (13 final-binary screenshots),
`docs/evidence/zf05/probes/` (6 AT-SPI snapshots, transcript, results JSON,
console log), indexed in `docs/evidence/zf05/README.md`. At dev time before
the owner display lock engaged, a full probe of the feature-equivalent
pre-closure build `332021ac…` also passed on the owner's physical Hyprland
session; that run is not substituted for exact-final-binary evidence above.

### 3.2 Offscreen rendered captures (final binary, real wgpu Vulkan)

`tools/capture/run_zf05_captures.sh docs/evidence/zf05/offscreen` produced six
2160×1350 (1440×900 logical @1.5) screenshots through the real wgpu Vulkan
Intel renderer for all six workspaces while the display session was locked.
They verify the final UI after header-spacing/collection-header fixes (title/
subtitle separation, no clipping, real fixture data, copy receipt Recovery).
Artifacts: `docs/evidence/zf05/offscreen/*.png`.

## 4. Benchmarks vs baseline

### 4.1 ZF-05 production workers (headless, disposable 10,156-entry fixture)

From `docs/evidence/zf05/benchmarks/features/SUMMARY.md` (binary `238c6f1a…`;
raw JSON retained; page cache not dropped):

| Worker | Cold ms | Warm ms | Result |
|---|---:|---:|---|
| Duplicate discovery (size→hash→byte verify) | 219.261 | 219.729 | 2,561 groups; conservative reclaimable estimate 10,222,376 B; hardlinks distinguished |
| Storage scan | 41.438 | 39.835 | 10,157 nodes; logical 11,418,570 B; allocated 41,533,440 B; hardlink single-count/sparse accounting |
| Verified directory compare | 196.381 | 198.628 | 5,000 entries; 5,000 content-verified |
| Smart Collections filter resolution | 18.802 | 17.626 | 5,000 matched files |

All four cold+warm queries completed in 958.275 ms worker-process wall time.
Scope: production worker latency, not UI compositor pacing.

### 4.2 Explorer responsiveness vs accepted ZF-04 baseline

From `docs/evidence/zf05/benchmarks/explorer/SUMMARY.md` (same shared harness,
10k/100k × list/grid × 3 warm + 1 first-run; baseline
`docs/evidence/zf04/benchmarks/explorer/summary.json` binary `ccef5eb6…`):

- 100k warm medians list/grid: startup 151.988/151.244 ms (vs baseline list
  161.390 ms; grid -6.3%), first rows 180.508/184.395 ms (vs 193.716 ms; grid
  -4.8%), listing complete 331.903/334.460 ms (vs 356.191 ms; grid -6.1%).
- Scroll CPU p50/p95: list 0.941/1.323 ms, grid 0.796/1.026 ms; worst warm p95
  across views/sizes 1.412 ms (provisional <16.7 ms CPU gate met; excludes
  swapchain/vsync/compositor scanout).
- 10k first usable batch (first frame with rows): grid 161.435 ms, list
  172.305 ms (<200 ms provisional gate met). Warm startup worst 164.570 ms
  (<300 ms met). Idle in-app CPU max 0.011%; external max sample 0.0%.
- Idle VmRSS worst 100.2 MB at 100k grid / 100.1 MB list, VmHWM worst 115.6 MB;
  threads 27 vs baseline 21 because six bounded ZF-05 worker threads are
  spawned. The +1.4% RSS change puts idle RSS 0.2 MB above the provisional
  <100 MB goal (GPU/process mappings not separately isolatable); recorded
  honestly as unmet/see-note.
- Cache was not dropped (requires root); cold-cache startup remains unverified.
  Explorer benchmark ran while the owner display session was locked (no user
  input required by the harness; surface geometry/scale matched ZF-04 raw).

## 5. Preservation and honest limits

- `/usr/bin/zet-files` remains ZF-04-F3 `80c22af4…`; default handler remains
  `folio.desktop`; no package replacement, release, merge or default change.
- Owner `bookmarks.json` (6b44840a…), operation journal (e49f42ef…) match the
  pre-ZF04-F3 baseline; `collections.json` is absent and `~/.cache/zet-files`
  does not exist; Trash was never touched by tests/probes (all isolated).
  Owner `session.json` mtime 2026-12-22T18:10:30 EST (23:10:30Z) is from a
  pre-existing owner app instance before final ZF-05 evidence runs (started
  23:17Z); no isolated probe wrote owner config/state.
- All 14 `~/.config/hypr` files match pre-ZF04-F3 baseline hashes; one unrelated
  Omarchy defaults file (`~/.config/omarchy/defaults/agent`) changed at
  18:11:48 EST before final probes and was not touched by ZF-05. No
  Omarchy/Hyprland config or keybindings were modified; nested fallback used
  temp-only config and runtime hyprctl commands. Three crash reports generated
  by our nested-Hyprland experiments were removed from `~/.cache/hyprland`;
  pre-existing reports were left untouched. No leftover ZET/Sway/nested
  Hyprland processes remain.
- **Limits / unverified:** owner physical display-session acceptance after
  unlock; cold page-cache startup (root required); physical disk-full; actual
  hardware move/copy across filesystems; optional decoder/hardware checks retain
  prior ZF-04 limits; large-directory UI/worker bounds report partial/truncated
  results honestly; non-regex batch replacement is literal byte matching and
  same-directory only; case conversion is ASCII-safe; regex uses byte semantics;
  Compare diffs are bounded and binary equality only; Duplicate Finder never
  auto-selects and only trashes explicitly checked verified independent copies;
  Storage has no persistent/background index; Smart Collections metadata is
  JSON (corrupt files backed up/reconciled honestly, never user-file metadata);
  Recovery is narrow verified journal reversal, not universal undo/backup and
  never restores Trash contents; no ZF-06/Git/AI/remote/SFTP/SMB features.

## 6. Handoff

Draft PR #8 is open against `main` and remains unmerged. Exact final head SHA,
exact-head CI run URL/status, and visual evidence copies are recorded in the
vault closure report and `ZF-05-EVIDENCE/`. No merge, system install, release,
default-manager change, keybinding change or ZF-06 work was performed; the
candidate stops here for owner acceptance and independent audit.
