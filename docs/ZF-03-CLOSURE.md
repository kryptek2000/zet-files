# ZF-03 Everyday File Manager Replacement — Closure Report

**Status:** implementation + evidence candidate complete; **stopped at
independent audit handoff**. Not merged, installed system-wide, released,
default-handler switched, or self-audited. Owner visual/live acceptance and the
independent audit remain separate gates.

- Repository: `kryptek2000/zet-files`
- Branch: `feat/zf03-everyday-replacement`
- Approved baseline: `947700b58342d1305156b13058f46eedb12b4653`
  (`origin/main`, accepted ZF-02-F1 merge)
- Draft pull request: #6 — https://github.com/kryptek2000/zet-files/pull/6
- Implementation commit: `fb10ead281bb98e05bec87022b6b0906f4664d46`
  ("Implement ZF-03 everyday file manager replacement")
- Evidence commit: `2e82c1a40e7730dcaeda6eac15727aa0dac3e5be`
  ("Add ZF-03 captures, probes, benchmarks and packaging evidence")
- Final closure/CI commit: the follow-up commit containing this report; exact
  final head SHA and exact-head CI run URLs are recorded in the vault copy at
  `/home/bandit/Documents/Obsidian-Vault/OpenCode Chats/ZF-03-CLOSURE.md`.
- Candidate release binary SHA-256:
  `338941198c8d031beb5431ce6349ca549ea9384b4ddba8120645b44af243c301`
  (`cargo build --release --locked --offline` from the implementation/evidence
  tree; CI rebuilds `--release --locked`).

## 1. Architecture and implementation

ZF-00/ZF-01/ZF-02/ZF-02-F1 behavior, native winit + wgpu + cosmic-text +
AccessKit architecture, raw-byte identity rules, Signature Edition visual
language and the authoritative `src/ops/` mutation engine are preserved.

### 1.1 Tabs and persistent session

- `src/session.rs` defines raw-byte-hex (`path`, selection names, closed/recent
  locations) JSON persisted atomically (temp + rename) at
  `$XDG_CONFIG_HOME/zet-files/session.json` (diagnostic override
  `ZET_FILES_CONFIG_DIR`; default `session.json` alongside app prefs).
  Corrupt/missing/invalid records fail safe; counts/indexes are clamped.
  Location validation accepts the synthetic Trash view marker or non-empty
  absolute paths without NUL bytes; `..` components are not rejected or
  normalized by the decoder, so such stored paths remain as stored (the file
  is app-owned config; low risk).
- `TabState` snapshots each tab's directory, back/forward history, primary
  selection + selected set, scroll row, view, hidden flag, sort and search
  query. `AppState` keeps the existing canonical explorer fields synchronized
  with the active tab; `load_active_tab` assigns globally monotonic scan
  generations (`next_generation`) so stale scan batches cannot cross tabs.
- UI/actions: accessible tab bar below the toolbar with per-tab labels, close
  buttons, `+` new tab and context menu; `Ctrl+T` new tab, `Ctrl+Shift+D`
  duplicate, `Ctrl+W` close, `Ctrl+Shift+T` reopen closed, `Ctrl+Tab` /
  `Ctrl+Shift+Tab` cycle, `Alt+1..9` direct switch, per-tab strip hit testing and
  revision-aware accessibility nodes. Closing the window persists the session;
  reopening without a CLI directory restores tabs, active index, closed list
  and recents; an explicit CLI directory bypasses restored session tabs and
  opens that directory as a new single-tab session.
- Missing/unavailable directories are kept as honest error tabs (title/status
  “Folder not found”, empty item state), never silently dropped. Pending
  operations keep their captured absolute source/destination targets when tabs
  switch (`tab_switch_keeps_captured_operation_target_paths`).

### 1.2 Bookmarks, recents and Places rail

- `src/bookmarks.rs` persists raw-hex paths + validated labels at
  `$XDG_CONFIG_HOME/zet-files/bookmarks.json` atomically, with add, rename,
  remove, move-up/move-down/move-to and availability refresh. Corrupt/missing
  files fall back safely.
