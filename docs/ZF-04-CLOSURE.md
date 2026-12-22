# ZF-04 ZET Lens & Commander — Closure Report

**Status:** implementation + evidence candidate complete; **stopped at
independent audit handoff**. Not merged, installed system-wide, released,
default-handler switched, or self-audited. Owner visual/live acceptance and the
independent audit remain separate gates.

- Repository: `kryptek2000/zet-files`
- Branch: `feat/zf04-lens-commander`
- Approved baseline: `11b3e7fb7e9abc41a48cebb9bec490c467775b8f`
  (`Merge PR #6: ZF-03 Everyday File Manager Replacement`, accepted ZF-03-F1)
- Draft pull request: #7 — https://github.com/kryptek2000/zet-files/pull/7
- Implementation commit: `6619ac2ed97b444d34259d50ac0d9952e00115a6`
  ("Implement ZF-04 ZET Lens, Commander, Instant Navigator and Command Palette")
- Evidence/tooling commit: `aa102e17092e6035ee03fca466a13eb43ac09145`
  ("Add ZF-04 evidence, capture/probe/benchmark tooling and documentation")
- Final closure/packaging-evidence commit: the follow-up commit containing this
  report and `docs/evidence/zf04/probes/packaging-verification.txt`; exact
  final head SHA and exact-head CI run URLs are recorded in the vault copy at
  `/home/bandit/Documents/Obsidian-Vault/OpenCode Chats/ZF-04-CLOSURE.md`
- Candidate release binary SHA-256:
  `ccef5eb6adf4c9bb7a4eab3c76253ca6cf11464b0d8109c5729b424c355f6558`
  (`cargo build --release --locked --offline` from the implementation/evidence
  tree; CI rebuilds `--release --locked`)
- Preserved installed system package: `/usr/bin/zet-files` remains ZF-03-F1
  `zet-files 0.1.0-1`, SHA-256
  `ef3f39fa27735a4408d0ec8a01e2d9d2d74e87544caac0d5696d052042d8f275`;
  not replaced during ZF-04 development.
- Owner default directory handler remains `inode/directory=folio.desktop`;
  owner config (`~/.config/zet-files`) hashes and absence of
  `~/.cache/zet-files` were recorded before/after native probes; Omarchy/
  Hyprland configuration was not modified.

## 1. Architecture and implementation

ZF-00/ZF-01/ZF-02/ZF-02-F1/ZF-03/ZF-03-F1 behavior, native winit + wgpu +
cosmic-text + AccessKit architecture, raw-byte identity rules, Signature
Edition visual language and the authoritative `src/ops/` mutation engine are
preserved. No new filesystem mutation path was added.

### 1.1 ZET Commander dual panes

- `src/state.rs` adds `PaneSide`, `PaneState` (independent `DirState`, history,
  view, hidden flag, search query/state) and `CommanderState` (enabled, active
  side, clamped 28–72% ratio, inactive pane snapshot). The active pane mirrors
  into the canonical explorer fields so all existing navigation, selection,
  preview, search, menu, clipboard and operation behavior continues to work;
  the inactive pane is an independently scanned `DirState`.
- `src/app.rs` owns two independent bounded `ScanClient`s (`[ScanClient; 2]`)
  and routes generation-tagged `DirMeta`/`Batch`/`Sorted`/`Complete` messages
  to either the canonical active state or the inactive pane; unique globally
  monotonic generations prevent cross-pane stale batches. Switching panes
  swaps saved pane states without rescanning loaded panes and restarts only a
  still-loading pane.
- UI (`src/ui.rs`): split content region with active-pane accent/glow, LEFT/
  RIGHT pane headers with path, `Copy →`/`Move →` controls (compact icon
  variants at narrow widths), pointer-draggable divider with hit area, and a
  read-only inactive-pane renderer for list/grid entries and loading/error/
  empty states. Narrow 560×600 and HiDPI/fractional layouts keep both panes and
  controls inside the viewport.
- Cross-pane transfer: `AppState::commander_transfer_request` captures raw
  selected source paths from the active pane and the other pane's destination
  path and builds an `OperationRequest::copy`/`move_items` with
  `ConflictPolicy::Ask`; `App::commander_transfer_other_pane` submits it through
  the existing engine (`submit_op`), preserving conflict/Ask/Skip/Keep Both/
  authorized Replace handling, progress, cancellation, journal receipts and
  source/destination revalidation. Trash source/destination and empty selection
  are rejected before engine submission. The regression test executes real
  copy and move operations through `OperationEngine`, including switching
  panes before a captured move.
