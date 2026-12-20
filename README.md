# Zet Files

A file manager in the spirit of [Zet](https://github.com/kryptek2000/zet), the outcome-aware terminal.

Most file managers are plain. Zet Files is being built to feel like it belongs next to Zet on [Omarchy](https://omarchy.org): dark, sharp, keyboard-first, and aware of what you're actually doing with your files, not just where they sit.

## Current candidate: ZF-02 Safe File Operations Engine

This branch (`feat/zf02-safe-file-operations`) builds on the accepted ZF-01
Native Explorer (baseline `dc1b7bb`) with the **ZF-02 Safe File Operations
Engine** from the [game plan](docs/ZET-FILES-GAMEPLAN.md): a native, mutation-safe
file manager where every filesystem change flows through one journaled engine. It is **not** installed as a default
handler; permanent deletion is intentionally not implemented.

What is implemented:

- **Authoritative operation engine** (`src/ops/`): Plan → Inspect → Authorize →
  Revalidate → Execute → Record → Reconcile lifecycle on a bounded operation
  worker. Supports New File, New Folder, Rename, Copy, Move, Trash and Restore
  for single/multiple selections and recursive directories.
- **Conflict safety**: never silently overwrites; UI defaults to Ask with
  Replace, Skip and Keep Both (plus Cancel Job and apply-to-remaining in tests/
  engine). Explicit Replace uses `renameat2(RENAME_EXCHANGE)` and revalidates
  the destination was unchanged immediately before atomic replacement; normal
  publication uses `renameat2(RENAME_NOREPLACE)`.
- **Staging + revalidation**: copies and cross-filesystem transfers stage into
  hidden sibling temp artifacts, verify source identity/content during copy,
  then publish atomically. Failures and cancellation clean only their own
  staging and preserve the source. Destination/source conditions are
  revalidated again after any conflict prompt.
- **Metadata & special files**: preserves mode, timestamps, ownership where
  permitted, extended attributes where supported; preserves hardlink
  relationships within an operation and sparse holes (SEEK_DATA/SEEK_HOLE).
  Symlinks are never followed (copied/moved as links); FIFO/socket/device
  special files are explicitly rejected. Recursive self-copy and moving a
  directory into its own descendant are rejected.
- **Cross-filesystem moves/restores/trash**: publish the destination and fsync
  files/directories first, then verify source snapshots before removing source
  nodes; any failure leaves the source or reports the exact partial outcome.
  Same-filesystem moves are atomic renames.
- **Freedesktop Trash**: `files/` + `info/*.trashinfo` with URL-encoded raw-byte
  original paths and UTC deletion dates; home trash, topdir `.Trash/$uid` or
  `.Trash-$uid`, restore to original location with conflict handling. **No
  permanent delete/Empty Trash** exists.
- **Persistent journal & crash recovery**: append-only hex-path JSONL journal
  under `$XDG_STATE_HOME/zet-files/ops-journal.jsonl` (diagnostic override
  `ZET_FILES_STATE_DIR`) records job starts, per-item intent (source/target/
  staging path), results and final receipts. Recovery reports interrupted jobs
  and retained artifacts; it never automatically deletes ambiguous artifacts
  and is not a backup/undo guarantee.
- **Signature Edition UI**: functional context menus (New File/Folder, Paste,
  Cut, Copy, Rename, Move to Trash, Restore, Inspect, Copy path(s), Refresh,
  view/hidden toggles), New File/New Folder/Rename dialogs with validation,
  conflict resolution dialog, non-modal Operations center (active progress,
  counts/bytes, cancel, durable receipts and failure details), Trash rail
  destination with Restore menu, and immediate directory/selection/Inspector/
  status reconciliation. Keyboard: `F2`, `Delete` (to Trash), `Ctrl+X/C/V`,
  `Ctrl+Shift+N` new folder, `Ctrl+Alt+N` new file, `Ctrl+J` Operations.
- **Bounded clipboard/DnD**: internal cut/copy/paste and external URI-list
  paste use the engine; incoming drag-and-drop copies via the engine; outgoing
  drag advertises Copy only and never mutates sources. Incoming payloads keep
  the 64 KiB / 256-URI / 4 KiB paste caps.
- **Accessibility**: AccessKit AT-SPI tree exposes dialogs/text/buttons,
  conflict choices and apply-all, Operations center/cancel controls, Trash
  rail place and entries, menu actions and explicit close control while
  navigation/selection remain available behind the non-modal progress center.
- **Preserved ZF-01/ZF-00**: Signature list/grid views, virtualization, hidden
  files, sorting on scan worker, editable path bar, history, Omarchy
  dark/light/fallback themes, narrow responsive layouts, raw-byte path safety.

## Build and run

Requirements: Linux with Rust 1.89+ (validated with 1.99.1), a Wayland session
(Hyprland on Omarchy), Vulkan or GLES drivers, `pkg-config`/a C linker.
All Rust dependencies are pinned in `Cargo.lock`.

```bash
cargo build --release
./target/release/zet-files                  # open $HOME
./target/release/zet-files /some/directory  # open a specific directory
./target/release/zet-files --help

# read-only diagnostics
./target/release/zet-files --print-theme
# isolated probes/captures (never touch owner preferences/state/Trash)
ZET_FILES_CONFIG_DIR=/tmp/cfg ZET_FILES_STATE_DIR=/tmp/state \
ZET_FILES_TRASH_DIR=/tmp/trash ./target/release/zet-files --capture /tmp/out.png --view grid .

# headless copy benchmark used by tools/bench/bench_copy.py
ZET_FILES_STATE_DIR=/tmp/state ./target/release/zet-files \
  --copy-benchmark /path/to/src --copy-benchmark-dest /path/to/existing-dir
```

### Controls

| Input | Action |
|---|---|
| Arrow keys / Shift+Arrows | Move primary selection (view-aware) / extend range |
| Ctrl-click / Shift-click / Space | Toggle item / range / toggle primary selection |
| Ctrl+A | Select all visible (or all text in dialogs/path editor) |
| Enter | Open folder; in dialogs confirms; in menu invokes item |
| Backspace or Alt+Up | Parent folder |
| Alt+Left / Alt+Right | Back / Forward history |
| Ctrl+L or click path pill | Edit path bar (Enter navigates, Esc cancels, Ctrl+V bounded paste) |
| Ctrl+H | Show/hide dotfiles (persisted) |
| Ctrl+Shift+N / Ctrl+Alt+N | New Folder / New File dialog |
| F2 | Rename selected item dialog |
| Delete | Move selected item(s) to Trash |
| Ctrl+X / Ctrl+C / Ctrl+V | Cut / Copy to internal+system clipboard / Paste (internal or external URI-list/plain) |
| Shift+F10 or ContextMenu | Open functional context menu (keys/Enter/Esc to navigate) |
| Ctrl+J | Toggle non-modal Operations center |
| Esc | Close dialog/conflict/menu/Operations center, cancel path edit, close drawer, clear toast |
| Ctrl+B / Ctrl+I | Toggle Places rail / Inspector (docked or overlay) |
| Ctrl+R / F5 | Refresh folder/Trash and reload Omarchy theme |
| Mouse | Click/double-click/right-click items and cards, rail (including Trash), crumbs, headers, view/hidden/refresh buttons, status Operations button, scrollbar, wheel, dialog/conflict/operations controls |

Dialogs use Enter/Tab/arrows/Esc; conflict dialog choices are Replace, Skip,
Keep Both, Cancel Job and `A` toggles apply-to-remaining. Only folders open;
double-clicking a file shows an honest message.

### Data locations (app-owned only)

- Preferences: `$XDG_CONFIG_HOME/zet-files/config.toml` (view, hidden, sort,
  docked rail/Inspector; `ZET_FILES_CONFIG_DIR` override).
- Operation journal/receipts: `$XDG_STATE_HOME/zet-files/ops-journal.jsonl`
  (default `~/.local/state/zet-files/`, `ZET_FILES_STATE_DIR` override for
  isolated tests/probes). The journal is a receipt log, not a backup or undo.
- Trash: freedesktop home Trash (`$XDG_DATA_HOME/Trash` or
  `~/.local/share/Trash`) plus topdir volume trash when needed
  (`ZET_FILES_TRASH_DIR` override for isolated tests/probes/captures).
- Omarchy/Hyprland config is never written; theme adapter only reads
  `~/.local/state/omarchy/current/theme/colors.toml` or `ZET_FILES_THEME_DIR`.

### Verification

```bash
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Tools and evidence:

```bash
tools/capture/run_zf02_captures.sh
python3 tools/bench/bench_copy.py --binary target/release/zet-files \
  --out docs/evidence/zf02/benchmarks --runs 3
python3 tools/bench/run_benchmarks.py --binary target/release/zet-files \
  --out docs/evidence/zf02/benchmarks/explorer --sizes 10000,100000 \
  --views list,grid --warm-runs 3 --baseline-summary docs/evidence/benchmarks/summary.json
```

ZF-02 evidence is indexed in [`docs/evidence/zf02/README.md`](docs/evidence/zf02/README.md);
closure is [`docs/ZF-02-CLOSURE.md`](docs/ZF-02-CLOSURE.md). Prior accepted
evidence/closure remain in `docs/evidence/` and
[`docs/ZF-01-CLOSURE.md`](docs/ZF-01-CLOSURE.md).

## Known limitations (ZF-02)

- Permanent deletion / Empty Trash is intentionally absent. Undo is not
  advertised; the journal provides durable receipts and non-destructive case
  reporting, not universal rollback. Recovery never auto-deletes ambiguous
  staging artifacts.
- Journal persistence runs on the operation worker; a crash can leave a
  staging artifact that recovery reports but deliberately leaves for manual
  review. Cold-cache copy/benchmark behavior remains unverified.
- Real ENOSPC / publication failure paths were exercised with deterministic
  injected ENOSPC and a racing destination publication test, not physical disk
  exhaustion; cross-filesystem tests run between `/tmp` (tmpfs) and `/dev/shm`
  or the project btrfs filesystem.
- File contents/media are not opened in this build; only folders open.
- Search, pins, custom window chrome and per-file-type icon art remain future
  direction. ZF-03 features (tabs, bookmarks/history restore, quick search,
  MIME/open-with, mounts/devices, archives/previews, packaging/default manager)
  are not implemented.
- ACLs/rich metadata beyond mode/times/ownership/xattrs and POSIX hardlinks/
  sparse files are not claimed. Device nodes/FIFOs/sockets are rejected.
- `winit 0.31.0-beta.5` remains pinned pre-release (documented in ADR 0001);
  X11/non-Hyprland compositors are not validated. External cut/move clipboard
  semantics are not advertised; outgoing DnD is Copy-only with no drag icon.
- System fallback fonts depend on installed Noto/system fonts for scripts
  beyond bundled Noto Sans + JetBrains Mono.
- Trash cross-volume listing scans mountinfo volume trash dirs; only local
  mounts visible via `/proc/self/mountinfo` are considered.

## Status

ZF-02 implementation candidate. Independent audit, owner live acceptance,
merge, installation and release require separate owner authorization.

## License

MIT
