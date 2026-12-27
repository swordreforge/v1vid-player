#!/usr/bin/env python3
"""Prototype spectral analyzer for the generated synthetic fixtures.

This is deliberately standalone from v1vid: it validates the analysis ideas
(native-rate per-channel STFT + short-window peak-hold HF veto) before any
daemon/IPC/UI work. Thresholds here are prototype-only.
"""

from __future__ import annotations

import argparse
import json
import math
from pathlib import Path

import numpy as np

# Source-rate->Nyquist boundary candidates for steep-cutoff evidence.
SOURCE_BOUNDARIES = (
    (32_000, 16_000),
    (44_100, 22_050),
    (48_000, 24_000),
    (88_200, 44_100),
    (96_000, 48_000),
)
TARGET_TABLE = {
    88_200: (44_100,),
    96_000: (48_000,),
    176_400: (88_200, 44_100),
    192_000: (96_000, 48_000),
}

# Prototype-only thresholds (see docs/audio-test-risks-and-tests.md for
# production gates; these are not defaults to copy into the product).
EDGE_DROP_DB = 24.0
PASS_FLOOR_DBFS = -95.0
MIN_ACTIVE_DBFS = -60.0
ACTIVE_RELATIVE_DB = 35.0
MIN_SUPPORTED_SECONDS = 2
MIN_STABILITY = 0.5
MIN_EXCITATION_FRACTION = 0.10
FINE_BAND_HZ = 250.0
EDGE_REF_DROP_DB = 20.0
EDGE_TRANSITION_ALLOWED_HZ = 2200.0
EDGE_OVERSHOOT_ALLOWED_HZ = 100.0
OOB_LIMIT_DBFS = -90.0
PASSBAND_FRACTION = 0.95  # provisional P(T) = 0.95 * T / 2