- Session persistence (`src/session.rs`): `CommanderSnapshot` (enabled, active
  side, ratio, left/right `TabState`, raw-byte hex paths/selection) is stored
  in `session.json` with serde defaults so old sessions load unchanged;
  `apply_commander_snapshot` restores the inactive pane with pending selection/
  scroll and startup scans it with the other scan client. Missing pane paths
  remain honest scan error states. Offscreen captures, the live Wayland probe
  (cross-pane copy receipt, pane switch, relaunch restore) and unit/UI tests
  cover persistence.

### 1.2 Read-only ZET Lens previews

- `src/preview.rs` defines `PreviewData` (Image, Text, Markdown, Pdf, Media,
  Unsupported), `PreviewEvent`, and a dedicated bounded `PreviewClient` worker
  thread (command queue 4, result queue 8, coalesced wake, cancellation).
  Every request spawns the current executable as `--preview-worker <path>
  <page>` in a new process group; results are tagged with request id + path +
  page and stale results increment `LensState::stale_results` and are rejected
  without disturbing newer state.
- Worker sandbox (Linux/x86_64): `RLIMIT_CPU=6s`, `RLIMIT_AS=1536 MiB`
  (large enough for optional ffmpeg initialization while remaining a bounded
  per-child limit), `RLIMIT_FSIZE=32 MiB`, `RLIMIT_NOFILE=64`, `RLIMIT_CORE=0`,
  `PR_SET_NO_NEW_PRIVS`, and a seccomp BPF filter that returns `EPERM` for
  `socket`, `connect`, `accept`, `accept4`, `bind`, `listen`, `sendto`,
  `recvfrom`, `sendmsg`, `recvmsg`. Cancellation/timeout/staleness kills the
  worker process group so constrained decoder children (`pdftoppm`, `ffmpeg`)
  do not outlive the request. Parent and worker pipes are bounded
  (`MAX_CHILD_OUTPUT_BYTES=80 MiB`, stderr 16 KiB, wire header
  `MAX_WIRE_HEADER_BYTES=16 MiB`) with an 8 s child timeout.
- Supported formats:
  - Images: PNG/JPEG/GIF/WebP/BMP/ICO/PNM via the `image` crate with dimension
    (8192), pixel (`MAX_IMAGE_PIXELS=12,000,000`), allocation (256 MiB) and
    preview-dimension (2048) limits; SVG via `usvg::Tree::from_data_nested`
    with `resources_dir: None`, default no-font resolver and nested external
    image hrefs ignored, bounded pixel/dimension checks and 2048 px raster
    output. Non-image/binary/malformed data fails honestly.
  - Source/text: UTF-8/NUL-checked bounded reads (`MAX_TEXT_BYTES=2 MiB`,
    `MAX_TEXT_LINES=4000`, `MAX_LINE_CHARS=1200`, `MAX_TEXT_SPANS=24,000`),
    native token-based syntax highlighting for Rust/Python/JS/TS/C-family/
    Shell/SQL/Config/Markup/CSS plus plain text; oversized/malformed input
    returns an explicit error/unsupported notice.
  - Markdown: bounded native safe subset (`MAX_MARKDOWN_BYTES=2 MiB`,
    `MAX_MARKDOWN_BLOCK_CHARS=4096`, block/span caps) for headings, paragraphs,
    lists, rules, quotes, fenced code and inline emphasis/code/links. Raw HTML
    is rendered as literal text (never executed), links are inert label spans
    (URLs dropped), no images/HTML/scripts/external resources/network.
  - PDF: optional `pdfinfo` + `pdftoppm` discovered by direct path in
    `/usr/bin`, `/bin`, `/usr/local/bin`; metadata page count clamped, page
    bounded, `pdftoppm -png -f/-l <page> -singlefile -r 110` renders into a
    mode-0700 private temp directory (unique pid/counter/nanos name) that is
    removed after bounded read (32 MiB cap); output decoded under image pixel
    limits. Missing poppler returns an honest unsupported notice; malformed PDF
    fails honestly.
  - Audio/video: optional `ffprobe` JSON metadata (bounded 128 KiB/4 s) and
    `ffmpeg` waveform PCM (10 s, mono 8 kHz, bounded 512 KiB) for audio or
    single-frame PNG poster (bounded 8 MiB/5 s, `-threads 1`) for video, with
    direct argv, `-protocol_whitelist file` and cleared environment. WAV also
    has a pure-Rust bounded metadata/waveform reader (16-bit PCM, ≤64 MiB)
    that works without external codecs. Missing decoders return honest
    metadata-only/unsupported notices; poster decode failure is reported in the
    note rather than faked.
