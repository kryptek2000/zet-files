# ZF-04-F2 Commander Synchronization & ZET Lens Scrolling Repair — Closure Report

**Status:** implementation + focused regression/live evidence complete;
**stopped at independent audit/owner acceptance handoff**. Not merged,
installed system-wide, released, default-handler switched, or self-audited.
No ZF-05 work started.

- Repository: `kryptek2000/zet-files`
- Existing draft PR: #7 — https://github.com/kryptek2000/zet-files/pull/7
  (remains OPEN and DRAFT)
- Branch: `feat/zf04-lens-commander`
- Repair baseline: `6bfbec54965fab4c85e9f83080e54c908db3fb7e`
  (ZF-04-F1 closure head)
- Repair implementation/evidence commit:
  `96870101a9aadbe58ba8d13e3d9298c00f0a0623`
- Closure report commit: the commit that adds this file; exact final head and
  its CI result are recorded in the vault closure copy
- Candidate release binary SHA-256:
  `5027ae043e69dca60f3b672df92215d3038a62148afb58ea9ca9b703fe92b980`
  (`cargo build --release --locked --offline` from the repaired source tree)
- Vault closure report:
  `/home/bandit/Documents/Obsidian-Vault/OpenCode Chats/ZF-04-F2-CLOSURE.md`
- Preserved installed system package: `/usr/bin/zet-files` remains ZF-03-F1
  `zet-files 0.1.0-1`, SHA-256
  `ef3f39fa27735a4408d0ec8a01e2d9d2d74e87544caac0d5696d052042d8f275`;
  default `inode/directory=folio.desktop`; owner config hashes unchanged
  (`bookmarks.json`
  `6b44840a538b8b0d38914a5e3252414571ffd3f6f4b0dda89aa4934120341842`,
  `session.json`
  `28c7b407a9c68d5a76f0da397b48ae42f5e110e11e44d3a55a39dba661625edd`);
  no owner cache at `~/.cache/zet-files`; no Omarchy/Hyprland config changes.

## 1. Confirmed findings and root causes

### F2-01 — Commander panes not synchronized after copy/move

- `App::reconcile_after_receipt` inspected only the active pane's directory
  (`self.state.dir.path`) and, when affected, called `refresh_dir_only()`.
  The inactive Commander pane was never rescanned after an operation receipt;
  it only refreshed on navigation/re-entry. A copy/move into the displayed
  inactive pane therefore left stale entries until manual navigation.
- Receipt reconciliation was active-pane-only, had no state-level model for
  which panes were affected by all receipt items/outcomes, and did not handle
  both panes displaying the same directory as two independent scan targets.
  Pending target selection was only computed for the active pane.
- Scan-message routing compared generations ad hoc in `handle_scan_message`
  (active first, then inactive), without one centralized stale-generation
  check using a new distinct generation per affected pane.
- `DirState::begin_refresh` dropped any pending scroll restoration, and
  `DirState::complete`'s `pending_select` path called `select_single`, which
  replaced existing selections instead of preserving unaffected selections;
  this did not satisfy the requirement to preserve scroll and unaffected
  selections "where practical" across refreshes.

### F2-02 — ZET Lens reversed wheel direction, missing pixel accumulation, no bounds/modal isolation

- ZET Lens had a separate raw-delta wheel branch with the opposite sign
  convention from the main explorer: text preview did
  `let step = if dy < 0.0 { -3.0 } else { 3.0 }`, whereas the explorer uses
  `scroll_accum += -dy * 3.0`. Wheel-down (negative `dy`) therefore moved Lens
  upward instead of downward relative to the explorer.
- Lens treated every wheel/pixel event as a discrete ±3-line step instead of
  accumulating high-resolution touchpad/pixel deltas. Small `PixelDelta`
  events could not share the explorer's normalized accumulation and could
  jump/oscillate. Zoom also used the opposite direction (`dy < 0` zoomed in).
