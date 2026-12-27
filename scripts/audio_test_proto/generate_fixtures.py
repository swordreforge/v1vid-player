#!/usr/bin/env python3
"""Deterministic synthetic fixtures for the audio-test prototype.

Outputs a directory containing `manifest.json` and one `.npy` PCM array per
fixture (shape: channels x frames, float32 values representing 24-bit PCM).
No real music files are read or written.
"""

from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path

import numpy as np

SEED = 20261227


def quantize_pcm(samples: np.ndarray, bit_depth: int) -> np.ndarray:
    scale = float(2 ** (bit_depth - 1))
    q = np.rint(samples.astype(np.float64) * scale)
    return (np.clip(q, -scale, scale - 1).astype(np.float32) / scale).astype(
        np.float32
    )


def pcm_sha256(samples: np.ndarray, bit_depth: int) -> str:
    scale = float(2 ** (bit_depth - 1))
    q = np.rint(samples.astype(np.float64) * scale).astype("<i4")
    return hashlib.sha256(q.tobytes()).hexdigest()


def bandlimited_noise(
    frames: int,
    rate: int,
    low_hz: float,
    high_hz: float,
    rng: np.random.Generator,
    *,
    peak: float = 0.5,
) -> np.ndarray:
    spectrum = np.fft.rfft(rng.standard_normal(frames))
    freqs = np.fft.rfftfreq(frames, 1.0 / rate)
    spectrum[(freqs < low_hz) | (freqs > high_hz)] = 0
    signal = np.fft.irfft(spectrum, frames)
    peak_value = np.max(np.abs(signal))
    if peak_value > 0:
        signal *= peak / peak_value
    return signal.astype(np.float64)


