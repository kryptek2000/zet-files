# ZF-04-F3 Commander Visual Synchronization & Rendered-Frame Repair — Closure Report

**Status:** implementation + regression/rendered-frame live evidence complete;
**stopped at independent audit handoff**. Not merged, installed system-wide,
released, default-handler switched, or self-audited. No ZF-05 work started.

- Repository: `kryptek2000/zet-files`
- Existing draft PR: #7 — https://github.com/kryptek2000/zet-files/pull/7
  (remains OPEN and DRAFT)
- Branch: `feat/zf04-lens-commander`
- Repair baseline: `a1b9cf2a08c7d131b9521481de3be862fcfd1c6a`
  (ZF-04-F2 closure head)
- Repair implementation/evidence commit:
  `08068947977fc5decc978a078e5d154e89626c36`
- Closure report commit: the commit adding this file; exact final head and its
  CI result are recorded in the vault closure copy
- Candidate release binary SHA-256:
  `be9cd4ac45d58913e909c4dd81c8d68ca06a233b6621a6298c6af60590708992`
  (`cargo build --release --locked --offline` from the repaired source tree)
- Vault closure report:
  `/home/bandit/Documents/Obsidian-Vault/OpenCode Chats/ZF-04-F3-CLOSURE.md`
- Preserved installed system package: `/usr/bin/zet-files` remains ZF-03-F1
  SHA-256 `ef3f39fa27735a4408d0ec8a01e2d9d2d74e87544caac0d5696d052042d8f275`;
  default `inode/directory=folio.desktop`; no owner cache at `~/.cache/zet-files`.
  Owner `bookmarks.json` hash stayed `6b44840a…`; current `session.json` hash is
  `dd5012cf…` with mtime 13:39 before F3 work, belonging to the pre-existing
  owner app instance launched at 13:35. F3 probe processes used isolated
  `ZET_FILES_*` dirs only and did not modify owner config/state/Trash/cache.

## 1. Confirmed defect and root cause

Owner observation: Commander copy/move succeeded, but the destination pane did
not visually display the transferred file until the owner clicked that pane.

Investigation of the complete receipt → scan → state update → render
invalidation → frame presentation pipeline found:

1. **Receipt/scan/state already reached the inactive pane.** F2 refreshed the
   affected inactive pane and selected the successful target in `DirState`
   (`pending_select`), so tests/AT-SPI state showed the new entry. However,
   `DirState::complete` also restored the prior scroll row, and the automatic
   reveal hook in `App::rebuild_frame` (`reveal_primary_next`) only operated on
   the **active** pane using the active viewport/scroll math.
2. **Destination rendering stayed in the old scroll window.** If the
   transferred target sorted outside the destination pane's preserved visible
   rows (common in real folders; reproduced with 30 `a-*.txt` destination rows
   and a `zzz-new.txt` transfer), `draw_commander_inactive` rendered only
   `pane.dir.scroll_row..scroll_row+rows`; the new file was selected in state
   but off-screen. Clicking the inactive pane called `switch_commander_pane`,
   which set `reveal_primary_next = true` and switched active view/scroll,
   revealing the already-selected target — exactly the owner's "until I click
   that pane" symptom.
3. **Render-invalidation/presentation retry hole.** Inactive scan messages did
   mark `frame_dirty`, and `about_to_wait` drew dirty state directly, but
   `draw` called `rebuild_frame` (which cleared the dirty flag) before
   `render_surface`. On `RenderOutcome::Reconfigured` it requested a redraw
   while the dirty flag was already false (so `draw` returned early), and on
   `RenderOutcome::Skipped` it simply dropped the pending frame. A deferred
   surface present could therefore leave updated state visually stale until a
   later input event.
4. There was no regression test tying inactive scan completion → frame
   invalidation → build/presentation bookkeeping → rendered destination viewport
   reveal; F2 tested state/plan only.

Reproduction before fix: with destination scrolled at the top of 30 files,
copying `zzz-new.txt` produced the target on disk and updated state/a11y, but
the rendered destination pane stayed at `a-01..a-07`, with the target invisible.

## 2. Repairs implemented

### 2.1 Inactive scan application and target reveal (`src/state.rs`, `src/fs/scan.rs`)

- Added `ScanMessage::generation()` for centralized message routing.
- Added `AppState::apply_inactive_scan_message(message) -> InactiveScanUpdate`:
  verifies `scan_destination(generation) == Inactive`, applies DirMeta/Batch/
  Sorted/Complete only to the inactive pane, ignores stale/active generations
  (`applied == false`, no invalidation), always returns
  `invalidate_frame == true` on applied messages, and on non-fatal Complete
  returns `reveal_name` when a pending operation target is present in the
  refreshed visible entries.
- Added `AppState::reveal_inactive_target(name, cols, rows) -> bool`: finds the
  target's visible position and calls `DirState::reveal_pos` using the inactive
  pane's own view mode and viewport geometry. It scrolls only the minimal amount
  needed when the target is outside the current visible window; if already
  visible it preserves scroll and returns false. Active pane state is never
  touched; inactive history/view/search/selection are preserved.

