#!/usr/bin/env python3
"""Cliff-first spectral detector prototype (v2).

The v1 analyzer looked for a fixed relative edge and a broadband-excitation
fraction; it missed real low-rate cutoffs hidden by natural rolloff/noise and
false-fired on model audio. This v2 instead:

* averages the full-track power spectrum over active windows;
* detects *cliffs*: steep, sustained drops across candidate source Nyquisits
  (robust median windows so a narrow tone cannot look like a cliff);
* detects mirror-image signatures of cheap resampling;
* flags fixed converter/processing-chain tones at fs/4 and 3fs/8 as separate
  evidence, without treating mere high-frequency presence as proof;
* leaves target authorization disabled until calibrated.

Thresholds are prototype heuristics, not production defaults.
"""

from __future__ import annotations

import math

import numpy as np

ANALYZER_NAME = "cliff-v2"
STANDARD_RATES = (32000, 44100, 48000, 88200, 96000, 176400, 192000)
CLIFF_BIN_HZ = 100.0
CLIFF_MIN_DROP_DB = 15.0
CLIFF_MIN_SLOPE_DB_PER_OCTAVE = 120.0
CLIFF_RECOVERY_MARGIN_DB = 6.0
CLIFF_SEARCH_MIN_HZ = 10000.0
CLIFF_MIN_FREQ_HZ = 12000.0
TONE_SEARCH_HALF_HZ = 15.0
TONE_SIDE_LOW_HZ = 200.0
TONE_SIDE_HIGH_HZ = 2400.0
TONE_MIN_PROMINENCE_DB = 5.0
MIRROR_MIN_CORRELATION = 0.90
MIRROR_MIN_SHAPE_DB = 1.5
MIN_ACTIVE_SECONDS = 2.0
MIN_EXCITATION_FRACTION = 0.03
ACTIVE_RELATIVE_DB = 40.0
ACTIVE_FLOOR_DBFS = -70.0


