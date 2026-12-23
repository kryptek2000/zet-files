# ZF-00B probes

These helpers gather real native evidence on a live Hyprland session. They
are never shipped in the application binary and are not run by headless CI.

- `theme_probe.sh` — `--print-theme` across the live Omarchy theme, installed
  `catppuccin` dark/light themes, missing/malformed/incomplete fixtures and a
  dark→light reload of a disposable copy. Never touches Omarchy directories.
- `gtk_drop_target.py <log>` — cooperating GTK4 drop target accepting
  `text/uri-list`; logs URIs and never copies files.
- `gtk_drag_source.py <file-uri> <log>` — cooperating GTK4 drag source
  advertising one `text/uri-list` entry.
- `a11y_probe.py` — dumps the live AccessKit/AT-SPI tree of the running
  `zet-files` app and can invoke a named action (`--click-role button
  --click-name Up` or `--select-row README.md`). Enable accessibility for the
  session first (runtime property, not persisted):

  ```bash
  gdbus call --session --dest org.a11y.Bus --object-path /org/a11y/bus \
    --method org.freedesktop.DBus.Properties.Set org.a11y.Status IsEnabled '<true>'
  python3 tools/probes/a11y_probe.py --max-depth 4 --click-role button --click-name Up
  ```

- Clipboard exchange uses `wl-copy` / `wl-paste` (cooperating Wayland
  clients) with `zet-files --probe-clipboard-read` and the live `Ctrl+C`
  action; transcripts are recorded in `docs/evidence/probes/`.
- Pointer/DnD automation uses `tools/zf-pointer` and `wtype`.

## ZF-03 / ZF-04 live and native probes

- `zf03_live_probe.sh [EVIDENCE_DIR]` — nested headless Sway ZF-03 interaction
  probe (tabs, bookmarks, search, Open With, properties, archive extraction,
  conflict handling).
- `zf04_live_probe.sh [EVIDENCE_DIR]` — nested headless Sway ZF-04 interaction
  probe: Lens image/zoom/source/Markdown/PDF/audio/video, Instant Navigator
  fuzzy/content/hidden toggle/result navigation, Command Palette grid/list/
  Commander commands, lazy real thumbnails, Commander cross-pane engine copy,
  pane focus switch and persisted Commander session restore. Isolated
  config/state/Trash/cache; real `wtype` virtual keyboard input and `grim`
  screenshots.
- `zf04_native_probe.sh [OUT_DIR]` — native Omarchy/Hyprland session probe:
  launches the release binary with the real Vulkan renderer under an isolated
  config/state/Trash/cache, verifies active-window focus before each `wtype`
  key, opens Instant Navigator and Command Palette, executes the real
  “Toggle ZET Commander” palette item via the native AT-SPI click action, and
  dumps the accessible Commander/divider/pane/item nodes. It records that the
  owner config and default handler remain unchanged and never takes a
  whole-desktop screenshot.

- `zf04_f1_isolation_probe.sh [OUT_DIR]` — focused ZF-04-F1 security repair
  probe: exercises the release preview/thumbnail workers under Landlock with
  ffmpeg concat sibling/symlink/absolute/file-URL external references, selected
  normal video/PDF decoding, and fail-closed invalid-workspace notices.

- `zf04_f2_live_probe.py [--binary ...] [--out docs/evidence/zf04-f2]` — live
  native Hyprland verification for ZF-04-F2 using disposable fixtures,
  isolated config/state/Trash/cache, real AT-SPI actions, `wtype` keyboard and
  `tools/zf-pointer` wheel events: verifies Commander copy/move pane refresh
  and ZET Lens scroll direction, boundaries, explorer non-scroll, modal wheel
  isolation and system scroll preference recording.

- `zf04_f3_live_probe.py [--binary ...] [--out docs/evidence/zf04-f3]` — live
  native Hyprland rendered-frame verification for ZF-04-F3 using disposable
  fixtures and isolated app dirs: captures before/strict-after `grim` frames
  for Commander copy and move without any pointer/click/focus/navigation input
  after the transfer shortcut, checks that the off-screen destination target is
  automatically revealed/selected in the rendered destination pane while the
  active pane scroll/selection stays preserved, saves secondary clean frames,
  and samples idle CPU ticks to confirm no continuous polling.

## ZF-05 Power Organization live probe

- `zf05_live_probe.py [--binary ...] [--out docs/evidence/zf05]` — native
  Hyprland verification using disposable fixtures and isolated
  config/state/Trash/cache. Exercises the Places rail wheel direction, bounds,
  touchpad-style pixel accumulation and modal isolation with real
  `zf-pointer` events; then drives the release binary with AT-SPI actions and
  `wtype` keys through all six Power Organization workspaces: Batch Rename
  preview + real engine confirmation, Commander Compare with verified content
  and bounded diff, Duplicate Finder hardlink distinction + explicitly checked
  Trash, Storage treemap scan/drill-down, Smart Collections explicit paths/tag/
  saved-search resolution, and Advanced Recovery batch reversal + verified
  copied-target Trash. It captures real `grim` frames for each workspace and
  records AT-SPI snapshots/results JSON. If the output is DPMS-off it wakes it at
  runtime (no config change); pointer coordinates adapt to the current monitor
  scale/extent. `tools/zf-pointer scroll-pixel` provides high-resolution
  touchpad-style axis events (`AxisSource::Finger`) for the accumulation check.
- `zf05_nested_hyprland_probe.sh [BINARY] [OUT_DIR]` — fallback runner used for
  final ZF-05 evidence while the owner's display session was locked: launches
  real Hyprland 0.57.2 (Wayland backend) nested in a disposable headless Sway
  1.12 output at 1280×720 with temp-only config and runs `zf05_live_probe.py`
  against it. Includes a temp `LD_PRELOAD` compatibility shim capping only
  `xdg_wm_base` v6→v5 for Sway; the tested release binary and all actual
  `hyprctl`/`wtype`/`zf-pointer`/`grim`/AT-SPI paths are unchanged. Never
  touches owner config/state/Trash/cache.