- The Places rail (`state::rail_rows` / `rail_entries`) integrates Places,
  Bookmarks, Recent (bounded to 8) and Devices (bounded to 8) with section
  headers/dividers and keyboard/pointer navigation. Missing bookmarks are
  visually and accessibly distinguished (warning icon; “unavailable”
  description; activation shows a toast instead of navigating) and live
  re-checked on refresh.
- Bookmark context menu supports Open, Rename… (`DialogKind::BookmarkName`
  with validated inline errors), Move up/down and Remove. `Ctrl+D` adds the
  current folder; successful add/rename/remove/reorder persists immediately.
  Recents remove/open are available from context menus; navigation history is
  per-tab.

### 1.3 Bounded quick filename search

- `src/fs/search.rs` runs a dedicated `zet-files-search` worker with bounded
  sync command/result channels (`16`/`64`), coalesced wake callback, 128-char
  query cap, 500,000-entry scan cap and cancellation flag. Requests carry
  request id + directory scan generation; stale/aborted results are rejected.
  Matching is case-insensitive Unicode lowercase + ASCII fast path, raw-byte
  identity (`OsString`/`HashSet<OsString>`) and respects the session's
  hidden-file flag.
- Search never creates or mutates targets. `DirState::set_search_filter`
  filters only already-authoritative loaded entries; clearing search restores
  those same entries and selection/scroll validity is re-clamped. The toolbar
  search pill reuses the existing editor visuals, shows bounded
  loading/error/match status, keeps the query readable at narrow widths (status
  bar carries counts), and exposes AccessKit toggle/entry nodes with stale
  token rejection.

### 1.4 XDG Open / Open With

- `src/platform/apps.rs` detects MIME types (`xdg-mime query filetype`, with
  extension/dir fallback), scans installed XDG application directories
  (`XDG_DATA_HOME`, `XDG_DATA_DIRS`, Flatpak-style dirs; bounded descriptor
  files 256 KiB and ≤64 apps), parses `[Desktop Entry]` and `mimeapps.list`
  default/added/removed associations, and orders a chooser with the XDG default
  first. `NoDisplay=true` apps are retained only for default resolution and
  hidden from the generic chooser tail; `Hidden=true` is ignored.
- Launching uses `std::process::Command` with direct argv (never a shell),
  parses quotes/escapes safely, expands `%f/%F/%u/%U` with raw path bytes,
  supports `%c/%k/%%`, and rejects `Terminal=true` apps honestly. Missing
  associations open the chooser; no default app, launch failure, missing
  executable or stale request produces an honest error toast/dialog state.
- Context menu `Open` / `Open With…` opens the async chooser modal with
  keyboard/pointer navigation and AccessKit dialog/list/button nodes; default
  open runs asynchronously through the same bounded worker and revalidates
  raw paths.

### 1.5 Properties and async directory sizing

- `src/fs/properties.rs` reads metadata with `lstat`/`symlink_metadata` (never
  follows links), showing name, type, original path, logical size, modified/
  accessed/changed timestamps, mode/permissions, uid/gid/names, device/inode/
  nlink identity, and symlink target plus target-exists status for links.
  Inaccessible/unknown fields render honestly (`Unknown`/`Unavailable`) rather
  than guessed.
- A two-phase `PropertiesClient` worker (`16`/`64` bounded channels, coalesced
  wake, cancellation) emits basic metadata immediately and then recursive
  directory totals—no UI-thread I/O. Recursive sizing uses no-follow `lstat`,
  skips symlinks as entries, counts files/folders/inaccessible entries, is
  bounded to 1,000,000 entries and depth 256, and reports `Incomplete` with
  partial bytes and reason when inaccessible/limited/cancelled. The modal shows
  loading/complete/incomplete states with singular/plural contents text, Esc/
  close/accessibility support and stale-result rejection.

### 1.6 Devices and UDisks2 actions

