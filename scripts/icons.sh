#!/usr/bin/env bash
#
# Rasterises the application icon into the hicolor sizes a theme looks for.
#
#   ./scripts/icons.sh
#
# The PNGs are committed: `scripts/package.sh` and both PKGBUILDs must not
# depend on rsvg-convert on the packaging machine. Re-run this after editing
# `assets/icon/v1vid.svg` and commit the whole directory.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

svg=assets/icon/v1vid.svg
[ -f "$svg" ] || { echo "icons.sh: $svg is missing" >&2; exit 1; }
command -v rsvg-convert >/dev/null || { echo "icons.sh: install librsvg" >&2; exit 1; }

for size in 16 24 32 48 64 128 256 512; do
  rsvg-convert -w "$size" -h "$size" -o "assets/icon/v1vid-$size.png" "$svg"
done

# A hicolor icon that is not square and not transparent shows up as a dark box
# in a themed panel, which is exactly the problem this directory replaces.
for size in 16 24 32 48 64 128 256 512; do
  geometry="$(magick identify -format '%wx%h' "assets/icon/v1vid-$size.png")"
  [ "$geometry" = "${size}x${size}" ] || {
    echo "icons.sh: v1vid-$size.png is $geometry" >&2
    exit 1
  }
done

# Windows reads the icon from an `ICON` resource; `ico.py` packs these PNGs
# into it with DIB frames for the small sizes and PNG for 256 px.
python3 scripts/ico.py assets/icon

ls -l assets/icon/v1vid-*.png assets/icon/v1vid.ico
