# Zet Files

A file manager in the spirit of [Zet](https://github.com/kryptek2000/zet), the outcome-aware terminal.

Most file managers are plain. Zet Files is being built to feel like it belongs next to Zet on [Omarchy](https://omarchy.org): dark, sharp, keyboard-first, and aware of what you're actually doing with your files, not just where they sit.

## Current candidate: ZF-01 Native Explorer & Signature Refinement

This branch (`feat/zf01-native-explorer`) builds on the approved ZF-00B
read-only foundation with the **ZF-01 Native Explorer** milestone from the
[game plan](docs/ZET-FILES-GAMEPLAN.md) and
[ZF-00 contract](docs/phases/ZF-00-NATIVE-FOUNDATION.md): a polished,
fully navigable native Signature Edition explorer that remains strictly
read-only. It is **not** installed as a default handler.

What is implemented:

- Native Wayland/Hyprland window built with **winit 0.31.0-beta.5 + wgpu 30 +
  cosmic-text 0.19** and an independent renderer (no ZET terminal internals,
  no Electron/Chromium/webview). See [ADR 0001](docs/adr/0001-native-ui.md).
- Signature Edition shell with **List and Grid views**: functional segmented
  toggle, virtualized rows/cards for 100k-entry directories, narrower Places
  rail and Inspector, compact rows, prioritized Name/Size/Modified/Type
  columns, subtle header separators, gradient selection and focus rings,
  multi-selection check badges, hover states and Omarchy dark/light palettes.
- Real read-only **context menus** for entries and empty space: Open folder
  (folders only), Inspect, Copy path / Copy N paths, Refresh, Copy folder path,
  Select all, Show/Hide hidden files and Switch view. Keyboard accessible via
  `Shift+F10` / `ContextMenu`, arrow keys, `Home`/`End`, `Enter`, `Esc`.
- **Navigation**: Back and Forward history, Up, sidebar Home/places, clickable
  breadcrumbs, Refresh (`F5`/`Ctrl+R`), and an editable path/address bar
  (`Ctrl+L` or click the path pill) accepting absolute paths, relative paths,
  `~`/`~/…`, bounded clipboard paste (`Ctrl+V`), with visible syntax errors
  and honest missing/unreadable path states.
- **Hidden files** hidden by default with `Ctrl+H` and a top-bar eye toggle;
  visible/hidden counts are computed from the real scan and reported in the
  status bar, Inspector and accessibility labels.
- **Selection**: single, Ctrl-click toggle, Shift-click range, `Ctrl+A`,
  keyboard arrows (`Shift` extends), `Space` toggle, accurate counts and a
  multi-select Inspector summary (kinds, location, file bytes, unknown sizes).
- **Off-UI-thread sorting**: the scan worker retains sort keys in display
  order and returns O(n) permutations for header changes; the UI thread never
  compares keys for large directories. Selection follows raw filename
  identities across sorts, filters, refreshes and view switches.
- **Application-owned preferences** in `$XDG_CONFIG_HOME/zet-files/config.toml`
  (default `~/.config/zet-files/config.toml`): remembered view, hidden
  visibility, sort column/direction and docked rail/Inspector state, saved
  atomically. `ZET_FILES_CONFIG_DIR` overrides the directory for probes and
  captures; no Omarchy/Hyprland configuration is ever touched.
- Real read-only filesystem model from ZF-00B: raw `OsString` bytes preserved,
  invalid UTF-8/control/bidi characters escaped only for display, symlinks
  shown as symlinks and never followed recursively, disappearing entries
  reported as unknown metadata, distinct empty/hidden-only/loading/unreadable/
  missing states, bounded scan worker with generation-tagged batches and
  stale-result cancellation.
- Bounded incoming clipboard, path-paste and drag-and-drop payloads (64 KiB
  byte cap, 256-URI cap, 4 KiB path-paste cap) and generation+revision-encoded
  accessibility row nodes so stale actions are rejected.
- Read-only Omarchy theme adapter with dark/light semantic palettes, contrast
  floors, installed themes and Signature fallback; `F5` reloads theme + folder.
- AccessKit AT-SPI accessibility tree with navigation/view/hidden/path/menu
  actions, multi-select states, Inspector summaries and visible virtualized
  rows.
- Automated unit/integration tests over disposable Unix fixtures, GitHub
  Actions CI, reproducible capture tooling, and a repeatable benchmark for
  1k/10k/100k-entry directories in list and grid views.

## Build and run

Requirements: Linux with Rust 1.89+ (validated with 1.99.1), a Wayland session
(Hyprland on Omarchy), Vulkan or GLES drivers, and `pkg-config`/a C linker.
All Rust dependencies are pinned in `Cargo.lock`.

```bash
cargo build --release
./target/release/zet-files                 # open $HOME (list view default)
./target/release/zet-files /some/directory # open a specific directory
./target/release/zet-files --view grid     # session override; toggle in UI to save
./target/release/zet-files --show-hidden   # session override; Ctrl+H toggles
./target/release/zet-files --help
```

Useful read-only diagnostics (no window):

```bash
./target/release/zet-files --print-theme   # resolved palette + fallback state
ZET_FILES_THEME_DIR=/usr/share/omarchy/themes/catppuccin ./target/release/zet-files --print-theme
ZET_FILES_CONFIG_DIR=/tmp/zet-cfg ./target/release/zet-files --capture /tmp/out.png \
  --view grid --select-index 0 /some/directory
```

Optional read-only overrides for probes: `ZET_FILES_THEME_DIR` points the
theme adapter at another Omarchy theme directory; `ZET_FILES_CONFIG_DIR`
isolates application preferences. The app never writes to the theme directory.

### Controls

| Input | Action |
|---|---|
| Arrow keys | Move primary selection (view-aware in list/grid) or rail cursor when rail focused |
| Shift+Arrows / Shift+click | Extend contiguous range selection from anchor |
| Ctrl+click / Space | Toggle selection of clicked/primary item |
| Ctrl+A | Select all visible items (or all text while editing the path) |
| PageUp / PageDown, Home / End | Move by page / first-last item (Shift extends); Alt+Home goes Home |
| Enter | Open selected folder (only directories open) |
| Backspace or Alt+Up | Go to parent folder |
| Alt+Left / Alt+Right | Back / Forward in navigation history |
| Ctrl+L or click path pill | Edit path/address bar; Enter navigates, Esc cancels, Ctrl+V pastes bounded text |
| Ctrl+H | Show/hide dotfiles (persisted) |
| Shift+F10 or ContextMenu | Open the real context menu for the primary item or empty area |
| Menu Up/Down/Home/End + Enter | Navigate and invoke context menu actions |
| Tab / Shift+Tab | Move keyboard focus between rail and file list |
| Ctrl+B | Toggle Places rail (drawer in narrow windows; dock preference persisted) |
| Ctrl+I | Toggle Inspector (overlay in narrow windows; dock preference persisted) |
| Ctrl+R or F5 | Refresh folder and reload Omarchy theme |
| Ctrl+C | Copy selected path(s) as `text/uri-list` (+ UTF-8 `text/plain` when valid) |
| Drag selected row(s) | Drag out as read-only `text/uri-list` source |
| Drag local folder/file onto window | Open dropped folder read-only, or open parent and select dropped file |
| Esc | Close context menu, cancel path edit, close drawer, clear toast, cancel drag |
| Mouse | Click/right-click rows or grid cards, rail places, crumbs, sort headers, view/hidden/refresh buttons, scrollbar, wheel |

File opening/preview is intentionally not implemented in this slice; only
folders open. There are no create/rename/copy/move/delete/Trash features and
context menus never expose inert or fake actions.

### Preferences

Saved atomically to `$XDG_CONFIG_HOME/zet-files/config.toml` (fallback
`~/.config/zet-files/config.toml`) only for real UI preferences:

```toml
view = "list"          # or "grid"
show_hidden = false
sort_column = "name"   # name | size | modified | type
sort_descending = false
rail_docked = true
inspector_docked = true
```

Missing or malformed values fall back to defaults; unknown keys are ignored.
Session flags `--view`/`--show-hidden` do not write the file unless you change
a persisted control in the UI.

### Verification

```bash
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Probe and capture helpers live under `tools/` and are documented in
[`docs/evidence/zf01/README.md`](docs/evidence/zf01/README.md) (ZF-00 helpers
remain in [`docs/evidence/README.md`](docs/evidence/README.md)):

```bash
tools/capture/run_zf01_captures.sh                  # ZF-01 deterministic captures
tools/probes/theme_probe.sh                         # palette/fallback/light/reload
python3 tools/bench/run_benchmarks.py --out docs/evidence/zf01/benchmarks \
  --sizes 100000 --views list,grid --baseline-summary docs/evidence/benchmarks/summary.json
```

ZF-00 evidence and closure live in
[`docs/ZF-00-CLOSURE.md`](docs/ZF-00-CLOSURE.md) and
`docs/evidence/`; ZF-01 evidence and comparison live under
[`docs/evidence/zf01/`](docs/evidence/zf01/README.md).

## Known limitations (ZF-01)

- Read-only explorer: no file mutations, Trash, copy/move/paste, create,
  rename, delete, or drag-in copy. File opening/preview/media decoding is out
  of scope; only folders open and opening a file shows an honest message.
- Search, pinned project lists, custom window chrome buttons and per-file-type
  icon art shown in the concept mockups are future direction; all controls
  present in this build are functional (view toggle, hidden toggle, refresh,
  Back/Forward/Up, Inspector/rail toggles, context menus).
- `winit 0.31.0-beta.5` is a pinned pre-release: the stable 0.30 line lacks
  Wayland clipboard/drag-and-drop APIs. The dependency is isolated and
  documented in the ADR; monitor for the stable 0.31 release.
- Accessibility exposes the visible rows/cards of the virtualized list/grid
  (not all 100k rows at once), plus container labels with counts. Row actions
  encode navigation generation + content revision and reject stale actions.
  On Linux AT-SPI must be enabled by the assistive technology/session; probes
  enable `org.a11y.Status.IsEnabled` at runtime only and reset it.
- Outgoing drag uses no custom drag icon; only `DndAction::Copy` is
  advertised, and ZET Files itself never performs the copy.
- Symlinked directories are displayed as symlinks with their target and are
  not entered from the list in this slice. Explicit navigation to a symlinked
  path (CLI/place/drop/path bar) is resolved by the kernel.
- Theme changes require `F5` (explicit refresh); no filesystem watcher or
  directory watcher in this milestone.
- Path paste/non-UTF-8 editing: the path editor is UTF-8 text; an unmodified
  non-UTF-8 current path keeps its exact raw bytes, but editing/pasting a
  non-UTF-8 filename through the text field is rejected honestly.
- System fallback fonts (CJK/emoji/Arabic/Hebrew/Devanagari/Thai/Armenian/
  Georgian) are loaded from standard system paths when present; only Noto
  Sans and JetBrains Mono are bundled, so glyph coverage for other scripts
  depends on installed Noto fonts.
- Benchmark cold-cache startup requires root page-cache dropping and remains
  unverified here; warm and first-run measurements plus idle CPU/RSS are
  recorded honestly in the benchmark summary.
- X11 and non-Hyprland Wayland compositors are not validated in this slice;
  Hyprland/Omarchy on Wayland is the first target.

## Status

ZF-01 implementation candidate. Independent audit, owner live acceptance,
merge, installation and release require separate owner authorization.

## License

MIT