- `src/platform/devices.rs` discovers real mounted filesystems from
  `/proc/self/mountinfo` (filtering pseudo filesystems; raw mountinfo unescape),
  adds sysfs block-device metadata (`model`, `removable`, capacity) and
  `statvfs` free/total capacity. Unmounted block devices/partitions are
  enumerated from `/sys/class/block` (excluding already-mounted devices and
  loop/ram/pseudo devices) with model/removable/size; bounded to 128 devices.
- Mount/unmount/eject invoke unprivileged `udisksctl mount|unmount|power-off
  --block-device <dev> --no-user-interaction` via direct argv (no shell, no
  privileged helpers, no polkit prompt automation). Busy, authorization-denied,
  missing-client and removed-device failures are classified honestly and shown
  in rail/modal state and toasts.
- Unmount/eject fail closed whenever `state.ops.active` is non-empty or a
  conflict dialog is pending (`state::can_eject_device`), tested in
  `device_action_on_removed_device_fails_and_active_ops_block_ejection`.
  Mounted devices show mount point and free/total capacity in the rail; the
  device context menu offers Mount / Open mount / Unmount / Eject as
  applicable. Native evidence shows real mounts and `/dev/sda*` devices with
  read-only discovery; live physical mount/unmount/eject was intentionally not
  exercised on owner hardware.

### 1.7 Bounded archive browsing and safe extraction

- `src/ops/archive.rs` implements bounded streaming TAR (ustar/GNU/PAX),
  TAR.GZ/TGZ (`flate2` with `rust_backend`) and ZIP (stored/deflate,
  non-ZIP64, unencrypted), bounded by 4096 entries, 64 MiB per entry, 256 MiB
  total uncompressed, 200× ratio + 1 MiB slack, chunked I/O and cancellation
  checks. It validates TAR headers/checksums/PAX numeric records, ZIP central
  directory/local headers/CRC32 and sizes, rejects traversal/absolute/empty
  or dot components, symlink/hardlink/special entries, encryption, unsupported
  methods/formats/ZIP64 and decompression-bomb ratios.
- `OperationKind::ExtractArchive` integrates with the existing safe engine:
  planning validates exactly one regular archive, destination folder, archive
  kind, entry safety and total selected size; selected names are resolved
  against the freshly listed archive metadata (listings are never mutation
  authority). Execution stages each file into hidden temp artifacts in the
  destination tree, verifies parent path components are real directories (no
  symlink escape), revalidates archive identity/size, uses the existing
  conflict policy correctness (Ask/Skip/Keep Both/authorized Replace),
  cancellation cleanup, `publish_temp`/`renameat2`, journal intents/results and
  durable receipts. Empty directories are created safely. The archive browser
  modal lists entries with safe/unsafe badges, per-entry selection and Extract
  All / Extract Selected / Close controls, keyboard focus/Enter/Escape/Ctrl+A
  and AccessKit nodes; extraction progress/cancel/conflicts/receipts appear in
  the existing Operations center. Supported formats/limits are documented in
  README and `docs/ZF-03-DESKTOP-INTEGRATION.md`.

### 1.8 Native desktop identity and packaging

- Native Wayland app ID is `org.zetfiles.ZetFiles` (`with_name`), desktop entry
  `packaging/org.zetfiles.ZetFiles.desktop` (validated with
  `desktop-file-validate`), SVG icon at `assets/org.zetfiles.ZetFiles.svg`
  and matching icon source asset. `Exec=zet-files %f` passes a directory/file
  as one argv entry; launching `zet-files /path` opens that directory directly.
- `packaging/PKGBUILD` is an Arch-compatible recipe building from a sorted
  deterministic source tarball with `cargo build --release --locked --offline`,
  offline cargo config, `SOURCE_DATE_EPOCH` and
  `--remap-path-prefix=$srcdir=/build/zet-files`, and installing binary, desktop
  entry, hicolor icon, README and `DESKTOP-INTEGRATION.md`.
