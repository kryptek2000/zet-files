# Zet Files

A file manager in the spirit of [Zet](https://github.com/kryptek2000/zet), the outcome-aware terminal.

Most file managers are plain. Zet Files is being built to feel like it belongs next to Zet on [Omarchy](https://omarchy.org): dark, sharp, keyboard-first, and aware of what you're actually doing with your files, not just where they sit.

## Current candidate: ZF-00B read-only native foundation

This branch (`feat/zf00-native-foundation`) implements the bounded **ZF-00B**
vertical slice from the approved
[game plan](docs/ZET-FILES-GAMEPLAN.md) and
[ZF-00 contract](docs/phases/ZF-00-NATIVE-FOUNDATION.md): a genuine native
Rust application with the owner-approved Signature Edition shell that browses
real local directories read-only. It is **not** a complete file manager and is
not installed as a default handler.

What is implemented:

- Native Wayland/Hyprland window built with **winit 0.31.0-beta.5 + wgpu 30 +
  cosmic-text 0.19** and an independent renderer (no ZET terminal internals,
  no Electron/Chromium/webview). See
  [ADR 0001](docs/adr/0001-native-ui.md).
- Signature Edition shell: ZET Files identity, Places navigation rail, Back
  and Up, clickable path breadcrumbs, virtualized details list (Name, Size,
  Modified, Type), collapsible Inspector with real metadata, compact status
  bar, focus rings, hover/selection states, and responsive wide/narrow layouts
  with overlay drawers.
- Real read-only filesystem model: raw `OsString` bytes preserved, invalid
  UTF-8/control/bidi characters escaped only for display, symlinks shown as
  symlinks and never followed recursively, disappearing entries reported as
  unknown metadata, distinct empty/loading/unreadable/missing states, and a
  single bounded background scan worker with generation-tagged batches and
  stale-result cancellation.
- Read-only Omarchy theme adapter: parses the live `colors.toml`, derives
  dark and light semantic palettes with contrast floors, supports installed
  themes and a safe Signature dark fallback for missing/malformed/incomplete
  themes. `F5` reloads the theme and directory (no config is ever modified).
- Native platform integration validated on the owner's Hyprland session:
  AccessKit AT-SPI accessibility tree with real actions, Wayland clipboard
  text/URI-list exchange, and drag-and-drop in both directions with
  cooperating GTK4 apps without copying files.
- Automated unit/integration tests over disposable Unix fixtures, GitHub
  Actions CI, reproducible capture tooling, and a repeatable benchmark for
  1k/10k/100k-entry directories.

## Build and run

Requirements: Linux with Rust 1.89+ (validated with 1.99.1), a Wayland session
(Hyprland on Omarchy), Vulkan or GLES drivers, and `pkg-config`/a C linker.
All Rust dependencies are pinned in `Cargo.lock`.

```bash
cargo build --release
./target/release/zet-files                 # open $HOME
./target/release/zet-files /some/directory # open a specific directory
./target/release/zet-files --help
```

Useful read-only diagnostics (no window):

```bash
./target/release/zet-files --print-theme   # resolved palette + fallback state
ZET_FILES_THEME_DIR=/usr/share/omarchy/themes/catppuccin ./target/release/zet-files --print-theme
```

Optional read-only overrides for probes: `ZET_FILES_THEME_DIR` points the
adapter at another Omarchy theme directory. The app never writes to it.

### Controls

| Input | Action |
|---|---|
| Up / Down | Move selection (list) or rail cursor (rail focused) |
| PageUp / PageDown, Home / End | Move selection / rail cursor by page or ends |
| Enter | Open the selected folder (only directories open) |
| Backspace or Alt+Up | Go to parent folder |
| Alt+Left | Go back in navigation history |
| Tab / Shift+Tab | Move keyboard focus between rail and file list |
| Ctrl+B | Toggle Places rail (drawer in narrow windows) |
| Ctrl+I | Toggle Inspector (overlay in narrow windows) |
| F5 | Refresh folder and reload Omarchy theme |
| Ctrl+C | Copy selected item's path (`text/uri-list` + UTF-8 `text/plain` when valid) |
| Drag a row | Drag selected item out as `text/uri-list` (read-only source) |
| Drag local folder/file onto window | Open dropped folder read-only, or open parent and select dropped file |
| Esc | Close an open drawer, clear transient message, cancel pending drag |
| Mouse | Click rows, rail places, crumbs, headers to sort, buttons, scrollbar, wheel scroll |

File opening/preview is intentionally not implemented in this slice; only
folders open. There are no create/rename/copy/move/delete/Trash features.

### Verification

```bash
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Probe and capture helpers live under `tools/` and are documented in
[`docs/evidence/README.md`](docs/evidence/README.md):

```bash
tools/capture/run_captures.sh                       # deterministic native captures
tools/probes/theme_probe.sh                         # palette/fallback/light/reload
python3 tools/bench/run_benchmarks.py --out docs/evidence/benchmarks
```

The ZF-00B closure report with gate-by-gate evidence is
[`docs/ZF-00-CLOSURE.md`](docs/ZF-00-CLOSURE.md), and the measured benchmark
results are in [`docs/evidence/benchmarks/SUMMARY.md`](docs/evidence/benchmarks/SUMMARY.md).

## Known limitations (ZF-00B)

- Read-only foundation: no file mutations, Trash, copy/move/paste, create,
  rename, delete, or drag-in copy. File opening/preview/media decoding is out
  of scope; double-clicking a file shows an honest status message.
- Only the details list presentation is implemented; grid view and other
  controls shown in the approved concept art are future direction, not inert
  UI here.
- `winit 0.31.0-beta.5` is a pinned pre-release: the stable 0.30 line lacks
  Wayland clipboard/drag-and-drop APIs. The dependency is isolated and
  documented in the ADR; monitor for the stable 0.31 release.
- Accessibility exposes the visible rows of the virtualized list (not all
  100k rows at once), plus container labels with counts. On Linux AT-SPI must
  be enabled by the assistive technology/session; the probe enables
  `org.a11y.Status.IsEnabled` at runtime only.
- Outgoing drag uses no custom drag icon; only `DndAction::Copy` is
  advertised, and ZET Files itself never performs the copy.
- Symlinked directories are displayed as symlinks with their target and are
  not entered from the list in this slice. Explicit navigation to a symlinked
  path (CLI/place/drop) is resolved by the kernel.
- Theme changes require `F5` (explicit refresh); no filesystem watcher in this
  milestone. Light theme is derived from the Omarchy light palette with
  contrast floors rather than hand-tuned per theme.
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

ZF-00B implementation candidate. Independent audit, owner live acceptance,
merge, installation and release require separate owner authorization. Expect
things to move quickly after that.

## License

MIT
