# ZF-04-F2 Commander synchronization & ZET Lens scrolling evidence

Repair baseline: `6bfbec54965fab4c85e9f83080e54c908db3fb7e` (ZF-04-F1).
Repair candidate binary: `target/release/zet-files`, SHA-256
`5027ae043e69dca60f3b672df92215d3038a62148afb58ea9ca9b703fe92b980`
(`cargo build --release --locked --offline`).

## Live native Hyprland verification

`tools/probes/zf04_f2_live_probe.py` launched the release binary on the real
Hyprland `wayland-1` session with disposable fixtures and isolated
`ZET_FILES_CONFIG_DIR`, `ZET_FILES_STATE_DIR`, `ZET_FILES_TRASH_DIR`,
`ZET_FILES_CACHE_DIR`; it drove the UI through native AT-SPI actions, `wtype`
keyboard input and `tools/zf-pointer` virtual-pointer wheel events. Full
transcript and raw results are in
[`probes/f2-live-probe.txt`](probes/f2-live-probe.txt),
[`probes/f2-live-results.json`](probes/f2-live-results.json), and the
accessibility tree snapshots `probes/f2-01-*.txt` / `probes/f2-02-*.txt`.

### F2-01 Commander pane synchronization

- Active pane `fixture/Left` (inactive pane = parent fixture) started with
  `['copy-me.txt', 'keep.txt', 'move-me.txt']`; inactive pane showed
  `['Left', 'Lens']`.
- After selecting `copy-me.txt` and pressing `Alt+C`, the filesystem copy
  completed and the inactive pane automatically refreshed to
  `['Left', 'Lens', 'copy-me.txt']` with no navigation; active pane still
  showed `copy-me.txt` and focus remained `ZET Commander — Left pane active`.
- After selecting `move-me.txt` and pressing `Alt+M`, the source disappeared
  (`fixture/Left/move-me.txt` removed), target `fixture/move-me.txt` appeared,
  active pane refreshed to `['copy-me.txt', 'keep.txt']`, inactive pane
  refreshed to `['Left', 'Lens', 'copy-me.txt', 'move-me.txt']`, and active
  focus remained left. No continuous polling was introduced.

### F2-02 ZET Lens scrolling and isolation

- Opened 120-line `Lens/00-long.txt` in Lens (accessibility description:
  `lines 1-19 of 120`), with 41 explorer entries.
- Wheel down over the explorer changed visible explorer rows
  `00-long, filler-01..filler-11` → `filler-03..filler-14` while Lens stayed
  `1-19/120`.
- Wheel down over Lens advanced Lens to `lines 4-22 of 120` (same downward
  direction as explorer) while explorer visible rows stayed exactly
  `filler-03..filler-14` (Lens consumed wheel; underlying explorer unchanged).
- Wheel up over Lens returned to `lines 1-19 of 120`.
- Boundary checks: 30 wheel-up notches clamped at `lines 1-19 of 120`;
  two more wheel-up notches stayed clamped; 80 wheel-down notches clamped at
  `lines 102-120 of 120` (last line visible, final line 120); two more
  wheel-down notches stayed clamped.
- Modal isolation: with Instant Navigator open over Lens, wheel down left both
  explorer visible rows and Lens `102-120/120` unchanged; Escape closed the
  modal without state drift.
- Hyprland system scroll preferences recorded during the run:
  `input:natural_scroll=false`, `input:touchpad:natural_scroll=false`
  (explicitly set), `input:scroll_factor=1.0`,
  `input:touchpad:scroll_factor=0.4` (explicitly set). The app shares one
  normalized wheel-to-unit mapping between explorer and Lens, so compositor/
  natural-scroll-adjusted signs apply identically to both; live test did not
  toggle the owner's global natural-scroll settings.

## Regression tests

`tests/zf04_f2.rs` adds 4 tests (total workspace suite **180 tests**):

1. `receipt_plan_refreshes_both_commander_panes_and_preserves_state` — full move,
   partial success/failure receipt, rename/active-only scope, both panes same
   directory, distinct fresh generations, stale generation rejection, active
   and inactive selection/scroll/history/view/search preservation and
   unaffected selection restoration.
2. `real_partial_and_same_directory_engine_receipts_drive_refresh_plan` — real
   `OperationEngine` partial copy (skipped conflict + success + failed missing
   source) and same-directory copy with both panes sharing a folder; verifies
   actual filesystem state and refresh plan/target selection.
3. `lens_wheel_scroll_matches_explorer_direction_bounds_and_pixels` — shared
   `wheel_scroll_units` direction, line wheel steps (+3 lines/notch down),
   touchpad `PixelDelta`-derived small deltas accumulate to the same direction,
   top/bottom clamp boundaries for Text and Markdown.
4. `lens_zoom_direction_and_modal_wheel_isolation` — wheel-up zoom in/down zoom
   out with 0.25–8x clamping; `modal_blocks_wheel` for palette/Navigator while
   Ops center remains non-modal.

Check summary recorded in [`probes/cargo-test-summary.txt`](probes/cargo-test-summary.txt):
108 lib unit tests + 7 ZF-00 + 3 ZF-01 + 27 ZF-02 ops + 4 ZF-02 UI + 9 ZF-03
features + 4 ZF-03 UI + 3 ZF-04-F1 isolation + 6 ZF-04 features + 5 ZF-04 UI
+ 4 ZF-04-F2 = 180 passed. `cargo fmt --check`, `cargo check --workspace
--all-targets`, `cargo clippy --workspace --all-targets -- -D warnings` and
`cargo build --release --locked --offline` pass.

## Isolation / preservation

Owner `~/.config/zet-files`, `~/.local/state/zet-files`, Trash and cache were
not modified; no cache was created at `~/.cache/zet-files`; default handler
remains `folio.desktop`; installed `/usr/bin/zet-files` remains ZF-03-F1
`0.1.0-1` (`ef3f39fa…`). No merge, install, release, default-manager change or
ZF-05 work was performed.
