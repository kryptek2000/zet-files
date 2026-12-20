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
