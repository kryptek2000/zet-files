# ZF-02 native captures

All 53 captures were produced from the final candidate release binary (`target/release/zet-files`, SHA-256 `a1e18a81a664011f3e76a693b4c14ee3c775b40c224d80bcdadf6506a334e1b3`).
29 are deterministic offscreen wgpu renderer captures from `tools/capture/run_zf02_captures.sh` (isolated config/state/trash); 24 are live Hyprland `grim` screenshots of the real window at 1920×1080 / scale 1.5.

## Offscreen explorer/state captures

- `narrow-560x600-grid-minimum.png`
- `narrow-560x600-list-minimum.png`
- `narrow-760x860-grid-light.png`
- `narrow-760x860-grid.png`
- `narrow-760x860-list.png`
- `narrow-grid-inspector-overlay.png`
- `narrow-grid-rail-overlay.png`
- `scale-100-grid.png`
- `scale-200-grid.png`
- `state-empty-grid.png`
- `state-empty-list.png`
- `state-hidden-only-grid.png`
- `state-hostile-names-grid.png`
- `state-hostile-names-list.png`
- `state-missing-list.png`
- `state-permission-denied-grid.png`
- `wide-grid-catppuccin-dark.png`
- `wide-grid-catppuccin-light.png`
- `wide-grid-current-omarchy.png`
- `wide-grid-hidden-catppuccin.png`
- `wide-grid-menu-entry.png`
- `wide-grid-multi-catppuccin.png`
- `wide-grid-multi-light.png`
- `wide-grid-signature-fallback.png`
- `wide-list-catppuccin-dark.png`
- `wide-list-catppuccin-light.png`
- `wide-list-menu-empty.png`
- `wide-list-menu-entry-light.png`
- `wide-list-multi-catppuccin.png`

## Live operation/UI captures (final binary)

- `live-conflict-dialog.png`
- `live-conflict-keepboth-ops.png`
- `live-conflict-replace-dialog.png`
- `live-conflict-replace-ops.png`
- `live-copy-cancelled.png`
- `live-copy-ops-center.png`
- `live-copy-progress-active.png`
- `live-copy-toast.png`
- `live-crash-recovery-ops.png`
- `live-crash-recovery-toast.png`
- `live-dnd-copy-incoming.png`
- `live-external-clipboard-paste-ops.png`
- `live-new-file-dialog.png`
- `live-new-file-ops-center.png`
- `live-new-folder-dialog.png`
- `live-rename-dialog.png`
- `live-rename-ops-center.png`
- `live-restore-ops.png`
- `live-trash-empty-after-restore.png`
- `live-trash-ops.png`
- `live-trash-restore-menu.png`
- `live-trash-view.png`
- `live-wide-empty-menu.png`
- `live-wide-list-catppuccin.png`

Live captures show: wide list/empty menu, New File dialog + completed receipt, New Folder dialog,
Rename dialog + receipt, copy toast + copy receipt, conflict dialog for multi/move copy with
Keep Both and Replace resolutions, Trash receipt/view/restore menu/restore receipt/empty Trash,
external clipboard URI-list paste receipt, incoming GTK drag-and-drop copy, active 800 MiB copy
progress with Cancel, Cancelled receipt with preserved source, crash recovery toast and reunited
Operations center with retained staging artifact reported, and recovered journal receipts.
See `../probes/operations-probes.txt`, `../probes/live-transcript.txt` and `../probes/live-ops-journal.jsonl`.
