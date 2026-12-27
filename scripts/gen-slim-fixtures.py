#!/usr/bin/env python3
"""Generate self-authored audio fixtures for library-slimming tests.

The signals are deterministic sums of slowly modulated sine components, not
third-party recordings. Outputs are small 10 s mono files encoded with the
local ffmpeg/libmp3lame/AAC/libopus/FLAC encoders; regenerate from the repo
root with:

    python3 scripts/gen-slim-fixtures.py

The tracked fixtures live in crates/v1vid-core/tests/fixtures/slim/.
"""

from __future__ import annotations

import math
import struct
import subprocess
import tempfile
import wave
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT_DIR = ROOT / "crates" / "v1vid-core" / "tests" / "fixtures" / "slim"
RATE_44 = 44_100
RATE_48 = 48_000
SECONDS = 8.5


def component_table(variant: int) -> list[tuple[float, float, float, float]]:
    """(frequency_hz, phase_rad, am_rate_hz, am_phase_rad) per component."""
    table = []
    scale = 1.0 + 0.07 * variant
    for index in range(42):
        fraction = index / 41.0
        frequency = 110.0 * (20_500.0 / 110.0) ** fraction * scale
        if frequency >= 21_000.0:
            continue
        phase = (index * 1.61803398875 + variant * 0.73) % (2.0 * math.pi)
        am_rate = 0.13 + (index % 9) * 0.071 + variant * 0.037
        am_phase = (index * 2.399 + variant * 1.1) % (2.0 * math.pi)
        table.append((frequency, phase, am_rate, am_phase))
    return table


def render(rate: int, seconds: float, variant: int) -> list[int]:
    components = component_table(variant)
    frames = int(round(rate * seconds))
    raw = []
    for frame in range(frames):
        t = frame / rate
        value = 0.0
        for frequency, phase, am_rate, am_phase in components:
            am = 0.72 + 0.28 * math.sin(2.0 * math.pi * am_rate * t + am_phase)
            value += am * math.sin(2.0 * math.pi * frequency * t + phase)
        value /= math.sqrt(len(components))
        global_env = 0.65 + 0.2 * math.sin(2.0 * math.pi * 0.17 * t + variant * 0.4)
        raw.append(value * global_env)
    peak = max(abs(value) for value in raw) or 1.0
    scale = 0.82 / peak
    return [
        max(-32768, min(32767, int(round(value * scale * 32767.0))))
        for value in raw
    ]


def write_wav(path: Path, rate: int, samples: list[int]) -> None:
    with wave.open(str(path), "wb") as output:
        output.setnchannels(1)
        output.setsampwidth(2)
        output.setframerate(rate)
        output.writeframes(b"".join(struct.pack("<h", sample) for sample in samples))


def run(command: list[str]) -> None:
    subprocess.run(command, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def main() -> None:
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    song_44 = render(RATE_44, SECONDS, 0)
    song_48 = render(RATE_48, SECONDS, 0)
    other_44 = render(RATE_44, SECONDS, 1)
    split = int(RATE_44 * 7.0)
    partial_44 = song_44[:split] + other_44[split:]

    with tempfile.TemporaryDirectory(prefix="v1vid-slim-fixtures-") as temp:
        temp_dir = Path(temp)
        wavs = {
            "song_44": temp_dir / "song_44.wav",
            "song_48": temp_dir / "song_48.wav",
            "other_44": temp_dir / "other_44.wav",
            "partial_44": temp_dir / "partial_44.wav",
        }
        write_wav(wavs["song_44"], RATE_44, song_44)
        write_wav(wavs["song_48"], RATE_48, song_48)
        write_wav(wavs["other_44"], RATE_44, other_44)
        write_wav(wavs["partial_44"], RATE_44, partial_44)

        ffmpeg = "ffmpeg"
        run([ffmpeg, "-y", "-i", str(wavs["song_44"]), "-c:a", "flac", str(OUT_DIR / "song_44k.flac")])
        run([ffmpeg, "-y", "-i", str(wavs["song_48"]), "-c:a", "flac", str(OUT_DIR / "song_48k.flac")])
        run([ffmpeg, "-y", "-i", str(wavs["song_44"]), "-c:a", "libmp3lame", "-b:a", "128k", str(OUT_DIR / "song_mp3_128.mp3")])
        run([ffmpeg, "-y", "-i", str(wavs["song_44"]), "-c:a", "libmp3lame", "-b:a", "320k", str(OUT_DIR / "song_mp3_320.mp3")])
        run([ffmpeg, "-y", "-i", str(wavs["song_44"]), "-c:a", "aac", "-b:a", "128k", str(OUT_DIR / "song_aac_128.m4a")])
        run([ffmpeg, "-y", "-i", str(wavs["song_48"]), "-c:a", "libopus", "-b:a", "128k", str(OUT_DIR / "song_opus_128.opus")])
        run([ffmpeg, "-y", "-i", str(wavs["other_44"]), "-c:a", "flac", str(OUT_DIR / "other_44k.flac")])
        run([ffmpeg, "-y", "-i", str(wavs["partial_44"]), "-c:a", "flac", str(OUT_DIR / "partial_44k.flac")])


if __name__ == "__main__":
    main()
