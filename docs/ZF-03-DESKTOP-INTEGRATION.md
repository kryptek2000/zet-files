# ZET Files — Desktop Integration (ZF-03, preserved in ZF-04)

This document describes the native application identity, launcher assets,
Arch-compatible packaging recipe, and **optional** default-manager/Hyprland
configuration. ZET Files never edits Omarchy/Hyprland configuration or changes
the owner's default file manager by itself.

## Native application ID and assets

- Application ID / Wayland `app_id`: `org.zetfiles.ZetFiles`
- Desktop entry: `packaging/org.zetfiles.ZetFiles.desktop`
  (desktop file ID `org.zetfiles.ZetFiles`)
- Application icon: `assets/org.zetfiles.ZetFiles.svg`
  (installed to `/usr/share/icons/hicolor/scalable/apps/org.zetfiles.ZetFiles.svg`)
- Executable: `/usr/bin/zet-files`
- Launch into a specific directory:
  `zet-files /path/to/folder`
- Without a directory argument, the previous session tabs are restored from
  `$XDG_CONFIG_HOME/zet-files/session.json`; missing locations show an honest
  unavailable-folder state instead of crashing or being silently discarded.

The desktop entry declares `inode/directory` and common document/archive MIME
types, and passes `%f` directly as one argv entry (never through a shell).
Validate it with:

```bash
desktop-file-validate packaging/org.zetfiles.ZetFiles.desktop
```

## Arch-compatible package recipe (isolated verification)

`packaging/PKGBUILD` builds with `cargo build --release --locked --offline`
from a source tarball whose top-level directory is `zet-files-0.1.0`, and
installs:

- `/usr/bin/zet-files`
- `/usr/share/applications/org.zetfiles.ZetFiles.desktop`
- `/usr/share/icons/hicolor/scalable/apps/org.zetfiles.ZetFiles.svg`
- `/usr/share/doc/zet-files/{README.md,DESKTOP-INTEGRATION.md}`

Run the disposable packaging/install/rollback verification:

```bash
tools/package/verify_packaging.sh
```

The script creates a deterministic, sorted source tarball and a disposable work
directory under the repository's git-ignored `target/` (removed on exit; this
keeps the large Rust build off a small `/tmp` tmpfs), builds a package with
`makepkg` using a disposable `PKGDEST` and `SOURCE_DATE_EPOCH`, extracts the
package into a disposable root (no system installation), validates the desktop
entry, runs isolated `--version`, `--print-theme` and size/theme smoke checks
with throwaway config/state/Trash directories, verifies rollback/removal, and
deletes the entire tree on exit. It does not touch `/usr`, `~/.config`,
Omarchy or Hyprland configuration, or the owner's default manager.

## Optional default file manager (do not run automatically)

Only after owner approval and installation via an approved package flow:

```bash
# inspect current association first
xdg-mime query default inode/directory

# optional switch
xdg-mime default org.zetfiles.ZetFiles.desktop inode/directory
```

Rollback:

```bash
# replace <previous>.desktop with the value recorded before switching
xdg-mime default <previous>.desktop inode/directory
# if the previous association was empty/unset, remove the user override:
# edit/remove the inode/directory= line in ~/.config/mimeapps.list
```

The package does not modify `mimeapps.list` and does not register a default
handler automatically.

## Optional Hyprland keybinding (do not run automatically)

To bind Super+E to ZET Files, add one line to the user's existing Hyprland
configuration (normally `~/.config/hypr/bindings.conf` on Omarchy) only with
explicit owner approval:

```ini
bind = SUPER, E, exec, zet-files
```

Rollback:

1. Remove the exact `bind = SUPER, E, exec, zet-files` line.
2. If it replaced an existing Super+E binding, restore that previous line.
3. Reload Hyprland (`hyprctl reload`) or log out and back in.

No configuration file is written by ZET Files, the package recipe, or the
verification script.

## ZF-04 note

ZF-04 (ZET Lens & Commander) preserves the same native app ID, desktop entry,
icon, optional default-manager/Hyprland instructions and packaging payload. It
adds only an app-owned bounded thumbnail cache under
`$XDG_CACHE_HOME/zet-files/thumbnails` (or `ZET_FILES_CACHE_DIR`). It does not
install or replace the system package, change the default handler, or modify
Omarchy/Hyprland configuration. Optional `pdfinfo`/`pdftoppm` (poppler-utils)
and `ffprobe`/`ffmpeg` are runtime decoders used when already installed; they
are not added as hard package dependencies and absence produces honest
unsupported notices and fallback icons.

## Archive support in this phase

Browsing and extraction support uncompressed TAR (ustar/GNU/PAX),
`.tar.gz`/`.tgz`, and ZIP (stored or deflate, non-ZIP64, unencrypted).
Unsupported formats (7z, RAR, xz/zstd-compressed tar, multi-disk/encrypted/ZIP64
archives, unsupported compression methods, special/symlink/hardlink entries,
entries exceeding configured size/ratio/total limits, malformed central
directories and ZIP central directories larger than the 16 MiB parsing buffer
limit) are rejected honestly before extraction or mutation.
Extraction stages each file through the ZF-02 operation engine with explicit
conflict resolution, cancellation, journaling and receipt reporting.
