# Zet Files

A file manager in the spirit of [Zet](https://github.com/kryptek2000/zet), the
outcome-aware terminal. Native Rust + wgpu + winit + AccessKit, built to feel at
home on [Omarchy](https://omarchy.org): keyboard-first, raw-byte safe, honest
about failures and secure by default.

## Current candidate: ZF-05 Power Organization

This branch (`feat/zf05-power-organization`) builds on accepted ZF-04-F3
(`0254ed05`, installed package ZF-04-F3 left untouched during development) with
the **ZF-05 Power Organization** milestone from the
[game plan](docs/ZET-FILES-GAMEPLAN.md). Every filesystem mutation still flows
through the authoritative journaled `src/ops/` engine (Plan → Inspect →
Authorize → Revalidate → Execute → Record → Reconcile). No background whole-disk
index, AI, remote/SFTP/Git/ZF-06 feature, permanent deletion/Empty Trash,
elevated helper or universal undo was added; ZET Files still does not install
itself as a default handler or modify global Omarchy/Hyprland configuration.

Implemented in ZF-05:

- **Unified Power Organization workspace**: a cohesive modal workspace with six
  tabs (Batch Rename, Compare, Duplicates, Storage, Collections, Recovery),
  searchable Command Palette entries, keyboard `Tab`/`Shift+Tab` tab cycling,
  pointer/AT-SPI controls and responsive 560×600+ layouts. Every action is
  explicit, real-data backed and journaled where mutating; advanced tools stay
  out of the everyday explorer.
- **ZET Batch Rename**: find/replace (literal or optional regex), prefix/suffix,
  sequential numbering with start/padding/position, filename case transforms,
  extension transforms, live dry-run preview and explicit plan confirmation.
  Raw-byte planner preserves non-UTF-8 names; preview marks collisions, existing
  targets, invalid names and unchanged items. Execution goes through the ZF-05
  engine batch-rename path: connected rename chains/cycles are staged through
  sibling temp names with atomic rollback per component and no silent
  overwrites; receipts capture target fingerprints and partial results honestly.
- **ZET Compare**: Commander-integrated read-only side-by-side directory
  comparison (identical/changed/left-only/right-only/unknown), metadata
  classification and optional verified content comparison, bounded text diffs,
  binary equality without fake text diffs, explicit Copy/Move via the engine
  only, stale/cancel request rejection and responsive layouts.
- **Duplicate Finder**: explicit roots only; bounded cancellable size grouping
  then content hashing/byte-equality verification with hardlink distinction and
  symlink skipping. Lens/Explorer inspection and explicit checkbox selection
  only; nothing is selected by default. Cleanup revalidates identity and content
  equality and moves only explicitly checked verified copies to Trash through
  the engine; never auto-deletes.
- **Storage Intelligence**: bounded cancellable scoped scan, hierarchical
  treemap rendering with drill-down/reveal, largest files/folders, logical vs
  apparent vs allocated sizes, file-type breakdown, hardlink single-counting,
  sparse savings, symlink non-following, filesystem-boundary respect and honest
  partial/cancelled results. No persistent or background disk index.
- **Smart Collections**: app-owned `collections.json` under XDG config with
  schema version, raw-byte hex paths, atomic saves, malformed/schema-version
  backup preservation and path reconciliation after engine receipts. User
  collections, custom tags, saved searches and reusable filename/extension/
  size/date filters resolve real files in bounded workers; Places rail
  integration shows collections/tags/saved searches and missing targets
  honestly. User files are never written with metadata.
- **Advanced Recovery**: journal-backed narrow reversal of successful Rename,
  Move, Batch Rename and Copy receipts only, with captured target fingerprints.
  Verifies identity/content/destination conditions and refuses changed,
  occupied, unsupported or predating-fingerprint receipts; explicit execution
  goes through the engine (Copy reversal trashes verified copied targets only),
  preserves Trash restore and never advertises universal undo.
- **Places rail wheel repair**: the left Places rail now shares the explorer/
  Lens wheel normalization and touchpad/pixel accumulation, scrolls in the same
  direction as the explorer, clamps at top/bottom boundaries and consumes wheel
  input only over the rail (modal workspace/palette/Navigator/dialog isolation
  preserved; explorer never scrolls underneath). Covered by unit/feature tests
  and a native Hyprland rail probe.
- **Preserved ZF-00 through ZF-04 behavior and Signature Edition visual
  language**: all earlier explorer, operation engine, tabs/bookmarks/search,
  devices/archives, Lens/Commander/Instant Navigator/Command Palette features,
  tests and accessibility remain green.

Preserved ZF-04 (accepted baseline):

- **ZET Commander dual panes**: `Ctrl+\` opens/closes a split Commander with
  two independent panes (path, history, view, hidden flag, selection, scroll
  and quick-search state preserved per pane), active-pane highlight, keyboard
  focus (`Tab` switches panes), pointer divider drag, persisted ratio
  (28–72%) and both pane tabs in `session.json`, plus `Copy →` / `Move →`
  (`Alt+C` / `Alt+M`) that submit explicit captured source/destination targets
  through the authoritative ZF-02 operation engine with normal conflicts,
  progress, cancellation, journal receipts and revalidation. Affected panes
  refresh automatically after copy/move receipts (including partial successes/
  failures and both panes displaying the same directory) against actual
  filesystem state, preserving active focus, navigation history, view mode,
  scroll position and unaffected selections, with stale scan generations
  rejected. The transferred target is automatically selected and minimally
  revealed in the destination pane (including when it sorts outside the
  current visible rows) with render invalidation and frame-presentation retry
  so both panes update visually without clicks, focus changes or navigation.
- **Read-only ZET Lens previews** (`Space` opens/closes; `+`/`-` zoom;
  `PageUp`/`PageDown` browse PDF pages): real decoded images (PNG/JPEG/GIF/
  WebP/BMP/ICO/PNM/SVG), syntax-highlighted source/text with line numbers,
  a safe native Markdown subset (headings/lists/code/quotes; raw HTML is shown
  literally, links are inert labels), PDF pages via optional `pdfinfo`/
  `pdftoppm` (poppler), and audio/video metadata/poster/waveform via optional
  `ffprobe`/`ffmpeg` plus a pure-Rust bounded WAV path. Decoding runs in
  isolated constrained `--preview-worker` child processes with RLIMIT CPU/AS/
  FSIZE/NOFILE/CORE, `no_new_privs`, seccomp denying network socket syscalls,
  **kernel Landlock filesystem isolation** (read-only exact selected input,
  read/execute trusted runtime resources, writable private 0700 workspace only;
  inherited by all optional decoder children; fail closed with an honest
  unsupported notice if isolation cannot be established), bounded
  output/timeout, cancellation and stale-result rejection. Mouse-wheel and
  high-resolution touchpad scrolling use the same normalized direction and
  accumulation as the main explorer, clamp at Lens preview boundaries, and
  consume wheel input over Lens/modals without scrolling the explorer
  underneath. No scripts, HTML, external resources or network are
  executed/loaded; malformed, oversized, symlink and unsupported inputs report
  honest errors/notices.
- **Lazy real thumbnails**: only visible grid cards request real image, PDF
  page and video-poster thumbnails through a bounded `--thumbnail-worker`;
  metadata/identity-keyed cache (raw path + device/inode/size/mtime/ctime/mode
  + size) under `$XDG_CACHE_HOME/zet-files/thumbnails` (or
  `ZET_FILES_CACHE_DIR`) bounded to 512 files / 16 MiB disk and 128 entries /
  24 MiB memory; safe fallback icons for unsupported/failed entries; no
  UI-thread file IO.
- **Instant Navigator** (`Ctrl+P` fuzzy names, `Ctrl+Shift+F` names + content):
  scoped recursive search of an explicit editable root with hidden-file
  preference, default exclusions (`.git`, `node_modules`, `target`, `.cache`,
  `dist`), incremental progress/batches, cancellation, stale-request rejection,
  2 bounded traversal workers, depth 12 / 50,000 entries / 64 MiB content /
  2 MiB per-file / 500 results limits, symlink-loop prevention (links never
  followed), no persistent index, and explicit truncated/cancelled/error
  status. Activating a result navigates normally and re-resolves authoritative
  entries; results are never mutation targets.
- **Searchable Command Palette** (`Ctrl+Shift+P`): real supported commands
  only, multi-token fuzzy filtering over labels/categories/shortcut labels,
  live contextual availability with honest disabled reasons, keyboard/pointer
  activation and AccessKit dialog/entry/list-item nodes with stale-token
  rejection.
- **Preserved ZF-00/01/02/03** behavior and native Signature UI: tabs,
  bookmarks/recents, quick search, Open With, properties, devices/archives,
  safe engine/journal/Trash, themes, list/grid, clipboard/DnD and
  accessibility, with responsive wide/narrow/fractional/HiDPI layouts.

Preserved ZF-03 feature summary:

- **Native tabs and session management**: open/close/duplicate/switch tabs,
  per-tab directory, history, selection, scroll, view/hidden/sort and search,
  reopen closed tabs, persistent `session.json` restoration with honest
  unavailable-location states, standard shortcuts (`Ctrl+T/W/Tab/Shift+T`,
  `Ctrl+Shift+D`, `Alt+1..9`) and accessible tab/close/new controls. Operations
  keep their absolute original targets across tab switches.
- **Bookmarks and places**: persistent XDG bookmarks (`bookmarks.json`) with
  add/rename/remove/reorder, unavailable-bookmark distinction in the rail,
  recent locations and per-tab navigation history, integrated into the Places
  sidebar with accessible controls and context menus.
- **Quick search**: `Ctrl+F` filters visible current-directory filenames with
  case-insensitive matching, raw-byte identity, hidden-file respect, bounded
  cancellable worker work and stale-result rejection. It only narrows
  authoritative loaded entries and never creates mutation targets.
- **Native file opening / Open With**: XDG MIME detection and installed
  `.desktop` discovery, direct argv launching without a shell, raw path
  substitution for `%f/%u`, Open With chooser, honest missing-association and
  launch-failure reporting, terminal-requiring apps rejected honestly.
- **Properties**: `Alt+Enter` or menu dialog shows name, type, original path,
  size, timestamps, permissions, ownership, identity and symlink info, with
  asynchronous cancellable recursive directory sizing and inaccessible-entry
  reporting.
- **Devices and mounts**: discovers mounted filesystems and block devices with
  capacity; rail Devices section; Mount/Unmount/Eject via standard unprivileged
  `udisksctl`/UDisks2 with busy, authorization-denied and removed-device
  classification. Unmount/eject is blocked while ZET Files operations are active.
- **Archive support**: read-only browsing of uncompressed TAR (ustar/GNU/PAX),
  `.tar.gz`/`.tgz` and ZIP (stored/deflate, non-ZIP64, unencrypted); extraction
  of all or selected safe entries through the ZF-02 engine (conflict resolution,
  staging, cancellation, journal/receipts), rejecting traversal, absolute
  paths, symlinks/hardlinks/special entries, destination symlink escapes,
  oversized entries and compression bombs.
- **Omarchy desktop integration**: native application ID
  `org.zetfiles.ZetFiles`, icon, standards-compliant desktop entry,
  Arch-compatible `packaging/PKGBUILD`, isolated packaging/install/rollback
  verification script, and optional default-manager/Hyprland docs with rollback
  (not applied by the app or scripts). Launch directly at a directory with
  `zet-files /path/to/dir`.
- **Preserved Signature Edition ZF-00/01/02**: virtualized list/grid, raw-byte
  paths, themes, editable path bar, context menus, safe operations, conflict
  dialog, non-modal Operations center, Trash/restore, clipboard/DnD and
  accessibility, with coherent tab bar/search/rail/modal integration at wide,
  narrow and fractional-scale layouts.

## Build and run

Requirements: Linux with Rust 1.89+ (validated with 1.99.1), Wayland/Hyprland,
Vulkan or GLES drivers, `pkg-config`/C linker. Rust dependencies are pinned in
`Cargo.lock` (including `flate2` rust backend for bounded gzip/ZIP inflation).

```bash
cargo build --release --locked
./target/release/zet-files                  # restore session or open $HOME
./target/release/zet-files /some/directory  # open a specific directory
./target/release/zet-files --help
./target/release/zet-files --print-theme

# isolated captures/probes (never touch owner preferences/state/Trash)
ZET_FILES_CONFIG_DIR=/tmp/cfg ZET_FILES_STATE_DIR=/tmp/state \
ZET_FILES_TRASH_DIR=/tmp/trash ./target/release/zet-files \
  --capture /tmp/out.png --view grid .
# ZF-03/ZF-04/ZF-05 capture hooks
... --capture-search "report"   # quick search scene
... --capture-tab /some/dir     # extra tab (repeatable)
... --capture-properties        # properties modal
... --capture-archive /path/file.zip
... --capture-openwith /path/file.txt
... --capture-commander --capture-commander-right /other/pane
... --capture-lens [--capture-lens-page 2]
... --capture-navigator "rdm" --capture-navigator-root /search/root
... --capture-content-search "needle" --capture-navigator-root /search/root
... --capture-palette commander
... --view grid --capture-thumbnails /media/folder
... --capture-power batch|compare|duplicates|storage|collections|recovery
... --benchmark-zf05-json /tmp/zf05.json /fixture/dir

# desktop entry validation and isolated packaging build/verify
desktop-file-validate packaging/org.zetfiles.ZetFiles.desktop
tools/package/verify_packaging.sh
```

### Controls

| Input | Action |
|---|---|
| Arrow keys / Shift+Arrows / PageUp/PageDown/Home/End | Navigate selection (view-aware), extend range, scroll |
| Ctrl-click / Shift-click / Space | Toggle item / range / toggle primary selection |
| Ctrl+A | Select all visible (or text in dialog/path edit) |
| Enter / double-click | Open folder; open file with default app; archives open in archive browser; dialogs confirm |
| Backspace or Alt+Up | Parent folder |
| Alt+Left / Alt+Right | Back / Forward history |
| Ctrl+L or click path pill | Edit path bar |
| Ctrl+F or topbar search button | Open quick search; type to filter; Up/Down/Enter navigate results; Esc closes |
| `Ctrl+T` / `Ctrl+W` | New tab / close active tab (closes window if last) |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` / `Alt+1..9` | Cycle/switch tabs |
| `Ctrl+Shift+T` / `Ctrl+Shift+D` | Reopen closed tab / duplicate active tab |
| `Ctrl+D` or context menu | Add current folder to Bookmarks |
| `F2` / `Alt+Enter` | Rename dialog / Properties dialog |
| `Delete` | Move selected to Trash (no permanent delete/Empty Trash) |
| `Ctrl+X/C/V` | Cut / Copy / Paste (internal engine or bounded external URI/plain paste) |
| `Shift+F10` or ContextMenu | Functional context menu (items, bookmarks, devices) |
| `Ctrl+J` | Toggle non-modal Operations center |
| `Ctrl+Shift+N` / `Ctrl+Alt+N` | New Folder / New File dialog |
| `Ctrl+H` / `Ctrl+B` / `Ctrl+I` | Toggle hidden files / Places rail / Inspector |
| `Ctrl+\` | Toggle ZET Commander dual panes |
| `Tab` (Commander list focus) / `Alt+C` / `Alt+M` | Switch active pane / Copy selection to other pane / Move selection to other pane (header arrows point to the destination pane, flipping left when the right pane is active) |
| `Space` / `Shift+Space` | Open/close ZET Lens for primary selection / Toggle primary selection |
| `+`/`=` / `-` / `PageUp`/`PageDown` (Lens PDF) | Zoom Lens image/PDF / Previous/next PDF page |
| `Ctrl+P` / `Ctrl+Shift+F` | Instant Navigator fuzzy names / scoped names + content |
| `Ctrl+Shift+P` | Searchable Command Palette (includes ZF-05 Organize commands: batch rename selection, compare Commander panes, find duplicate files, storage analysis, smart collections/tags/saved searches, recovery) |
| `Tab` / `Shift+Tab` / `Esc` in Power Organization | Cycle workspaces / close workspace (arrow keys navigate rows in Compare/Duplicates/Collections/Recovery; `Enter` confirms/activates selected action) |
| `Ctrl+R` / `F5` | Refresh folder/Trash/theme/bookmarks/devices |
| Esc | Close modal/menu/search/path edit/ops/toast/drawer |
| Mouse | Tabs/closes/new, rail (places/bookmarks/recents/devices incl right-click menu), items, dialogs, modals, ops center, scrollbar |

Conflict dialogs: Replace / Skip / Keep Both / Cancel Job; `A` toggles
apply-to-remaining. File properties dialog is closed with Esc/Enter/X/outside
click; archive browser supports arrows/PageUp/PageDown/Home/End, Space/Enter to
toggle extraction selection, Ctrl+A toggles all safe entries, and buttons for
Extract All / Extract Selected / Close.

### Data locations (app-owned only)

- Preferences: `$XDG_CONFIG_HOME/zet-files/config.toml` (view, hidden, sort,
  docked rail/Inspector; `ZET_FILES_CONFIG_DIR` override).
- Bookmarks/session/recents: `$XDG_CONFIG_HOME/zet-files/bookmarks.json` and
  `session.json` (raw-byte hex paths; same override). Corrupt/missing files
  fail safe; unavailable bookmarks/tabs are shown honestly.
- Operation journal/receipts: `$XDG_STATE_HOME/zet-files/ops-journal.jsonl`
  (`ZET_FILES_STATE_DIR` override). Receipt log, not a backup/undo; ZF-05
  recovery is narrow verified reversal, not universal undo.
- Smart Collections metadata: `$XDG_CONFIG_HOME/zet-files/collections.json`
  (same config override). App-owned schema v1 with raw-byte hex paths, atomic
  saves, malformed/schema backup preservation, explicit paths/roots/tags/saved
  searches; never writes metadata into user files.
- Trash: freedesktop home Trash plus topdir volume trash when needed
  (`ZET_FILES_TRASH_DIR` override). Validation requires owner-only 0700 and
  symlink-free ancestors.
- Thumbnail cache: `$XDG_CACHE_HOME/zet-files/thumbnails` (`ZET_FILES_CACHE_DIR`
  override); bounded 512 files / 16 MiB on disk (24 MiB / 128 entries memory).
  Safe to delete at any time; metadata changes regenerate keys automatically.
- Theme: read-only Omarchy current theme (`ZET_FILES_THEME_DIR` override).
- Omarchy/Hyprland/default-manager configuration is never written. Optional
  integration steps and rollback instructions are in
  [`docs/ZF-03-DESKTOP-INTEGRATION.md`](docs/ZF-03-DESKTOP-INTEGRATION.md).

### Verification

```bash
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release --locked
tools/package/verify_packaging.sh
```

Benchmarks/evidence tooling:

```bash
python3 tools/bench/run_benchmarks.py --binary target/release/zet-files \
  --out docs/evidence/zf03/benchmarks/explorer --sizes 10000,100000 \
  --views list,grid --warm-runs 3 --baseline-summary docs/evidence/benchmarks/summary.json
python3 tools/bench/bench_copy.py --binary target/release/zet-files \
  --out docs/evidence/zf03/benchmarks --runs 3
```

ZF-04 evidence commands:

```bash
tools/capture/run_zf04_captures.sh docs/evidence/zf04/captures
tools/probes/zf04_live_probe.sh docs/evidence/zf04
tools/probes/zf04_native_probe.sh docs/evidence/zf04/probes
python3 tools/bench/bench_zf04.py --binary target/release/zet-files \
  --out docs/evidence/zf04/benchmarks/preview-search
python3 tools/bench/run_benchmarks.py --binary target/release/zet-files \
  --out docs/evidence/zf04/benchmarks/explorer --sizes 10000,100000 \
  --views list,grid --warm-runs 3 --baseline-summary docs/evidence/benchmarks/summary.json
```

ZF-05 evidence commands:

```bash
tools/capture/run_zf05_captures.sh docs/evidence/zf05/offscreen
python3 tools/probes/zf05_live_probe.py --binary target/release/zet-files \
  --out docs/evidence/zf05
# locked/display-unavailable fallback (real Hyprland nested in headless Sway):
tools/probes/zf05_nested_hyprland_probe.sh target/release/zet-files docs/evidence/zf05
python3 tools/bench/bench_zf05.py --binary target/release/zet-files \
  --out docs/evidence/zf05/benchmarks/features --files-per-side 5000
python3 tools/bench/run_benchmarks.py --binary target/release/zet-files \
  --out docs/evidence/zf05/benchmarks/explorer --sizes 10000,100000 \
  --views list,grid --warm-runs 3 \
  --baseline-summary docs/evidence/zf04/benchmarks/explorer/summary.json
```

ZF-05 evidence is indexed in [`docs/evidence/zf05/README.md`](docs/evidence/zf05/README.md);
closure is [`docs/ZF-05-CLOSURE.md`](docs/ZF-05-CLOSURE.md). Preserved ZF-04
evidence is indexed in [`docs/evidence/zf04/README.md`](docs/evidence/zf04/README.md)
and [`docs/ZF-04-CLOSURE.md`](docs/ZF-04-CLOSURE.md). Preserved ZF-03 evidence
is indexed in [`docs/evidence/zf03/README.md`](docs/evidence/zf03/README.md);
prior accepted evidence/closure remain under `docs/evidence/` and
`docs/ZF-0*-CLOSURE.md`.

## Supported archive formats and limits

- Formats: `.tar` (ustar/GNU/PAX), `.tar.gz`/`.tgz`, `.zip` (stored/deflate).
- Limits: 4096 entries, 64 MiB per entry, 256 MiB total uncompressed,
  compression-ratio guard (200x plus 1 MiB slack), 16 MiB ZIP
  central-directory buffer cap (checked before allocation), bounded streaming
  reads.
- Rejected honestly: unsupported extensions/compression, 7z/RAR/xz/zstd tar,
  encrypted/multi-disk/ZIP64 archives, absolute/traversal/`.`/`..`/empty path
  components, symlink/hardlink/special entries, unsafe destination parent
  symlinks and any extraction limit overflow. Selection revalidates archive
  identity; extraction stages via the safe engine and uses conflict rules.

## Known limitations (ZF-05, honest)

- ZF-05 workers and UI are bounded and cancelable; large-directory operations
  stop at explicit limits (e.g. storage nodes, collection/compare/duplicate
  scan limits, recovery verification byte/entry limits) and report partial or
  truncated results honestly. No background whole-disk index exists; scans run
  only when explicitly started and do not follow symlinks or cross filesystem
  boundaries unless explicitly enabled where applicable.
- Batch Rename previews are explicit plans, but non-regex replacement uses
  literal byte matching and case transforms are ASCII-safe; regex mode uses
  byte regex semantics and may reject invalid UTF-8 patterns/expressions
  honestly. Renaming is same-directory only, rejects special files and never
  silently overwrites; partial failures/cancellation roll back per connected
  component and report per-item outcomes in the receipt.
- Compare text diffs are bounded; oversized/binary/non-UTF-8 files report
  equality/unknown honestly without fake text diffs. Copy/Move from Compare
  submits ordinary engine requests (conflict dialog/authorization revalidation
  apply); compare never mutates directly.
- Duplicate Finder cleanup only moves explicitly checked, verified independent
  copies to Trash through the engine; it never selects or deletes by default,
  hardlinks are distinguished and never offered as independent space savings.
- Smart Collections metadata is app-owned JSON, not a database; concurrent
  external edits are backed up/reconciled honestly on load/save. Metadata is
  never written into user files, and missing targets are shown as missing rather
  than silently dropped from explicit collections.
- Advanced Recovery is intentionally narrow: only successful Rename/Move/Batch
  Rename/Copy receipts with captured target fingerprints can produce proposals,
  and only when target identity/content and destination conditions still
  verify. It is not universal undo and never restores Trash contents; Trash
  restore remains the separate freedesktop flow. Ambiguous recovery artifacts
  are never auto-deleted.
- Cold page-cache benchmarks still require root to drop caches and remain
  unverified; physical disk-full, elevated/root operations, X11/other
  compositors and the pinned `winit 0.31.0-beta.5` remain as previously
  documented. Optional external preview decoders and live hardware-specific
  checks retain their earlier honest limits.

## Preserved ZF-04 limitations (honest)

- ZET Lens PDF page rendering requires optional `pdfinfo`/`pdftoppm`
  (poppler-utils); audio/video decoding beyond pure-Rust WAV requires optional
  `ffprobe`/`ffmpeg`. When a decoder is absent Lens reports an honest
  unsupported notice (metadata-only is never faked). PDF rendering is one page
  per isolated request; huge PDF pages or images outside pixel/size limits are
  rejected honestly. Markdown is a bounded safe native subset, not a full
  CommonMark/GFM implementation; links are inert labels, raw HTML is literal
  and remote images/resources are never fetched.
- Preview/thumbnail workers are constrained child processes (rlimits,
  `no_new_privs`, network-denying seccomp, bounded output/timeout, kernel
  Landlock filesystem isolation) and external decoders run with direct argv
  and a `file`-only protocol whitelist. Landlock allows read-only access to the
  exact selected input file (opened `O_PATH|O_NOFOLLOW` for the rule), trusted
  runtime directories/files for the dynamic loader and optional poppler/ffmpeg
  internals, and write access only inside a per-request mode-0700 workspace
  that is removed by the parent after the child exits/is killed. Sibling
  files, absolute paths, symlink targets and decoder-driven external playlist/
  file references are denied by the kernel (`EACCES`), and if the workspace is
  invalid or Landlock cannot be installed the worker refuses to decode rather
  than falling back. The address-space limit is generous enough for optional
  media decoders and is still a bounded per-child limit; a decoder crash/
  timeout/limit is surfaced as an honest Lens/thumbnail fallback, never a
  crash. Thumbnail decoding of very large images is bounded by the same image
  limits and lazy visible-only request queue.
- Instant Navigator is an ephemeral bounded scan, not a persistent index:
  large trees stop at entry/depth/byte/result limits and report explicit
  truncation; content search reads UTF-8/NUL-free text files up to 2 MiB each
  and 64 MiB total; binary/non-UTF-8/oversized files are skipped for content
  matching. Exclusions default to `.git`, `node_modules`, `target`, `.cache`
  and `dist`; hidden inclusion follows the explorer hidden-file preference at
  open time and can be toggled inside Navigator. There is no Git intelligence,
  AI, remote/SFTP/SMB or Git intelligence (ZF-06+ scope); Power Organization
  tools are intentionally separate workspaces rather than Navigator features.
- Command Palette lists only implemented supported actions; disabled actions
  explain why and do not pretend to work. Commander copies/moves use the same
  ZF-02 engine and conflict/revalidation/journal rules as single-pane
  operations; no new mutation path exists. System package installation and
  default-manager changes remain out of scope (the installed ZF-03-F1 package
  is intentionally left untouched during ZF-04 development).
- Archive browsing supports the listed formats only and parses archive metadata
  on a bounded worker; extraction reads selected entries one at a time (tar.gz
  rescans the stream per entry), so very large multi-entry compressed archives
  are slower than a dedicated extractor. TAR hardlinks/symlinks are listed as
  unsafe but never extracted; ZIP symlink metadata is rejected, not followed.
- Device actions use unprivileged `udisksctl` with `--no-user-interaction`
  (no sudo/elevated helpers, no polkit prompt automation). Physical mount/
  unmount/eject on owner hardware are not exercised automatically; busy/
  authorization/removed-device handling is tested via classification/fail-closed
  paths. Removable/network/multi-disk edge cases remain unverified live.
- Open With refuses apps marked `Terminal=true`; MIME detection relies on
  `xdg-mime` with extension fallback; unusual desktop Exec field codes beyond
  `%f/%F/%u/%U/%c/%k/%%` are ignored; app launch failures are reported in
  toasts/logs, not a retry daemon.
- Properties directory sizing is bounded (1,000,000 entries, depth 256) and
  reports partial/inaccessible results rather than hanging; xattrs/ACLs/SELinux
  labels beyond mode/uid/gid/times are not shown.
- Session/bookmark writes are atomic but not a transactional database; corrupt/
  missing files fall back safely, and missing tab/bookmark paths are shown
  explicitly as unavailable. Cold-cache benchmarks, physical disk-full,
  X11/other compositors, removable-media eject loops, and the pinned
  `winit 0.31.0-beta.5` remain as previously documented.
- Journal remains a receipt log, not backup/undo; recovery never auto-deletes
  ambiguous artifacts; permanent deletion/Empty Trash remains out of scope.

## Status

ZF-05 implementation/evidence candidate. Independent audit, owner live
acceptance, merge, installation, default-manager change and release require
separate owner authorization. The existing system package remains ZF-04-F3
(`zet-files 0.1.0-1`, SHA-256
`80c22af42b5a8c64b453ed8104f7923502564d8334e243debb02fd450f81ccc1`) and the
default directory handler remains `folio.desktop`.

## License

MIT
