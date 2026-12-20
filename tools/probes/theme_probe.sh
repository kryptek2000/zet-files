#!/usr/bin/env bash
# Theme adapter probe for ZF-00B. Never writes to Omarchy's directories: all
# mutation tests operate on a disposable copy under mktemp.
set -uo pipefail
BIN="${1:-target/release/zet-files}"
TMP="$(mktemp -d /tmp/zet-theme-probe.XXXXXX)"
trap 'rm -rf "$TMP"' EXIT

section() { printf '\n=== %s ===\n' "$1"; }

section "current Omarchy theme (live state symlink)"
unset ZET_FILES_THEME_DIR
"$BIN" --print-theme

section "installed Omarchy theme: catppuccin (dark, blue/violet)"
ZET_FILES_THEME_DIR=/usr/share/omarchy/themes/catppuccin "$BIN" --print-theme

section "installed Omarchy theme: catppuccin-latte (light)"
ZET_FILES_THEME_DIR=/usr/share/omarchy/themes/catppuccin-latte "$BIN" --print-theme

section "installed Omarchy theme: gruvbox (warm dark, current)", 
ZET_FILES_THEME_DIR=/usr/share/omarchy/themes/gruvbox "$BIN" --print-theme

section "missing theme directory -> Signature fallback"
ZET_FILES_THEME_DIR="$TMP/does-not-exist" "$BIN" --print-theme

section "malformed colors.toml -> Signature fallback"
mkdir -p "$TMP/malformed"
printf 'mode = "dark"\naccent = "not-a-colour"\n' > "$TMP/malformed/colors.toml"
ZET_FILES_THEME_DIR="$TMP/malformed" "$BIN" --print-theme

section "incomplete colors.toml -> Signature fallback"
mkdir -p "$TMP/incomplete"
printf 'mode = "light"\naccent = "#89b4fa"\n' > "$TMP/incomplete/colors.toml"
ZET_FILES_THEME_DIR="$TMP/incomplete" "$BIN" --print-theme

section "explicit reload: swap disposable theme copy dark -> light and re-read"
mkdir -p "$TMP/swap"
cp /usr/share/omarchy/themes/catppuccin/colors.toml "$TMP/swap/colors.toml"
echo "# before swap (expects catppuccin dark):"
ZET_FILES_THEME_DIR="$TMP/swap" "$BIN" --print-theme
cp /usr/share/omarchy/themes/catppuccin-latte/colors.toml "$TMP/swap/colors.toml"
echo "# after swap (expects light derivation; same call path as F5 reload):"
ZET_FILES_THEME_DIR="$TMP/swap" "$BIN" --print-theme
