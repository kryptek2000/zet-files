# ADR 0001 — Native UI foundation for ZET Files

- **Status:** Accepted for ZF-00B implementation candidate (owner acceptance of
  the candidate and any pivot remain separate decisions).
- **Date:** 2026-12-20
- **Decision owners:** Sid Richmond (product owner) / Lead Architect; drafted
  by the implementer with measured evidence.
- **Related:** [ZF-00 contract](../phases/ZF-00-NATIVE-FOUNDATION.md),
  [Signature Edition reference](../design/ZET-FILES-SIGNATURE-REFERENCE.md),
  [benchmark summary](../evidence/benchmarks/SUMMARY.md).

## Context

ZF-00 asks for the smallest genuine native ZET Files application on the
owner's Omarchy/Hyprland machine, using the approved Signature Edition visual
language, while validating native accessibility, Unicode text, clipboard and
drag-and-drop feasibility before committing to a long-term stack.

Hard constraints from the charter and contract:

- Native Rust desktop app, Wayland/Hyprland first; no Electron, Chromium,
  webview or browser UI; no dependency on ZET terminal internals.
- Exact Linux path bytes, Unicode and hostile filename handling; all
  filesystem IO off the UI thread; virtualized rendering for 100k entries.
- Read-only slice; never modify Omarchy/Hyprland configuration.
- Native accessibility, clipboard and drag-and-drop must be demonstrated, not
  assumed. "Missing evidence is NOT PASS; owner approves pivot if required."

## Sources inspected at implementation start

ZET was inspected as a design/technology reference only (not imported):

- `kryptek2000/zet@2ed85f95d577249e6c4c86c39aec2e1c4cb4ec44` (master on
  2026-12-20):
  - `crates/zet/Cargo.toml`: `winit = "0.30"`, `pollster = "1"`,
    `arboard = { version = "3", features = ["wayland-data-control"] }`.
  - `crates/zet-gpu/Cargo.toml`: `wgpu = "30"`, `winit = "0.30"`,
    `cosmic-text = "0.19"`, `bytemuck`, plus dependencies on `zet-term` and
    `zet-pty` (why it cannot be imported directly).
  - `crates/zet-gpu/src/presentation.rs`: independent pixel-positioned
    presentation roles (`UI_BRAND`, `UI_HEADER`, `UI_SECTION`, `UI_BODY`,
    `UI_META`, …) rather than terminal cells.
  - `crates/zet/src/window/mod.rs`: `winit::application::ApplicationHandler`
    window composition.
- Owner environment: Hyprland 0.57.2 on Omarchy 4.6.1 (`/etc/os-release`;
  the legacy `/usr/share/omarchy/version` marker reads `4.0.0.alpha`), 1920×1080
  monitor at scale 1.5 (1280×720 logical), Intel HD Graphics 620 (Kaby Lake
  GT2), Mesa 26.3.1 Vulkan, Wayland session, Omarchy current theme `gruvbox`,
  installed themes include `catppuccin` and `catppuccin-latte`.
- Winit sources: stable `0.30.13` and `0.31.0-beta.5` crate sources were both
  downloaded and read. `0.30.13`'s Wayland backend contains no
  `wl_data_device`/drag-and-drop or clipboard data-transfer API (drop events
  exist only on X11/Windows/macOS). `0.31.0-beta.5` adds
  `WindowEvent::{DragEntered, DragPosition, DragDropped, DragLeft,
  DataTransferReceived, OutgoingDragDropped, OutgoingDragCanceled}` and
  `ActiveEventLoop::{set_clipboard, clipboard, fetch_data_transfer,
  data_transfer, set_valid_dnd_actions, start_drag}` backed by SCTK on
  Wayland.

## Decision

Use a standalone Rust binary built on:

| Crate | Version | Role |
|---|---|---|
| `winit` | `=0.31.0-beta.5` (pinned exact) | Wayland window, input, clipboard data transfer, drag-and-drop in/out |
| `wgpu` | `30` (30.0.2 locked) | Vulkan/GLES surface and rendering |
| `cosmic-text` | `0.19` (0.19.0 locked, `std`+`swash`, no fontconfig feature) | Shaping, Unicode/bidi and glyph rasterization |
| `accesskit` + `accesskit_unix` | `0.25` + `0.24` | AT-SPI accessibility tree and actions |
| `resvg` | `0.51` (default features off) | Rasterizing embedded original SVG icons + mipmaps |
| `bytemuck`, `pollster`, `raw-window-handle`, `percent-encoding`, `unicode-segmentation`, `image` (png only), `libc`, `log`, `env_logger` | pinned in `Cargo.lock` | Supporting infrastructure |

