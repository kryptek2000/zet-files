# AGENTS.md — Working rules for ZET Files

These instructions derive from the owner-approved
[ZET Files charter](docs/ZET-FILES-GAMEPLAN.md) and the
[ZF-00 execution contract](docs/phases/ZF-00-NATIVE-FOUNDATION.md). They apply
to every change in this repository until the owner approves a new phase.

## Current milestone: ZF-05 (Power Organization)

- ZF-05 Power Organization is now authorized:
  - ZET Batch Rename workspace with find/replace (optional regex), prefix/suffix,
    sequential numbering, filename/extension transforms, case conversion, live
    dry-run preview, collision/invalid/unchanged detection and explicit plan
    confirmation; chains/cycles are safely staged without silent overwrites;
    execution and receipts use the authoritative `src/ops/` engine.
  - ZET Compare integrated with Commander and Command Palette: read-only
    side-by-side directory/file comparison (identical/changed/left-only/
    right-only/unknown), metadata and optional verified content comparison,
    bounded text diffs, binary equality without fake text diffs, explicit
    copy/move through the engine only.
  - Duplicate Finder: explicit roots, bounded cancellable size grouping then
    content hashing/equality verification, hardlink distinction, Lens/Explorer
    inspection, explicit selection to Trash through the engine with identity and
    content revalidation; never auto-delete or auto-select copies for cleanup.
  - Storage Intelligence: bounded cancellable scoped scan, hierarchical
    treemap, largest files/folders, logical vs allocated sizes, file-type
    breakdown, drill-down/reveal and honest partial results; account for
    hardlinks, sparse files, symlinks and filesystem boundaries; no background
    whole-disk index.
  - Smart Collections: app-owned raw-byte path metadata with schema version and
    atomic persistence under XDG config, user collections, custom tags, saved
    searches and reusable filename/extension/size/date filters; Places rail
    integration; safe missing-target/malformed-metadata reconciliation after
    ZET-managed operations; never write tags/metadata into user files.
  - Advanced Recovery: journal-backed narrow reversal of rename, move, batch
    rename and copy via explicitly authorized Trash of verified copied targets;
    preserve Trash restore; verify identities/content/destination conditions
    and refuse unsafe reversals with conflicts. Never advertise universal undo.
- Preserve all ZF-00 through ZF-04 behavior and Signature Edition visual
  language; organize advanced tools as cohesive workspaces/dialogs instead of
  overcrowding the explorer. Every visible control must work with real data.

- ZET Files is a **safe writable** native everyday file manager; every
  filesystem mutation must go through the authoritative engine in `src/ops/`
  (Plan → Inspect → Authorize → Revalidate → Execute → Record → Reconcile).
  Never add an independent filesystem mutation path in the UI, clipboard, DnD
  or archive/device helpers.
- Preserved ZF-02 scope: create file/folder, rename, copy/move individual and
  multi-selection, recursive directories, freedesktop Trash and restore,
  boundary conflict resolution (Ask/Skip/Keep Both/explicitly authorized
  Replace), bounded async operation worker with progress/cancel/failure
  details, persistent journal receipts and non-destructive crash
  reconciliation, metadata/hardlink/sparse handling, bounded clipboard/DnD
  copy, native dialogs and Operations center.
- Preserved ZF-03 scope: native tabs with per-tab directory/history/selection/
  scroll/view and persistent session restore (missing locations fail honestly);
  persistent bookmarks and recent locations in XDG config; bounded cancellable
  quick filename search that only filters authoritative entries; XDG default
  open/Open With without shell execution; properties dialog with async
  cancellable directory sizing; discovered mounted/block devices and UDisks2
  mount/unmount/eject (no elevated helpers; block unmount/eject during active
  operations); bounded TAR/TGZ/ZIP browsing and safe extraction through the
  operation engine; native application ID `org.zetfiles.ZetFiles`, desktop
  entry, icon, Arch PKGBUILD and isolated packaging verification. Search
  results and archive listings are never authority for mutations; the engine
  always resolves raw paths and conflicts.
