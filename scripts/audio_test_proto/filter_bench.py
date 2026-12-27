#!/usr/bin/env python3
"""Offline anti-alias filter and downsampling prototype bench (P2).

Uses deterministic float64 NumPy FIR filtering with symmetric boundary
extension. This is a prototype for D01/D02/D03 checks, not production code.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
from pathlib import Path

import numpy as np

ALLOWED_COMBOS = (
    (88_200, 44_100),
    (96_000, 48_000),
    (176_400, 88_200),
    (176_400, 44_100),
    (192_000, 96_000),
    (192_000, 48_000),
)
PASSBAND_FRACTION = 0.95
KAISER_BETA = 10.5
PASSBAND_LIMIT_DB = 0.05
STOPBAND_LIMIT_DB = 100.0


def filter_taps(input_rate: int, target_rate: int) -> int:
    assert input_rate % target_rate == 0
    factor = input_rate // target_rate
    if factor == 2:
        return 1025
    if factor == 4:
        return 2049
    raise ValueError(f"unsupported decimation factor {factor}")


def design_filter(input_rate: int, target_rate: int) -> np.ndarray:
    taps = filter_taps(input_rate, target_rate)
    passband = PASSBAND_FRACTION * target_rate / 2.0
    stopband = target_rate / 2.0
    cutoff = (passband + stopband) / 2.0 / input_rate
    index = np.arange(taps, dtype=np.float64) - (taps - 1) / 2.0
    h = 2.0 * cutoff * np.sinc(2.0 * cutoff * index)
    h *= np.kaiser(taps, KAISER_BETA)
    h /= np.sum(h)
    return h


def measure_response(
    h: np.ndarray, input_rate: int, target_rate: int
) -> dict:
    passband = PASSBAND_FRACTION * target_rate / 2.0
    stopband = target_rate / 2.0
    nfft = 1 << 19
    magnitude = np.abs(np.fft.rfft(h, nfft))
    frequencies = np.fft.rfftfreq(nfft, 1.0 / input_rate)
    passband_db = 20.0 * np.log10(
        np.maximum(magnitude[frequencies <= passband], 1e-15)
    )
    stopband_db = 20.0 * np.log10(
        np.maximum(magnitude[frequencies >= stopband], 1e-15)
    )
    passband_error = float(np.max(np.abs(passband_db)))
    stopband_attenuation = float(-np.max(stopband_db))
    return {
        "taps": int(len(h)),
        "passband_edge_hz": passband,
        "stopband_edge_hz": stopband,
        "passband_error_db": round(passband_error, 6),
        "stopband_attenuation_db": round(stopband_attenuation, 3),
        "passes": (
            passband_error <= PASSBAND_LIMIT_DB
            and stopband_attenuation >= STOPBAND_LIMIT_DB
        ),
    }


def output_frame_count(input_frames: int, factor: int) -> int:
    """Half-up round(N_in * T / Fs) for an integer decimation factor."""
    return (2 * input_frames + factor) // (2 * factor)


def _fft_convolve_full(signal: np.ndarray, kernel: np.ndarray) -> np.ndarray:
    total = len(signal) + len(kernel) - 1
    nfft = 1 << (total - 1).bit_length()
    spectrum = np.fft.rfft(signal, nfft) * np.fft.rfft(kernel, nfft)
    return np.fft.irfft(spectrum, nfft)[:total]


def _convolve_same(signal: np.ndarray, kernel: np.ndarray) -> np.ndarray:
    if len(signal) <= 4096:
        padded = np.pad(signal, (len(kernel) // 2, len(kernel) // 2), mode="symmetric")
        return np.convolve(padded, kernel, mode="valid")
    half = len(kernel) // 2
    padded = np.pad(signal, (half, half), mode="symmetric")
    full = _fft_convolve_full(padded, kernel)
    return full[len(kernel) - 1 : len(kernel) - 1 + len(signal)]


def downsample_filtered(
    samples: np.ndarray, input_rate: int, target_rate: int, h: np.ndarray | None = None
) -> np.ndarray:
    """Filter at input rate and decimate with zero-phase alignment.

    `samples` is channels x frames. Output length is the half-up frame formula.
    Boundary handling extends each edge symmetrically to avoid adding silence.
    """
    if samples.ndim == 1:
        samples = samples[None, :]
    factor = input_rate // target_rate
    if h is None:
        h = design_filter(input_rate, target_rate)
    frames = samples.shape[1]
    out_frames = output_frame_count(frames, factor)
    output = np.zeros((samples.shape[0], out_frames), dtype=np.float64)
    if out_frames == 0:
        return output
    for channel in range(samples.shape[0]):
        filtered = _convolve_same(samples[channel].astype(np.float64), h)
        downsampled = filtered[::factor]
        if len(downsampled) < out_frames:
            downsampled = np.pad(downsampled, (0, out_frames - len(downsampled)))
        output[channel] = downsampled[:out_frames]
    return output


def quantize_with_dither(
    samples: np.ndarray,
    bit_depth: int,
    *,
    seed: int = 20261227,
) -> tuple[np.ndarray, int, float]:
    """Deterministic TPDF dither quantization returning float, clipped count."""
    if samples.ndim == 1:
        samples = samples[None, :]
    scale = float(2 ** (bit_depth - 1))
    rng = np.random.default_rng(seed)
    noise = rng.random(samples.shape) - rng.random(samples.shape)
    scaled = samples * scale
    quantized = np.floor(scaled + noise + 0.5)
    clipped = int(np.count_nonzero((quantized < -scale) | (quantized > scale - 1)))
    quantized = np.clip(quantized, -scale, scale - 1)
    result = (quantized / scale).astype(np.float64)
    if clipped:
        return result, clipped, float("nan")
    error = result - samples
    error_rms_db = float(
        20.0 * np.log10(max(np.sqrt(np.mean(error * error)), 1e-30))
    )
    return result, clipped, error_rms_db


def synth_signal(
    frames: int, rate: int, channels: int, *, seed: int = 7, bandlimit_hz: float | None = None
) -> np.ndarray:
    rng = np.random.default_rng(seed)
    t = np.arange(frames, dtype=np.float64) / rate
    output = np.zeros((channels, frames), dtype=np.float64)
    for channel in range(channels):
        signal = (
            0.28 * np.sin(2 * np.pi * 1_000 * t + 0.1 * channel)
            + 0.18 * np.sin(2 * np.pi * 5_000 * t + 0.3)
            + 0.12 * np.sin(2 * np.pi * 11_000 * t + 0.7)
        )
        noise_frames = frames
        noise = np.fft.irfft(
            np.fft.rfft(rng.standard_normal(noise_frames)), noise_frames
        )
        noise *= 0.08 / max(1e-12, np.max(np.abs(noise)))
        if bandlimit_hz is not None:
            spectrum = np.fft.rfft(signal + noise)
            freqs = np.fft.rfftfreq(frames, 1.0 / rate)
            spectrum[freqs > bandlimit_hz] = 0
            signal = np.fft.irfft(spectrum, frames)
        else:
            signal = signal + noise
        output[channel] = signal
    return output


def run_filter_bench() -> dict:
    results = {"combos": {}, "checks": []}

    def check(name: str, passed: bool, detail: str) -> None:
        results["checks"].append(
            {"name": name, "passed": bool(passed), "detail": detail}
        )

    for input_rate, target_rate in ALLOWED_COMBOS:
        h = design_filter(input_rate, target_rate)
        metrics = measure_response(h, input_rate, target_rate)
        factor = input_rate // target_rate
        frame_counts = [
            0,
            1,
            2,
            3,
            4,
            5,
            factor - 1 if factor > 1 else 0,
            factor,
            factor + 1,
            factor * 4096 - 1,
            factor * 4096,
            factor * 4096 + 1,
        ]
        frame_ok = True
        bad_counts = []
        for frames in frame_counts:
            signal = synth_signal(max(frames, 1), input_rate, 1, bandlimit_hz=min(15_000, target_rate * 0.3))[:, :frames]
            output = downsample_filtered(signal, input_rate, target_rate, h)
            expected = output_frame_count(frames, factor)
            if output.shape[1] != expected:
                frame_ok = False
                bad_counts.append((frames, output.shape[1], expected))
        metrics["frame_count_ok"] = frame_ok
        if not frame_ok:
            metrics["bad_frame_counts"] = bad_counts

        # Boundary: constant signal stays constant, including first/last sample.
        constant = np.full((2, 4096 * factor), 0.25, dtype=np.float64)
        constant_out = downsample_filtered(constant, input_rate, target_rate, h)
        constant_error = float(np.max(np.abs(constant_out - 0.25)))
        metrics["constant_edge_max_error"] = round(constant_error, 9)
        check(
            f"{input_rate}->{target_rate}:constant_edges",
            constant_error < 1e-4,
            f"max error {constant_error:.3e}",
        )

        # Channel isolation and no dropped tail.
        isolated = np.zeros((2, 4096 * factor), dtype=np.float64)
        isolated[0, 4096 * factor // 2] = 0.8
        isolated_out = downsample_filtered(isolated, input_rate, target_rate, h)
        crosstalk = float(np.max(np.abs(isolated_out[1])))
        peak_index = int(np.argmax(np.abs(isolated_out[0])))
        expected_peak = (4096 * factor // 2) // factor
        metrics["crosstalk_max"] = crosstalk
        metrics["impulse_peak_index"] = peak_index
        metrics["impulse_expected_index"] = expected_peak
        check(
            f"{input_rate}->{target_rate}:channel_isolation",
            crosstalk < 1e-12 and peak_index == expected_peak,
            f"crosstalk={crosstalk:.3e}, peak={peak_index}, expected={expected_peak}",
        )

        tail = np.zeros((1, 4096 * factor), dtype=np.float64)
        tail[0, -1] = 0.8
        tail_out = downsample_filtered(tail, input_rate, target_rate, h)
        tail_energy = float(np.max(np.abs(tail_out[0, -max(1, 8 // factor) :])))
        metrics["tail_edge_energy"] = tail_energy
        check(
            f"{input_rate}->{target_rate}:tail_not_dropped",
            tail_energy > 1e-6,
            f"tail energy {tail_energy:.3e}",
        )

        check(
            f"{input_rate}->{target_rate}:response",
            bool(metrics["passes"]),
            f"passband_error={metrics['passband_error_db']} dB, "
            f"stopband={metrics['stopband_attenuation_db']} dB, taps={metrics['taps']}",
        )
        check(
            f"{input_rate}->{target_rate}:frame_count",
            frame_ok,
            f"formula half-up checked on {len(frame_counts)} lengths; bad={bad_counts}",
        )
        results["combos"][f"{input_rate}->{target_rate}"] = metrics

    # Deterministic quantization/dither and clipping refusal.
    base = synth_signal(48_000, 96_000, 2, bandlimit_hz=20_000)
    quant_a, clip_a, noise_a = quantize_with_dither(base, 24)
    quant_b, clip_b, noise_b = quantize_with_dither(base, 24)
    bytes_a = np.rint(quant_a * 2**23).astype("<i4").tobytes()
    bytes_b = np.rint(quant_b * 2**23).astype("<i4").tobytes()
    sha_a = hashlib.sha256(bytes_a).hexdigest()
    sha_b = hashlib.sha256(bytes_b).hexdigest()
    check(
        "quantization:repeat_bit_exact",
        clip_a == 0 and clip_b == 0 and sha_a == sha_b,
        f"clipped={clip_a}/{clip_b}, sha={sha_a[:16]}",
    )
    clipped, clip_count, _ = quantize_with_dither(np.full((1, 1000), 1.2), 24)
    check(
        "quantization:clip_detected",
        clip_count > 0 and abs(float(np.max(clipped))) <= 1.0,
        f"clipped_samples={clip_count}",
    )
    check(
        "quantization:dither_noise_present",
        math.isfinite(noise_a) and noise_a < -100.0,
        f"error_rms_dbfs={noise_a:.2f}",
    )
    results["quantization"] = {
        "sha256_24_bit": sha_a,
        "repeat_sha256": sha_b,
        "error_rms_dbfs_24_bit": round(noise_a, 3),
        "clip_case_samples": clip_count,
    }
    return results


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()
    results = run_filter_bench()
    failed = [check for check in results["checks"] if not check["passed"]]
    results["summary"] = {
        "checks": len(results["checks"]),
        "passed": len(results["checks"]) - len(failed),
        "failed": len(failed),
    }
    if args.report:
        args.report.parent.mkdir(parents=True, exist_ok=True)
        args.report.write_text(json.dumps(results, indent=2, sort_keys=True) + "\n")
    for name, metrics in results["combos"].items():
        print(
            f"{name:16s} taps={metrics['taps']:4d} "
            f"pass={metrics['passband_error_db']:.5f}dB "
            f"stop={metrics['stopband_attenuation_db']:.2f}dB "
            f"frames={'ok' if metrics['frame_count_ok'] else 'FAIL'}"
        )
    print(f"{results['summary']['passed']}/{results['summary']['checks']} checks passed")
    if failed:
        for check in failed:
            print(f"FAIL {check['name']}: {check['detail']}")
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