- Text/Markdown Lens scrolling had only a lower bound (`max(0)`) and no upper
  bound, so repeated wheel-down produced unbounded offsets. At bounds, wheel
  handling still did not consistently share a consume-only path.
- There was no modal wheel guard: while dialogs/palette/Navigator/menus were
  open, wheel events could still scroll the explorer underneath. (Lens itself
  consumed events over its rect, but explorer/modals did not have a single
  blocking gate.)
- Native accessibility described Lens only as `ZET Lens — Text`, giving the
  live probe no direct observable line-offset text to verify direction/bounds
  without pixel diffing; this was extended with bounded line/block-offset
  descriptions.

## 2. Repairs implemented

### 2.1 State-driven receipt refresh planning (`src/state.rs`, `src/app.rs`)

- Added `PaneRefreshPlan { active, inactive, active_select, inactive_select }`
  and `AppState::receipt_refresh_plan(receipt)`.
- The plan walks **every** receipt item regardless of outcome (succeeded,
  skipped, failed, kept-both, etc.), matching raw `source.parent()` and
  optional `target.parent()` against the active pane path and, when Commander
  is initialized, the inactive Commander pane path. Any affected pane is
  marked; when both panes display the same directory, both are marked.
- Target selection is only planned for successful `CreateFile`, `CreateFolder`,
  `Rename`, `Copy`, `Move`, and `Restore` items. The first successful target
  filename in each affected pane becomes that pane's `pending_select`; failed,
  skipped, or trash destinations never request selection.
- `AppState::scan_destination(generation)` centrally classifies nonzero
  generations as `Active`, `Inactive`, or `None` (stale/unknown) using the
  current active and initialized inactive generations. `handle_scan_message`
  now routes `DirMeta`, `Batch`, `Order`, and `Done` exclusively through this
  check, so stale async scans from either pane's previous generation are
  dropped.
- Added `AppState::begin_active_refresh()` and `begin_inactive_refresh()`.
  Each allocates a fresh distinct generation and calls `DirState::begin_refresh`
  on its pane. Inactive refresh preserves its path, history (`back`/`forward`),
  view mode, sort, hidden-file setting, search query, selection, and scroll;
  it uses the inactive pane's `ScanClient` via `request_scan_inactive`, leaving
  the active pane, its scan, thumbnails, and benchmark state untouched.
- `App::reconcile_after_receipt` now applies the plan: sets active
  `pending_select` and refreshes active via `refresh_dir_only`; sets inactive
  `commander.inactive.dir.pending_select` and refreshes inactive via the new
  `refresh_inactive_pane`. No continuous polling was introduced.

### 2.2 Refresh state preservation (`src/state.rs`)

- `DirState::begin_refresh` preserves the current (or already pending) scroll
  row in `pending_scroll_row`; `complete` restores it (UI clamps to the new row
  count), re-intersects selection with the new entries, and clears the pending
  scroll on fatal scan errors.
- When `pending_select` exists on completion:
  - if no selection remains, it selects the pending entry singly;
  - otherwise it adds the pending entry and makes it primary, preserving
    unaffected selections and existing anchor.
- `reconcile_after_receipt` refreshes both affected panes even for partial
  success/failure receipts, reconciling displayed entries and selections
  against actual filesystem state.

### 2.3 Shared Lens/explorer wheel normalization, bounds, zoom (`src/state.rs`, `src/app.rs`)

- Added `wheel_scroll_units(accum: &mut f32, dy: f32) -> isize`: ignores zero
  and non-finite deltas, accumulates `-dy * 3.0`, truncates whole units, and
  leaves the fractional remainder in `accum`. The main explorer and ZET Lens
  now call this same helper, so winit/Wayland's compositor/system-adjusted
  `LineDelta` and `PixelDelta` (converted by `pos.y / 32.0`) follow one
  direction and touchpad-pixel accumulation path.
- Added `LensState::max_scroll(visible_lines)`:
  - Text: `lines.len().saturating_sub(visible_lines.max(1))`;
  - Markdown: `blocks.len().saturating_sub(1)`;
  - other previews: `0`.