### 2.2 Shared inactive pane geometry (`src/ui.rs`)

- Added `commander_inactive_body(rect)` and
  `commander_inactive_viewport(rect, view) -> (cols, rows)` for List and Grid
  views, used by both `draw_commander_inactive` and automatic target reveal so
  scroll math matches rendering exactly (including grid column counts and row
  pitch).

### 2.3 Automatic reveal during frame rebuild (`src/app.rs`)

- `handle_scan_message` now routes by destination once: inactive messages go
  through `apply_inactive_scan_message`; applied updates mark the frame dirty
  and carry `reveal_name` into `App::reveal_inactive_name`.
- `handle_scan_message` active branches use the same centralized routing and
  mark frame invalidation through the frame state.
- `App::rebuild_frame` now handles the active reveal first, then consumes
  `reveal_inactive_name` (only when Commander is enabled), computes the
  inactive pane rect from the built layout, obtains the shared viewport
  geometry, calls `reveal_inactive_target`, and rebuilds the scene if scroll
  changed. The resulting single presented frame already contains the revealed
  target row in the inactive pane, with no click/focus/mouse/navigation/refresh
  required. Active pane focus/selection/scroll/path and inactive navigation/
  view/search state remain intact; already-visible targets do not change scroll.

### 2.4 Frame invalidation and presentation bookkeeping (`src/app.rs`)

- Added `FrameState` (dirty flag, build count, presentation count, pending
  present) used by `App` instead of a bare `frame_dirty` bool:
  - `mark_dirty` coalesces invalidation;
  - `begin_build` consumes dirty and records a built frame awaiting present;
  - `mark_presented` records successful `RenderOutcome::Presented`;
  - `retry_after_missed_present` restores dirty on `Reconfigured`/`Skipped`
    outcomes so state is not silently left unpresented; `Reconfigured` also
    requests a redraw.
- No continuous polling or forced continuous rendering was added;
  `about_to_wait` still uses `ControlFlow::Wait` between events/deadlines.
  Idle CPU ticks measured 0/s after operation settle.

## 3. Regression coverage

New `tests/zf04_f3.rs` adds **3 tests** (workspace total **183 tests**):

1. `inactive_scan_invalidates_frame_and_reveals_offscreen_target_without_touching_active_state`
   - real inactive refresh messages (DirMeta/Batch/Complete) through the
     production state helper: applied + invalidates frame + returns target;
   - `FrameState` dirty → build → presented accounting;
   - off-screen target initially absent from `layout.commander_inactive_items`;
   - minimal reveal scrolls destination so target row is present in the built
     `Frame`/rendered inactive pane items with same viewport geometry;
   - active pane path/selection/scroll/history/view and inactive view/history/
     search/hidden preserved; already-visible target leaves scroll unchanged.
2. `inactive_scan_rejects_stale_generations_and_grid_reveal_matches_rendering`
   - stale generation messages rejected/no invalidation; newer generation
     applied; grid-mode reveal uses rendered grid viewport and built frame
     contains target at revealed row; active pane view/scroll unchanged.
3. `frame_state_retries_unpresented_frames_and_counts_presented_frames`
   - dirty coalescing, build/present counters, skipped/reconfigured retry keeps
     pending frame dirty instead of losing it.

## 4. Live native Hyprland rendered-frame evidence

Reproduce:

```sh
python3 tools/probes/zf04_f3_live_probe.py \
  --binary target/release/zet-files --out docs/evidence/zf04-f3
```

The probe ran release binary `be9cd4ac…` on real Hyprland 0.57.2 (scale 1.5)
with disposable fixtures and isolated config/state/Trash/cache. It fullscreened
the test window, hid rail/inspector, enabled Commander, made the source Right
pane active, selected its bottom source item with `End`, then triggered Copy
(`Alt+C`) / Move (`Alt+M`). After the shortcut, **no pointer movement, click,
focus change, keyboard input or navigation** occurred before capturing the
strict post-transfer `grim` frame (2.2 s wait for receipt/scans/state/rebuild/
wgpu present). The app's auto-opened non-modal Operations panel remained open
in the strict frame (centered x=290..990 logical); the destination inactive
Left pane's unobstructed x=0..289 strip (full name column) was cropped for
visual proof. A secondary clean full-window frame was captured after pressing
Escape to dismiss only the Operations panel (no pointer/click/focus/nav).

Fixtures: destination inactive Left pane had 30 `a-01..a-30.txt` files;
active Right source fixture had fillers + transfer source. Before transfer,
destination showed top rows `a-01..a-14` and the target was not visible; active
Right was scrolled to bottom (`s-14..s-24, zzz-*.txt`).

### Copy (`f3-copy`, `zzz-new.txt`)

- Target created on disk; source retained.
- Strict after-frame with no post-shortcut input:
  - destination rendered/visible rows `a-18..a-30, zzz-new.txt`, target
    selected (`inactive_selected=['zzz-new.txt']`), pixel diff ratio
    **0.3846** in destination strip;
  - active Right visible rows/selection stayed exactly
    `s-14..s-24, zzz-new.txt`; active label stayed
    `ZET Commander — Right pane active`; active path label unchanged.
