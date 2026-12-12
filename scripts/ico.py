#!/usr/bin/env python3
"""Packs the committed hicolor PNGs into a Windows .ico.

Called by `scripts/icons.sh`; not meant to be run by hand.

ImageMagick's ICO writer stores every frame as an uncompressed 32 bpp bitmap,
which makes a 512 px set ~370 KB. Windows only *requires* that for the small
sizes: Vista and later accept PNG frames, and exactly one of those is right for
256 px. Everything smaller is written as a DIB so Explorer, Visual Studio and
older icon tools all read it.

The small frames are byte-exact copies of `assets/icon/v1vid-<size>.png` (the
RGB channels are decoded by ImageMagick), so the .ico, the tray pixmaps and the
hicolor install cannot drift.
"""

import struct
import subprocess
import sys
from pathlib import Path

SIZES = (16, 24, 32, 48, 64, 128, 256)
PNG_SIZES = (256,)  # Vista+ reads these frames as PNG; keep the rest as DIB.


def bgra_rows(path: Path, size: int) -> bytes:
    """Decodes a PNG to bottom-up BGRA, which is what a DIB stores."""
    raw = subprocess.run(
        ["magick", str(path), "-depth", "8", "BGRA:-"],
        check=True,
        capture_output=True,
    ).stdout
    stride = size * 4
    if len(raw) != stride * size:
        raise SystemExit(f"ico.py: {path} is not {size}x{size} BGRA")
    rows = [raw[offset : offset + stride] for offset in range(0, len(raw), stride)]
    return b"".join(reversed(rows))


def dib_frame(path: Path, size: int) -> bytes:
    """A BITMAPINFOHEADER with the doubled height, then colour and mask."""
    header = struct.pack(
        "<IiiHHIIiiII",
        40,  # biSize
        size,  # biWidth
        size * 2,  # biHeight: XOR then AND, as the ICO format expects
        1,  # biPlanes
        32,  # biBitCount
        0,  # biCompression: BI_RGB
        size * size * 4,  # biSizeImage, the XOR bitmap only
        0,
        0,
        0,
        0,
    )
    # AND mask: one bit per pixel, zero means "use the alpha channel".
    mask_row = ((size + 31) // 32) * 4
    mask = b"\x00" * (mask_row * size)
    return header + bgra_rows(path, size) + mask


def main() -> int:
    assets = Path(sys.argv[1] if len(sys.argv) > 1 else "assets/icon")
    frames = []
    for size in SIZES:
        png = assets / f"v1vid-{size}.png"
        if not png.is_file():
            raise SystemExit(f"ico.py: {png} is missing")
        data = png.read_bytes() if size in PNG_SIZES else dib_frame(png, size)
        frames.append((size, data))

    # ICONDIR, then one ICONDIRENTRY per frame, then the payloads.
    directory = struct.pack("<HHH", 0, 1, len(frames))
    offset = 6 + 16 * len(frames)
    entries = b""
    payload = b""
    for size, data in frames:
        width = 0 if size >= 256 else size
        entries += struct.pack(
            "<BBBBHHII", width, width, 0, 0, 1, 32, len(data), offset + len(payload)
        )
        payload += data

    target = assets / "v1vid.ico"
    target.write_bytes(directory + entries + payload)
    print(f"ico.py: {target} ({len(directory + entries + payload)} bytes)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
