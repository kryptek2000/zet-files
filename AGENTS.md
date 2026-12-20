# AGENTS.md — Working rules for ZET Files

These instructions derive from the owner-approved
[ZET Files charter](docs/ZET-FILES-GAMEPLAN.md) and the
[ZF-00 execution contract](docs/phases/ZF-00-NATIVE-FOUNDATION.md). They apply
to every change in this repository until the owner approves a new phase.

## Current milestone: ZF-01 (Native Explorer & Signature Refinement)

- The application is a **read-only** native explorer. It must not create,
  rename, move, copy, delete or chmod browsed files; there are no write
  operations, Trash, file-mutation clipboard paste or drag-in copy features.
- ZF-01 scope: Signature Edition list **and grid** views with a functional
  toggle; real read-only context menus (file/folder/empty area) including
  keyboard access (Shift+F10 / ContextMenu, arrows, Enter, Esc); Back/Forward
  history, editable path bar, Home/Up/Refresh; dotfiles hidden by default with
  Ctrl+H and a discoverable eye toggle with accurate visible/hidden counts;
  single/multi-selection (Ctrl-click, Shift-click, Ctrl+A, keyboard); compact
  rows, narrower rail/Inspector, multi-select Inspector summary; responsive
  narrow layouts; and remembered view/UI preferences.
- Incoming clipboard, dragged and pasted payloads must be read with the hard
  byte/entry caps in `src/platform/data.rs`; never call winit's unbounded
  `try_as_uris`/`try_as_string`/`try_as_bytes` helpers on external data.
- Sorting happens on the scan worker. Keep retained sort keys in the UI's
  current display order, never sort large directories on the UI thread, and
  encode both generation and content revision in accessibility row node ids
  so stale actions are rejected.
- Application-owned preferences live only in
  `$XDG_CONFIG_HOME/zet-files/config.toml` (default `~/.config/zet-files/`,
  diagnostic override `ZET_FILES_CONFIG_DIR`), written atomically. Never store
  bookmarks, history, filesystem data or Omarchy/Hyprland settings there.
- Do not add persistent tabs/workspaces, bookmarks, live indexing, file
  watchers, Git integration, ZET Bridge, AI, media preview engines, remote
  filesystems, daemon components, or default-file-manager registration.
- Do not create fake controls or placeholder data. Every visible control and
  every context-menu action must work; every count, size, permission,
  timestamp, path and project entry must come from the filesystem or real
  environment.
- Never modify Omarchy or Hyprland configuration, theme files, user
  directories, associations or the default file manager. The theme adapter
  reads `~/.local/state/omarchy/current/theme/colors.toml` (or the documented
  read-only `ZET_FILES_THEME_DIR` diagnostic override) and never writes there.
- Do not import or depend on ZET terminal internals (`zet-term`, `zet-pty`,
  `zet-gpu`). ZET Files works standalone with no ZET installation.

## Engineering rules

- **Rust native only.** No Electron, Chromium, webview, browser UI, Python or
  shell in the application runtime. Probe/benchmark helper scripts live under
  `tools/` and are not part of the binary.
- **Raw bytes are identity.** Keep `OsString`/`PathBuf` bytes for every path
  and filename. Never use a lossily converted display string for filesystem
  access. Escaped display output lives in `fs::sanitize_os_str`.
- **No filesystem IO on the UI thread.** Directory enumeration and metadata
  reads run in the bounded scan worker (`src/fs/scan.rs`) and arrive as
  generation-tagged batches over a bounded channel. Stale generations are
  stopped and ignored. Symlinks are never followed recursively.
- **Virtualized rendering.** Only visible rows are laid out, shaped and
  uploaded each frame. Scene building is a pure function of state + fonts
  (`src/ui.rs`), and the renderer (`src/render.rs`) consumes that display list.
- **Theme following.** Use semantic palette tokens from `src/theme.rs`; never
  hardcode raw colours in UI code. Keep the Signature dark fallback and light
  theme contrast floors green in tests when changing tokens.
- **No headless claims about Wayland.** `cargo test` runs headless on CI and
  proves parsing/state/scene logic, not compositor behaviour. Real Wayland,
  theme, clipboard, drag/drop, accessibility and performance evidence must be
  captured on the owner's Hyprland session and recorded under
  `docs/evidence/`.
- **No fake evidence.** Screenshots must be captured from the release binary
  (compositor `grim` or the documented offscreen renderer capture); benchmark
  numbers must come from `tools/bench/run_benchmarks.py`. Use a disposable
  `ZET_FILES_CONFIG_DIR` for captures/probes so owner preferences are not
  touched. If a capability is missing, record it honestly as
  blocked/unverified instead of simulating it.

## Required checks before every push

```bash
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

All four must pass on the exact commit pushed. CI
(`.github/workflows/ci.yml`) runs the same commands plus a release build and a
headless `--print-theme` smoke check.

## Repository layout

- `src/fs/` — raw path model, metadata/formatting/sorting, places, scan worker
- `src/prefs.rs` — app-owned UI preferences (`config.toml`, atomic saves)
- `src/theme.rs` — Omarchy `colors.toml` parser, semantic palette, fallback
- `src/text.rs` — cosmic-text shaping, font loading, layout cache
- `src/icons.rs`, `assets/` — embedded vector icons and bundled OFL fonts
- `src/scene.rs`, `src/render.rs`, `src/shaders/` — display list + wgpu 30 renderer
- `src/state.rs`, `src/ui.rs` — navigation/history/selection/menu model, grid+list scene builder, hit testing
- `src/platform/` — AccessKit AT-SPI adapter, byte-safe URI/clipboard payloads
- `src/app.rs` — winit event loop, input, clipboard, drag/drop, capture, benchmark
- `tools/probes/` — cooperating GTK4/clipboard/a11y/theme probes (not shipped)
- `tools/zf-pointer/` — probe-only virtual pointer injector for pointer evidence
- `tools/capture/`, `tools/bench/` — reproducible capture/benchmark scripts
  (`run_zf01_captures.sh` and `--views list,grid` for ZF-01)
- `docs/evidence/zf01/` — ZF-01 captures, live probes and 100k benchmark comparison
- `docs/adr/` — architecture decisions; `docs/evidence/` — recorded evidence

## Stack decision guardrails

The approved foundation is winit + wgpu + cosmic-text with a custom renderer
and AccessKit for AT-SPI (see `docs/adr/0001-native-ui.md`). If a future
change needs a different UI stack, stop and record the evidence in an ADR and
request an owner architectural decision before switching.

## Git and scope discipline

- Work on a feature branch, commit small focused changes with imperative
  messages, push regularly and keep the pull request draft until the candidate
  is complete. Do not merge, install system-wide, change default handlers or
  cut a release without separate owner authorization.
- Leave the approved visual references under `docs/design/assets/` untouched;
  verify their SHA-256 values if the docs change (grid
  `8097f7d456b86fb7ba0fbf932d3f24ca9e4fdfa1354c1bd4bdf04ae949fb22c0`, list
  `579c1751a93fff3c3a97381dfc4fcc0e6a8097dc71c473dc78010eb361a67adf`).
- Report unverified hardware/compositor checks honestly in closure reports;
  never sign off your own work as the independent auditor.
