#!/usr/bin/env bash
# Isolated packaging/install/rollback verification. Never writes outside a
# disposable temp root; never installs into the real system or changes the
# default file manager.
set -euo pipefail
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
PKGVER=0.1.0
mkdir -p "$REPO/target"
# Build under the repo's gitignored target filesystem (disposable and removed
# on exit) so a small /tmp tmpfs cannot cause a false build failure.
WORK="$(mktemp -d "$REPO/target/zf03-packaging.XXXXXX")"
trap 'rm -rf -- "$WORK"' EXIT

echo "== validate desktop entry =="
desktop-file-validate "$REPO/packaging/org.zetfiles.ZetFiles.desktop"
echo "desktop-file-validate: ok"

echo "== build source tarball in disposable staging =="
SRC="$WORK/zet-files-$PKGVER"
mkdir -p "$SRC"
(cd "$REPO" && tar --exclude=./target --exclude=./.git \
  --exclude=./tools/zf-pointer/target --exclude='*/__pycache__' -cf - .) | (cd "$SRC" && tar -xf -)
(cd "$WORK" && tar --sort=name --mtime='UTC 2026-01-01' --owner=0 --group=0 --numeric-owner \
  -czf "zet-files-$PKGVER.tar.gz" "zet-files-$PKGVER")
SHA="$(sha256sum "$WORK/zet-files-$PKGVER.tar.gz" | awk '{print $1}')"
cp "$REPO/packaging/PKGBUILD" "$WORK/PKGBUILD"
sed -i "s/sha256sums=('SKIP')/sha256sums=('$SHA')/" "$WORK/PKGBUILD"

echo "== makepkg in disposable directory =="
(cd "$WORK" && PKGDEST="$WORK/out" SRCDEST="$WORK" CARGO_NET_OFFLINE=true \
  SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-1797795590}" \
  makepkg -f --nodeps --noconfirm --cleanbuild --clean >"$WORK/makepkg.log" 2>&1) || {
    echo "makepkg failed; tail:"; tail -80 "$WORK/makepkg.log"; exit 1; }
PKG="$(find "$WORK/out" -maxdepth 1 -name 'zet-files-*.pkg.tar.*' | head -1)"
[ -n "$PKG" ]
echo "package: $(basename "$PKG")"
echo "source_tarball_sha256: $SHA"
echo "package_sha256: $(sha256sum "$PKG" | awk '{print $1}')"
echo "packaged_binary_sha256: $(bsdtar -xOf "$PKG" usr/bin/zet-files | sha256sum | awk '{print $1}')"
bsdtar -tf "$PKG" | sort | tee "$WORK/package-contents.txt"
for f in usr/bin/zet-files usr/share/applications/org.zetfiles.ZetFiles.desktop \
         usr/share/icons/hicolor/scalable/apps/org.zetfiles.ZetFiles.svg \
         usr/share/doc/zet-files/README.md usr/share/doc/zet-files/DESKTOP-INTEGRATION.md; do
  grep -qx "$f" "$WORK/package-contents.txt" || { echo "missing packaged file: $f"; exit 1; }
done

echo "== isolated extract/install view (no system changes) =="
ROOT="$WORK/installed-root"
mkdir -p "$ROOT"
bsdtar -xf "$PKG" -C "$ROOT"
test -x "$ROOT/usr/bin/zet-files"
desktop-file-validate "$ROOT/usr/share/applications/org.zetfiles.ZetFiles.desktop"
ZET_FILES_THEME_DIR=/nonexistent "$ROOT/usr/bin/zet-files" --version
ISOCFG="$WORK/cfg" ISOSTATE="$WORK/state" ISOTRASH="$WORK/trash"
mkdir -p "$ISOCFG" "$ISOSTATE" "$ISOTRASH"; chmod 700 "$ISOTRASH"
ZET_FILES_CONFIG_DIR="$ISOCFG" ZET_FILES_STATE_DIR="$ISOSTATE" \
  ZET_FILES_TRASH_DIR="$ISOTRASH" ZET_FILES_THEME_DIR=/nonexistent \
  "$ROOT/usr/bin/zet-files" --print-theme | grep -q '^fallback: true'
echo "isolated package binary/theme smoke: ok"
echo "rollback: extracting into disposable root only; removing $WORK on exit"
rm -rf "$ROOT"
[ ! -e "$ROOT" ] && echo "rollback/removal verified: ok"