Plus:

- A custom instanced 2D renderer (`src/render.rs`, `src/shaders/*.wgsl`):
  fullscreen backdrop gradient, SDF rounded rectangles with fill/gradient/
  border/glow, a shared textured-quad pipeline for glyphs (R8-like mask
  glyph atlas, 2048²) and icons (Rgba8 sRGB atlas with generated mips).
- Own semantic theme tokens and drawing/layout code in this repository; no
  shared crate with ZET and no ZET runtime dependency.
- Bundled Noto Sans (Regular/Medium/Bold) and JetBrains Mono
  (Regular/Medium/Bold) under OFL, plus a path list of optional system Noto
  fallback fonts (CJK, emoji, Arabic, Hebrew, Devanagari, Thai, Armenian/
  Georgian) loaded only when present.
- AccessKit is wired directly to `accesskit_unix::Adapter` because
  `accesskit_winit` 0.34.3 depends on winit 0.30 only; the event loop
  forwards activation/action callbacks through a shared queue + `wake_up()`.
- Read-only Omarchy theme adapter reads
  `~/.local/state/omarchy/current/theme/colors.toml` (or
  `ZET_FILES_THEME_DIR` diagnostic override) and maps it to semantic tokens
  with WCAG contrast floors and Signature fallback; `F5` is explicit reload.

## Alternatives considered

1. **winit 0.30.13 (ZET's current stable line) + wgpu 30 + cosmic-text 0.19 +
   arboard/wl-clipboard-rs.** AccessKit integration would be simpler and the
   winit version matches ZET. Rejected as primary because stable winit 0.30's
   Wayland backend has no drag-and-drop target or source and no data-transfer
   API; file drag/drop is a first-class file-manager requirement. Implementing
   outgoing DnD through a second raw `wayland-client` connection cannot obtain
   winit's pointer-button serial (Wayland serials/seats are per connection
   state), and patching/forking winit or sctk internals would create a larger
   maintenance burden than tracking the 0.31 line.
2. **winit 0.31.0-beta.5 (selected).** Same windowing foundation and RWH 0.6
   surface model, with real Wayland data transfer. Risk: pre-release API and
   semver instability. Mitigation: exact pin, all winit/data-transfer usage
   confined to `src/app.rs` + `src/platform/`, lockfile, and this ADR records
   the upgrade/migration expectation.
3. **GTK4 (Rust `gtk4-rs` or C++/QML) native toolkit.** Strongest out-of-box
   native integration (DnD, clipboard, AT-SPI, Pango/Unicode) and a credible
   pivot if the owner rejects a pre-release pin. Not selected because the
   approved Signature Edition look with GPU-rendered rounded/gradient/glow
   surfaces and strict 100k-entry virtualization would either fight widget
   theming (CSS) or require an embedded GPU surface anyway, while adding a
   large native stack. Kept as the documented fallback.
4. **Iced 0.14.** Rust-native, wgpu-backed, but built on winit and does not
   remove the Wayland DnD gap; custom Signature styling and exact virtualized
   list control would be constrained by its widget layer, and it adds a large
   framework without solving the critical platform gap.
5. **egui/eframe.** Immediate-mode, fast to prototype, but weaker semantic
   accessibility and styling fidelity for this reference; not chosen.
6. **Qt 6 / QML.** Excellent native integration, but introduces C++/QML/CMake
   alongside the Rust charter; not chosen for ZF-00B.

No pivot is requested: the preferred winit + wgpu + cosmic-text foundation
demonstrated accessibility, clipboard, Unicode and DnD with real probes. The
beta pin is the main residual risk and is explicitly surfaced for owner
acceptance.

## Evidence (measured on the owner's machine unless noted)

- **wgpu surface/rendering:** Vulkan on Intel HD Graphics 620 (Mesa 26.3.1),
  `Rgba8UnormSrgb` surface at 1.5 scale; `grim` screenshots of the live
  Hyprland window and offscreen captures at 1440×900@1.5, 760×860@1.5,
  560×600@1.5, scale 1.0/1.5/2.0 all render. See
  `docs/evidence/captures/`.
