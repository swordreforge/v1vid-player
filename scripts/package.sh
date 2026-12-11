#!/usr/bin/env bash
#
# Builds the install tree a tarball is made of, so the release artifacts, the
# AUR packages and a manual `sudo cp -a usr/ /` all install the same files.
#
#   ./scripts/package.sh target/release/v1vid
#   ./scripts/package.sh target/release/v1vid v1vid-x86_64-unknown-linux-gnu.tar.gz
#
# Without a tarball name the tree is left in `dist/v1vid-<version>/`, which is
# also the directory `packaging/aur/v1vid-bin/PKGBUILD` copies from.
#
# The interesting part is what is *not* here: the binary is already stripped by
# the release profile (`strip = true`), and the version comes from the
# workspace manifest so the tarball, the desktop file and the AppStream
# `release` entries cannot drift apart.
set -euo pipefail

binary="${1:?usage: package.sh <v1vid binary> [tarball]}"
tarball="${2:-}"

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
[ -n "$version" ] || { echo "package.sh: no workspace version in Cargo.toml" >&2; exit 1; }
[ -x "$binary" ] || { echo "package.sh: $binary is not an executable" >&2; exit 1; }

tree="dist/v1vid-$version"
rm -rf "$tree"

install -Dm755 "$binary" "$tree/usr/bin/v1vid"
# `Icon=v1vid` in the desktop file resolves through the icon theme, so the
# 512x512 source has to land in the hicolor directory a theme actually scans.
install -Dm644 packaging/v1vid.desktop \
  "$tree/usr/share/applications/v1vid.desktop"
install -Dm644 assets/v1vid-icon.png \
  "$tree/usr/share/icons/hicolor/512x512/apps/v1vid.png"
install -Dm644 packaging/io.github.swordreforge.v1vid.metainfo.xml \
  "$tree/usr/share/metainfo/io.github.swordreforge.v1vid.metainfo.xml"
# Vendor rules belong in /usr/lib/udev/rules.d: the directory is read-only and
# an administrator overrides it from /etc/udev/rules.d without editing package
# files.
install -Dm644 docs/70-leteciel-dac.rules \
  "$tree/usr/lib/udev/rules.d/70-leteciel-dac.rules"

install -Dm644 README.md "$tree/README.md"
install -Dm644 LICENSE "$tree/LICENSE"
install -Dm644 THIRD_PARTY_NOTICES.md "$tree/THIRD_PARTY_NOTICES.md"

# Cheap self-check: a missing asset is a broken desktop entry, and it is much
# cheaper to fail here than after a user installed the package.
for required in \
  usr/bin/v1vid \
  usr/share/applications/v1vid.desktop \
  usr/share/icons/hicolor/512x512/apps/v1vid.png \
  usr/share/metainfo/io.github.swordreforge.v1vid.metainfo.xml \
  usr/lib/udev/rules.d/70-leteciel-dac.rules; do
  [ -f "$tree/$required" ] || { echo "package.sh: missing $required" >&2; exit 1; }
done

if [ -n "$tarball" ]; then
  mkdir -p "$(dirname "$tarball")"
  tar -czf "$tarball" -C dist "v1vid-$version"
  echo "package.sh: $tarball ($(du -h "$tarball" | cut -f1))"
else
  echo "package.sh: $tree"
fi