- Frames: `docs/evidence/zf04-f3/captures/f3-copy-before.png`,
  `f3-copy-after-strict.png`,
  `f3-copy-destination-after-strict.png` (strict crop with target visible),
  `f3-copy-after-clean.png` (secondary full window). A11y snapshots:
  `probes/f3-copy-before.txt`, `probes/f3-copy-after-strict.txt`.

### Move (`f3-move`, `zzz-move.txt`)

- Target created on disk; source removed.
- Strict after-frame with no post-shortcut input:
  - destination rendered/visible rows `a-18..a-30, zzz-move.txt`, target
    selected, pixel diff ratio **0.3847**;
  - active Right refreshed to `s-13..s-24` (source gone), active label/path
    unchanged (`ZET Commander — Right pane active`).
- Frames: `captures/f3-move-before.png`, `f3-move-after-strict.png`,
  `f3-move-destination-after-strict.png`, `f3-move-after-clean.png`; a11y
  snapshots `probes/f3-move-before.txt`, `probes/f3-move-after-strict.txt`.

### No polling / F2 preservation

- Idle CPU ticks over 1 s after settle: **0** for copy and **0** for move.
- F2 live probe rerun against the same final binary passed: Lens wheel
  direction (`1-19` → `4-22` → `1-19`), bounds (`1-19`, `102-120` of 120),
  explorer non-scroll while Lens consumes wheel, Navigator modal wheel
  isolation, and Commander copy/move AT-SPI refresh. Evidence:
  `docs/evidence/zf04-f3/probes/f2-regression-live-probe.txt` and
  `f2-regression-live-results.json`.

Raw F3 transcript/results:
`docs/evidence/zf04-f3/probes/f3-live-probe.txt`,
`f3-live-results.json`; full index in `docs/evidence/zf04-f3/README.md`.

## 5. Validation and preservation

- `cargo fmt --all -- --check` — pass
- `cargo check --offline --workspace --all-targets` — pass
- `cargo clippy --offline --workspace --all-targets -- -D warnings` — pass
- `cargo test --offline --workspace -- --test-threads=1` — **183 passed,
  0 failed**: 108 lib unit tests + 7 ZF-00 + 3 ZF-01 + 27 ZF-02 ops + 4 ZF-02
  UI + 9 ZF-03 features + 4 ZF-03 UI + 3 ZF-04-F1 isolation + 6 ZF-04 features
  + 5 ZF-04 UI + 4 ZF-04-F2 + 3 ZF-04-F3.
- `cargo build --release --locked --offline` — pass; binary SHA-256
  `be9cd4ac45d58913e909c4dd81c8d68ca06a233b6621a6298c6af60590708992`.
- Evidence/hash summary committed under `docs/evidence/zf04-f3/`.
- Exact-head CI for implementation commit `08068947977fc5decc978a078e5d154e89626c36`
  and final closure head recorded in the vault closure copy after push.
- Installed `/usr/bin/zet-files` (`ef3f39fa…`), default handler
  `folio.desktop`, owner config/state/cache, and preserved F2 Lens behavior
  untouched by the F3 probe; no merge/install/release/default-manager change or
  ZF-05 work performed.

## 6. Remaining limitations / honest notes

- The app automatically opens its non-modal Operations progress panel on
  operation submission; the strict no-input frames capture that panel open and
  prove the destination pane behind/left of it already updated (with the
  unobstructed destination strip visibly showing the revealed target). Clean
  full-window frames after Escape are secondary and do not use the panel or any
  pane interaction. No pointer movement, pane click, focus change or navigation
  is ever sent post-transfer.
- Revealing an off-screen target necessarily adjusts the **inactive** pane's
  scroll row by the minimal amount needed to make the new file visible (same as
  the active pane's existing `reveal_primary` behavior); if the target is
  already visible, scroll is unchanged. Active pane scroll/selection/path/
  history and inactive navigation/view/search are preserved. This is a
  deliberate interpretation of "preserve scroll" consistent with "must
  visually display the transferred file without clicking."
- Live verification used List view; Grid reveal is covered by regression test
  using the shared `commander_inactive_viewport` geometry used by rendering.
- Frame retry relies on winit surfacing the next RedrawRequested/event after a
  skipped/reconfigured present; it avoids continuous polling by only restoring
  dirty state, and confirmed 0 idle CPU ticks after settle.

## 7. Handoff

ZF-04-F3 repair, tests, rendered-frame evidence, F2 regression probe and PR #7
commits are ready for **independent audit**. The auditor should verify the
receipt → scan → render/rebuild → reveal → present pipeline, inactive-pane
render invalidation and retry semantics, minimal reveal/scroll preservation,
rendered frames before/after both copy and move with no intervening input, and
exact-head CI. Merge, installation, release, default-manager change and ZF-05
remain separate owner gates.