def active_spectrum(signal: np.ndarray, rate: int) -> dict:
    """Average power spectrum over active windows without storing all frames."""
    sig = np.asarray(signal, dtype=np.float64)
    nfft = 1 << int(round(math.log2(rate * 0.17)))
    nfft = max(8192, min(nfft, 32768))
    hop = nfft // 2
    if len(sig) < nfft:
        sig = np.pad(sig, (0, nfft - len(sig)))
    starts = np.arange(0, len(sig) - nfft + 1, hop, dtype=np.int64)
    if len(starts) == 0:
        starts = np.array([0], dtype=np.int64)
    # Select active windows by time-domain power first (cheap, memory bounded).
    sq = sig * sig
    cumulative = np.concatenate(([0.0], np.cumsum(sq)))
    energies = (cumulative[starts + nfft] - cumulative[starts]) / nfft
    rms_db = 10.0 * np.log10(np.maximum(energies, 1e-30))
    max_rms_db = float(np.max(rms_db))
    threshold = max(ACTIVE_FLOOR_DBFS, max_rms_db - ACTIVE_RELATIVE_DB)
    active_starts = starts[rms_db > threshold]
    if len(active_starts) == 0:
        return {
            "freqs": np.fft.rfftfreq(nfft, 1.0 / rate),
            "psd": np.full(nfft // 2 + 1, 1e-30),
            "df": rate / nfft,
            "active_frames": 0,
            "active_seconds": 0.0,
            "max_rms_db": max_rms_db,
        }
    hann = np.hanning(nfft)
    window_power = float(np.sum(hann * hann))
    norm = rate * window_power
    accum = np.zeros(nfft // 2 + 1, dtype=np.float64)
    chunk_size = 32
    for offset in range(0, len(active_starts), chunk_size):
        chunk = active_starts[offset : offset + chunk_size]
        frames = np.stack([sig[start : start + nfft] for start in chunk]) * hann
        spectrum = np.fft.rfft(frames, axis=1)
        power = (np.abs(spectrum) ** 2) / norm
        # Match the single-sided PSD convention used by the v1 prototype.
        p = spectrum.shape[1]
        if p > 2:
            power[:, 1:-1] *= 2.0
        accum += power.sum(axis=0)
    psd = accum / len(active_starts)
    return {
        "freqs": np.fft.rfftfreq(nfft, 1.0 / rate),
        "psd": psd,
        "df": rate / nfft,
        "active_frames": int(len(active_starts)),
        "active_seconds": float(len(active_starts) * hop / rate),
        "max_rms_db": max_rms_db,
    }


def band_power(freqs: np.ndarray, psd: np.ndarray, df: float, low: float, high: float) -> float:
    mask = (freqs >= low) & (freqs < high)
    if not np.any(mask):
        return 1e-30
    return max(float(np.sum(psd[mask]) * df), 1e-30)


def excitation_fraction(freqs: np.ndarray, psd: np.ndarray, df: float, rate: int) -> float:
    bands = []
    upper = min(rate / 2.0, 22050.0)
    low = 100.0
    while low + 250.0 <= upper:
        bands.append(band_power(freqs, psd, df, low, low + 250.0))
        low += 250.0
    if not bands:
        return 0.0
    levels = 10.0 * np.log10(np.maximum(np.asarray(bands), 1e-30))
    return float(np.mean(levels > float(np.max(levels)) - 40.0))


def binned_level(freqs: np.ndarray, psd: np.ndarray, df: float, rate: int) -> tuple[np.ndarray, np.ndarray]:
    """Return (bin centers, dB level) in 100 Hz bins from 8 kHz to Nyquist."""
    nyquist = rate / 2.0
    low = 8000.0
    centers = []
    levels = []
    while low + CLIFF_BIN_HZ <= nyquist:
        power = band_power(freqs, psd, df, low, low + CLIFF_BIN_HZ)
        centers.append(low + CLIFF_BIN_HZ / 2.0)
        levels.append(10.0 * math.log10(power))
        low += CLIFF_BIN_HZ
    return np.asarray(centers), np.asarray(levels)


def source_rate_candidates(rate: int, cutoff_hz: float) -> list[int]:
    candidates = []
    for source_rate in STANDARD_RATES:
        if source_rate >= rate:
            continue
        source_nyquist = source_rate / 2.0
        if 0.80 * source_nyquist <= cutoff_hz <= 1.03 * source_nyquist:
            candidates.append(source_rate)
    candidates.sort(key=lambda r: abs(cutoff_hz / (0.975 * r / 2.0) - 1.0))
    return candidates


def find_cliffs(freqs: np.ndarray, psd: np.ndarray, df: float, rate: int) -> list[dict]:
    centers, level = binned_level(freqs, psd, df, rate)
    if len(level) < 80:
        return []
    nyquist = rate / 2.0
    candidates = []
    # Two scales: a sharp digital filter, and a slightly wider one.  Median
    # windows make a narrow fixed tone unable to masquerade as a broad cliff.
    for gap_hz, span_hz, max_width in (
        (300.0, 1500.0, 3500.0),
        (500.0, 2500.0, 7000.0),
    ):
        gap = max(1, int(round(gap_hz / CLIFF_BIN_HZ)))
        span = max(2, int(round(span_hz / CLIFF_BIN_HZ)))
        if len(level) < 2 * (gap + span) + 2:
            continue
        for index in range(gap + span, len(level) - gap - span - 1):
            center_hz = centers[index]
            if center_hz < CLIFF_SEARCH_MIN_HZ or center_hz > min(nyquist - 500.0, 80000.0):
                continue
            below = float(np.median(level[index - gap - span : index - gap]))
            above = float(np.median(level[index + gap + 1 : index + gap + 1 + span]))
            drop = below - above
            if drop < CLIFF_MIN_DROP_DB:
                continue
            low_hz = centers[index - gap - span]
            high_hz = centers[index + gap + span]
            slope = drop / max(math.log2(high_hz / low_hz), 1e-9)
            if slope < CLIFF_MIN_SLOPE_DB_PER_OCTAVE:
                continue
            # Do not accept a narrow tone edge: the region above must stay
            # substantially below the passband (90th percentile, not the edge).
            recovery = below - float(np.percentile(level[index + gap + 1 :], 90))
            if recovery < CLIFF_RECOVERY_MARGIN_DB:
                continue
            width = min(max_width, span_hz)
            candidates.append(
                {
                    "frequency_hz": round(float(center_hz), 1),
                    "drop_db": round(drop, 2),
                    "slope_db_per_octave": round(float(slope), 1),
                    "transition_window_hz": round(width, 1),
                    "source_rate_candidates": source_rate_candidates(rate, float(center_hz)),
                }
            )
    # Keep the deepest non-overlapping cliffs.
    kept = []
    for candidate in sorted(candidates, key=lambda item: -item["drop_db"]):
        if all(
            abs(candidate["frequency_hz"] - item["frequency_hz"]) > 2000.0
            for item in kept
        ):
            kept.append(candidate)
    return sorted(kept, key=lambda item: item["frequency_hz"])


def find_mirrors(freqs: np.ndarray, psd: np.ndarray, df: float, rate: int) -> list[dict]:
    centers, level = binned_level(freqs, psd, df, rate)
    nyquist = rate / 2.0
    found = []
    for source_rate in STANDARD_RATES:
        if source_rate >= rate:
            continue
        source_nyquist = source_rate / 2.0
        if source_nyquist < 12000.0 or source_nyquist > nyquist:
            continue
        max_offset = min(10000.0, source_nyquist - 1000.0)
        low = max(1000.0, source_nyquist - max_offset)
        high = source_nyquist - 300.0
        if high <= low + 500.0:
            continue
        sample = np.arange(low, high, 100.0)
        mirror = source_rate - sample
        if np.any(mirror >= nyquist - 100.0):
            continue
        passband = np.interp(sample, centers, level)
        image = np.interp(mirror, centers, level)
        if float(np.std(passband)) < MIRROR_MIN_SHAPE_DB or float(np.std(image)) < MIRROR_MIN_SHAPE_DB:
            continue
        correlation = float(np.corrcoef(passband, image)[0, 1])
        if correlation >= MIRROR_MIN_CORRELATION:
            found.append(
                {
                    "source_rate_hz": source_rate,
                    "correlation": round(correlation, 3),
                    "attenuation_db": round(float(np.median(passband - image)), 1),
                }
            )
    return found


def tone_prominence(freqs: np.ndarray, psd: np.ndarray, hz: float) -> float | None:
    level = 10.0 * np.log10(np.maximum(psd, 1e-30))
    tone_mask = np.abs(freqs - hz) <= TONE_SEARCH_HALF_HZ
    side_mask = ((freqs >= hz - TONE_SIDE_HIGH_HZ) & (freqs <= hz - TONE_SIDE_LOW_HZ)) | (
        (freqs >= hz + TONE_SIDE_LOW_HZ) & (freqs <= hz + TONE_SIDE_HIGH_HZ)
    )
    if not np.any(tone_mask) or np.sum(side_mask) < 20:
        return None
    tone_level = float(np.max(level[tone_mask]))
    side_median = float(np.median(level[side_mask]))
    return tone_level - side_median


def find_fixed_tones(freqs: np.ndarray, psd: np.ndarray, rate: int) -> dict:
    if rate < 88200:
        return {"present": False, "tones": []}
    tones = []
    for hz in (rate / 4.0, 3.0 * rate / 8.0):
        prominence = tone_prominence(freqs, psd, hz)
        if prominence is None:
            continue
        tones.append(
            {
                "hz": round(hz, 1),
                "prominence_db": round(prominence, 2),
                "present": prominence >= TONE_MIN_PROMINENCE_DB,
            }
        )
    present = len(tones) >= 2 and all(tone["present"] for tone in tones)
    return {"present": present, "tones": tones}


def analyze_channel(signal: np.ndarray, rate: int) -> dict:
    spectrum = active_spectrum(signal, rate)
    freqs = spectrum["freqs"]
    psd = spectrum["psd"]
    df = spectrum["df"]
    excitation = excitation_fraction(freqs, psd, df, rate)
    active_seconds = spectrum["active_seconds"]
    cliffs = find_cliffs(freqs, psd, df, rate)
    mirrors = find_mirrors(freqs, psd, df, rate)
    tones = find_fixed_tones(freqs, psd, rate)
    high_band = (
        band_power(freqs, psd, df, 24000.0, rate / 2.0)
        if rate / 2.0 > 24000.0
        else 1e-30
    )
    audible = band_power(freqs, psd, df, 100.0, 20000.0)
    above_24_rms_dbfs = 10.0 * math.log10(high_band)
    above_24_relative_db = 10.0 * math.log10(high_band / audible)
    reasons = []
    compatible_sources = []
    cliff_with_sources = [cliff for cliff in cliffs if cliff["source_rate_candidates"]]
    if rate >= 88200 and (cliff_with_sources or mirrors or tones["present"]):
        classification = "suspected_upsample"
        for cliff in cliff_with_sources:
            compatible_sources.extend(cliff["source_rate_candidates"])
            reasons.append(
                f"cliff at {cliff['frequency_hz'] / 1000:.1f} kHz, "
                f"{cliff['drop_db']:.1f} dB drop, "
                f"{cliff['slope_db_per_octave']:.0f} dB/oct"
            )
        for mirror in mirrors:
            compatible_sources.append(mirror["source_rate_hz"])
            reasons.append(
                f"mirror image for {mirror['source_rate_hz'] / 1000:g} kHz source "
                f"(r={mirror['correlation']:.2f})"
            )
        if tones["present"]:
            reasons.append(
                "fixed conversion tones: "
                + ", ".join(
                    f"{tone['hz'] / 1000:g} kHz (+{tone['prominence_db']:.1f} dB)"
                    for tone in tones["tones"]
                )
            )
    elif cliffs:
        classification = "bandlimited"
        if rate <= 48000:
            reasons.append(
                f"cliff at {cliffs[0]['frequency_hz'] / 1000:.1f} kHz in a {rate / 1000:g} kHz file "
                "(band-limited/lossy-like content, not a high-rate upsample claim)"
            )
        elif cliffs[0]["source_rate_candidates"]:
            reasons.append(
                f"cliff at {cliffs[0]['frequency_hz'] / 1000:.1f} kHz for a "
                f"{cliffs[0]['source_rate_candidates'][0] / 1000:g} kHz source"
            )
        else:
            reasons.append(
                f"cliff at {cliffs[0]['frequency_hz'] / 1000:.1f} kHz without a standard source-rate match"
            )
    else:
        classification = "wideband"
    if active_seconds < MIN_ACTIVE_SECONDS or excitation < MIN_EXCITATION_FRACTION:
        classification = "insufficient"
        reasons.append(
            f"insufficient activity: {active_seconds:.1f}s, excitation={excitation:.3f}"
        )
    cutoff_candidates = []
    for cliff in cliffs:
        for source_rate in cliff["source_rate_candidates"]:
            cutoff_candidates.append(
                {
                    "source_rate": source_rate,
                    "boundary_hz": source_rate / 2.0,
                    "frequency_hz": cliff["frequency_hz"],
                    "drop_db": cliff["drop_db"],
                    "slope_db_per_octave": cliff["slope_db_per_octave"],
                    "supported_seconds": round(active_seconds, 2),
                    "active_seconds": round(active_seconds, 2),
                    "stability": 1.0,
                }
            )
    return {
        "classification": classification,
        "max_rms_db": round(spectrum["max_rms_db"], 3),
        "active_seconds": round(active_seconds, 2),
        "excitation_fraction": round(excitation, 4),
        "estimated_edge_hz": cliffs[0]["frequency_hz"] if cliffs else None,
        "cutoff_candidates": cutoff_candidates,
        "oob_max_db_by_target": {},
        "cliffs": cliffs,
        "mirrors": mirrors,
        "fixed_tones": tones,
        "above_24khz_rms_dbfs": round(above_24_rms_dbfs, 2),
        "above_24khz_relative_db": round(above_24_relative_db, 2),
        "reasons": reasons,
    }


def analyze_fixture(pcm: np.ndarray, rate: int) -> dict:
    """Analyze a channels x frames normalized PCM array."""
    array = np.asarray(pcm, dtype=np.float64)
    if array.ndim == 1:
        array = array[None, :]
    channels = [analyze_channel(array[index], rate) for index in range(array.shape[0])]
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
        }
        | {
            mirror["source_rate_hz"]
            for channel in channels
            if channel["classification"] == "suspected_upsample"
            for mirror in channel.get("mirrors", [])
        }
    )
    reasons = sorted({reason for channel in channels for reason in channel["reasons"]})
    fixed_tones = channels[0]["fixed_tones"]
    for channel in channels[1:]:
        if channel["fixed_tones"]["present"]:
            fixed_tones = channel["fixed_tones"]
    return {
        "analyzer": ANALYZER_NAME,
        "classification": classification,
        "cutoff_compatible_sources": compatible_sources,
        "allowed_targets": [],
        "targets": {},
        "channels": channels,
        "reasons": reasons,
        "fixed_tones": fixed_tones,
    }
