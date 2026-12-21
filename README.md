# Zet Files

A file manager in the spirit of [Zet](https://github.com/kryptek2000/zet), the
outcome-aware terminal. Native Rust + wgpu + winit + AccessKit, built to feel at
home on [Omarchy](https://omarchy.org): keyboard-first, raw-byte safe, honest
about failures and secure by default.

## Current candidate: ZF-03 Everyday File Manager Replacement

This branch (`feat/zf03-everyday-replacement`) builds on accepted ZF-00 through
ZF-02-F1 with the **ZF-03 Everyday Replacement** milestone from the
[game plan](docs/ZET-FILES-GAMEPLAN.md). Every filesystem mutation still flows
through the journaled ZF-02 engine. Permanent deletion/Empty Trash and elevated
privilege helpers remain deliberately absent; ZET Files does not install itself
as a default handler or modify global Omarchy/Hyprland configuration.

Implemented in ZF-03:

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
# new ZF-03 capture hooks
... --capture-search "report"   # quick search scene
... --capture-tab /some/dir     # extra tab (repeatable)
... --capture-properties        # properties modal
... --capture-archive /path/file.zip
... --capture-openwith /path/file.txt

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
  (`ZET_FILES_STATE_DIR` override). Receipt log, not a backup/undo.
- Trash: freedesktop home Trash plus topdir volume trash when needed
  (`ZET_FILES_TRASH_DIR` override). Validation requires owner-only 0700 and
  symlink-free ancestors.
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

ZF-03 evidence is indexed in [`docs/evidence/zf03/README.md`](docs/evidence/zf03/README.md);
closure is [`docs/ZF-03-CLOSURE.md`](docs/ZF-03-CLOSURE.md). Prior accepted
evidence/closure remain under `docs/evidence/` and `docs/ZF-0*-CLOSURE.md`.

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

## Known limitations (ZF-03, honest)

- No ZF-04 features: no split-pane Commander, no content previews/thumbnails,
  no recursive or content search/indexing, no Git intelligence, AI or remote
  transports. Search is current-directory filename filtering only.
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

ZF-03 implementation candidate. Independent audit, owner live acceptance,
merge, installation, default-manager change and release require separate owner
authorization.

## License

MIT