- Added `LensState::scroll_by_rows` with saturating arithmetic clamped to
  `0..=max_scroll`, and `LensState::apply_wheel_scroll` using the shared
  helper (returns `false` when unchanged). Added `LensState::apply_wheel_zoom`:
  wheel-up (`dy > 0`) zooms in (`* 1.12`), wheel-down zooms out (`/ 1.12`),
  clamped to `0.25..=8.0`, returning `false` at bounds.
- `App` now owns `lens_scroll_accum`, reset on preview request, close, page
  change, and accepted result. `handle_mouse_wheel` rejects zero/non-finite
  dy; over the Lens rect (`layout.lens.rect`) it routes image/PDF to bounded
  zoom and Text/Markdown to bounded accumulated scroll using the same
  `visible_lines` calculation as Lens rendering, then always returns so Lens
  consumes the wheel event even at a boundary and the explorer underneath
  never scrolls.
- `AppState::modal_blocks_wheel()` blocks wheel input before explorer/Lens
  routing whenever palette, Navigator, dialog, conflict dialog, open-with,
  properties, archive browser, or context menu is open; Ops center remains
  non-modal.

### 2.4 Accessibility observability (`src/platform/a11y.rs`)

- The ZET Lens accessibility description now appends bounded visible line
  range (`; lines A-B of N`) for Text previews and clamped scroll/block info
  (`; scroll X of Y blocks`) for Markdown previews, enabling native AT-SPI
  verification of Lens scroll position without changing pixel behavior.

## 3. Regression tests

New file `tests/zf04_f2.rs` adds **4 tests** (workspace total **180 tests**):

1. `receipt_plan_refreshes_both_commander_panes_and_preserves_state`
   - full move plan refreshes active+inactive and selects target in both;
   - multi-item partial success/skip/failure receipt sets both panes affected,
     selects only successful target, and requires refresh even for non-selected
     outcomes;
   - rename affects active only when target/source parents are active;
   - both panes same directory → both flags + same target selection;
   - `begin_active_refresh`/`begin_inactive_refresh` allocate distinct fresh
     generations; old generations resolve to `None`; new ones map to
     `Active`/`Inactive`; stale generations rejected after newer refreshes;
   - active refresh preserves scroll (`scroll_row == 4`), history, forward,
     view mode; reconciles selection intersection and adds pending target as
     primary while keeping unaffected `keep.txt` selected;
   - inactive refresh preserves its scroll (`3`), history, forward, view,
     sort/search/hidden state and unaffected selection while adding target as
     primary.
2. `real_partial_and_same_directory_engine_receipts_drive_refresh_plan`
   - drives the real `OperationEngine` through an `Ask` copy with conflicting
     `a.txt` (skipped), `b.txt` (succeeded), and missing `missing.txt` (failed)
     → asserts `JobState::Partial`, skipped/succeeded/failed item outcomes,
     actual filesystem state (`b.txt` copied, `a.txt` preserved, missing
     absent), plan flags and target selection;
   - drives a real same-directory copy from an external source into a folder
     displayed by both panes → `JobState::Succeeded`, actual target file,
     both panes planned and selecting the same new name.
3. `lens_wheel_scroll_matches_explorer_direction_bounds_and_pixels`
   - wheel down increases Lens offset (+3/notch), wheel up decreases it,
     matching `wheel_scroll_units` explorer signs exactly;
   - six small touchpad `PixelDelta`-derived deltas accumulate to downward
     steps, then upward steps reverse;
   - top/bottom clamps (including huge `isize` step and extra wheel at bounds),
     Markdown finite block bound.
4. `lens_zoom_direction_and_modal_wheel_isolation`
   - wheel up zooms in, wheel down zooms out, clamped at 0.25x and 8x with
     boundary calls returning `false`;
   - `modal_blocks_wheel` false by default and for non-modal Ops center, true
     for palette and Navigator, false again after clearing.