- UI (`draw_lens`): docked 420 px Lens replacing the inspector on wide windows
  (`>= 960 px`) and an overlay panel on narrow windows; header kind badge,
  filename/path, close, zoom (`+`/`-`) for images/PDF, page arrows for PDF,
  read-only footer, syntax-line rendering, safe Markdown rendering, PDF page
  indicator, audio waveform bars, video poster, metadata and unsupported/error
  states. `LensState` supports zoom clamp 0.25–8, scroll for text-like
  previews, wheel zoom/scroll over Lens, `+/-` zoom, Escape close and
  PageUp/PageDown PDF paging; opening Lens follows the active pane's primary
  selection and syncs on selection changes.
- Renderer (`src/scene.rs`, `src/render.rs`): `ImageTexture` + `ImagePrim`
  dynamic image texture cache (48 textures / 96 MiB LRU, sRGB textures, clip
  rectangle support) rendered through mode-2 texture instances; image draws are
  batched per texture while preserving icon/glyph offsets. Grid thumbnails and
  Lens image/PDF/media poster primitives use this path.

### 1.3 Lazy bounded real thumbnails

- `src/thumbnail.rs` defines a dedicated bounded `ThumbnailClient` worker
  thread (command queue 32, result queue 64, coalesced wake) invoking the
  constrained `--thumbnail-worker <path> <max_dim>` child (same rlimits/
  no_new_privs/seccomp/process-group sandbox as previews, 8 s timeout).
- `is_thumbnail_candidate` covers image formats (PNG/JPEG/GIF/WebP/BMP/ICO/PNM/
  SVG), PDF (rendered first page via the same preview pipeline) and video
  poster candidates (MP4/M4V/MKV/WebM/MOV/AVI); other entries keep safe
  fallback file icons.
- Cache identity: `thumbnail_cache_key` hashes raw path bytes + device/inode/
  size/mtime(sec+nsec)/ctime(sec+nsec)/mode + requested size class with a
  128-bit FNV pair. Cache files are PNGs under `$XDG_CACHE_HOME/zet-files/
  thumbnails` (or `ZET_FILES_CACHE_DIR/thumbnails`); corrupt/oversized cache
  files miss and are replaced; disk cache bounded by pruning to 512 files /
  16 MiB; memory cache (`ThumbnailUiState`) bounded to 128 entries / 24 MiB.
- `App::request_visible_thumbnails` requests only currently visible grid cards
  on the active pane (max 8 pending), skips trash/loading/failed/cached paths,
  cancels and clears live requests on navigation/pane switch, and requires
  request-id + generation matches when accepting results; grid rendering shows
  the real decoded texture when available and falls back to the existing
  semantic icon otherwise. No filesystem IO runs on the UI thread.
- Tests verify cache hit/invalidation after metadata/content change, disk cache
  entry count, memory eviction bounds; live/offscreen captures show PNG, JPEG,
  SVG, PDF and video poster thumbnails with a text fallback icon; benchmark
  shows 24/24 cold + 24/24 warm disk-cache hits with bounded cache bytes.

### 1.4 Instant Navigator

- `src/navigator.rs` implements a dedicated bounded `NavigatorClient` worker
  thread (command queue 8, result queue 64, coalesced wake, cancellation flag,
  latest-request id check) running a fresh ephemeral traversal with 2 scoped
  workers per request (no persistent index or cache).
- Request validation: query capped at 128 chars, explicit root must be
  absolute; hidden preference and exclusion list are explicit request fields
  (`DEFAULT_EXCLUSIONS`: `.git`, `node_modules`, `target`, `.cache`, `dist`;
  simple `*`/`?` wildcard matching supported). UI root edit uses raw-byte-safe
  `PathEdit::for_path`/`PathEdit::resolve` so non-UTF-8 roots stay byte-exact
  when unchanged (tested).
- Traversal invariants: depth limit 12, entry limit 50,000 (counted before
  hidden/exclusion skip), content byte budget 64 MiB, per-file content read
  limit 2 MiB, result limit 500, bounded result queue; symlinks are never
  followed during traversal (`DirEntry::file_type` symlink is neither dir nor
  content file; content opens use `symlink_metadata` and regular-file check),
  so symlink loops are impossible. Content search only considers UTF-8,
  NUL-free regular files, returns line number + 180-char bounded sanitized
  snippet, and reserves result slots atomically across workers. Truncation
  reasons are collected/deduplicated and surfaced explicitly; inaccessible
  root reports an honest unavailable reason.
