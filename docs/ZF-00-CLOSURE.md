# ZF-00B Closure Report — Read-Only Native Foundation

**Candidate:** branch `feat/zf00-native-foundation` (exact head SHA and CI run
are recorded in the pull request and final handoff; evidence files were
produced from the release binary built at this candidate).
**Baseline:** approved `main` at `61d224c782c2130d66f3d84159a5c89d658e3a83`.
**Product owner:** Sid Richmond. **Role:** implementer report for independent
audit and owner live acceptance. This report does not self-approve, merge,
install or release anything.

## 1. What was delivered

A standalone native Rust application (`zet-files`) implementing the bounded
ZF-00B read-only vertical slice with the owner-approved Signature Edition
visual language:

- Rust 2024 package, pinned `Cargo.lock`, release profile; **winit
  0.31.0-beta.5** (Wayland window, clipboard data transfer, DnD in/out),
  **wgpu 30.0.2**, **cosmic-text 0.19.0**, **AccessKit 0.25.2 +
  accesskit_unix 0.24.2**, **resvg 0.51.0**; no Electron/Chromium/webview,
  no ZET terminal dependency, no runtime network, no daemon.
- Signature Edition shell: ZET Files brand mark/wordmark, Places navigation
  rail (real `$HOME` + existing XDG user directories + File System, active
  place = most specific ancestor), Back/Up buttons, clickable breadcrumbs
  (middle elision + active pill), sortable details list (Name/Size/Modified/
  Type, dirs first), collapsible Inspector with real metadata, compact status
  bar, hover/selection/focus treatments, responsive breakpoints at 960 px
  (rail) and 1120 px (inspector) logical width with overlay drawers, minimum
  window 560×600 logical.
- Real read-only filesystem model: raw `OsString` identity preserved; escaped
  one-line display (`\xNN`, control and bidi escapes); lstat metadata;
  symlinks shown as symlinks, never recursed; disappearing entries produce
  unknown metadata; empty / loading / permission-denied / not-found /
  not-a-directory / other-error states are visually and semantically
  distinct; single background scan worker, 256-entry / 4 ms batched bounded
  channel (capacity 24), generation-tagged results with stale cancellation,
  worker-computed default order permutation and UI sort that preserves raw
  selection identity.
- Read-only Omarchy theme adapter: reads `colors.toml` from the live state
  symlink (or `ZET_FILES_THEME_DIR` diagnostic override), supports quoted/
  bare/commented values, derives dark and light semantic palettes with WCAG
  contrast floors and deep navy/violet selection fills, falls back to the
  Signature dark palette on missing/malformed/incomplete files, `F5` explicit
  reload; never writes to Omarchy.
- Native platform integration: AccessKit AT-SPI tree + Click actions;
  clipboard `text/uri-list` + UTF-8 `text/plain` write, clipboard read probe;
  incoming/outgoing Wayland drag-and-drop via winit 0.31 data transfer with
  cooperating GTK4 probes (no copy performed by the app); read-only drop
  opens directories or opens a dropped file's parent and selects it.