- ZF-04 scope added: dual-pane ZET Commander with independent pane state,
  focus/divider persistence, automatic post-copy/move refresh of affected panes
  against actual filesystem state (both panes same directory, partial success/
  failure, preserved focus/history/view/scroll/unaffected selection, stale scan
  generation rejection), automatic minimal reveal of transferred targets in
  the inactive pane when they sort outside the visible rows, and render
  invalidation/frame-presentation retry so visual frames update without input;
  cross-pane Copy/Move submitted through the authoritative `src/ops/` engine;
  read-only ZET Lens previews for images,
  text/source, Markdown, PDF and optional audio/video via isolated constrained
  child workers (`--preview-worker`/`--thumbnail-worker`, rlimits, no_new_privs,
  network-denying seccomp, kernel Landlock filesystem allowlist for the exact
  selected input + trusted runtime + private 0700 workspace, fail-closed when
  isolation cannot be established, bounded output/timeout, stale/cancel
  rejection; no scripts, HTML execution, external resources or network); lazy
  bounded real thumbnails with
  metadata/identity-keyed disk cache under `$XDG_CACHE_HOME/zet-files/thumbnails`;
  Instant Navigator fuzzy-name and scoped recursive filename/content search
  with explicit roots, hidden preference, exclusions, incremental progress,
  cancellation, depth/entry/byte/result/concurrency bounds, symlink-loop
  prevention and no persistent index; searchable contextual Command Palette of
  real supported commands with shortcut labels and AccessKit focus/action
  support. Previews, thumbnails and Navigator results are read-only navigation
  hints and never mutation authority.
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
  `ZET_FILES_TRASH_DIR` for isolated tests/probes/captures. Thumbnail cache
  lives in `$XDG_CACHE_HOME/zet-files/thumbnails` (diagnostic override
  `ZET_FILES_CACHE_DIR`): bounded 512 files / 16 MiB disk, 128 entries /
  24 MiB memory, metadata/identity-keyed invalidation. Never store journal,
  navigator index or Trash data in Omarchy/Hyprland config. Never touch the
  owner's real Trash, cache or state during tests/probes/captures — use
  isolated temp dirs.
- Do not begin ZF-06 or later features (Git intelligence, AI, remote transport/
  SFTP/SMB, multi-window, speculative indexing, permanent deletion, batch
  automation beyond explicit plans). Preserve ZF-00/ZF-01/ZF-02/ZF-03/ZF-04
  functionality and visual language. Do not change the owner's actual default
  file manager or global Omarchy/Hyprland configuration; optional instructions
  live only in docs/ZF-03-DESKTOP-INTEGRATION.md and are never executed
  automatically. Do not replace the installed system package during ZF-05
  development.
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
- `src/bookmarks.rs`, `src/session.rs` — XDG-persisted bookmarks and tab/session/recent state (raw-byte hex paths)
- `src/fs/search.rs`, `src/fs/properties.rs` — bounded cancellable filename search and async metadata/directory sizing
- `src/platform/apps.rs`, `src/platform/devices.rs` — XDG MIME/app launch and UDisks2/device discovery/actions
- `src/ops/archive.rs` — bounded TAR/TGZ/ZIP reader, validation/extraction limits and archive worker
- `src/preview.rs` — ZET Lens read-only preview models, isolated preview child worker/sandbox and bounded PreviewClient
- `src/thumbnail.rs` — constrained lazy thumbnail worker/client and metadata-keyed bounded XDG disk cache
- `src/navigator.rs` — bounded cancellable recursive fuzzy-name/content Instant Navigator worker
- `src/commands.rs` — real contextual Command Palette catalog and fuzzy command filter
- `src/zf04_bench.rs`, `src/zf05_bench.rs` — headless benchmark drivers for production preview/thumbnail/Navigator clients and ZF-05 duplicate/storage/compare/collections workers
- `src/batch_rename.rs`, `src/compare.rs`, `src/duplicates.rs`, `src/storage.rs`, `src/collections.rs`, `src/recovery.rs`, `src/power.rs` — ZF-05 pure planning/worker/persistence/UI-state modules (all mutations through `src/ops/`)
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
  (`run_zf02_captures.sh`, `run_zf03_captures.sh`, `run_zf04_captures.sh`,
  `run_zf05_captures.sh`, `bench_copy.py`, `bench_zf04.py`, `bench_zf05.py`,
  `run_benchmarks.py` with `--views list,grid`)
- `tools/probes/` — live Wayland interaction probe (`zf04_live_probe.sh`,
  `zf05_live_probe.py`) and native Omarchy/AT-SPI probes (`zf04_native_probe.sh`)
  plus cooperating probes; `tools/zf-pointer` includes mouse wheel and
  touchpad-style `scroll-pixel` injection
- `docs/evidence/zf02/` — preserved ZF-02 captures, probes, journal, benchmarks
- `docs/evidence/zf03/` — preserved ZF-03 native UI captures, feature probes, repeated explorer and copy benchmarks, packaging verification
- `docs/evidence/zf04/` — ZF-04 native UI captures, live Wayland + native AT-SPI probes, repeated explorer and preview/thumbnail/Navigator benchmarks
- `packaging/` — `org.zetfiles.ZetFiles.desktop`, app icon source and Arch-compatible `PKGBUILD`; `tools/package/verify_packaging.sh`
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