- `NavigatorEvent` streams `Progress`, `Batch` and `Finished` events;
  `NavigatorUi::apply_event` rejects wrong request ids and stale events after
  cancellation/close. Per-entry test pacing hook exercises cancellation in
  integration tests. `sort_results`/`trim_results` provide deterministic
  score/path ordering; `is_mutation_authority` is always false and activating a
  result closes Navigator and navigates normally (rescan resolves authoritative
  entries; directories use the stored scan `is_dir`, not a UI-thread stat).
- UI: modal overlay with title/subtitle, search field, editable root field
  (`Tab` toggles query/root editing, `Ctrl+M` mode, `Ctrl+H` hidden), mode/
  hidden toggles, exclusions line, progress/result/bytes/truncation status,
  virtualized result rows with path, filename/content badge, line snippet,
  selection/hover, keyboard Up/Down/Enter/Escape and double-click activation,
  scoped responsive layout at wide/narrow widths.

### 1.5 Searchable Command Palette

- `src/commands.rs` defines `CommandId` and `PaletteCommand` for 34 real
  supported commands (layout/Commander, Lens, Navigator, quick search, view/
  rail/inspector, tabs, new/rename/properties/Open With/archive/bookmark,
  copy/cut/paste/Trash, Lens zoom/PDF paging, refresh, Operations center).
  Availability is derived from live state (Trash, selection count, commander
  on/active, clipboard, tab count/closed tabs, archive extension, Lens kind/
  page) and disabled commands carry an honest reason. Labels/shortcuts reflect
  actual behavior (e.g. Lens toggle label switches between Preview/Close, PDF
  zoom enabled for image or PDF).
- `filter_commands` performs multi-token fuzzy subsequence search over label,
  category and shortcut with enabled-command preference and deterministic
  ordering. UI renders a modal with search field, shortcut column, category,
  disabled reasons, selected row, keyboard Up/Down/Enter/Backspace/Escape,
  pointer selection/click/outside close and responsive narrow layout.
- AccessKit exposes Command Palette dialog, close button, focused search entry,
  list items with label/category/shortcut/reason/disabled state; item node
  tokens include query hash and command-list signature/enabled state so stale
  actions fail after query or availability changes. Other new a11y nodes cover
  Commander group/panes/divider slider (Increment/Decrement)/Copy/Move/inactive
  items, Lens dialog/close/zoom/page controls, Navigator dialog/close/fields/
  toggles/result items with request-id tokens, plus existing ZF-03 nodes.

### 1.6 Preserved explorer, safety and packaging

- Existing ZF-00/01/02/03 functionality and tests remain green: 107 lib unit
  tests, 7 ZF-00 fixtures, 3 ZF-01 explorer fixtures, 27 ZF-02 engine
  operations tests, 4 ZF-02 UI tests, 9 ZF-03 feature tests, 4 ZF-03 UI tests;
  new ZF-04 tests add 6 feature + 5 UI/a11y fixtures (172 total).
- `src/main.rs` adds hidden worker dispatch flags (`--preview-worker`,
  `--thumbnail-worker`), ZF-04 capture flags, and headless
  `--benchmark-zf04-json <PATH> <fixture-dir>` mode driven by
  `src/zf04_bench.rs` using the production clients/workers/cache.
- Packaging/docs updated without install/default-manager changes: README and
  AGENTS describe ZF-04 controls, limits, cache/isolation and ZF-05+
  boundaries; `docs/ZF-03-DESKTOP-INTEGRATION.md` records that ZF-04 preserves
  packaging/default-manager rules and adds only the app-owned thumbnail cache;
  `packaging/PKGBUILD` description updated; isolated packaging verification run
  with `tools/package/verify_packaging.sh` (no system installation). The
  existing ZF-03-F1 system package remains untouched.

## 2. Safety requirements matrix