- `tools/package/verify_packaging.sh` performs isolated source tarball creation,
  `makepkg` in a disposable work dir under git-ignored `target/`, payload
  validation, extraction into a disposable root (no system install), desktop
  validation, isolated `--version` / `--print-theme` fallback / theme/size
  smoke checks, and rollback/removal verification. Optional default-manager
  and Hyprland keybinding instructions with rollback live only in
  `docs/ZF-03-DESKTOP-INTEGRATION.md`; nothing writes owner Omarchy/Hyprland
  config or `mimeapps.list`.

### 1.9 UI, accessibility and preserved explorer behavior

- New UI: tab bar, search editor/status, expanded rail sections, Open With /
  Properties / archive browser modals, bookmark rename dialog, device
  capacity/mount rows and context menus, plus `search`/`plus`/`star` icons
  (`ICON_COUNT=44`). Scene building remains a pure function of state/fonts,
  virtualized, semantic-palette themed, responsive at narrow 560×600 and
  fractional/HiDPI scales; Windows/older UI tests updated for the tab bar.
- AccessKit exposes tab list/tabs/close/new, search toggle/entry, bookmark/
  recent/device rail controls with availability/mount descriptions, modal
  dialogs/items/buttons/close, and token/revision-aware node IDs with stale
  rejection. Native AT-SPI actions and tree dumps are recorded under
  `docs/evidence/zf03/probes/`.
- Preserved functionality: ZF-00 fixtures, ZF-01 explorer layout/navigation,
  ZF-02 engine (create/rename/copy/move/trash/restore, conflicts, journal
  crash recovery, clipboard/DnD), Operations center and Trash remain green.

## 2. Safety requirements matrix

| Requirement | Implementation / evidence |
|---|---|
| All filesystem mutations via `src/ops/` engine | Existing engine paths preserved; archive extraction is `OperationKind::ExtractArchive` with staging/publication/journal/receipts; UI/search/archive listing never writes browsed files; only captures, benchmarks, prefs/session/bookmarks/journal/capture PNGs use direct app-owned IO. |
| Preserve ZF-00/01/02/F1 functionality & native UI | 106 lib + 7 ZF-00 + 3 ZF-01 + 27 ZF-02 ops + 4 ZF-02 UI tests pass; native Vulkan/GL captures and native Omarchy launch confirmed. |
| Raw-byte identity, no lossy FS access | `OsString`/hex session/bookmark/journal paths; search raw `OsString` identity/filter; archive entry raw bytes + sanitized display; Open With raw argv substitution tests. |
| No shell execution / no file execution | Open/Open With and `udisksctl` use direct `Command` argv only; desktop Exec parsing rejects terminal apps; tests cover shell metacharacters/raw paths/failures. |
| Tabs independent state & pending ops keep targets | `TabState` snapshots dir/history/selection/scroll/view/hidden/sort/search; generation-tagged scans; `tab_switch_keeps_captured_operation_target_paths`. |
| Session restore safe for missing/corrupt | Atomic hex JSON, schema validation, clamped counts, safe fallback; live probe restore valid + missing path screenshots/transcript. |
| Bookmarks persist in XDG config; unavailable distinguished | `src/bookmarks.rs` CRUD/reorder atomic; rail availability refresh; live probe add/rename/reorder/remove + native AT-SPI available/unavailable nodes; corrupt test. |
| Quick search bounded/cancellable/stale-safe/hidden-aware | Dedicated bounded worker + limits; unit/integration/UI tests; live search report/draft-hidden screenshots; search only filters authoritative entries. |
| Open/Open With MIME chooser + honest failures | XDG MIME/app parsing + chooser modal; direct argv; missing association/failed launch/terminal rejection tests + live chooser captures. |
| Properties async dir size, symlink/honest metadata | Two-phase cancellable worker; no-follow `lstat`; bounded 1M/256; symlink target/existence; tests + offscreen/live modal captures + native a11y. |
| Device discovery + UDisks2 actions, busy/auth/removed, guard | Real mountinfo/sysfs/statvfs + `udisksctl --no-user-interaction`; classification/removed/active-op tests; native AT-SPI real mounts/devices; no hardware mount/unmount/eject run. |
| Archives browse/extract safe through engine, limits/conflicts/cancel | Bounded TAR/TGZ/ZIP parser + safety/limit tests; engine ExtractArchive tests; live extract/conflict Keep Both/traversal rejection/journal receipts. |
| Desktop integration/native app ID/icon/PKGBUILD/rollback | `org.zetfiles.ZetFiles` Wayland/desktop/icon; `packaging/PKGBUILD`; `verify_packaging.sh` two-run isolated verification; optional docs only, no default/global config writes. |
| Wide/narrow/HiDPI/fractional layouts & performance | 13 offscreen captures incl 100%/150%/200% and 560×600; live 1440×900 screenshots; repeated 10k/100k list+grid and 1 GiB copy benchmarks on final binary. |
| Scope guardrails (no ZF-04+, no merge/install/release/default change) | No split-pane/previews/Git/AI/remote/indexing/permanent delete; default handler still `folio.desktop`, owner config/state absent, branch stopped at audit handoff. |