- **Text/fonts:** `FontSystem::new()` scanning system fonts measured 1.13 s
  (741 faces) on this machine; a custom database with six bundled faces took
  1.25 ms, and each optional fallback font loaded in 0.03–0.13 ms. CJK/
  Arabic/Hebrew/Devanagari/Thai/emoji test strings shape and render (system
  Noto fallback present here); bundled fonts alone cover Latin. Mixed
  LTR/RTL bidi glyph order verified in unit tests.
- **Accessibility:** with the session AT-SPI bus enabled at runtime
  (`org.a11y.Status.IsEnabled=true`, not persisted), the app publishes an
  AccessKit tree: frame "ZET Files — zet-files", toolbar buttons, banner
  Places, list box with `ListItem` rows (`focusable`, `focused`, `selected`,
  `click` actions), panel Inspector labels, status bar. Invoking AT-SPI
  `click` on "Up" changed the frame to "ZET Files — Projects" and rescanned
  via the worker. Log and script: `tools/probes/a11y_probe.py`,
  `docs/evidence/probes/`.
- **Clipboard:** Ctrl+C on a selected README.md exposed `text/uri-list`
  (`file:///home/bandit/Projects/zet-files/README.md`) plus `text/plain` via
  `wl-paste --list-types`; `wl-copy` text and `text/uri-list` authored by
  cooperating tools were read back by `zet-files --probe-clipboard-read`.
  Non-UTF-8 paths are percent-encoded in `text/uri-list` and plaintext is not
  advertised for them.
- **Drag-and-drop:** real pointer drags via probe-only `tools/zf-pointer`
  (Hyprland `wlr-virtual-pointer`) between the native window and cooperating
  GTK4 apps (`tools/probes/gtk_*.py`):
  - Outgoing: dragging README.md to the GTK4 drop target delivered
    `text/uri-list` with one URI; the target only displayed/logged it; the app
    reported "Drag finished; ZET Files wrote nothing".
  - Incoming: dragging from the GTK4 source delivered
    `file:///tmp/opencode/zf-fixtures/drop-dir`; the app showed the
    "Drop to open location (read-only, no files copied)" overlay and opened
    the directory read-only (2 entries). Dropped regular files open their
    parent and select the file.
- **Theme:** current Omarchy `gruvbox`, installed `catppuccin` dark and
  `catppuccin-latte` light, plus missing/malformed/incomplete fixtures were
  loaded with `--print-theme`; fallback returns the Signature palette. Explicit
  reload of a disposable theme copy after swapping dark→light produced the
  light palette (same call path as F5). Contrast floors are unit-tested.
- **Performance:** see `docs/evidence/benchmarks/SUMMARY.md` (1k/10k/100k
  directories, warm and first-run, startup, first batch/first rows, scroll
  CPU-to-submit and total, idle CPU/RSS, navigation). Cold-cache startup is
  unverified (page cache cannot be dropped without root).

## Consequences and limitations

- **Positive:** native Wayland window with full data-transfer support,
  custom Signature rendering independent of ZET terminal code, real AT-SPI
  tree, deterministic bundled fonts, bounded memory/CPU profile, no runtime
  network or ZET dependency.
- **Costs/risks:** pre-release winit pin; AccessKit Unix adapter wired
  manually (more code in `src/platform/a11y.rs`); GLES/X11 paths compile but
  are unverified; system fallback fonts are host-dependent; Wayland outgoing
  drag does not supply a drag icon in this slice (None) and reports action
  `None` on drop; wlroots virtual-pointer is only used by probe tooling.
- **Accessibility scope:** the virtualized list exposes visible rows and a
  container name with the full count. Exposing 100k offscreen rows would be
  hostile to assistive technology; a future phase may add search/jump
  actions. The initial tree is built when an AT enables accessibility;
  updates are pushed on state changes.
- **Owner decision requested at acceptance:** confirm the pinned
  `winit 0.31.0-beta.5` dependency is acceptable for advancing, or direct a
  pivot (GTK4 is the evidence-backed alternative). No ZF-01 work starts before
  this acceptance and live testing.

## Follow-ups (not in ZF-00B)

- Re-evaluate winit 0.31 stable when released and drop the beta pin.
- Optional custom outgoing drag icon; richer accessible list navigation.
- Live theme watching (event-driven, no polling) instead of F5 reload.
- Grid presentation, file opening/preview and mutation phases only under
  separately approved scope.
