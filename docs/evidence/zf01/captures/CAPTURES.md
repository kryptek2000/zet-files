# ZF-01 native captures

All captures here were produced from the final candidate release binary (`ac129f4cedf9036b0a74bae22169924a47360bf69710fc23166540a81ed35b4e`).
Offscreen captures were rendered through the real wgpu renderer by `tools/capture/run_zf01_captures.sh` with isolated `ZET_FILES_CONFIG_DIR`; live captures are grim screenshots of the real Hyprland window (1920×1080 physical/1.5 scale).
Approved reference PNGs under `docs/design/assets/` were not modified (grid SHA-256 `8097f7d456b86fb7ba0fbf932d3f24ca9e4fdfa1354c1bd4bdf04ae949fb22c0`, list `579c1751a93fff3c3a97381dfc4fcc0e6a8097dc71c473dc78010eb361a67adf`).

## Offscreen deterministic captures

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

## Live compositor captures (final release binary)

- `live-click-path-pill-edit.png`
- `live-context-open-folder.png`
- `live-dnd-incoming-result.png`
- `live-dnd-outgoing.png`
- `live-dnd-oversized-rejected.png`
- `live-dnd-too-many-entries-rejected.png`
- `live-wide-doubleclick-folder-catppuccin.png`
- `live-wide-grid-catppuccin.png`
- `live-wide-grid-copied-paths.png`
- `live-wide-grid-hidden-catppuccin.png`
- `live-wide-grid-menu-empty-catppuccin.png`
- `live-wide-grid-menu-multi-catppuccin.png`
- `live-wide-grid-multi-catppuccin.png`
- `live-wide-home-rail-catppuccin.png`
- `live-wide-list-catppuccin.png`
- `live-wide-list-hidden-catppuccin.png`
- `live-wide-list-inspected-catppuccin.png`
- `live-wide-list-sorted-size-catppuccin.png`
- `live-wide-menu-copy-folder-path.png`
- `live-wide-menu-select-all.png`
- `live-wide-path-edit-catppuccin.png`
- `live-wide-path-error-catppuccin.png`
- `live-wide-path-paste-bounded.png`
- `live-wide-path-pasted-navigation.png`
- `live-wide-restart-persisted-catppuccin.png`

Live captures use /tmp/opencode/zf01-live fixtures and the real repository directory for offscreen captures; counts and metadata are computed from the real filesystem. See `../probes/preferences-navigation-selection.txt` for exact action transcripts.