## 4. Validation

- `cargo fmt --all -- --check` — pass
- `cargo check --offline --workspace --all-targets` — pass
- `cargo clippy --offline --workspace --all-targets -- -D warnings` — pass
- `cargo test --offline --workspace -- --test-threads=1` — **180 passed,
  0 failed**: 108 lib unit tests + 7 ZF-00 + 3 ZF-01 + 27 ZF-02 ops + 4 ZF-02
  UI + 9 ZF-03 features + 4 ZF-03 UI + 3 ZF-04-F1 isolation + 6 ZF-04 features
  + 5 ZF-04 UI + 4 ZF-04-F2.
- `cargo build --release --locked --offline` — pass; binary SHA-256
  `5027ae043e69dca60f3b672df92215d3038a62148afb58ea9ca9b703fe92b980`.
- Evidence committed under `docs/evidence/zf04-f2/` (README, probe transcript,
  JSON results, AT-SPI tree snapshots, test summary, verification hashes).
- Exact-head GitHub CI for implementation commit
  `96870101a9aadbe58ba8d13e3d9298c00f0a0623`:
  - `pull_request` run 51128167837 — **success**
    https://github.com/kryptek2000/zet-files/actions/runs/51128167837
  - `push` run 51128152792 — **success**
    https://github.com/kryptek2000/zet-files/actions/runs/51128152792
  - jobs: Format check, Check workspace (all targets), Clippy (warnings are
    errors), Tests (headless fixtures), Release build, Headless theme fallback
    smoke check.
- Final closure-document commit head CI is verified and recorded in the vault
  closure copy after push.

## 5. Live native Hyprland verification

Reproduce:

```sh
python3 tools/probes/zf04_f2_live_probe.py \
  --binary target/release/zet-files --out docs/evidence/zf04-f2
```

The probe ran release binary `5027ae04…` on the owner's real Hyprland 0.57.2
Wayland session (monitor scale 1.5) with disposable fixtures and isolated
`ZET_FILES_CONFIG_DIR`, `ZET_FILES_STATE_DIR`, `ZET_FILES_TRASH_DIR`,
`ZET_FILES_CACHE_DIR`; it exercised the real UI through AT-SPI actions, `wtype`
and `tools/zf-pointer` virtual-pointer wheel events.

### F2-01 live result

- Fixture `Left` contained `copy-me.txt`, `move-me.txt`, `keep.txt`; active
  pane showed `['copy-me.txt', 'keep.txt', 'move-me.txt']`, inactive parent
  pane showed `['Left', 'Lens']`; Commander label
  `ZET Commander — Left pane active`.
- `Alt+C` copy of `copy-me.txt` to inactive target directory: filesystem target
  exists; inactive pane automatically became
  `['Left', 'Lens', 'copy-me.txt']` **without navigation**; active pane stayed
  `['copy-me.txt', 'keep.txt', 'move-me.txt']`; active pane/focus preserved.
- `Alt+M` move of `move-me.txt`: source removed on filesystem, target exists;
  active pane automatically refreshed to `['copy-me.txt', 'keep.txt']`;
  inactive pane refreshed to
  `['Left', 'Lens', 'copy-me.txt', 'move-me.txt']`; active label remained
  `ZET Commander — Left pane active`. Unaffected `keep.txt` stayed visible.
- No continuous polling is used; refresh is receipt-driven.

### F2-02 live result

- Opened 120-line `Lens/00-long.txt` in ZET Lens: initial accessibility range
  `lines 1-19 of 120`; explorer list had 41 entries.
- Wheel down over explorer: visible explorer rows advanced from
  `00-long.txt, filler-01…filler-11` to `filler-03…filler-14`; Lens stayed
  `1-19 of 120` (explorer reference direction).
- Wheel down over Lens: Lens advanced to `lines 4-22 of 120` (same direction
  as explorer) while explorer visible rows stayed exactly
  `filler-03…filler-14` (Lens consumed wheel; explorer unchanged).
