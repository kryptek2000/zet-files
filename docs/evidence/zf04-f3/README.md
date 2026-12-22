# ZF-04-F3 Commander visual synchronization & rendered-frame evidence

Repair baseline: `a1b9cf2a08c7d131b9521481de3be862fcfd1c6a` (ZF-04-F2 closure).
Candidate binary: `target/release/zet-files`, SHA-256
`be9cd4ac45d58913e909c4dd81c8d68ca06a233b6621a6298c6af60590708992`
(`cargo build --release --locked --offline`).

## Live native Hyprland rendered-frame verification

`tools/probes/zf04_f3_live_probe.py` ran the release binary on the owner's real
Hyprland 0.57.2 Wayland session (monitor scale 1.5) with disposable fixtures
and isolated `ZET_FILES_CONFIG_DIR`, `ZET_FILES_STATE_DIR`,
`ZET_FILES_TRASH_DIR`, `ZET_FILES_CACHE_DIR`. The window was fullscreened,
rail/inspector toggled off, Commander opened, active pane switched to the
source Right pane, and `End` used to select/reveal the source at the bottom of
its sorted list **before** the transfer. After pressing `Alt+C` (copy) or
`Alt+M` (move), the probe sent **no pointer movement, clicks, focus changes,
keyboard input or navigation** until the strict post-transfer rendered frame
was captured with `grim` (2.2 s wait for receipt → both scans → state update →
rebuild → wgpu present).

The app automatically opens its non-modal Operations progress panel (centered,
logical x=290..990 at fullscreen 1280 px); the strict frames were captured
with that panel still open. The destination inactive Left pane's unobstructed
left strip (logical x=0..289, containing the full file-name column) is cropped
for direct visual comparison. A secondary clean full-window frame was then
captured after pressing Escape to dismiss only the Operations panel (no
pointer/click/focus/navigation).

Raw transcript and JSON:
[`probes/f3-live-probe.txt`](probes/f3-live-probe.txt),
[`probes/f3-live-results.json`](probes/f3-live-results.json); rendered frames:
[`captures/`](captures/), accessibility-layout snapshots:
[`probes/f3-copy-before.txt`](probes/f3-copy-before.txt),
[`probes/f3-copy-after-strict.txt`](probes/f3-copy-after-strict.txt),
[`probes/f3-move-before.txt`](probes/f3-move-before.txt),
[`probes/f3-move-after-strict.txt`](probes/f3-move-after-strict.txt).

### Copy scenario (`f3-copy`, `zzz-new.txt`)

- Fixture: destination inactive Left pane `fixture/dest` had 30 `a-01..a-30`
  files (visible rows initially `a-01..a-14`); active source Right pane
  `fixture` had fillers + `zzz-new.txt`; `End` revealed/selected `zzz-new.txt`
  (visible `s-14..s-24, zzz-new.txt`, scroll at bottom).
- Copying via `Alt+C` created `fixture/dest/zzz-new.txt` on disk.
- Strict after-frame with **no input after `Alt+C`**:
  - destination Left rendered/visible rows became
    `a-18..a-30, zzz-new.txt` with `zzz-new.txt` selected (auto-revealed at the
    bottom; `a-01` no longer visible);
  - destination crop pixel-diff ratio before→after = **0.3846**;
  - active Right pane visible rows/selection stayed exactly
    `s-14..s-24, zzz-new.txt` (scroll/selection/path preserved), active label
    remained `ZET Commander — Right pane active`;
  - source still exists; target exists; destination auto-selected target.
- Frames: `captures/f3-copy-before.png` (full before),
  `captures/f3-copy-after-strict.png` (full strict after, Operations panel
  still open), `captures/f3-copy-destination-after-strict.png` (cropped left
  destination strip showing `zzz-new.txt` selected), and
  `captures/f3-copy-after-clean.png` (secondary full window after Escape).

### Move scenario (`f3-move`, `zzz-move.txt`)