## 3. Validation

Final implementation/evidence tree checks (`cargo` local 1.99.1 / CI stable):

```bash
cargo fmt --all -- --check                         # pass
cargo check --workspace --all-targets              # pass
cargo clippy --workspace --all-targets -- -D warnings  # pass
cargo test --workspace                             # pass: 158 tests
cargo build --release --locked --offline           # pass
```

Test breakdown (**158 total**): 106 library/unit tests (new bookmark/session/
search/properties/apps/devices/archive/engine-extraction coverage), 7 ZF-00,
3 ZF-01, 27 ZF-02 operations, 4 ZF-02 UI, 7 ZF-03 feature integration tests and
4 ZF-03 UI/a11y fixtures. New tests include archive extraction through the
real engine (success, conflicts, cancellation, traversal/symlink/bomb/limit
rejection), raw/hidden/stale search, async properties directory sizing,
launch failures/terminal rejection/raw path argv, removed-device/active-op
eject guard and operation target retention across tabs.

Exact-head CI: the implementation/evidence commit and the final closure commit
are verified by `.github/workflows/ci.yml` (fmt, check, clippy with
`-D warnings`, test, `--release --locked`, headless theme fallback smoke).
Exact final head SHA and run URLs are recorded in the vault closure copy; the
draft PR reflects the same commit sequence. Local release binary SHA-256:
`338941198c8d031beb5431ce6349ca549ea9384b4ddba8120645b44af243c301`.

Packaging verification (`tools/package/verify_packaging.sh`) ran twice in
isolated disposable work directories on the implementation tree:

- `desktop-file-validate`: ok; all six expected package payload paths present.
- Source tarball SHA-256 identical in both runs:
  `7a8153927e434e5c1d8ed94454e6fecd46b6afe6eaf945f13172d44ca52a01b4`.
- Extracted packaged binary SHA-256 identical in both runs:
  `030ff36c73d837a209f9623f4effcf944b24dc0afde0dfe35092d313d27e74e1`
  (built with `--remap-path-prefix` via `makepkg`).
- Outer `.pkg.tar.zst` container SHA-256 differed only because `makepkg`
  metadata embeds the disposable build path (`5656eb68…` vs `73feb7d0…`).
- Isolated extraction into a disposable root (no system install), packaged
  desktop validation, `zet-files 0.1.0 --version`, theme fallback/size smoke
  with throwaway config/state/Trash and rollback/removal verification all
  passed; no `/usr`, owner config, Trash or default handler was touched.
- Evidence output: `docs/evidence/zf03/probes/packaging-verification.txt`.

Live/native evidence summary:

- `tools/capture/run_zf03_captures.sh` produced 13 deterministic offscreen
  captures through the real wgpu Vulkan Intel renderer with disposable
  fixtures; `tools/probes/zf03_live_probe.sh` produced 17 live screenshots and
  a full transcript from a nested headless Wayland Sway probe (`WGPU_BACKEND=gl`
  llvmpipe) covering tabs/session restore/missing/missing-restore, bookmarks
  CRUD, search hidden respect, Open With chooser, properties including symlink
  info, archive browse/extract/conflict Keep Both/traversal rejection with
  real journal receipts; artifacts are in `docs/evidence/zf03/`.
- Real native Omarchy/Hyprland session launch of the final binary used the
  isolated config/state/Trash and the Vulkan renderer (`org.zetfiles.ZetFiles`
  client mapped, startup 141.8 ms). Native AT-SPI actions opened the places
  rail and quick search entry; the recorded tree includes accessible tabs,
  bookmark availability (`available`/`unavailable`), real mounted/unmounted
  devices with free/total capacity, and search entry description. The owner's
  session lock screen was active (`omarchy-shell lock isLocked=true`), so
  whole-desktop `grim` captured only the lock overlay and is not presented as
  app evidence; the limitation is recorded honestly in
  `probes/native-omarchy-session.txt`.
- Isolation verified: `~/.config/zet-files` and `~/.local/state/zet-files`
  remain absent; default `inode/directory` handler remains `folio.desktop`;
  no Omarchy/Hyprland config or real Trash was touched.

## 4. Benchmarks (final binary `33894119…`)

### Explorer repeat benchmark (warm medians, isolated config per run)

Harness: `TMPDIR="$PWD/target" python3 tools/bench/run_benchmarks.py --binary
target/release/zet-files --out docs/evidence/zf03/benchmarks/explorer --sizes
10000,100000 --views list,grid --warm-runs 3 --baseline-summary
docs/evidence/benchmarks/summary.json`. Raw JSON and `SUMMARY.md` retained.

| Entries | View | Startup first frame ms | First rows ms | Listing complete ms | Scroll CPU p95 ms | Scroll total p95 ms | Rebuild p95 ms | Idle VmRSS / VmHWM MB |
|---:|:---:|---:|---:|---:|---:|---:|---:|---:|
| 10000 | grid | 170.5 | 205.2 | 205.5 | 0.777 | 1.686 | 0.193 | 70.0 / 73.2 |
| 10000 | list | 184.9 | 211.0 | 211.8 | 0.839 | 1.700 | 0.279 | 70.8 / 73.4 |
| 100000 | grid | 171.6 | 198.6 | 411.3 | 1.021 | 1.772 | 0.180 | 97.1 / 112.7 |
| 100000 | list | 179.9 | 204.7 | 411.7 | 0.864 | 1.647 | 0.271 | 96.9 / 113.0 |