def stft_psd(
    signal: np.ndarray, rate: int, window_seconds: float
) -> tuple[np.ndarray, np.ndarray, np.ndarray, float]:
    n_fft = 1 << round(math.log2(rate * window_seconds))
    hop = max(1, n_fft // 2)
    if len(signal) < n_fft:
        signal = np.pad(signal, (0, n_fft - len(signal)))
    windows = np.lib.stride_tricks.sliding_window_view(signal, n_fft)[::hop]
    hann = np.hanning(n_fft)
    window_power = float(np.sum(hann * hann))
    spectrum = np.fft.rfft(windows * hann[None, :], axis=1)
    power = (np.abs(spectrum) ** 2) / (rate * window_power)
    if power.shape[1] > 2:
        power[:, 1:-1] *= 2.0
    freqs = np.fft.rfftfreq(n_fft, 1.0 / rate)
    times = (np.arange(windows.shape[0]) * hop + n_fft / 2) / rate
    df = rate / n_fft
    return times, freqs, power, df


def band_power(
    psd: np.ndarray, freqs: np.ndarray, df: float, low: float, high: float
) -> np.ndarray:
    mask = (freqs >= low) & (freqs < high)
    if not np.any(mask):
        return np.full(psd.shape[0], 1e-30)
    return np.sum(psd[:, mask], axis=1) * df


def power_to_db(power: float | np.ndarray) -> float | np.ndarray:
    return 10.0 * np.log10(np.maximum(power, 1e-30))


def analyze_channel(
    signal: np.ndarray, rate: int, target_rates: tuple[int, ...]
) -> dict:
    times, freqs, psd, df = stft_psd(signal, rate, 0.085)
    frame_power = band_power(psd, freqs, df, 0.0, rate / 2 + 1)
    frame_db = power_to_db(frame_power)
    max_rms_db = float(np.max(frame_db))
    if max_rms_db <= MIN_ACTIVE_DBFS:
        return {
            "classification": "insufficient",
            "max_rms_db": round(max_rms_db, 3),
            "active_seconds": 0,
            "excitation_fraction": 0.0,
            "estimated_edge_hz": None,
            "cutoff_candidates": [],
            "oob_max_db_by_target": {},
        }

    active = frame_db > max(MIN_ACTIVE_DBFS + 10, max_rms_db - ACTIVE_RELATIVE_DB)
    if not np.any(active):
        return {
            "classification": "insufficient",
            "max_rms_db": round(max_rms_db, 3),
            "active_seconds": 0,
            "excitation_fraction": 0.0,
            "estimated_edge_hz": None,
            "cutoff_candidates": [],
            "oob_max_db_by_target": {},
        }

    active_psd = psd[active]
    active_times = times[active]
    active_seconds = sorted(set(int(t) for t in active_times))

    # Tones and narrow-band signals do not provide the continuous broadband
    # excitation required for cutoff evidence.
    median_psd = np.median(active_psd, axis=0)
    band_edges = np.arange(0.0, rate / 2 + FINE_BAND_HZ, FINE_BAND_HZ)
    fine_bands = []
    for low, high in zip(band_edges[:-1], band_edges[1:]):
        mask = (freqs >= low) & (freqs < high)
        if np.any(mask):
            level = float(np.sum(median_psd[mask]) * df)
            fine_bands.append((float(low), float(high), level))
    if fine_bands:
        levels_db = 10.0 * np.log10(
            np.maximum(np.asarray([item[2] for item in fine_bands]), 1e-30)
        )
        excitation_fraction = float(
            np.mean(levels_db > np.max(levels_db) - 40.0)
        )
    else:
        levels_db = np.asarray([])
        excitation_fraction = 0.0
    if excitation_fraction < MIN_EXCITATION_FRACTION:
        return {
            "classification": "insufficient",
            "max_rms_db": round(max_rms_db, 3),
            "active_seconds": len(active_seconds),
            "excitation_fraction": round(excitation_fraction, 4),
            "estimated_edge_hz": None,
            "cutoff_candidates": [],
            "oob_max_db_by_target": {},
        }

    estimated_edge_hz: float | None = None
    if len(fine_bands) == len(levels_db) and len(fine_bands) > 0:
        reference_mask = np.asarray(
            [500.0 <= center <= min(10_000.0, rate / 2) for center in
             [(low + high) / 2 for low, high, _ in fine_bands]]
        )
        if np.any(reference_mask):
            reference_db = float(np.median(levels_db[reference_mask]))
        else:
            reference_db = float(np.max(levels_db))
        active_fine = [
            (low, high)
            for (low, high, _), level_db in zip(fine_bands, levels_db)
            if level_db > reference_db - EDGE_REF_DROP_DB
        ]
        if active_fine:
            estimated_edge_hz = max(high for _, high in active_fine)

    cutoff_candidates = []
    for source_rate, boundary in SOURCE_BOUNDARIES:
        if boundary > rate / 2 - 500:
            continue
        pass_low = max(100.0, boundary - 4_000)
        pass_high = boundary - 300
        stop_low = boundary + 300
        stop_high = min(rate / 2 - 100, boundary + 4_000)
        if pass_high <= pass_low or stop_high - stop_low < 200:
            continue
        if estimated_edge_hz is None or not (
            boundary >= estimated_edge_hz - EDGE_OVERSHOOT_ALLOWED_HZ
            and boundary - estimated_edge_hz <= EDGE_TRANSITION_ALLOWED_HZ
        ):
            continue
        pass_samples = band_power(active_psd, freqs, df, pass_low, pass_high)
        stop_samples = band_power(active_psd, freqs, df, stop_low, stop_high)
        pass_db = float(power_to_db(np.median(pass_samples)))
        stop_db = float(power_to_db(np.median(stop_samples)))
        drop_db = pass_db - stop_db
        supported_seconds = 0
        for second in active_seconds:
            in_second = active & (np.floor(times) == second)
            if not np.any(in_second):
                continue
            pass_second = band_power(psd[in_second], freqs, df, pass_low, pass_high)
            stop_second = band_power(psd[in_second], freqs, df, stop_low, stop_high)
            pass_second_db = float(power_to_db(np.median(pass_second)))
            stop_second_db = float(power_to_db(np.median(stop_second)))
            if (
                pass_second_db > PASS_FLOOR_DBFS
                and pass_second_db - stop_second_db >= EDGE_DROP_DB
            ):
                supported_seconds += 1
        if pass_db > PASS_FLOOR_DBFS and drop_db >= EDGE_DROP_DB:
            stability = supported_seconds / max(1, len(active_seconds))
            cutoff_candidates.append(
                {
                    "source_rate": source_rate,
                    "boundary_hz": boundary,
                    "pass_db": round(pass_db, 3),
                    "stop_db": round(stop_db, 3),
                    "drop_db": round(drop_db, 3),
                    "supported_seconds": supported_seconds,
                    "active_seconds": len(active_seconds),
                    "stability": round(stability, 4),
                }
            )

    stable_candidates = [
        item
        for item in cutoff_candidates
        if item["supported_seconds"] >= MIN_SUPPORTED_SECONDS
        and item["stability"] >= MIN_STABILITY
    ]
    if len(active_seconds) < MIN_SUPPORTED_SECONDS:
        classification = "insufficient"
    elif stable_candidates:
        classification = "suspected_upsample"
    elif cutoff_candidates:
        classification = "bandlimited"
    else:
        classification = "wideband"

    # Short-window peak-hold layer: catches 10 ms/transient and low-level
    # narrow-band content above each target passband upper bound.
    _, short_freqs, short_psd, short_df = stft_psd(signal, rate, 0.010)
    oob_by_target: dict[str, float] = {}
    for target in target_rates:
        passband = PASSBAND_FRACTION * (target / 2)
        if passband >= rate / 2:
            oob_by_target[str(target)] = -300.0
            continue
        oob_samples = band_power(
            short_psd, short_freqs, short_df, passband, rate / 2 + 1
        )
        max_oob_db = float(power_to_db(np.max(oob_samples)))
        oob_by_target[str(target)] = round(max_oob_db, 3)

    return {
        "classification": classification,
        "max_rms_db": round(max_rms_db, 3),
        "active_seconds": len(active_seconds),
        "excitation_fraction": round(excitation_fraction, 4),
        "estimated_edge_hz": (
            round(estimated_edge_hz, 3) if estimated_edge_hz is not None else None
        ),
        "cutoff_candidates": cutoff_candidates,
        "oob_max_db_by_target": oob_by_target,
    }


def analyze_fixture(pcm: np.ndarray, rate: int) -> dict:
    targets = TARGET_TABLE.get(rate, ())
    channels = [analyze_channel(pcm[index], rate, targets) for index in range(pcm.shape[0])]

    classes = [channel["classification"] for channel in channels]
    if "suspected_upsample" in classes:
        classification = "suspected_upsample"
    elif "bandlimited" in classes:
        classification = "bandlimited"
    elif "wideband" in classes:
        classification = "wideband"
    else:
        classification = "insufficient"

    compatible_sources = sorted(
        {
            candidate["source_rate"]
            for channel in channels
            if channel["classification"] == "suspected_upsample"
            for candidate in channel["cutoff_candidates"]
            if candidate["supported_seconds"] >= MIN_SUPPORTED_SECONDS
            and candidate["stability"] >= MIN_STABILITY
        }
    )

    target_evidence = {}
    allowed_targets = []
    for target in targets:
        veto_channels = []
        oob_values = []
        for index, channel in enumerate(channels):
            value = channel["oob_max_db_by_target"].get(str(target), -300.0)
            oob_values.append(value)
            if value > OOB_LIMIT_DBFS:
                veto_channels.append(index)
        can_try = classification == "suspected_upsample" and not veto_channels
        target_evidence[str(target)] = {
            "allowed": can_try,
            "veto_channels": veto_channels,
            "oob_max_db_by_channel": oob_values,
        }
        if can_try:
            allowed_targets.append(target)

    return {
        "classification": classification,
        "cutoff_compatible_sources": compatible_sources,
        "allowed_targets": allowed_targets,
        "targets": target_evidence,
        "channels": channels,
    }


def check_expectations(
    fixtures: list[dict], results: dict[str, dict]
) -> list[dict]:
    checks: list[dict] = []

    def record(ident: str, name: str, passed: bool, detail: str) -> None:
        checks.append({"id": ident, "check": name, "passed": bool(passed), "detail": detail})

    for fixture in fixtures:
        ident = fixture["id"]
        expect = fixture.get("expect", {})
        evidence = results[ident]["evidence"]
        for name, expected in expect.items():
            if name == "evidence_equal_to":
                other = results.get(str(expected), {}).get("evidence")
                passed = other is not None and evidence == other
                record(ident, name, passed, f"other={expected}")
            elif name == "classification_in":
                passed = evidence["classification"] in expected
                record(ident, name, passed, f"got={evidence['classification']} want={expected}")
            elif name == "cutoff_compatible_with":
                passed = int(expected) in evidence["cutoff_compatible_sources"]
                record(
                    ident,
                    name,
                    passed,
                    f"got={evidence['cutoff_compatible_sources']} want={expected}",
                )
            elif name == "allowed_targets_contains":
                targets = [str(item) for item in evidence["allowed_targets"]]
                passed = str(expected) in targets
                record(ident, name, passed, f"got={targets} want={expected}")
            elif name == "allowed_targets_empty":
                passed = not evidence["allowed_targets"]
                record(ident, name, passed, f"got={evidence['allowed_targets']}")
            elif name == "blocked_target_has_channels":
                target = str(expected["target"])
                info = evidence["targets"].get(target, {})
                got = info.get("veto_channels", [])
                passed = all(channel in got for channel in expected["channels"])
                record(ident, name, passed, f"target={target} veto_channels={got}")
            else:
                record(ident, name, False, f"unknown expectation {name!r}")
    return checks


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixtures", required=True, type=Path)
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()

    root = args.fixtures.resolve()
    manifest = json.loads((root / "manifest.json").read_text())
    results: dict[str, dict] = {}
    for fixture in manifest["fixtures"]:
        pcm = np.load(root / fixture["array"], allow_pickle=False)
        evidence = analyze_fixture(pcm, int(fixture["fs"]))
        results[fixture["id"]] = {
            "scenario": fixture["scenario"],
            "evidence": evidence,
        }

    checks = check_expectations(manifest["fixtures"], results)
    failed = [check for check in checks if not check["passed"]]
    report = {
        "generator": manifest.get("generator"),
        "seed": manifest.get("seed"),
        "fixtures": results,
        "checks": checks,
        "summary": {
            "fixtures": len(results),
            "checks": len(checks),
            "passed": len(checks) - len(failed),
            "failed": len(failed),
        },
    }
    if args.report:
        args.report.parent.mkdir(parents=True, exist_ok=True)
        args.report.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")

    for fixture in manifest["fixtures"]:
        ident = fixture["id"]
        evidence = results[ident]["evidence"]
        print(
            f"{ident:36s} class={evidence['classification']:20s} "
            f"compatible={evidence['cutoff_compatible_sources']} "
            f"targets={evidence['allowed_targets']}"
        )
    print(f"{len(checks) - len(failed)}/{len(checks)} checks passed")
    if failed:
        for check in failed:
            print(
                f"FAIL {check['id']}::{check['check']}: {check['detail']}"
            )
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