- Same fixture shape with `zzz-move.txt` as the active Right source.
- Move via `Alt+M`: source removed on disk, target created in `fixture/dest`.
- Strict after-frame with **no input after `Alt+M`**:
  - destination Left visible rows became `a-18..a-30, zzz-move.txt` with
    `zzz-move.txt` selected (pixel diff **0.3847**);
  - active Right refreshed from `s-14..s-24, zzz-move.txt` to
    `s-13..s-24`, with the moved source gone and active focus/path unchanged;
  - active label remained `ZET Commander — Right pane active`.
- Frames: `captures/f3-move-before.png`,
  `captures/f3-move-after-strict.png`,
  `captures/f3-move-destination-after-strict.png`, and
  `captures/f3-move-after-clean.png`.

### No continuous polling / rendering

After each scenario settled (post-toast), `/proc/<pid>/stat` CPU ticks were
sampled over 1.0 s idle: **0 ticks** for both copy and move. No polling loop or
forced continuous rendering was added; frame-presentation retry only retains
pending invalidation when a surface present is deferred/reconfigured.

## F2 Lens/Commander regression live check

The existing `tools/probes/zf04_f2_live_probe.py` was rerun against the same
candidate binary (`be9cd4ac…`) and passed: Commander copy/move AT-SPI refresh,
ZET Lens wheel direction (`lines 1-19` → `4-22` on wheel down → `1-19` on wheel
up), top/bottom bounds (`1-19`, `102-120` of 120), explorer non-scroll while
Lens consumes wheel, and Instant Navigator modal wheel isolation. Transcript
and results:
[`probes/f2-regression-live-probe.txt`](probes/f2-regression-live-probe.txt),
[`probes/f2-regression-live-results.json`](probes/f2-regression-live-results.json).

## Regression tests

`tests/zf04_f3.rs` adds 3 tests (workspace total **183 tests**):

1. `inactive_scan_invalidates_frame_and_reveals_offscreen_target_without_touching_active_state`
   — inactive scan DirMeta/Batch/Complete through the production helper returns
   frame invalidation + target reveal; FrameState marks dirty → build →
   presented; target initially off-screen; minimal reveal scrolls destination
   to show target at bottom in built `Frame`; active path/selection/scroll/
   history/view untouched; inactive view/history/search/hidden preserved;
   already-visible target does not scroll further.
2. `inactive_scan_rejects_stale_generations_and_grid_reveal_matches_rendering`
   — stale generation messages rejected without invalidating; grid-mode
   viewport geometry from `commander_inactive_viewport` reveals target row and
   built frame includes target; active pane view/scroll unchanged.
3. `frame_state_retries_unpresented_frames_and_counts_presented_frames`
   — dirty coalescing, build/present accounting, skipped/reconfigured surface
   retry retaining pending presentation without losing invalidation.

## Validation and preservation

- `cargo fmt --all -- --check`, `cargo check --offline --workspace --all-targets`,
  `cargo clippy --offline --workspace --all-targets -- -D warnings`,
  `cargo test --offline --workspace -- --test-threads=1` (**183 passed**:
  108 lib + 7 ZF-00 + 3 ZF-01 + 27 ZF-02 ops + 4 ZF-02 UI + 9 ZF-03 features +
  4 ZF-03 UI + 3 ZF-04-F1 isolation + 6 ZF-04 features + 5 ZF-04 UI +
  4 ZF-04-F2 + 3 ZF-04-F3), and `cargo build --release --locked --offline` all
  pass. Summary/hashes: [`probes/verification.txt`](probes/verification.txt),
  [`probes/cargo-test-summary.txt`](probes/cargo-test-summary.txt).
- Installed `/usr/bin/zet-files` remains ZF-03-F1 SHA-256
  `ef3f39fa27735a4408d0ec8a01e2d9d2d74e87544caac0d5696d052042d8f275`;
  default `inode/directory=folio.desktop`; `~/.cache/zet-files` absent. The
  F3 probe used isolated temp dirs only. Owner `bookmarks.json` hash stayed
  `6b44840a…`; current `session.json` hash `dd5012cf…` (mtime 13:39 before F3
  work, owned by the pre-existing owner app instance launched at 13:35).
- No merge, install, release, default-manager change or ZF-05 work performed.