| Requirement | Implementation / evidence |
|---|---|
| All filesystem mutations via `src/ops/` engine | Commander Copy/Move build explicit `OperationRequest`s submitted through `submit_op`; previews/thumbnails/Navigator results and palette commands invoke existing actions only; no direct mutation path in new modules. Engine copy+move test with captured targets passes; live cross-pane copy produced real engine receipt (1 done / 0 failed / 120 bytes). |
| Preserve ZF-00/01/02/03 functionality, native UI and installed package | 161 preserved tests + 11 new tests pass; native Vulkan/GL captures and live/native probes exercise preserved rail/inspector/tabs/theme/session; `/usr/bin/zet-files` hash unchanged (`ef3f39fa…`), default handler `folio.desktop` unchanged, owner config hashes unchanged, no owner cache created. |
| Lens supported types + optional media honestly | Image/SVG/source/text/Markdown/PDF/WAV/audio/video paths implemented; 20 offscreen + 22 live captures; feature test covers source, Markdown inert HTML/links, PNG/JPEG/SVG, WAV, PDF, malformed PNG/SVG, oversized text, bounded source/Markdown truncation, binary unsupported, symlink rejection. Optional decoders report honest unsupported notices when absent. |
| No execution/scripts/network/external resources in previews | Isolated child with RLIMITs, `no_new_privs`, seccomp network-socket denial, process-group kill, env clear, direct argv decoders, `file`-only protocol whitelist, private 0700 PDF temp dir, bounded pipes/timeouts; SVG nested mode ignores external image hrefs; Markdown never executes HTML or fetches links/images; tests include `<script>`/inert link/external SVG href. |
| Bounded async preview/thumbnail workers, cancellation, limits, stale rejection | Bounded command/result queues, atomic latest-request checks, 8 s child timeout/6 s CPU, output/wire/image/text/span/block/disk/memory caps; `PreviewClient`/`ThumbnailClient` cancel kills active process group; unit/integration tests cover stale Lens results, cancelled request non-win, metadata invalidation, memory bounds. |
| Honest unsupported/malformed/oversized/inaccessible errors | Explicit `Unsupported`/error paths for binary/oversized/malformed/symlink/inaccessible/missing decoder; worker panic guard returns parser rejection wire; capture `lens-unsupported-wide.png`; tests cover malformed/oversized/symlink/binary and root unavailable/not-folder reasons. |
| Lazy real thumbnails, bounded XDG cache, invalidation, no UI-thread IO | Only visible grid cards requested (max 8 pending), worker decoding in sandboxed child, metadata/identity-keyed 128-bit cache key with disk prune 512 files/16 MiB and memory 128/24 MiB; request-id/generation-gated results; test verifies hit/invalidation/memory bounds; live/bench show real image/PDF/video thumbnails and 24/24 warm cache hits. |
| Instant Navigator fuzzy + scoped filename/content search, explicit roots, hidden/exclusions, progress, cancel, bounds, symlink-loop prevention, no index | `navigator.rs` 2-worker fresh traversal with depth/entry/byte/file/result caps, hidden/exclusions, symlink no-follow, atomic result cap, Progress/Batch/Finished events, cancellation and stale rejection; editable raw-safe root; tests cover hidden/exclusions/depth/symlink loop/content line+snippet/result cap/cancel/raw non-UTF-8 root; captures + live hidden toggle + 6,509-entry benchmark (no persistent files created). Results never mutation authority. |
| Command Palette real commands, contextual availability, shortcut labels, keyboard/a11y focus | 34 implemented `CommandId`s with live-state availability/reasons, multi-token fuzzy filter, shortcuts match handlers, modal keyboard/pointer and AccessKit dialog/entry/item nodes with query/list signature stale rejection; tests + captures + native AT-SPI action toggling Commander through palette item. |
| Raw-byte identity / no lossy FS access | `OsString`/`PathBuf` in preview/thumbnail worker argv and cache key; raw hex session Commander snapshot; Navigator root `PathEdit::for_path` preserves unchanged non-UTF-8 root (tested); display uses `sanitize_os_str`/`display_path`; Navigator activation re-resolves authoritative scan entries. |
| No filesystem IO on UI thread | Scan/preview/thumbnail/navigator/search/ops/properties/archive/apps/devices all bounded workers/children; Commander toggle avoids UI-thread stat; Navigator activation uses stored `is_dir`; root resolution is lexical; thumbnail requests read loaded entry paths; only GPU texture upload occurs in renderer. |
| Wide/narrow/fractional/HiDPI responsive + a11y | 20 offscreen captures (1440×900@1.5, @1.25, 1280×720@1.0, @2.0, 560×600) + 22 live 1440×900 screenshots; UI/a11y tests cover Commander/Lens/Navigator/Palette geometry/hit tests and stale tokens; native AT-SPI tree dump covers new nodes/actions. |
| Scope guardrails (no ZF-05+, no merge/install/release/default change) | No batch rename/duplicate finder/storage visualization/tags/Git/AI/remote/SFTP/SMB/multi-window; installed ZF-03-F1 package/default handler/owner config untouched; PR remains draft; audit handoff only. |

## 3. Validation

Local checks on the candidate tree (rustc/cargo 1.99.1):

```bash
cargo fmt --all -- --check                              # pass
cargo check --workspace --all-targets                   # pass
cargo clippy --workspace --all-targets -- -D warnings   # pass
cargo test --workspace -- --test-threads=1              # pass: 172 tests
cargo build --release --locked --offline                # pass, binary ccef5eb…
```

