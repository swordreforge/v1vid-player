#!/usr/bin/env python3
"""Align the Rust A1 evidence core with the Python v2 detector.

Generates deterministic synthetic 24-bit WAV fixtures, runs the ignored Rust
alignment test over them, and compares the split evidence fields against
`analyze_v2.py` on the exact quantized PCM. Audio stays in a temporary
directory and is never committed.

Usage:
    PYTHONDONTWRITEBYTECODE=1 python3 scripts/audio_test_proto/a1_align.py \
        --work-dir /tmp/opencode/audio-test-a1-align
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import wave
from pathlib import Path

sys.dont_write_bytecode = True

import numpy as np

SCRIPT_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPT_DIR))
import analyze_v2  # noqa: E402
import generate_fixtures  # noqa: E402


def band_noise(frames: int, rate: int, low: float, high: float, seed: int) -> np.ndarray:
    rng = np.random.default_rng(seed)
    spectrum = np.fft.rfft(rng.standard_normal(frames))
    freqs = np.fft.rfftfreq(frames, 1.0 / rate)
    spectrum[(freqs < low) | (freqs > high)] = 0
    signal = np.fft.irfft(spectrum, frames)
    return (signal / np.max(np.abs(signal)) * 0.25).astype(np.float64)


def quantize_24(pcm: np.ndarray) -> np.ndarray:
    """Return int32 24-bit PCM in -2^23 .. 2^23-1."""
    scale = float(2**23)
    q = np.rint(np.asarray(pcm, dtype=np.float64) * scale)
    return np.clip(q, -scale, scale - 1).astype(np.int32)


def write_wav_24(path: Path, rate: int, quantized: np.ndarray) -> None:
    if quantized.ndim == 1:
        quantized = quantized[None, :]
    channels, frames = quantized.shape
    interleaved = quantized.T.reshape(-1)
    raw = interleaved.astype(np.int64) & 0xFFFFFF
    out = np.empty(raw.size * 3, dtype=np.uint8)
    out[0::3] = raw & 0xFF
    out[1::3] = (raw >> 8) & 0xFF
    out[2::3] = (raw >> 16) & 0xFF
    with wave.open(str(path), "wb") as handle:
        handle.setnchannels(channels)
        handle.setsampwidth(3)
        handle.setframerate(rate)
        handle.writeframes(out.tobytes())


def build_fixtures() -> list[dict]:
    rate = 96000
    seconds = 4
    frames = rate * seconds
    cases: list[tuple[str, int, np.ndarray]] = []

    fullband = band_noise(frames, rate, 100.0, rate / 2 - 100.0, 101)
    cases.append(("fullband", rate, fullband[None, :]))

    source_48 = band_noise(48000 * seconds, 48000, 100.0, 22000.0, 102)
    upsampled = generate_fixtures.resample_fft(source_48[None, :], 48000, 96000)
    cases.append(("ideal_48_to_96", rate, upsampled))

    low48 = band_noise(48000 * seconds, 48000, 100.0, 20000.0, 103)
    cases.append(("low48_cliff", 48000, low48[None, :]))

    tone_rate = 192000
    tone_frames = tone_rate * seconds
    rng = np.random.default_rng(104)
    t = np.arange(tone_frames) / tone_rate
    tones = (
        rng.standard_normal(tone_frames) * 0.01
        + 0.02 * np.sin(2 * np.pi * 48000.0 * t)
        + 0.02 * np.sin(2 * np.pi * 72000.0 * t)
    )
    cases.append(("fixed_tones", tone_rate, tones[None, :]))

    linear = np.interp(
        np.arange(frames) * 0.5,
        np.arange(len(source_48)),
        source_48,
    )
    cases.append(("linear_mirror", rate, linear[None, :]))

    silence = np.zeros(frames, dtype=np.float64)
    cases.append(("silence", rate, silence[None, :]))

    short = upsampled[:, : rate // 2]
    cases.append(("short", rate, short))

    fixtures = []
    for name, fixture_rate, pcm in cases:
        quantized = quantize_24(pcm)
        normalized = quantized.astype(np.float64) / float(2**23)
        expected = analyze_v2.analyze_fixture(normalized, fixture_rate)
        expected["sample_rate"] = fixture_rate
        fixtures.append(
            {
                "name": name,
                "rate": fixture_rate,
                "path": f"{name}.wav",
                "quantized": quantized,
                "expected": expected,
            }
        )
    return fixtures


def close_enough(actual: float, expected: float, tolerance: float) -> bool:
    return abs(float(actual) - float(expected)) <= tolerance


def compare_fixture(name: str, expected: dict, actual: dict) -> list[str]:
    errors: list[str] = []

    def check(condition: bool, message: str) -> None:
        if not condition:
            errors.append(f"{name}: {message}")

    check(actual["analyzer"] == "cliff-v2-a1", f"analyzer={actual['analyzer']}")
    channels = actual["channels"]
    expected_channels = expected["channels"]
    check(len(channels) == len(expected_channels), "channel count mismatch")
    for index, (got, want) in enumerate(zip(channels, expected_channels)):
        prefix = f"ch{index}"
        check(close_enough(got["max_rms_db"], want["max_rms_db"], 0.02), f"{prefix} max_rms_db {got['max_rms_db']} != {want['max_rms_db']}")
        check(close_enough(got["active_seconds"], want["active_seconds"], 0.02), f"{prefix} active_seconds {got['active_seconds']} != {want['active_seconds']}")
        check(close_enough(got["excitation_fraction"], want["excitation_fraction"], 0.001), f"{prefix} excitation {got['excitation_fraction']} != {want['excitation_fraction']}")
        check((want["classification"] == "insufficient") == got["insufficient"], f"{prefix} insufficient mismatch (py={want['classification']})")

        got_cliffs = got["band_limit_cliffs"]
        want_cliffs = want["cliffs"]
        check(len(got_cliffs) == len(want_cliffs), f"{prefix} cliff count {len(got_cliffs)} != {len(want_cliffs)}")
        for cliff_index, (g, w) in enumerate(zip(got_cliffs, want_cliffs)):
            cp = f"{prefix} cliff{cliff_index}"
            check(close_enough(g["frequency_hz"], w["frequency_hz"], 0.11), f"{cp} freq {g['frequency_hz']} != {w['frequency_hz']}")
            check(close_enough(g["drop_db"], w["drop_db"], 0.15), f"{cp} drop {g['drop_db']} != {w['drop_db']}")
            check(close_enough(g["slope_db_per_octave"], w["slope_db_per_octave"], 0.3), f"{cp} slope {g['slope_db_per_octave']} != {w['slope_db_per_octave']}")
            check(close_enough(g["transition_window_hz"], w["transition_window_hz"], 0.11), f"{cp} window mismatch")
            check(g["source_rate_candidates"] == w["source_rate_candidates"], f"{cp} candidates {g['source_rate_candidates']} != {w['source_rate_candidates']}")
            check(g["non_standard"] == (len(w["source_rate_candidates"]) == 0), f"{cp} non_standard mismatch")

        got_mirrors = got["mirror_images"]
        want_mirrors = want["mirrors"]
        check(len(got_mirrors) == len(want_mirrors), f"{prefix} mirror count {len(got_mirrors)} != {len(want_mirrors)}")
        for mirror_index, (g, w) in enumerate(zip(got_mirrors, want_mirrors)):
            mp = f"{prefix} mirror{mirror_index}"
            check(g["source_rate_hz"] == w["source_rate_hz"], f"{mp} source rate mismatch")
            check(close_enough(g["correlation"], w["correlation"], 0.002), f"{mp} corr {g['correlation']} != {w['correlation']}")
            check(close_enough(g["attenuation_db"], w["attenuation_db"], 0.15), f"{mp} attenuation {g['attenuation_db']} != {w['attenuation_db']}")

        got_tones = got["fixed_conversion_tones"]
        want_tones = want["fixed_tones"]
        check(got_tones["present"] == want_tones["present"], f"{prefix} fixed_tones present mismatch")
        check(len(got_tones["tones"]) == len(want_tones["tones"]), f"{prefix} fixed tone count mismatch")
        for tone_index, (g, w) in enumerate(zip(got_tones["tones"], want_tones["tones"])):
            tp = f"{prefix} tone{tone_index}"
            check(close_enough(g["frequency_hz"], w["hz"], 0.11), f"{tp} hz {g['frequency_hz']} != {w['hz']}")
            check(close_enough(g["prominence_db"], w["prominence_db"], 0.15), f"{tp} prominence {g['prominence_db']} != {w['prominence_db']}")
            check(g["present"] == w["present"], f"{tp} present mismatch")

        got_ultra = got["ultrasonic_content"]
        check(close_enough(got_ultra["above_24khz_rms_dbfs"], want["above_24khz_rms_dbfs"], 0.15), f"{prefix} above24 db {got_ultra['above_24khz_rms_dbfs']} != {want['above_24khz_rms_dbfs']}")
        check(close_enough(got_ultra["above_24khz_relative_db"], want["above_24khz_relative_db"], 0.15), f"{prefix} above24 rel {got_ultra['above_24khz_relative_db']} != {want['above_24khz_relative_db']}")

    check(actual["sample_rate"] == expected["sample_rate"], "sample rate mismatch")
    return errors


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--work-dir", type=Path, default=Path("/tmp/opencode/audio-test-a1-align"))
    parser.add_argument("--cargo", default="cargo")
    args = parser.parse_args()

    work_dir: Path = args.work_dir
    work_dir.mkdir(parents=True, exist_ok=True)
    fixtures = build_fixtures()
    for fixture in fixtures:
        write_wav_24(work_dir / fixture["path"], fixture["rate"], fixture["quantized"])

    env = os.environ.copy()
    env["V1VID_AUDIO_TEST_EVIDENCE_DIR"] = str(work_dir)
    env["PYTHONDONTWRITEBYTECODE"] = "1"
    command = [
        args.cargo,
        "test",
        "-p",
        "v1vid-core",
        "a1_evidence_alignment_samples",
        "--",
        "--ignored",
        "--nocapture",
    ]
    result = subprocess.run(
        command,
        cwd=SCRIPT_DIR.parent.parent,
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        sys.stderr.write(result.stdout)
        sys.stderr.write(result.stderr)
        return result.returncode

    reports: dict[str, dict] = {}
    for line in result.stdout.splitlines():
        if line.startswith("A1_EVIDENCE\t"):
            _, name, payload = line.split("\t", 2)
            reports[name] = json.loads(payload)
    errors: list[str] = []
    for fixture in fixtures:
        name = fixture["path"]
        actual = reports.get(name)
        if actual is None:
            errors.append(f"{name}: missing Rust report")
            continue
        fixture_errors = compare_fixture(name, fixture["expected"], actual)
        errors.extend(fixture_errors)
        print(f"{'PASS' if not fixture_errors else 'FAIL'} {name}: {len(fixture_errors)} mismatches")
        for error in fixture_errors:
            print(f"  {error}")
    if errors:
        print(f"{len(errors)} alignment mismatches")
        return 1
    print(f"{len(fixtures)}/{len(fixtures)} A1 alignment fixtures matched")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
