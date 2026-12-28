#!/usr/bin/env python3
"""Small deterministic checks for the cliff-first v2 detector."""

from __future__ import annotations

import sys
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
    return (signal / np.max(np.abs(signal)) * 0.25).astype(np.float32)


def main() -> int:
    rate = 96000
    seconds = 4
    frames = rate * seconds
    checks: list[dict] = []

    def record(name: str, passed: bool, detail: str) -> None:
        checks.append({"name": name, "passed": bool(passed), "detail": detail})

    # Full-band noise has no band-limit cliff.
    fullband = band_noise(frames, rate, 100.0, rate / 2 - 100.0, 101)
    evidence = analyze_v2.analyze_fixture(fullband[None, :], rate)
    record(
        "fullband_no_suspicion",
        evidence["classification"] == "wideband",
        f"class={evidence['classification']} reasons={evidence['reasons']}",
    )

    # 48k source ideally upsampled to 96k leaves a hard cliff at 24 kHz.
    source_48 = band_noise(48000 * seconds, 48000, 100.0, 22000.0, 102)
    upsampled = generate_fixtures.resample_fft(source_48[None, :].astype(np.float64), 48000, 96000)
    evidence = analyze_v2.analyze_fixture(upsampled.astype(np.float32), 96000)
    cliffs = evidence["channels"][0]["cliffs"]
    record(
        "ideal_48_to_96_cliff",
        evidence["classification"] == "suspected_upsample"
        and 48000 in evidence["cutoff_compatible_sources"]
        and any(23000 <= cliff["frequency_hz"] <= 25000 for cliff in cliffs),
        f"class={evidence['classification']} sources={evidence['cutoff_compatible_sources']} "
        f"cliffs={[(c['frequency_hz'], c['drop_db']) for c in cliffs]}",
    )

    # A 48 kHz container with a 20 kHz cliff is band-limited, not a Hi-Res upsample.
    low40 = band_noise(48000 * seconds, 48000, 100.0, 20000.0, 103)
    evidence = analyze_v2.analyze_fixture(low40[None, :], 48000)
    record(
        "low_rate_container_cliff_is_bandlimited",
        evidence["classification"] == "bandlimited",
        f"class={evidence['classification']} reasons={evidence['reasons']}",
    )

    # Fixed converter tones at fs/4 and 3fs/8 are reported separately, with no cliff.
    rng = np.random.default_rng(104)
    tone_rate = 192000
    tone_frames = tone_rate * seconds
    t = np.arange(tone_frames) / tone_rate
    noise = rng.standard_normal(tone_frames) * 0.01
    tones = noise + 0.02 * np.sin(2 * np.pi * 48000.0 * t) + 0.02 * np.sin(2 * np.pi * 72000.0 * t)
    evidence = analyze_v2.analyze_fixture(tones.astype(np.float32)[None, :], tone_rate)
    record(
        "fixed_conversion_tones",
        evidence["classification"] == "suspected_upsample"
        and evidence["fixed_tones"]["present"]
        and not evidence["channels"][0]["cliffs"],
        f"class={evidence['classification']} tones={evidence['fixed_tones']} "
        f"cliffs={evidence['channels'][0]['cliffs']}",
    )

    # Linear-interpolation 2x upsampling leaves strong mirror images.
    linear = np.interp(
        np.arange(frames) * 0.5,
        np.arange(len(source_48)),
        source_48,
    )
    evidence = analyze_v2.analyze_fixture(linear.astype(np.float32)[None, :], 96000)
    record(
        "linear_interpolation_imaging",
        evidence["classification"] == "suspected_upsample"
        and 48000 in evidence["cutoff_compatible_sources"],
        f"class={evidence['classification']} sources={evidence['cutoff_compatible_sources']} "
        f"mirrors={evidence['channels'][0]['mirrors']}",
    )

    # Silence and very short clips remain insufficient.
    silence = np.zeros(frames, dtype=np.float32)
    evidence = analyze_v2.analyze_fixture(silence[None, :], rate)
    record(
        "silence_insufficient",
        evidence["classification"] == "insufficient",
        f"class={evidence['classification']}",
    )
    short = upsampled[:, : 96000 // 2].astype(np.float32)
    evidence = analyze_v2.analyze_fixture(short, 96000)
    record(
        "short_insufficient",
        evidence["classification"] == "insufficient",
        f"class={evidence['classification']}",
    )

    failed = [check for check in checks if not check["passed"]]
    for check in checks:
        print(f"{'PASS' if check['passed'] else 'FAIL'} {check['name']}: {check['detail']}")
    print(f"{len(checks) - len(failed)}/{len(checks)} v2 checks passed")
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