The measured ZF-03 warm medians are: 10k first rows **205.2 ms (grid)** and
**211.0 ms (list)** (above the provisional <200 ms target); 100k first rows
**198.6 ms (grid)** and **204.7 ms (list)** (about 11% above ZF-02's recorded
178.8/184.9 ms); warm startup **170.5–184.9 ms** at 10k and **171.6–179.9 ms**
at 100k (about 14–17% above ZF-02's recorded ~143–151 ms). These table/raw-data
figures supersede stale ZF-01/ZF-02 prose figures (e.g. 169/292 ms first rows
or 185/179 ms at 100k) that do not describe this ZF-03 run. 100k scroll CPU
p95 remains ≤1.021 ms in both views, total p95 ≤1.772 ms, rebuild p95
≤0.271 ms; idle CPU warm medians 0.010% in-app, so interactive scroll/rebuild
is not regressed. The warm-start/first-row target gap remains an owner
disposition gate; ZF-03-F1 did not undertake a general performance
optimization. First-run samples varied (10k grid 159.4 ms, 10k list 650.4 ms,
100k grid 237.1 ms, 100k list 144.9 ms startup) on the shared host and are
retained in raw JSON; cold page-cache startup was not measured.

### 1 GiB copy benchmark (warm btrfs, 3 runs each, SHA-256 verified)

Harness: `python3 tools/bench/bench_copy.py --binary target/release/zet-files
--out docs/evidence/zf03/benchmarks --runs 3`. Source 1024 MiB pseudo-random;
engine copies include journal intents/results and metadata preservation.

| Method | Runs | Median ms | Median MiB/s | Min ms | Max ms | SHA-256 |
|---|---:|---:|---:|---:|---:|---|
| ZF-02 engine copy | 3 | 6941.821 | 147.51 | 6312.164 | 8165.504 | 3/3 verified |
| native `cp --reflink=never --preserve` | 3 | 5582.292 | 183.44 | 3631.743 | 6189.996 | 3/3 verified |

Engine/native median wall-time ratio on this final run: **1.244** (engine
slower under shared-host variance; earlier benchmark runs varied materially,
including a prior ZF-02 run at ratio 0.921—both sets are recorded honestly;
no cold-cache claim). The engine remains within ~1.3× native `cp` while
journaling and preserving metadata.

## 5. Evidence index

All ZF-03 evidence is under `docs/evidence/zf03/` (indexed in
[`README.md`](evidence/zf03/README.md)): 13 offscreen native Vulkan captures,
17 live Wayland screenshots, live probe transcript + session/bookmarks/journal/
app log artifacts, native Omarchy session/AT-SPI transcripts, environment and
isolation notes, packaging verification output, final explorer/copy benchmark
JSON+Markdown. Prior ZF-00/01/02 evidence remains preserved.

## 6. Limitations / unverified (honest)

- Independent audit and owner live/visual acceptance remain pending; this
  report does not self-audit or grant acceptance.
- Owner Omarchy session lock screen prevented whole-desktop app screenshots
  during native probes; native compositor/client/renderer/AT-SPI checks were
  recorded instead, with interactive screenshots from nested headless Wayland
  and native Vulkan offscreen captures. Nested live tests used software GL
  llvmpipe, not physical monitor scanout/HiDPI input devices.
- Cold page-cache startup/copy, physical disk exhaustion/ENOSPC, X11/other
  compositors, real removable-media mount/unmount/eject, network/multi-disk
  filesystems, polkit prompts and root/capability edge cases remain unverified.
  Device guards/classification are covered by tests and read-only discovery;
  no hardware mount/unmount/eject or default-handler switch was performed.
- Archive browsing/extraction supports TAR/GNU/PAX, TAR.GZ/TGZ and
  stored/deflate ZIP (non-ZIP64, unencrypted) only; 7z/RAR/xz/zstd tar,
  multi-disk/encrypted/ZIP64 archives, unsupported methods and symlink/
  hardlink/special entries are rejected. Per-entry tar.gz extraction rescans
  streams (safe but slower for huge compressed multi-entry archives).
- Properties sizing is bounded and reports partial/inaccessible states;
  ACLs/SELinux labels/rich metadata beyond mode/owner/times/identity/xattrs
  fields shown are not displayed. Open With ignores rare Exec field codes
  outside the documented subset and rejects `Terminal=true`.
- Journal remains receipts, not backup/undo; recovery never auto-deletes
  ambiguous artifacts. Permanent deletion/Empty Trash is intentionally absent.
  ZF-04+ features (split-pane, previews, Git/AI/remote/indexing) were not
  started. Cold-cache/other-compositor/`winit 0.31.0-beta.5` constraints remain
  as documented in prior phases.
- Packaging source tarball hash is deterministic for a fixed tree and the
  extracted packaged binary is reproducible across disposable build paths via
  path remapping; the outer `.pkg.tar.zst` container hash can vary with
  `makepkg` build-directory metadata. Closure/report doc-only commits after the
  evidence commit do not change application source.

## 7. Handoff

ZF-03 implementation, evidence, packaging verification, repeated benchmarks,
draft PR and exact-head CI are ready for **independent audit**. No merge,
system installation, default-manager change, global Omarchy/Hyprland config
change, or release was performed. The auditor should verify the requirements
matrix against source, inspect `docs/evidence/zf03/` artifacts, run the required
checks on the exact PR head, and report findings separately.