- Presentation scheduling: frames are presented directly from the event-loop turn when state is dirty (not dependent on winit's Wayland frame-callback timing, which stalled background-driven updates in early probing); loading bursts are coalesced to one frame per 40 ms while the completed listing is drawn immediately; the renderer prefers Mailbox present mode when offered, falling back to Fifo; the idle event loop uses `ControlFlow::Wait` / `WaitUntil` only.
- Tooling: `tools/capture/run_captures.sh` (deterministic native captures),
  `tools/probes/*` (theme, GTK4 DnD partners, AT-SPI probe),
  `tools/zf-pointer` (probe-only wlr virtual pointer for mouse/DnD evidence),
  `tools/bench/run_benchmarks.py` (1k/10k/100k benchmark harness).
- Engineering docs: `AGENTS.md`, `docs/adr/0001-native-ui.md`, this report,
  `docs/evidence/` (captures, probe transcripts, benchmark summary/raw JSON).

## 2. Automated verification (headless)

Run on the candidate locally (results must also be green in GitHub Actions CI
on the exact pushed head):

```
cargo fmt --all -- --check                  -> clean
cargo check --workspace --all-targets       -> clean
cargo clippy --workspace --all-targets -- -D warnings -> clean
cargo test --workspace                      -> 56 unit + 7 integration tests passed
```

Test coverage highlights (all fixtures disposable under `/tmp`):

- `fs` unit tests: sanitization of invalid UTF-8/control/bidi bytes, size/
  permission/date formatting, extension/type labels, sorting with dirs-first
  and unknown-metadata-last, atomic empty/missing/not-a-directory/permission/
  symlink/non-recursion/disappearing-entry/cancel/generation tests for the
  scan worker.
- `theme` unit tests: parsing quoted/bare/commented palettes, malformed and
  incomplete rejection, missing-file fallback, contrast floors for dark,
  light and Signature fallback palettes, hex/luminance/mixing helpers.
- `text` unit tests: bundled font startup budget, tracking, ellipsis fitting,
  wrapped truncation, Unicode scripts (CJK/Arabic/Hebrew/Devanagari/Thai/
  emoji/combining marks) and RTL bidi glyph order.
- `state` unit tests: raw-identity selection across sorts, worker-order
  permutation + user sort, disappeared selection cleanup, pending selection,
  fatal error clearing, row-aligned scroll/selection reveal.
- `ui` unit tests: wide 1440×900 docking geometry, narrow 760×860 full-width
  layout + overlay drawers, minimum 560×600 no horizontal overlap,
  100 000-entry scene builds only visible rows (< 200 text primitives), state
  scenes are distinct, hit testing for buttons/rows/headers.
- `platform` unit tests: AT-SPI tree roles/names/selection/focus/disabled
  state, navigation state updates, error state exposure; byte-safe file URI
  round-trip including invalid UTF-8 + spaces/newlines, rejection of remote
  hosts/non-file/NUL, URI-list parsing, clipboard payload plaintext policy.
- `tests/zf00_fixtures.rs`: real Unix fixture scan preserving raw bytes and
  symlink semantics; empty/missing/permission states distinct in state and
  scene; rapid navigation stale-generation filtering; 7 000-entry bounded
  queue backpressure; theme fixture + explicit dark→light reload; XDG places
  discovery and most-specific active place; sort/selection over real scan.

Independent audit and CI status are recorded in the pull request; CI is not
claimed green here until the exact head run completes (see PR checks).

## 3. Gate-by-gate evidence (ZF-00 §6)

Native evidence was collected on the owner's Omarchy/Hyprland session:
Omarchy 4.6.1 / Hyprland 0.57.2, 1920×1080 BOE eDP-1 at scale 1.5
(1280×720 logical), Intel HD Graphics 620 (Kaby Lake GT2), Mesa 26.3.1
Vulkan driver, current Omarchy theme `gruvbox`, installed themes incl.
`catppuccin` / `catppuccin-latte`. Environment transcript:
`docs/evidence/probes/environment.txt`.

### G1 — Native window on real Wayland/Hyprland

**Status: PASS (evidence recorded; auditor/owner verification pending).**

- Release binary `target/release/zet-files` (SHA-256 recorded in
  `docs/evidence/benchmarks/SUMMARY.md` and `captures/CAPTURES.md`), launched
  as `./target/release/zet-files /home/bandit/Projects/zet-files`.
- Live Hyprland client: `class = zet-files`, `title = ZET Files`, tiled
  `at [12,38] size [1256,670]` logical on workspace 9; scale 1.5; surface
  `Rgba8UnormSrgb`; Vulkan on Intel HD 620 (Mesa 26.3.1).
- Real compositor captures via `grim` at 1884×1005 physical pixels:
  `docs/evidence/captures/live-wide-catppuccin-1256x670@1.5.png`,
  `live-wide-current-gruvbox-1256x670@1.5.png` and
  `live-narrow-current-gruvbox-621x670@1.5.png` (plus offscreen 1440×900 / 760×860 / 560×600 suite).
- No browser/webview/Electron process; binary links only native Wayland/
  Vulkan/XKB ecosystem and the Rust runtime (`ldd` on request).
- Startup (first frame presented) warm ~140–260 ms on the live window;
  first frame is shown before the directory listing completes (loading state),
  then rows appear.

### G2 — Real directory browsing, navigation, selection, inspector, states

**Status: PASS for automated + live probe evidence; owner live test pending.**

- Home default, arbitrary supplied directory, nested navigation, Back and Up
  exercised live with `wtype` and pointer clicks: Enter opened `assets`
  (2 entries), Backspace returned to `zet-files`, Alt+Left returned into
  `assets` (Back history); `hyprctl` + app status log transcript recorded.
- Keyboard Up/Down selection and mouse click selection change row highlight
  and Inspector metadata; sorting headers clickable; scrollbar/wheel scroll
  exercised on a 100-entry fixture (`docs/evidence/probes/navigation-scroll.txt`).
- Inspector shows real fields: Kind, Location, Size (`7.4 KiB (7,554 bytes)`
  etc.), Modified, Permissions (`rwxr-xr-x (755)`/`rw-r--r-- (644)`), symlink
  Target, or honest `Unknown`/`Unavailable — entry changed or unreadable`;
  folder summary when nothing is selected (Kind/Location/Size/Modified/
  Permissions/Items). No hardcoded mock rows; entry counts/“selected” are
  computed from the scan result.
- States: empty folder ("This folder is empty" + status "Empty folder"),
  permission denied (lock icon, "Permission denied", OS error, error status),
  missing path ("Folder not found"), loading ("Loading folder…"/"counting…"),
  partial scan error banner + status. Captures under
  `docs/evidence/captures/state-*.png`; integration test asserts the scenes
  differ.

### G3 — Fixtures: byte safety, symlinks, errors, rapid navigation, read-only

**Status: PASS (automated tests + fixture capture); no mutation path exists.**

- `tests/zf00_fixtures.rs` and unit tests create disposable fixtures with
  UTF-8 (`日本語のファイル.md`, `café résumé.txt`), invalid bytes
  (`bad\xffname\xfe.bin`, `raw\xff\xfe\nname.txt`), control chars
  (`line\nbreak\tname.txt`), long names (list ellipsis + 2-line Inspector
  ellipsis), symlink to directory, dangling symlink and symlink loop.
  Raw `OsString` bytes equal the real fixture bytes after the worker round
  trip; display escapes are separate.
- Symlinks are classified from `file_type`/lstat, link targets from
  `read_link`, metadata from non-following `DirEntry::metadata`; only direct
  children are enumerated; loop/dangling links never recurse.
- Disappearing entries: deterministic scan hook deletes an unvisited entry
  mid-scan; the scan completes, the vanished entry keeps `meta = None` and the
  Inspector reports Unknown/Unavailable.
- Rapid navigation: 2 500-entry scan superseded immediately by a 3-entry scan;
  worker emits no Complete for the stale generation, UI filters batches by
  generation, final state contains only the 3 current entries (plus unit test
  that cancellation stops after the in-flight batch).
- Read-only confirmation: the crate contains no create/write/rename/remove/
  chmod/symlink filesystem calls on browsed paths (only test fixtures under
  `/tmp`, capture/benchmark JSON/PNG outputs, and the app's own diagnostic
  writes); live DnD probes confirm drop targets received URIs without the app
  copying anything; no Omarchy/Hyprland/user configuration was modified.

### G4 — Real wide/narrow captures at fractional scaling; visual approval

**Status: EVIDENCE DELIVERED; OWNER VISUAL APPROVAL PENDING (separate gate).**

- Native compositor captures (`grim`, Hyprland scale 1.5):
  - Wide tiled window 1256×670 logical (1884×1005 px) on catppuccin and on
    the live current `gruvbox` theme, with rail + list + Inspector, README.md
    selected.
  - Narrow tiled window 621×670 logical (932×1005 px) on the live current
    `gruvbox` theme: rail/inspector collapsed, full-width list, rail toggle
    and Inspector toggle in the top bar, no clipping.
- Deterministic native renderer captures at exact logical sizes/scales
  (`tools/capture/run_captures.sh`, real wgpu pipeline, real directory data):
  1440×900 @ 1.5/1.0/2.0, 760×860 @ 1.5 (dark + light, Inspector overlay,
  Rail overlay), 560×600 @ 1.5 minimum, 1000×760 states, hostile names,
  current theme, light `catppuccin-latte`, Signature fallback.
- Focus visibility: focused list panel border/glow; selected row deep
  blue→violet gradient with bright border; focused rail panel border and
  rail cursor highlight; hover states; overlay scrim/drawer shadows; status
  bar shows selection/counts. Checked in captures and live pointer/keyboard
  drives. Owner approval of the visual direction and native captures is
  explicitly **not** self-granted here.

### G5 — Omarchy theme load, changed-palette refresh, fallback, light mode

**Status: PASS (probe transcripts + captures); owner acceptance pending.**

- `docs/evidence/probes/theme-adapter.txt`:
  - live state symlink resolves `gruvbox` (real Omarchy theme) → non-fallback
    dark palette;
  - installed `catppuccin` (dark blue/violet) and `catppuccin-latte` (light)
    parse and derive palettes;
  - missing directory, malformed `colors.toml` (invalid color) and incomplete
    palette (missing required keys) each fall back to the Signature dark
    palette with a diagnostic reason; CLI reports `fallback: true`;
  - explicit reload: disposable copy of `catppuccin/colors.toml` swapped to
    `catppuccin-latte/colors.toml` and re-read through the same code path as
    F5 changes mode dark→light; live window F5 reload transcript and before/
    after captures are under `docs/evidence/probes/theme-reload.txt` and
    `captures/live-theme-reload-*.png`.
- Contrast is unit-tested for dark, light and fallback palettes (7:1 primary,
  4.5:1 secondary, 3.6:1 muted, 7:1 selection text, accent/border visibility).
- No writes to `~/.local/state/omarchy`, `~/.config/omarchy`,
  `~/.config/hypr`; override was only via environment variable pointing at
  read-only installed theme directories or disposable copies in `/tmp`.

### G6 — Clipboard / drag-drop / accessibility / text viability + stack decision

**Status: PASS with documented limitations; owner architectural acceptance of
the pinned beta winit requested (see ADR 0001, §Decision/Consequences).**

- **Clipboard** (`docs/evidence/probes/clipboard.txt`): live `Ctrl+C` on
  README.md exposed `text/uri-list` (`file:///home/bandit/Projects/zet-files/README.md`),
  `text/plain`, `UTF8_STRING` via `wl-paste --list-types`; a selected
  non-UTF-8 fixture exposed percent-encoded raw bytes in `text/uri-list` and
  no `text/plain` (identity preserved); `wl-copy` text and URI-list authored
  by cooperating clients were read by `zet-files --probe-clipboard-read`.
- **Drag-and-drop** (`docs/evidence/probes/drag-drop.txt`, live captures):
  - outgoing: real press+move gesture via probe virtual pointer from the
    selected README.md row to `tools/probes/gtk_drop_target.py`; target logged
    `DROP uri-list count=1 uris=['file:///home/bandit/Projects/zet-files/README.md']`;
    app toast "Drag finished; ZET Files wrote nothing". Only Copy advertised;
    no drag icon supplied (documented limitation).
  - incoming: real drag from `tools/probes/gtk_drag_source.py` advertising
    `file:///tmp/opencode/zf-fixtures/drop-dir`; app showed
    "Drop to open location (read-only, no files copied)" overlay, dropped
    path navigated read-only to the 2-entry directory; dropping a regular
    file opens its parent and selects the file (worker NotADirectory
    fallback). Source logged `drag-end delete=False`.
- **Accessibility** (`docs/evidence/probes/a11y-atspi.txt`): AT-SPI session
  enabled at runtime (`org.a11y.Status.IsEnabled=true`, reset to its original
  `false` afterwards; not persisted). `tools/probes/a11y_probe.py` found the
  app via `org.a11y.atspi.Registry` and dumped frame "ZET Files — zet-files",
  toolbar buttons Back/Up/Refresh/Hide inspector with `click` actions,
  breadcrumb links, landmark "Places" with real places and selected state,
  list box "Files in ~/Projects/zet-files — N items" with list items carrying
  selected/focused states (README.md focused/selected), Inspector labels
  (labels expose value text after fix) and status bar. `do_action(0)` on the
  Up button returned true, frame changed to "ZET Files — Projects" and the
  worker rescanned (6 entries) — two-way AT-SPI verified. Limitation:
  virtualized list exposes visible rows + container count, not 100k nodes.
- **Text/Unicode**: bundled Noto Sans + JetBrains Mono load in ~1.25 ms vs
  1.13 s for `FontSystem::new()` system scan (741 faces); CJK/emoji/Arabic/
  Hebrew/Devanagari/Thai/Armenian/Georgian fallbacks loaded by path when
  present (host-dependent; documented). Shaping tests cover Arabic/Hebrew/
  Devanagari/Thai/CJK/combining/emoji and RTL bidi reorder; hostile names
  render safely in capture `state-hostile-names.png`.
- **Stack decision (ADR 0001)**: retain winit + wgpu + cosmic-text core with
  custom renderer + AccessKit Unix adapter, pinning
  `winit = "=0.31.0-beta.5"` because stable 0.30.13 lacks Wayland DnD and
  data-transfer APIs (verified in crate source). No pivot requested; GTK4 is
  documented as the evidence-backed fallback if the owner rejects a beta pin.

### G7 — Benchmarks 1k/10k/100k vs charter targets

**Status: MEASURED (details in `docs/evidence/benchmarks/SUMMARY.md`); cold
cache UNVERIFIED; unmet/unmeasurable dispositions listed for owner.**

Measured with `tools/bench/run_benchmarks.py --out docs/evidence/benchmarks --warm-runs 3` on a tmpfs fixture (1 000 / 10 000 / 100 000 files plus a 100-file `sub/` directory), release binary SHA-256 `9ef114a6990203da066526f63eb5bb92d7c2bc07766eb89ca0fe006153a7c5e1`, on the owner's machine (Intel i5-7300U, 4 threads, ~7.8 GB RAM, Hyprland 0.57.2, 1920×1080@1.5, Vulkan Intel HD 620 / Mesa 26.3.1, current theme gruvbox, Mailbox present mode). Raw runs: `docs/evidence/benchmarks/raw-*.json`; full tables/notes: [SUMMARY.md](evidence/benchmarks/SUMMARY.md).

| Entries | Warm startup first frame (median) | First rows presented (median) | Listing complete (median) | Scroll CPU p50/p95 ms | Scroll total p50/p95 ms | Nav first rows | Idle CPU (in-app / external) | Idle VmRSS / peak VmHWM |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1000 (+sub dir) | 143.3 ms | 142.5 ms | 137.2 ms | 0.82 / 1.15 | 2.04 / 3.47 | 11.0 ms | 0.009% / 0.0% | 66.5 MB / 70.1 MB |
| 10000 (+sub dir) | 143.8 ms | 152.1 ms | 144.9 ms | 0.82 / 1.12 | 2.05 / 3.45 | 9.3 ms | 0.009% / 0.0% | 68.4 MB / 71.5 MB |
| 100000 (+sub dir) | 146.8 ms | 178.2 ms | 327.3 ms | 0.82 / 1.12 | 2.05 / 3.46 | 8.1 ms | 0.009% / 0.0% | 87.3 MB / 100.6 MB |

First-run after fixture creation + `sync` (NOT true cold: page cache not dropped): startup 193.2 / 143.9 / 146.3 ms; first rows 190.2 / 152.0 / 176.0 ms; complete 185.7 / 145.3 / 324.2 ms for 1k/10k/100k respectively. Warm p95s are tight across repeats; scroll presented 120/120 steps after Mailbox plus direct event-loop presentation and 40 ms loading-frame coalescing.

- **Worker bounds:** one dedicated scan worker thread; batches ≤ 256 entries or 4 ms; bounded result queue 24; worker computes default name order permutation (off UI thread); UI filters by generation. Thread count during idle 11 includes winit/Wayland, AccessKit D-Bus executor, Mesa driver threads and the worker.
- **Mailbox present:** the renderer prefers Mailbox when offered by the surface (returned by this Vulkan surface), avoiding vsync-queue stalls; `total_ms` is rebuild + acquire + submit + present call and excludes compositor scanout. `cpu_input_to_submit_ms` is the input-to-submit CPU path (scene rebuild + glyph atlas/prepare + encode/submit). Scroll loop is synchronous on the same code path as interactive scrolling, not a synthetic counter.
- **Idle CPU:** 3 s window after a 500 ms settle so one-time startup GPU/driver pipeline work is not counted; in-app `getrusage` max warm median 0.009% (≈0.4–0.6 ms CPU over 3 s); external `/proc` tick sampling reads 0.0% (10 ms granularity). The event loop sleeps in `ControlFlow::WaitUntil`, no polling or animation.
- **Memory:** idle VmRSS worst 87.3 MB at 100 000 entries (target <100 MB met). Peak VmHWM during the 100k scan is 100.6–101.0 MB because worker sort keys / transient allocations overlap; VmHWM is a process peak watermark, not idle RSS. Shared GPU/driver allocations are inside process RSS on this integrated GPU and cannot be isolated; separately reported GPU-only usage is not available (disclosed limitation).
- **Targets (charter §7, provisional):** warm startup <300 ms **MET** (worst warm median 146.8 ms); first usable 10k <200 ms **MET** (152.1 ms; 100k 178.2 ms); p95 CPU input-to-submit <16.7 ms **MET** (worst 1.15 ms; total incl. present call 3.46 ms; excludes compositor scanout); idle CPU near zero **MET** (in-app 0.009%, external 0.0%); idle RSS <100 MB **MET** (87.3 MB idle VmRSS; peak scan VmHWM 100.6 MB disclosed); cold startup <700 ms **UNVERIFIED** — requires root page-cache drop (`echo 3 > /proc/sys/vm/drop_caches`) or reboot before running the same harness; first-run-after-sync samples above are warm-cache and labelled accordingly. Owner disposition requested for the cold-cache gate and for accepting idle-VmRSS vs peak-VmHWM framing.


### G8 — CI green, reproducible fixtures, ADR, instructions, audit/owner gates

**Status: LOCAL CHECKS PASS; CI/auditor/owner gates pending on exact pushed
head (not self-approved).**

- Local: fmt/check/clippy/test all pass (see §2). GitHub Actions workflow
  `.github/workflows/ci.yml` runs the same four commands plus
  `cargo build --release --locked` and a headless `--print-theme` fallback
  smoke check. CI run URL/conclusion for the exact head is in the PR checks.
- Reproducible fixtures/tests: `tests/zf00_fixtures.rs`, module unit tests,
  `tools/probes/theme_probe.sh`, `tools/capture/run_captures.sh`,
  `tools/bench/run_benchmarks.py`.
- Docs: `AGENTS.md`, `docs/adr/0001-native-ui.md`, `README.md` (build, run,
  controls, limitations), `docs/evidence/README.md` (evidence map + reproduce).
- Remaining external gates: independent auditor review of exact candidate
  SHA; owner live testing and acceptance of captures/visual direction, theme
  behaviour, benchmark disposition (cold-cache unverified, beta pin), then
  separate merge/install/release authorization. No merge, canonical install,
  default-manager change or release was performed.

## 4. Known limitations and residual findings

- **Pinned pre-release winit**: `0.31.0-beta.5`; stable 0.30 lacks Wayland
  clipboard/DnD data transfer. Mitigated by exact pin, lockfile, isolated
  usage; stable 31 upgrade is a follow-up. Owner acceptance requested in ADR.
- **Cold-cache startup unmeasured**: dropping page cache needs root; run 0 is
  first-run after fixture creation+sync, runs 1–3 are warm. Owner can run the
  same harness after reboot/drop_caches for a cold sample.
- **FIFO pacing**: scroll `total_ms` includes swapchain acquire wait (vsync);
  CPU input-to-submit metric excludes vsync/compositor scanout and is the
  comparable responsiveness number. Wayland frame-callback timestamps are not
  exposed by winit; on-screen latency is not directly measured.
- **GPU memory** cannot be isolated from process RSS on this integrated GPU;
  VmRSS/VmHWM are reported as process memory including shared GPU mappings.
- **Outgoing drag**: no custom drag icon; winit/Wayland reports action `None`
  on completion (toast handles it honestly). Only `Copy` is advertised.
- **Symlink navigation**: symlink directories are not entered from the list
  in this slice (shown as Symlink + Target); explicit path navigation still
  resolves via kernel. Documented explicit policy.
- **Theme reload** is explicit F5 (no watcher); light themes are derived by
  the contrast-safe mapping rather than individually art-directed.
- **Fallback fonts** for non-Latin scripts depend on system Noto files; only
  Latin fonts are bundled. Hosts without them will show tofu for uncovered
  scripts (not hit on the owner's machine).
- **Accessibility**: visible-row virtualization only; AT-SPI must be enabled;
  X11 accessibility untested.
- **X11 / other compositors** compile paths exist but are unvalidated;
  Wayland/Hyprland is the tested target.
- **`winit-wayland` warning** about unsupported `xdg_toplevel_icon_manager_v1`
  appears on stderr (no window icon set; harmless).
- No file opening/preview, grid view, Projects section, search, persistence,
  or mutation features exist by scope; none are faked in the UI.

## 5. Deviations and disclosures

- Owner-approved reference shows grid toggle/search/Projects rail; ZF-00B
  scope requires only the details list vertical slice and forbids inert
  controls/fake projects, so those are omitted; rail uses real XDG Places
  plus File System. Approved reference PNGs are untouched (SHA-256 verified
  against `docs/design/ZET-FILES-SIGNATURE-REFERENCE.md` before delivery).
- `Cargo.lock` pins winit 0.31.0-beta.5 (pre-release) rather than ZET's 0.30;
  this is the central architectural disclosure for owner acceptance (ADR).
- Status bar shows `Read-only · theme: <name>` as honest milestone labelling
  and theme-source visibility; no fake progress/metrics.
- Notebook monitor is 1280×720 logical at scale 1.5, so a live 1440×900
  window does not fit on-screen; 1440×900/scale checks were therefore produced
  by the real renderer's offscreen target, while live `grim` captures are at
  the real tiled geometry (1256×670 wide / 621×670 narrow) and match the same
  scene builder/renderer.
- `tools/zf-pointer` is a probe-only Wayland client used to inject real
  pointer events via Hyprland's virtual-pointer protocol; it is not part of
  the application, is excluded from CI, and does not run at app runtime.

## 6. Handoff

Stopped at implementation handoff for independent audit as required. Awaiting:

1. independent auditor review of the exact candidate SHA,
2. owner live testing/acceptance (including visual captures, theme reload,
   clipboard/DnD/accessibility behaviour, benchmark dispositions and the
   winit beta pin),
3. any requested fixes, then separate merge authorization.

No merge, installation, default file-manager change or release was performed.
