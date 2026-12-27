#!/usr/bin/env bash
#
# Validate the install-tree tarball produced by scripts/package.sh.
#
# This is intentionally independent of the build: release jobs use it after
# packaging and before uploading an artifact, so a missing asset cannot become
# a published release file.
set -euo pipefail

archive="${1:?usage: check-package.sh <v1vid tarball>}"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

[ -f "$archive" ] || {
  echo "check-package.sh: archive not found: $archive" >&2
  exit 1
}

version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)"
[ -n "$version" ] || {
  echo "check-package.sh: no workspace version in Cargo.toml" >&2
  exit 1
}

package_root="v1vid-$version"
tar -tzf "$archive" >/dev/null
mapfile -t entries < <(tar -tzf "$archive" | sed 's#/$##')

[ "${#entries[@]}" -gt 0 ] || {
  echo "check-package.sh: archive is empty: $archive" >&2
  exit 1
}

for entry in "${entries[@]}"; do
  case "$entry" in
    /*|../*|*/../*|*/..|.|./*|*/./*)
      echo "check-package.sh: unsafe archive entry: $entry" >&2
      exit 1
      ;;
    "$package_root"|"$package_root"/*)
      ;;
    *)
      echo "check-package.sh: unexpected archive entry: $entry" >&2
      exit 1
      ;;
  esac
done

required=(
  usr/bin/v1vid
  usr/share/applications/v1vid.desktop
  usr/share/icons/hicolor/scalable/apps/v1vid.svg
  usr/share/icons/hicolor/16x16/apps/v1vid.png
  usr/share/icons/hicolor/24x24/apps/v1vid.png
  usr/share/icons/hicolor/32x32/apps/v1vid.png
  usr/share/icons/hicolor/48x48/apps/v1vid.png
  usr/share/icons/hicolor/64x64/apps/v1vid.png
  usr/share/icons/hicolor/128x128/apps/v1vid.png
  usr/share/icons/hicolor/256x256/apps/v1vid.png
  usr/share/icons/hicolor/512x512/apps/v1vid.png
  usr/share/metainfo/io.github.swordreforge.v1vid.metainfo.xml
  usr/lib/udev/rules.d/70-leteciel-dac.rules
  README.md
  LICENSE
  THIRD_PARTY_NOTICES.md
)

for file in "${required[@]}"; do
  expected="$package_root/$file"
  found=false
  for entry in "${entries[@]}"; do
    if [ "$entry" = "$expected" ]; then
      found=true
      break
    fi
  done
  if [ "$found" != true ]; then
    echo "check-package.sh: missing $expected" >&2
    exit 1
  fi
done

echo "check-package.sh: valid $archive"