- Wheel up over Lens: returned to `lines 1-19 of 120`; explorer unchanged.
- Boundaries: 30 wheel-up notches clamped at `lines 1-19 of 120`; two more
  wheel-up notches stayed clamped. 80 wheel-down notches clamped at
  `lines 102-120 of 120` (final line 120 visible); two more wheel-down notches
  stayed clamped.
- Modal isolation: with Instant Navigator open over Lens, wheel down left both
  explorer rows and Lens `102-120 of 120` unchanged; Escape closed navigator
  cleanly.
- System/compositor scroll preferences recorded on the live session:
  `input:natural_scroll=false` (unset/default), `input:touchpad:natural_scroll=false`
  (set true), `input:scroll_factor=1.0` (unset), `input:touchpad:scroll_factor=0.4`
  (set true). Both explorer and Lens consume winit's compositor-normalized
  deltas through `wheel_scroll_units`, so natural-scroll-adjusted signs apply
  identically to both; owner global scroll preferences were not toggled.

## 6. Preservation and isolation

- Installed `/usr/bin/zet-files` untouched (ZF-03-F1
  `ef3f39fa27735a4408d0ec8a01e2d9d2d74e87544caac0d5696d052042d8f275`);
  default handler remains `folio.desktop`; no owner config/state/cache touched;
  live fixtures were disposable (`/tmp/zet-zf04-f2-live-*`) with isolated
  config/state/Trash/cache directories; no leftover `zet-files` process.
- Preserved all prior functionality and Signature UI; all 176 pre-existing
  tests still pass (total 180).
- PR #7 remains draft/open (head pushed for review); no merge, system install,
  release, default-manager change, or ZF-05 work performed.

## 7. Remaining limitations / honest notes

- Live native verification exercised wheel notches through the virtual
  pointer (`tools/zf-pointer` emits Wayland vertical scroll axis values); a
  physical touchpad's high-resolution `PixelDelta` stream was not available for
  live hardware testing. Pixel/touchpad accumulation and direction are covered
  by the deterministic regression test using the same handler normalization
  (`pos.y / 32.0`) and shared `wheel_scroll_units` helper.
- The live session's global natural-scroll/touchpad preferences were recorded
  but not toggled (to avoid changing owner desktop settings); identical
  behavior under opposite natural-scroll sign is structural (single shared
  normalization path), not separately live-captured.
- Modal wheel isolation was live-verified for Navigator over Lens; blocking for
  every other modal flag (palette, dialogs, conflict, open-with, properties,
  archive, context menu) is covered by unit test coverage of
  `modal_blocks_wheel`, with Ops center intentionally non-modal.
- Scroll restoration is bounded/practical: `DirState` restores the prior
  scroll row and the UI clamps it to the refreshed row count if rows shrink;
  it is not an anchor-to-entry scroll guarantee.
- Lens Markdown scroll offset is bounded by block count (`blocks.len() - 1`)
  rather than wrapped visual row height; Text bounds are computed from the
  analytical visible line height used by rendering/a11y. Very long single
  blocks rely on existing Markdown layout wrapping/truncation behavior.
- Receipt refresh matches raw path parents (as required by operation receipts,
  including symlinked/aliased display paths); canonicalized path equality is
  not invented beyond what the receipt and panes display.
- Two panes showing the same directory refresh as two independent generation-
  tagged scans; results are eventually consistent per scan, not a single
  transactional snapshot across both panes.

## 8. Handoff

ZF-04-F2 repair, regression tests, native Hyprland evidence, documentation and
PR #7 commits are ready for **independent audit and owner acceptance**. The
auditor should verify receipt-to-pane planning (including partial/failed and
same-directory cases), stale-generation rejection, selection/scroll preservation,
shared wheel direction and pixel accumulation, Lens bounds/consume behavior,
modal wheel isolation, live evidence, and exact-head CI. Merge, installation,
release, and default-manager changes remain separate owner gates.