Test breakdown (**172 total**): 107 library/unit tests, 7 ZF-00 fixtures,
3 ZF-01 explorer fixtures, 27 ZF-02 operations integration tests, 4 ZF-02 UI
tests, 9 ZF-03 feature tests, 4 ZF-03 UI tests, **6 ZF-04 feature integration
tests** (`tests/zf04_features.rs`) and **5 ZF-04 UI/a11y tests**
(`tests/zf04_ui.rs`). New ZF-04 coverage includes isolated Lens worker supported
types/malformed/oversized/symlink/bounded source+Markdown, stale/cancel
rejection, Navigator hidden/exclusions/symlink-loop/depth/result/content/cancel/
non-UTF-8 root, thumbnail cache hit/invalidation/memory bounds, Commander
independent panes/session persistence/engine copy+move, palette contextual
catalog/search/PDF zoom, and Commander/Lens/Navigator/Palette layout, hit-test,
image primitive and AccessKit stale-token fixtures.

Exact-head CI on evidence/tooling commit `aa102e1` (both push and
pull_request triggers): **SUCCESS** —
`https://github.com/kryptek2000/zet-files/actions/runs/51073253589` (push) and
`https://github.com/kryptek2000/zet-files/actions/runs/51073262589`
(pull_request). The workflow (`.github/workflows/ci.yml`) runs fmt, check,
clippy with `-D warnings`, all 172 tests, `--release --locked`, and the
headless theme-fallback smoke check. The final closure/packaging-evidence
commit is verified by the same workflow; its exact head SHA and run URLs are
recorded in the vault closure copy, and the draft PR mirrors the same commit
sequence.

Packaging verification (`tools/package/verify_packaging.sh`) on the clean
implementation/evidence tree:
- `desktop-file-validate`: ok; all expected payload paths present
  (`usr/bin/zet-files`, desktop entry, hicolor icon, README.md,
  DESKTOP-INTEGRATION.md).
- Source tarball SHA-256 (verified tree): `f70d1a695a5f23e709355f44db337b9c1689ddb8e89aece6598ffac9300ab888`.
- Package SHA-256: `bd946103f6b60d39d8c3cce58713b2d3469247b1b6998fd1c9dce782999fa31f`;
  packaged binary SHA-256: `a12bef1c6681f85cbe8997a30d5b70d1b984d14b7657806ede756bf736824563`
  (built with `--remap-path-prefix` via `makepkg`).
- Isolated extraction into a disposable root (no system install), packaged
  desktop validation, `zet-files 0.1.0 --version`, theme fallback/theme smoke
  with throwaway config/state/Trash, and rollback/removal verification all
  passed; no `/usr`, owner config, Trash, cache or default handler was touched.
  Evidence output: `docs/evidence/zf04/probes/packaging-verification.txt`.
  The clean release build in the disposable `makepkg` tree took ~20 minutes on
  this shared, loaded host; one verification run was completed (not repeated
  twice as in ZF-03). The recorded tarball hash is for the tree at verification
  time; closure/doc-only edits after it do not change application source or the
  compiled binary.

## 4. Benchmarks (final binary `ccef5eb…`)

### 4.1 Explorer repeat benchmark (warm medians, isolated config per run)

Harness: `TMPDIR="$PWD/target" python3 tools/bench/run_benchmarks.py --binary
target/release/zet-files --out docs/evidence/zf04/benchmarks/explorer --sizes
10000,100000 --views list,grid --warm-runs 3 --baseline-summary
docs/evidence/benchmarks/summary.json`. Raw JSON and `SUMMARY.md` are retained.
Each run gets a fresh temporary config/state/Trash; page cache is not dropped.

| Entries | View | Startup first frame ms | First rows ms | Listing complete ms | Scroll CPU p50/p95 ms | Scroll total p50/p95 ms | Scroll rebuild p95 ms | Nav first rows ms | Idle CPU % (in-app) | Idle VmRSS / VmHWM MB | Threads |
|---:|:---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000 | grid | 157.9 | 167.8 | 158.6 | 0.676/0.956 | 1.980/3.510 | 0.255 | 8.7 | 0.009 | 71.9 / 74.4 | 21 |
| 10000 | list | 160.1 | 170.3 | 160.6 | 0.763/1.044 | 1.976/3.488 | 0.326 | 11.3 | 0.011 | 72.0 / 74.4 | 21 |
| 100000 | grid | 157.4 | 194.2 | 356.0 | 0.669/1.003 | 1.976/3.465 | 0.249 | 7.6 | 0.010 | 98.4 / 112.6 | 21 |
| 100000 | list | 161.4 | 193.7 | 356.2 | 0.780/1.191 | 2.003/3.400 | 0.372 | 10.3 | 0.011 | 98.6 / 113.3 | 21 |