def resample_fft(samples: np.ndarray, in_rate: int, out_rate: int) -> np.ndarray:
    """Ideal band-limited resampling for synthetic fixture construction only."""
    channels, frames = samples.shape
    out_frames = frames * out_rate // in_rate
    assert out_frames * in_rate == frames * out_rate, (
        frames,
        in_rate,
        out_rate,
    )
    output = np.empty((channels, out_frames), dtype=np.float64)
    for channel in range(channels):
        spectrum = np.fft.rfft(samples[channel])
        target = np.zeros(out_frames // 2 + 1, dtype=np.complex128)
        count = min(len(spectrum), len(target))
        target[:count] = spectrum[:count]
        # Do not carry a Nyquist-bin phase ambiguity into the new rate.
        target[-1] = 0
        output[channel] = (
            np.fft.irfft(target, out_frames) * (out_frames / frames)
        ).real
    return output


def resample_linear(samples: np.ndarray, in_rate: int, out_rate: int) -> np.ndarray:
    """Poor-quality linear interpolator used as a non-ideal upsampler control."""
    channels, frames = samples.shape
    out_frames = frames * out_rate // in_rate
    assert out_frames * in_rate == frames * out_rate
    output = np.empty((channels, out_frames), dtype=np.float64)
    input_positions = np.arange(frames, dtype=np.float64)
    output_positions = np.arange(out_frames, dtype=np.float64) * in_rate / out_rate
    for channel in range(channels):
        output[channel] = np.interp(
            output_positions, input_positions, samples[channel]
        )
    return output


def add_noise_base(
    frames: int,
    rate: int,
    rng: np.random.Generator,
    *,
    stereo: bool = False,
    high_hz: float | None = None,
) -> np.ndarray:
    high = high_hz if high_hz is not None else rate / 2 - min(4_000, rate * 0.05)
    channels = 2 if stereo else 1
    data = np.empty((channels, frames), dtype=np.float64)
    for channel in range(channels):
        data[channel] = bandlimited_noise(frames, rate, 80, high, rng)
    return data


def add_sine(
    data: np.ndarray,
    rate: int,
    frequency: float,
    amplitude: float,
    *,
    channels: tuple[int, ...] = (0,),
    start_s: float = 0.0,
    duration_s: float | None = None,
    phase_right: float = 0.0,
) -> None:
    frames = data.shape[1]
    start = int(round(start_s * rate))
    end = frames if duration_s is None else min(frames, start + int(round(duration_s * rate)))
    t = np.arange(end - start, dtype=np.float64) / rate
    for channel in channels:
        phase_shift = phase_right if channel == 1 else 0.0
        data[channel, start:end] += amplitude * np.sin(
            2 * np.pi * frequency * t + phase_shift
        )


def build_fixtures() -> list[dict]:
    rng = np.random.default_rng(SEED)
    cases: list[dict] = []

    def add(
        ident: str,
        fs: int,
        pcm: np.ndarray,
        scenario: str,
        expect: dict | None = None,
        *,
        bit_depth: int = 24,
    ) -> None:
        if pcm.ndim == 1:
            pcm = pcm[None, :]
        pcm = quantize_pcm(pcm, bit_depth)
        cases.append(
            {
                "id": ident,
                "fs": fs,
                "channels": int(pcm.shape[0]),
                "frames": int(pcm.shape[1]),
                "bit_depth": bit_depth,
                "scenario": scenario,
                "expect": expect or {},
                "pcm_sha256": pcm_sha256(pcm, bit_depth),
                "pcm": pcm,
            }
        )

    # 1. Identical PCM from two different processing histories (design §2).
    frames_96 = 96_000 * 4
    x_96 = bandlimited_noise(frames_96, 96_000, 100, 20_800, rng)
    add(
        "same_pcm_96_direct",
        96_000,
        x_96,
        "same_pcm_history",
        {"evidence_equal_to": "same_pcm_96_resampled", "allowed_targets_contains": "48000"},
    )
    y_48 = x_96[::2]
    z_96 = resample_fft(y_48[None, :], 48_000, 96_000)[0]
    add(
        "same_pcm_96_resampled",
        96_000,
        z_96,
        "same_pcm_history",
        {"evidence_equal_to": "same_pcm_96_direct"},
    )

    # 2. Native wideband high-resolution controls.
    add(
        "native_96_wideband",
        96_000,
        add_noise_base(96_000 * 4, 96_000, rng, high_hz=40_000),
        "native_wideband",
        {"allowed_targets_empty": True},
    )
    add(
        "native_192_wideband",
        192_000,
        add_noise_base(192_000 * 4, 192_000, rng, high_hz=80_000),
        "native_wideband",
        {"allowed_targets_empty": True},
    )

    # 3. Known upsampled sources (ideal resampling, then 24-bit PCM).
    for source_rate, high_hz, target_rate, target_name in [
        (44_100, 20_000, 96_000, "48000"),
        (48_000, 22_200, 96_000, "48000"),
        (44_100, 20_000, 88_200, "44100"),
        (44_100, 20_000, 192_000, "48000"),
        (48_000, 22_200, 192_000, "48000"),
    ]:
        frames = source_rate * 4
        source = bandlimited_noise(frames, source_rate, 80, high_hz, rng)
        up = resample_fft(source[None, :], source_rate, target_rate)[0]
        add(
            f"up_{source_rate}_to_{target_rate}",
            target_rate,
            up,
            "upsampled_source",
            {
                "classification_in": ["suspected_upsample", "bandlimited"],
                "cutoff_compatible_with": source_rate,
                "allowed_targets_contains": target_name,
            },
        )

    # 4. Native 96 kHz with a steep low-pass: intentionally spectrally
    # ambiguous with an upsampled 44.1 kHz source.
    add(
        "native_96_lowpass_20k",
        96_000,
        bandlimited_noise(96_000 * 4, 96_000, 80, 20_000, rng),
        "ambiguous_native_lowpass",
        {"classification_in": ["suspected_upsample", "bandlimited"]},
    )

    # 5. Per-channel high-frequency content / veto tests.
    base_stereo = add_noise_base(96_000 * 4, 96_000, rng, stereo=True, high_hz=20_000)
    right_only = base_stereo.copy()
    add_sine(right_only, 96_000, 30_000, 0.03, channels=(1,))
    add(
        "native_96_hf_right_only",
        96_000,
        right_only,
        "hf_channel_veto",
        {
            "allowed_targets_empty": True,
            "blocked_target_has_channels": {"target": "48000", "channels": [1]},
        },
    )

    anti_phase = base_stereo.copy()
    add_sine(anti_phase, 96_000, 30_000, 0.03, channels=(0,))
    add_sine(anti_phase, 96_000, 30_000, 0.03, channels=(1,), phase_right=np.pi)
    add(
        "native_96_hf_antiphase",
        96_000,
        anti_phase,
        "hf_channel_veto",
        {
            "allowed_targets_empty": True,
            "blocked_target_has_channels": {"target": "48000", "channels": [0, 1]},
        },
    )

    burst_mid = base_stereo[0].copy()
    add_sine(
        burst_mid[None, :],
        96_000,
        35_000,
        0.15,
        start_s=1.234,
        duration_s=0.010,
    )
    add(
        "native_96_hf_10ms_burst_mid",
        96_000,
        burst_mid,
        "hf_short_burst",
        {"allowed_targets_empty": True},
    )

    burst_tail = base_stereo[0].copy()
    add_sine(
        burst_tail[None, :],
        96_000,
        35_000,
        0.15,
        start_s=3.995,
        duration_s=0.005,
    )
    add(
        "native_96_hf_5ms_burst_tail",
        96_000,
        burst_tail,
        "hf_short_burst",
        {"allowed_targets_empty": True},
    )

    narrow_1s = base_stereo[0].copy()
    # RMS of a sine = amplitude / sqrt(2); -80 dBFS RMS.
    amplitude = np.sqrt(2.0) * 10 ** (-80 / 20)
    add_sine(
        narrow_1s[None, :],
        96_000,
        30_000,
        amplitude,
        start_s=1.0,
        duration_s=1.0,
    )
    add(
        "native_96_hf_1s_narrow",
        96_000,
        narrow_1s,
        "hf_narrow_veto",
        {"allowed_targets_empty": True},
    )

    # 6. Unsupported / ambiguous signals.
    add(
        "silence_96",
        96_000,
        np.zeros((1, 96_000 * 4)),
        "insufficient",
        {"classification_in": ["insufficient"], "allowed_targets_empty": True},
    )
    tone = np.zeros((1, 96_000 * 4))
    t = np.arange(96_000 * 4) / 96_000
    tone[0] = 0.5 * np.sin(2 * np.pi * 1_000 * t)
    add(
        "tone_96_1k",
        96_000,
        tone,
        "insufficient",
        {"classification_in": ["insufficient"], "allowed_targets_empty": True},
    )

    # 7. Mirror images after zero-order-hold upsampling must not pass as
    # clean high-resolution audio.
    source_48 = bandlimited_noise(48_000 * 4, 48_000, 80, 20_000, rng)
    zoh_96 = np.repeat(source_48, 2)
    add(
        "mirror_zoh_48_to_96",
        96_000,
        zoh_96,
        "mirror_images",
        {"allowed_targets_empty": True},
    )

    # 8. Shaped ultrasonic noise must block a downsampling target.
    shaped = add_noise_base(96_000 * 4, 96_000, rng, high_hz=20_000)
    ultrasonic = add_noise_base(96_000 * 4, 96_000, rng, high_hz=45_000)
    # Keep only the 25-45 kHz part of the second noise.
    freqs = np.fft.rfftfreq(shaped.shape[1], 1 / 96_000)
    spectrum = np.fft.rfft(ultrasonic[0])
    spectrum[(freqs < 25_000) | (freqs > 45_000)] = 0
    shaped[0] += np.fft.irfft(spectrum, shaped.shape[1]) * 0.03
    add(
        "noise_shaped_96_ultrasonic",
        96_000,
        shaped,
        "ultrasonic_noise",
        {"allowed_targets_empty": True},
    )

    # 9. Near-Nyquist source content separates 44.1/48 candidates, and a
    # second (non-ideal) upsampler must not slip past the veto.
    full_441 = bandlimited_noise(44_100 * 4, 44_100, 80, 21_500, rng)
    add(
        "up_44100_to_96000_fullband",
        96_000,
        resample_fft(full_441[None, :], 44_100, 96_000)[0],
        "upsampled_source",
        {
            "classification_in": ["suspected_upsample"],
            "cutoff_compatible_with": 44_100,
            "allowed_targets_contains": "48000",
        },
    )
    full_48 = bandlimited_noise(48_000 * 4, 48_000, 80, 22_200, rng)
    add(
        "up_48000_to_96000_fullband",
        96_000,
        resample_fft(full_48[None, :], 48_000, 96_000)[0],
        "upsampled_source",
        {
            "classification_in": ["suspected_upsample"],
            "cutoff_compatible_with": 48_000,
            "allowed_targets_contains": "48000",
        },
    )
    sparse_441 = bandlimited_noise(44_100 * 4, 44_100, 80, 20_000, rng)
    add(
        "up_44100_to_96000_linear_interp",
        96_000,
        resample_linear(sparse_441[None, :], 44_100, 96_000)[0],
        "non_ideal_upsampler",
        {"allowed_targets_empty": True},
    )

    # 10. 16-bit quantization noise must not falsely block a safe target, while
    # a real low-level out-of-band signal must still veto.
    add(
        "up_44100_to_96000_16bit",
        96_000,
        resample_fft(sparse_441[None, :], 44_100, 96_000)[0],
        "upsampled_16bit",
        {
            "classification_in": ["suspected_upsample"],
            "cutoff_compatible_with": 44_100,
            "allowed_targets_contains": "48000",
        },
        bit_depth=16,
    )
    add(
        "native_96_lowpass_20k_16bit",
        96_000,
        bandlimited_noise(96_000 * 4, 96_000, 80, 20_000, rng),
        "ambiguous_native_lowpass_16bit",
        {
            "classification_in": ["suspected_upsample", "bandlimited"],
            "allowed_targets_contains": "48000",
        },
        bit_depth=16,
    )
    narrow_16 = base_stereo[0].copy()
    add_sine(
        narrow_16[None, :],
        96_000,
        30_000,
        np.sqrt(2.0) * 10 ** (-80 / 20),
        start_s=1.0,
        duration_s=1.0,
    )
    add(
        "native_96_hf_1s_narrow_16bit",
        96_000,
        narrow_16,
        "hf_narrow_16bit",
        {"allowed_targets_empty": True},
        bit_depth=16,
    )
    add(
        "native_96_wideband_16bit",
        96_000,
        add_noise_base(96_000 * 4, 96_000, rng, high_hz=40_000),
        "native_wideband_16bit",
        {"allowed_targets_empty": True},
        bit_depth=16,
    )

    # 11. More time/frequency shapes and edge-of-file bursts.
    for ident, start_s in [
        ("native_96_hf_10ms_burst_first", 0.0),
        ("native_96_hf_10ms_burst_seam", 10 * 512 / 96_000),
    ]:
        burst = base_stereo[0].copy()
        add_sine(
            burst[None, :],
            96_000,
            35_000,
            0.15,
            start_s=start_s,
            duration_s=0.010,
        )
        add(ident, 96_000, burst, "hf_short_burst", {"allowed_targets_empty": True})

    sweep = np.zeros((1, 96_000 * 4))
    t = np.arange(96_000 * 4) / 96_000
    f0, f1, duration = 20.0, 40_000.0, 4.0
    phase = 2 * np.pi * (f0 * t + (f1 - f0) * t * t / (2 * duration))
    sweep[0] = 0.4 * np.sin(phase)
    add("native_96_sweep_to_40k", 96_000, sweep, "sweep", {"allowed_targets_empty": True})

    decay = add_noise_base(96_000 * 4, 96_000, rng, high_hz=40_000)
    envelope = np.exp(-np.arange(96_000 * 4) / (96_000 * 1.0))
    decay *= envelope[None, :]
    add("native_96_decay_wideband", 96_000, decay, "decay", {"allowed_targets_empty": True})

    multitone = np.zeros((1, 96_000 * 4))
    for frequency in (1_000, 3_000, 7_000, 11_000, 15_000, 19_000):
        multitone[0] += 0.1 * np.sin(2 * np.pi * frequency * t)
    add(
        "multitone_96_1_to_19k",
        96_000,
        multitone,
        "insufficient",
        {"classification_in": ["insufficient"], "allowed_targets_empty": True},
    )

    short_source = bandlimited_noise(44_100 // 2, 44_100, 80, 20_000, rng)
    add(
        "short_up_44100_to_96000_0p5s",
        96_000,
        resample_fft(short_source[None, :], 44_100, 96_000)[0],
        "short_file",
        {"classification_in": ["insufficient"], "allowed_targets_empty": True},
    )

    return cases


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()

    output = args.output.resolve()
    arrays = output / "arrays"
    arrays.mkdir(parents=True, exist_ok=True)

    cases = build_fixtures()
    manifest = []
    for case in cases:
        array_path = arrays / f"{case['id']}.npy"
        np.save(array_path, case["pcm"], allow_pickle=False)
        entry = {key: value for key, value in case.items() if key != "pcm"}
        entry["array"] = f"arrays/{case['id']}.npy"
        entry["array_sha256"] = hashlib.sha256(array_path.read_bytes()).hexdigest()
        manifest.append(entry)

    (output / "manifest.json").write_text(
        json.dumps(
            {
                "seed": SEED,
                "generator": "scripts/audio_test_proto/generate_fixtures.py",
                "numpy": np.__version__,
                "fixtures": manifest,
            },
            indent=2,
            sort_keys=True,
        )
        + "\n"
    )
    print(f"wrote {len(manifest)} fixtures to {output}")
    for entry in manifest:
        print(
            f"  {entry['id']}: {entry['fs']} Hz, "
            f"{entry['channels']} ch, {entry['frames']} frames"
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
