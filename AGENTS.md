# AGENTS.md — Working rules for ZET Files

These instructions derive from the owner-approved
[ZET Files charter](docs/ZET-FILES-GAMEPLAN.md) and the
[ZF-00 execution contract](docs/phases/ZF-00-NATIVE-FOUNDATION.md). They apply
to every change in this repository until the owner approves a new phase.

## Current milestone: ZF-02 (Safe File Operations Engine)

- ZET Files is now a **safe writable** native file manager, but every mutation
  must go through the authoritative engine in `src/ops/` (Plan → Inspect →
  Authorize → Revalidate → Execute → Record → Reconcile). Never add an
  independent filesystem mutation path in the UI, clipboard or DnD code.
- Implemented scope: create file/folder, rename, copy/move individual and
  multi-selection, recursive directories, freedesktop Trash and restore
  (virtual Trash view in the rail), boundary conflict resolution
  (Ask/Skip/Keep Both/explicitly authorized Replace), bounded async operation
  worker with progress/cancel/failure details, persistent journal receipts and
  non-destructive crash reconciliation, metadata/hardlink/sparse handling,
  bounded clipboard/DnD copy, and native dialogs + Operations center.
- Hard safety rules:
  - Never overwrite silently. `ConflictPolicy::Ask` is the UI default;
    `ReplaceAuthorized`/Replace conflict choice requires an explicit user
    decision. Destination publication uses `renameat2` `NOREPLACE` or
    `EXCHANGE` with identity/unchanged revalidation immediately before mutation.
  - Always revalidate source identity (device/inode/type) and destination
    conditions after any conflict prompt and immediately before staging or
    publishing. Verify source files are unchanged during copies.
  - Never follow symlinks while traversing or copying; recreate links as links.
    Reject FIFO/socket/device special files before mutation. Preserve
    hardlinks within an operation and sparse files where supported; preserve
    mode/timestamps/ownership (best effort)/xattrs and report what was not
    preserved.
  - Stage into hidden sibling temp artifacts in the destination parent; clean
    up our own staging on normal failure/cancel; on crash leave ambiguous
    artifacts untouched and report them in recovered receipts. Never perform
    automatic destructive cleanup of ambiguous recovery artifacts.
  - Cross-filesystem moves must publish and fsync the destination tree, then
    revalidate and remove source snapshots only after durability; preserve the
    source on any failure or cancellation. Never remove a source before a
    successful verified destination publication.
  - Reject recursive self-copy and moving a directory into a descendant.
  - Trash is freedesktop-compatible (`files/` + `info/*.trashinfo`, atomic
    rename on same filesystem, verified copy+publish+sync before source
    removal cross-filesystem; topdir `.Trash/$uid` or `.Trash-$uid`, home trash
    fallback). **Permanent irreversible deletion is out of scope**: no
    Empty Trash/permanent delete UI or API. Do not advertise undo; the journal
    is durable receipts, not a backup.
  - No elevated-privilege GUI operations. Elevated/root actions are not
    implemented.
- Preferences remain in `$XDG_CONFIG_HOME/zet-files/config.toml` (diagnostic
  override `ZET_FILES_CONFIG_DIR`). Operation journal/receipts live in
  `$XDG_STATE_HOME/zet-files/ops-journal.jsonl` (or `~/.local/state/zet-files`,
  diagnostic override `ZET_FILES_STATE_DIR`); Trash overrides use
  `ZET_FILES_TRASH_DIR` for isolated tests/probes/captures. Never store journal
  or Trash data in Omarchy/Hyprland config. Never touch the owner's real Trash
  or state during tests/probes — use isolated temp dirs.
- Do not add ZF-03 or later features (tabs/workspaces, bookmarks, session
  restore, quick/recursive search, MIME open-with, mounts/devices, archive
  extraction, previews, Git integration, AI, remote filesystems, default
  manager changes). Preserve ZF-00/ZF-01 functionality and visual language.
- Do not create fake controls or placeholder data. Every visible control,
  context-menu action, dialog and progress/cancel control must work; every
  count/byte/status must come from the filesystem, engine events or journal.
- Never modify Omarchy or Hyprland configuration, theme files, user directories
  outside explicitly requested operations, associations or the default file
  manager. The theme adapter reads `~/.local/state/omarchy/current/theme/colors.toml`
  (or read-only `ZET_FILES_THEME_DIR`) and never writes there.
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
  numbers must come from `tools/bench/run_benchmarks.py` or
  `tools/bench/bench_copy.py`. Use disposable `ZET_FILES_CONFIG_DIR`,
  `ZET_FILES_STATE_DIR` and `ZET_FILES_TRASH_DIR` for captures/probes so owner
  preferences, journal and Trash are not touched. Tests use isolated temporary
  fixtures only; never destructive-test personal files. If a capability is
  missing, record it honestly as blocked/unverified instead of simulating it.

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

- `src/ops/` — authoritative safe operation engine: types/journal/recovery,
  trash specification support, low-level no-follow copy/move primitives and
  bounded worker queue/conflict/progress events
- `src/fs/` — raw path model, metadata/formatting/sorting, places, scan worker
- `src/prefs.rs` — app-owned UI preferences (`config.toml`, atomic saves)
- `src/theme.rs` — Omarchy `colors.toml` parser, semantic palette, fallback
- `src/text.rs` — cosmic-text shaping, font loading, layout cache
- `src/icons.rs`, `assets/` — embedded vector icons and bundled OFL fonts
- `src/scene.rs`, `src/render.rs`, `src/shaders/` — display list + wgpu 30 renderer
- `src/state.rs`, `src/ui.rs` — navigation/history/selection/menu/dialog/conflict/ops/trash model, list+grid scene builder, hit testing
- `src/platform/` — AccessKit AT-SPI adapter, byte-safe URI/clipboard payloads
- `src/app.rs` — winit event loop, input, clipboard, drag/drop, capture, benchmark
- `tools/probes/` — cooperating GTK4/clipboard/a11y/theme probes (not shipped)
- `tools/zf-pointer/` — probe-only virtual pointer injector for pointer evidence
- `tools/capture/`, `tools/bench/` — reproducible capture/benchmark scripts
  (`run_zf02_captures.sh`, `bench_copy.py`, `run_benchmarks.py` with `--views list,grid`)
- `docs/evidence/zf02/` — ZF-02 captures, live operation probes, journal sample,
  explorer repeat benchmark and 1 GiB copy-vs-cp benchmark
- `docs/evidence/captures/`, `docs/evidence/zf01/` — accepted prior-phase evidence, preserved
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