Disposition vs charter provisional targets (same-run medians): warm startup
157.4–161.4 ms worst across sizes/views (< 300 ms, MET); first usable 10k
batch 167.8/170.3 ms (grid/list) and 100k first rows 194.2/193.7 ms (< 200 ms,
MET); p95 CPU input-to-submit while scrolling 1.044/1.191 ms worst across
sizes/views (< 16.7 ms, MET on CPU metric, excluding swapchain acquire/vsync
and compositor scanout); idle in-app CPU 0.010–0.011% (< 0.1%, MET; external
/proc 10 ms tick samples 0.0%); idle VmRSS worst 98.6 MB (100k list; marginal
< 100 MB exclusion-of-GPU target, MET on this run; peak VmHWM 113.3 MB).
Threads increased from 17 (ZF-03) to 21 due to the additional bounded scan/
preview/thumbnail/Navigator worker threads; idle RSS increased ~1.5 MB vs
ZF-03's 96.9/97.1 MB; scroll rebuild/total p95 remain ~0.25–0.37/3.4–3.5 ms.
Cold-cache startup remains UNVERIFIED without root; first-run samples
(10k grid/list first rows 171.5/203.2 ms, 100k 192.3/214.5 ms) and shared-host
variance are retained in raw JSON. Earlier repeat had 100k list idle VmRSS
99.1 MB; figures are from the retained final run without smoothing.

### 4.2 Preview / thumbnail / Instant Navigator benchmark

Harness: `python3 tools/bench/bench_zf04.py --binary target/release/zet-files
--out docs/evidence/zf04/benchmarks/preview-search`. Uses production
`PreviewClient`, `ThumbnailClient` and `NavigatorClient` workers/child sandbox
and fresh isolated `ZET_FILES_CACHE_DIR`.

ZET Lens isolated preview worker (3 requests per file; wall ms):

| Fixture | Bytes | Kind | Median ms | Min/Max ms | Result |
|---|---:|---|---:|---:|---|
| clip.mp4 | 180982 | Video | 170.8 | 170.6/174.7 | ok (poster+metadata) |
| guide.md | 78960 | Markdown | 8.4 | 8.3/8.5 | ok |
| image.png | 27872 | Image | 26.8 | 25.1/27.2 | ok |
| notes.txt | 122000 | Text | 8.4 | 8.2/8.6 | ok |
| photo.jpg | 61854 | Image | 20.7 | 20.6/25.4 | ok |
| report.pdf | 1161 | PDF | 69.0 | 68.5/69.0 | ok (poppler page) |
| source.rs | 90300 | Source | 18.5 | 16.7/18.8 | ok |
| tone.wav | 160044 | Audio | 8.4 | 8.4/8.6 | ok |
| vector.svg | 311 | Image | 12.6 | 12.5/14.6 | ok |

Lazy thumbnails (24 supported candidates): cold generation 24/24 ok in
673.6 ms total (median 8.5 ms/file); warm disk-cache 24/24 ok with 24/24
`from_cache=true` in 51.8 ms total (median 2.2 ms/file); cache after run
24 files / 79,878 B (well under 512 files / 16 MiB).

Instant Navigator (6,509 entries scanned, hidden/excluded noise present,
no persistent index):

| Mode | Runs | Total ms (runs) | Median total ms | Median first batch ms | Results | Bytes scanned | Truncated |
|---|---:|---|---:|---:|---:|---:|---|
| fuzzy (`needle`) | 3 | 4.306, 4.147, 4.157 | 4.157 | 2.066 | 80 | 0 | none |
| content (`target payload`) | 3 | 37.442, 37.427, 37.439 | 37.439 | 4.129 | 400 | 1,809,200 | none |

These are headless worker/search timings on the shared host, not GPU render or
cold-page-cache claims; raw JSON is retained without smoothing.

## 5. Evidence index

All ZF-04 evidence is under `docs/evidence/zf04/` (indexed in
[`README.md`](evidence/zf04/README.md), capture index in
[`CAPTURES.md`](evidence/zf04/CAPTURES.md)):

- 20 deterministic offscreen native Vulkan captures under `captures/`
  (Commander wide/125%/200%/narrow, Lens image wide+narrow/source 100%+wide/
  Markdown/PDF page 2/audio/video/unsupported, Navigator fuzzy/content/narrow,
  Palette wide/narrow, thumbnails grid wide/narrow).
