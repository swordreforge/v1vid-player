#!/usr/bin/env python3
"""Generate deterministic TTA fixtures from synthetic PCM WAV inputs.

The fixture PCM is a fixed LCG pattern, so tests can reconstruct the expected
samples without external data. `ffmpeg` is used only as the TTA encoder and
black-box fixture generator, never as a runtime dependency:

* `tta_22k_16b_stereo.tta` — 22.05 kHz, 16-bit stereo, 1.2 s (two frames)
* `tta_48k_24b_mono.tta` — 48 kHz, 24-bit mono, 0.5 s
* `tta_51_48k_16b.tta` — 48 kHz, 16-bit 5.1 (six channels), 0.1 s
"""

from __future__ import annotations

import argparse
import math
import struct
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def sample_sequence(frames: int, channels: int, bits: int) -> list[list[int]]:
    state = 0x1234_5678
    planes = [[] for _ in range(channels)]
    for _ in range(frames):
        for channel in range(channels):
            state = (state * 1_664_525 + 1_013_904_223) & 0xFFFF_FFFF
            if bits == 16:
                value = (state >> 16) - 0x8000
            elif bits == 24:
                value = (state >> 8) - 0x80_0000
            else:  # pragma: no cover - fixture generator guard
                raise ValueError(bits)
            planes[channel].append(value)
    return planes


def wav_bytes(rate: int, bits: int, planes: list[list[int]]) -> bytes:
    channels = len(planes)
    frames = len(planes[0])
    width = bits // 8
    data = bytearray()
    for frame in range(frames):
        for plane in planes:
            data += int(plane[frame]).to_bytes(width, "little", signed=True)
    block_align = channels * width
    fmt = struct.pack(
        "<HHIIHH",
        1,
        channels,
        rate,
        rate * block_align,
        block_align,
        bits,
    )
    return (
        b"RIFF"
        + struct.pack("<I", 36 + len(data))
        + b"WAVEfmt "
        + struct.pack("<I", len(fmt))
        + fmt
        + b"data"
        + struct.pack("<I", len(data))
        + bytes(data)
    )


def encode_tta(wav_path: Path, tta_path: Path) -> None:
    subprocess.run(
        [
            "ffmpeg",
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-i",
            str(wav_path),
            "-map_metadata",
            "-1",
            "-fflags",
            "+bitexact",
            "-flags:a",
            "+bitexact",
            "-c:a",
            "tta",
            str(tta_path),
        ],
        check=True,
    )


def generate(output_dir: Path) -> list[Path]:
    output_dir.mkdir(parents=True, exist_ok=True)
    written = []
    work = output_dir / ".tta-fixture-work"
    work.mkdir(exist_ok=True)
    try:
        for name, rate, bits, channels, frames in [
            ("tta_22k_16b_stereo.tta", 22_050, 16, 2, 26_460),
            ("tta_48k_24b_mono.tta", 48_000, 24, 1, 24_000),
            ("tta_51_48k_16b.tta", 48_000, 16, 6, 4_800),
        ]:
            planes = sample_sequence(frames, channels, bits)
            wav_path = work / f"{name}.wav"
            wav_path.write_bytes(wav_bytes(rate, bits, planes))
            tta_path = output_dir / name
            encode_tta(wav_path, tta_path)
            written.append(tta_path)
    finally:
        for path in work.glob("*"):
            path.unlink()
        work.rmdir()
    return written


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--output-dir",
        type=Path,
        default=ROOT / "crates/v1vid-core/tests/fixtures/audio_test",
    )
    args = parser.parse_args()
    for path in generate(args.output_dir):
        print(f"wrote {path} ({path.stat().st_size} bytes)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