- 22 live nested-Wayland screenshots under `captures/live/` plus
  `probes/live-wayland-probe.txt`, `live-ops-journal.jsonl`,
  `live-session-commander.json`, `live-session-restored.json`,
  `live-wayland-app.log`, `live-isolation.txt` demonstrating real keyboard
  flows, engine copy receipt, lazy thumbnail cache, hidden Navigator toggle,
  Commander pane switch and session restore.
- Native Omarchy/Hyprland probe `probes/native-omarchy-session.txt` plus
  `a11y-zf04-native-{initial,navigator,palette,commander-action,commander}.txt`
  recorded with the final binary's real Vulkan renderer and isolated config/
  state/Trash/cache, including AT-SPI click activation of the palette item and
  owner-config/default-handler unchanged confirmation.
- `probes/environment.txt` and `probes/packaging-verification.txt` (packaging
  output recorded by the packaging-evidence follow-up commit).
- `benchmarks/explorer/` (16 raw JSON + summary JSON/MD) and
  `benchmarks/preview-search/` (raw/summary JSON + Markdown).

Prior ZF-00/01/02/03 evidence and closures remain preserved under
`docs/evidence/` and `docs/ZF-0*-CLOSURE.md`.

## 6. Limitations / unverified (honest)

- Independent audit and owner visual/live acceptance remain pending; this
  report does not self-audit or grant acceptance.
- Cold page-cache startup (requires root) is unverified. Explorer benchmarks
  ran on the shared host with warm page cache; the same-day repeat's first-run
  samples and raw JSON are retained. Run-to-run host variance can move idle
  RSS near the 100 MB target (final run worst 98.6 MB; an earlier repeat was
  99.1 MB) and thread count is now 21 due to the added bounded workers.
- Optional poppler (`pdfinfo`/`pdftoppm`) and ffmpeg/ffprobe are runtime
  decoders only; absent/incompatible decoders produce honest unsupported or
  metadata-only notices and fallback icons, and are not hard package
  dependencies. Video preview is single-frame poster + metadata, not playback;
  audio preview is waveform + metadata, not playback. PDF renders one page per
  isolated request at 110 dpi; extremely large pages/archives may be rejected
  by pixel/size/time limits rather than partially decoded.
- Preview/thumbnail child workers have a 1536 MiB address-space limit chosen to
  let optional ffmpeg initialize under single-thread mode while remaining
  bounded; all children still have 6 s CPU, 32 MiB file-size, 64 fd, zero core,
  no_new_privs, network-socket seccomp, clean env and process-group termination.
  Markdown is a bounded safe subset, not full CommonMark/GFM; raw HTML is
  literal and links are inert. SVG ignores external resources and uses no
  fonts. Text/source and Markdown previews truncate at documented line/char/
  block/span budgets.
- Instant Navigator is ephemeral (no persistent index/cache): content search
  reads only UTF-8/NUL-free regular files up to 2 MiB each and 64 MiB total;
  binary/non-UTF-8/oversized files are skipped for content matching; deep/large
  trees stop at depth 12/50k entries/64 MiB/500 results and report explicit
  truncation. Exclusions are the documented default set (wildcards supported
  in the request model); Navigator results remain navigation hints and are
  revalidated on activation. No Git/AI/remote/duplicate/batch-rename/storage
  visualization features were added.
- Nested live probe uses headless Sway with software GL llvmpipe; native
  Omarchy probe used the real Hyprland session and Vulkan Intel renderer with
  isolated config/state/Trash/cache and no whole-desktop screenshot (to avoid
  capturing unrelated owner desktop content). Physical monitor scanout/HiDPI
  input devices and physical media decoders beyond the tested fixtures remain
  unverified live.
- The installed `/usr/bin/zet-files` system package intentionally remains
  ZF-03-F1; no `pacman -U`, default-handler change, Omarchy/Hyprland edit, merge
  or release was performed. Packaging verification builds/extracts only into a
  disposable root and removes it; outer package container hash can vary with
  disposable build-path metadata while the mapped binary is reproducible on a
  fixed toolchain/cache. Closure/report-only commits after the evidence tree do
  not change application source or the candidate binary.

## 7. Handoff

ZF-04 implementation, evidence, package verification, repeated explorer and
preview/search benchmarks, draft PR #7 and exact-head CI are ready for
**independent audit**. No merge, system installation, default-manager change,
global Omarchy/Hyprland config change or release was performed. The auditor
should verify the requirements/safety matrix against source, inspect
`docs/evidence/zf04/` artifacts (isolated worker sandbox/process-group
lifecycle, thumbnail cache key/invalidation/bounds, Navigator traversal/content
bounds/stale rejection, raw-byte roots, Commander transfer targets through the
engine, palette availability/a11y, evidence isolation/authenticity), run the
required checks on the exact PR head, and report findings separately.
