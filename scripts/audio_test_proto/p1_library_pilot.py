#!/usr/bin/env python3
"""P1 read-only observation pilot on authorized local FLAC/WAV music files.

Scans the given library root without modifying it, deterministically selects a
small stratified sample (one file per parent directory, duration/frame bounded),
decodes through external `flac`/WAV oracles and runs the frozen P0 analyzer.
The report stores anonymized sample IDs, hashes and aggregate results only; no
file names or full paths are written.

Library provenance is unknown, so this remains an observation set: it does not
provide ground truth for production calibration or threshold tuning.
"""

from __future__ import annotations

import argparse
import gc
import hashlib
import json
import platform
import struct
import sys
import time
import wave
from collections import Counter
from pathlib import Path

sys.dont_write_bytecode = True

import numpy as np

SCRIPT_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPT_DIR))
import analyze_proto  # noqa: E402
import analyze_v2  # noqa: E402
from p1_pilot import (  # noqa: E402
    compact_evidence,
    decode_flac,
    flac_spec,
    sha256_bytes,
    tool_version,
    wilson_interval,
)

SUPPORTED_RATES = {22050, 24000, 32000, 44100, 48000, 88200, 96000, 176400, 192000}
MIN_SECONDS = 60.0
MAX_SECONDS = 360.0
MAX_FRAMES = 18_000_000

# Scarcest strata first to avoid parent-directory collisions starving high-rate
# groups when an album contains multiple sample rates.
STRATA: list[tuple[str, str, int, int, int]] = [
    # (stratum id, container, rate, bits, quota)
    ("flac_192000_24", "flac", 192000, 24, 1),
    ("flac_88200_24", "flac", 88200, 24, 4),
    ("wav_96000_24", "wav", 96000, 24, 2),
    ("wav_48000_24", "wav", 48000, 24, 1),
    ("flac_48000_16", "flac", 48000, 16, 4),
    ("flac_44100_24", "flac", 44100, 24, 4),
    ("wav_44100_16", "wav", 44100, 16, 2),
    ("flac_96000_24", "flac", 96000, 24, 8),
    ("flac_48000_24", "flac", 48000, 24, 8),
    ("flac_44100_16", "flac", 44100, 16, 6),
]


def hash_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        while chunk := handle.read(1024 * 1024):
            digest.update(chunk)
    return digest.hexdigest()


def probe_flac_header(path: Path) -> tuple[int, int, int, int] | None:
    try:
        with path.open("rb") as handle:
            if handle.read(4) != b"fLaC":
                return None
            blocks = 0
            while blocks < 4096:
                header = handle.read(4)
                if len(header) != 4:
                    return None
                blocks += 1
                last = bool(header[0] & 0x80)
                kind = header[0] & 0x7F
                length = int.from_bytes(header[1:4], "big")
                if kind == 0:
                    if length != 34:
                        return None
                    payload = handle.read(34)
                    if len(payload) != 34:
                        return None
                    word = int.from_bytes(payload[10:14], "big")
                    rate = word >> 12
                    channels = ((word >> 9) & 0x07) + 1
                    bits = ((word >> 4) & 0x1F) + 1
                    frames = (
                        (word & 0x0F) << 32
                    ) | int.from_bytes(payload[14:18], "big")
                    if payload[18:34] == bytes(16):
                        return None
                    return rate, channels, bits, frames
                handle.seek(length, 1)
                if last:
                    return None
    except OSError:
        return None
    return None


def probe_wav_header(path: Path) -> tuple[int, int, int, int] | None:
    try:
        with path.open("rb") as handle:
            header = handle.read(12)
            if len(header) != 12 or header[:4] != b"RIFF" or header[8:12] != b"WAVE":
                return None
            fmt = None
            data_size = None
            chunks = 0
            while chunks < 4096:
                chunk = handle.read(8)
                if len(chunk) != 8:
                    break
                chunks += 1
                cid = chunk[:4]
                size = int.from_bytes(chunk[4:8], "little")
                if cid == b"fmt ":
                    if fmt is not None or size < 16 or size > 4096:
                        return None
                    payload = handle.read(size)
                    if len(payload) != size:
                        return None
                    tag, channels, rate, byte_rate, align, bits = struct.unpack(
                        "<HHIIHH", payload[:16]
                    )
                    if tag != 1:
                        return None
                    fmt = (channels, rate, byte_rate, align, bits)
                elif cid == b"data":
                    if data_size is not None:
                        return None
                    data_size = size
                    break
                else:
                    handle.seek(size + (size & 1), 1)
            if fmt is None or data_size is None:
                return None
            channels, rate, byte_rate, align, bits = fmt
            if channels not in (1, 2) or bits not in (16, 24):
                return None
            if align == 0 or align != channels * (bits // 8):
                return None
            if byte_rate != rate * align:
                return None
            if align == 0 or data_size % align != 0:
                return None
            frames = data_size // align
            return rate, channels, bits, frames
    except OSError:
        return None
    return None


def probe_candidate(path: Path) -> dict | None:
    if path.is_symlink() or not path.is_file():
        return None
    suffix = path.suffix.lower()
    if suffix == ".flac":
        info = probe_flac_header(path)
        container = "flac"
    elif suffix == ".wav":
        info = probe_wav_header(path)
        container = "wav"
    else:
        return None
    if info is None:
        return None
    rate, channels, bits, frames = info
    if rate not in SUPPORTED_RATES or channels not in (1, 2) or bits not in (16, 24):
        return None
    seconds = frames / rate if rate else 0.0
    if not (MIN_SECONDS <= seconds <= MAX_SECONDS) or frames > MAX_FRAMES:
        return None
    return {
        "container": container,
        "rate": rate,
        "channels": channels,
        "bits": bits,
        "frames": frames,
        "seconds": seconds,
    }


def decode_wav(path: Path, spec: dict) -> tuple[np.ndarray, str]:
    with wave.open(str(path), "rb") as wav:
        if wav.getcomptype() != "NONE":
            raise RuntimeError(f"non-PCM WAV: {path.name}")
        channels = wav.getnchannels()
        width = wav.getsampwidth()
        rate = wav.getframerate()
        frames = wav.getnframes()
        if (
            channels != spec["channels"]
            or rate != spec["sample_rate"]
            or width * 8 != spec["bits_per_sample"]
            or frames != spec["total_frames"]
        ):
            raise RuntimeError(f"WAV header mismatch: {path.name}")
        raw = wav.readframes(frames)
    expected = frames * channels * width
    if len(raw) != expected:
        raise RuntimeError(f"WAV truncated: {path.name}")
    if width == 2:
        pcm = (
            np.frombuffer(raw, dtype="<i2")
            .reshape(frames, channels)
            .T.astype(np.float32)
            / np.float32(32768.0)
        )
    elif width == 3:
        packed = np.frombuffer(raw, dtype=np.uint8).reshape(frames * channels, 3)
        value = (
            packed[:, 0].astype(np.int32)
            | (packed[:, 1].astype(np.int32) << 8)
            | (packed[:, 2].astype(np.int32) << 16)
        )
        value = np.where(value >= 0x800000, value - 0x1000000, value)
        pcm = (
            value.reshape(frames, channels).T.astype(np.float32)
            / np.float32(8388608.0)
        )
    else:
        raise RuntimeError(f"unsupported WAV width {width}")
    return np.ascontiguousarray(pcm, dtype=np.float32), sha256_bytes(raw)


def anonymize_root(path: Path) -> str:
    home = str(Path.home())
    text = str(path)
    return "~" + text[len(home) :] if text.startswith(home) else text


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--library-root", required=True, type=Path)
    parser.add_argument("--report", type=Path)
    parser.add_argument(
        "--selection-paths",
        type=Path,
        help="optional local-only list of selected paths (for strict-reader validation)",
    )
    parser.add_argument("--analyzer", choices=("v1", "v2"), default="v2")
    args = parser.parse_args()
    analyzer = analyze_proto if args.analyzer == "v1" else analyze_v2

    root = args.library_root.resolve()
    if not root.is_dir():
        raise SystemExit(f"library root is not a directory: {root}")
    started = time.perf_counter()
    candidates: list[dict] = []
    scanned_files = 0
    for path in root.rglob("*"):
        if path.is_dir():
            continue
        if path.suffix.lower() not in (".flac", ".wav"):
            continue
        scanned_files += 1
        info = probe_candidate(path)
        if info is None:
            continue
        rel = path.relative_to(root)
        info.update(
            {
                "path": path,
                "relative": rel,
                "stratum": f"{info['container']}_{info['rate']}_{info['bits']}",
                "group_key": hashlib.sha256(
                    str(rel.parent).encode("utf-8")
                ).hexdigest()[:16],
                "selection_key": hashlib.sha256(
                    str(rel).encode("utf-8")
                ).hexdigest(),
            }
        )
        candidates.append(info)

    by_stratum: dict[str, list[dict]] = {}
    for item in candidates:
        by_stratum.setdefault(item["stratum"], []).append(item)
    for items in by_stratum.values():
        items.sort(key=lambda item: (item["selection_key"], str(item["relative"])))

    report = {
        "generator": "p1_library_pilot.py",
        "analyzer": args.analyzer,
        "platform": platform.platform(),
        "python": platform.python_version(),
        "numpy": np.__version__,
        "tools": {
            "flac": tool_version("flac"),
            "metaflac": tool_version("metaflac"),
        },
        "library_root_label": anonymize_root(root),
        "scan": {
            "scanned_flac_wav_files": scanned_files,
            "eligible_files": len(candidates),
            "eligible_groups": len({item["group_key"] for item in candidates}),
            "selection_rule": {
                "one_file_per_parent_directory": True,
                "min_seconds": MIN_SECONDS,
                "max_seconds": MAX_SECONDS,
                "max_frames": MAX_FRAMES,
                "deterministic_key": "sha256(relative_path)",
            },
            "decode_failures": {},
        },
        "samples": [],
        "summary": {},
    }

    used_groups: set[str] = set()
    selected_paths: list[Path] = []
    baseline: dict[str, dict] = {}
    failure_counts: dict[str, Counter] = {}
    for stratum, _container, _rate, _bits, quota in STRATA:
        chosen = 0
        for item in by_stratum.get(stratum, []):
            if item["group_key"] in used_groups:
                continue
            if chosen >= quota:
                break
            used_groups.add(item["group_key"])
            path = item["path"]
            try:
                stat = path.stat()
                file_sha = hash_file(path)
                spec = {
                    "sample_rate": item["rate"],
                    "channels": item["channels"],
                    "bits_per_sample": item["bits"],
                    "total_frames": item["frames"],
                }
                decode_started = time.perf_counter()
                if item["container"] == "flac":
                    actual_spec = flac_spec(path)
                    if (
                        actual_spec["sample_rate"] != item["rate"]
                        or actual_spec["channels"] != item["channels"]
                        or actual_spec["bits_per_sample"] != item["bits"]
                        or actual_spec["total_frames"] != item["frames"]
                    ):
                        raise RuntimeError("FLAC header changed during scan")
                    spec = actual_spec
                    pcm, pcm_sha = decode_flac(path, actual_spec)
                else:
                    pcm, pcm_sha = decode_wav(path, spec)
                decode_seconds = time.perf_counter() - decode_started
                analyze_started = time.perf_counter()
                evidence = analyzer.analyze_fixture(pcm, int(spec["sample_rate"]))
                analyze_seconds = time.perf_counter() - analyze_started
            except Exception as error:  # keep the library observation robust
                failure_counts.setdefault(stratum, Counter())[
                    type(error).__name__
                ] += 1
                gc.collect()
                continue
            sample_id = f"L{len(report['samples']) + 1:03d}"
            baseline[sample_id] = {
                "size": stat.st_size,
                "mtime_ns": stat.st_mtime_ns,
                "sha256": file_sha,
            }
            report["samples"].append(
                {
                    "id": sample_id,
                    "stratum": stratum,
                    "group_key": item["group_key"],
                    "bytes": stat.st_size,
                    "mtime_ns": stat.st_mtime_ns,
                    "sha256": file_sha,
                    "pcm_sha256": pcm_sha,
                    "spec": spec,
                    "duration_seconds": round(item["seconds"], 3),
                    "decode_seconds": round(decode_seconds, 3),
                    "analyze_seconds": round(analyze_seconds, 3),
                    "evidence": compact_evidence(evidence),
                }
            )
            selected_paths.append(path)
            chosen += 1
            del pcm
            gc.collect()

    report["scan"]["decode_failures"] = {
        stratum: {
            "count": sum(counts.values()),
            "types": dict(sorted(counts.items())),
        }
        for stratum, counts in sorted(failure_counts.items())
    }
    report["scan"]["elapsed_seconds"] = round(time.perf_counter() - started, 3)

    strata_coverage = {}
    for stratum, _container, _rate, _bits, quota in STRATA:
        selected_items = [
            item for item in report["samples"] if item["stratum"] == stratum
        ]
        strata_coverage[stratum] = {
            "quota": quota,
            "selected": len(selected_items),
            "candidate_groups": len(
                {item["group_key"] for item in by_stratum.get(stratum, [])}
            ),
            "decode_failures": report["scan"]["decode_failures"]
            .get(stratum, {})
            .get("count", 0),
        }
    report["scan"]["strata"] = strata_coverage

    if args.selection_paths:
        args.selection_paths.parent.mkdir(parents=True, exist_ok=True)
        args.selection_paths.write_text(
            "".join(str(path) + "\n" for path in selected_paths),
            encoding="utf-8",
        )

    class_counts = Counter(
        sample["evidence"]["classification"] for sample in report["samples"]
    )
    by_stratum_summary = {}
    for stratum in strata_coverage:
        subset = [
            sample for sample in report["samples"] if sample["stratum"] == stratum
        ]
        by_stratum_summary[stratum] = {
            "count": len(subset),
            "classification": dict(
                Counter(item["evidence"]["classification"] for item in subset)
            ),
            "suspected": sum(
                1
                for item in subset
                if item["evidence"]["classification"] == "suspected_upsample"
            ),
            "allowed_targets": sum(
                1 for item in subset if item["evidence"]["allowed_targets"]
            ),
            "insufficient": sum(
                1
                for item in subset
                if item["evidence"]["classification"] == "insufficient"
            ),
        }
    compatible_counts = Counter()
    allowed_target_counts = Counter()
    for sample in report["samples"]:
        for source_rate in sample["evidence"]["cutoff_compatible_sources"]:
            compatible_counts[str(source_rate)] += 1
        for target in sample["evidence"]["allowed_targets"]:
            allowed_target_counts[str(target)] += 1
    total = len(report["samples"])
    suspected = class_counts.get("suspected_upsample", 0)
    report["summary"] = {
        "selected_samples": total,
        "independent_group_keys": len(
            {sample["group_key"] for sample in report["samples"]}
        ),
        "classification_counts": dict(class_counts),
        "suspected_upsample": suspected,
        "suspected_rate": round(suspected / total, 4) if total else 0.0,
        "suspected_rate_wilson_95": wilson_interval(suspected, total),
        "allowed_targets_samples": sum(
            1 for sample in report["samples"] if sample["evidence"]["allowed_targets"]
        ),
        "allowed_target_counts": dict(allowed_target_counts),
        "compatible_source_counts": dict(compatible_counts),
        "by_stratum": by_stratum_summary,
        "threshold_tuning_performed": False,
        "p0_analyzer_frozen": True,
        "observation_pilot_only": True,
        "formal_calibration_gate_met": False,
        "formal_calibration_blockers": [
            "library files have unknown provenance/ground truth; risk rules classify them as observation only",
            "no known-upsampled transfer-positive set or true native high-rate labels",
            "no holdout partition; thresholds remain prototype-only",
            f"selected {total} groups is within the 20-50 small-pilot range but far below the suggested formal >=300 independent samples per class",
        ],
    }

    source_checks = {}
    unchanged = True
    selected_with_ids = [
        (sample["id"], selected_paths[index])
        for index, sample in enumerate(report["samples"])
    ]
    for sample_id, path in selected_with_ids:
        info = baseline[sample_id]
        stat = path.stat()
        digest = hash_file(path)
        same = (
            stat.st_size == info["size"]
            and stat.st_mtime_ns == info["mtime_ns"]
            and digest == info["sha256"]
        )
        source_checks[sample_id] = {
            "unchanged": same,
            "sha256_before": info["sha256"],
            "sha256_after": digest,
        }
        unchanged = unchanged and same
    report["source_unchanged"] = unchanged
    report["source_checks"] = source_checks

    report_path = (
        args.report or Path("/tmp/opencode/audio-test-proto-p1-library/report.json")
    )
    report_path.parent.mkdir(parents=True, exist_ok=True)
    report_path.write_text(
        json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )

    for sample in report["samples"]:
        evidence = sample["evidence"]
        edges = [channel["estimated_edge_hz"] for channel in evidence["channels"]]
        print(
            f"{sample['id']} {sample['stratum']:16s} "
            f"dur={sample['duration_seconds']:6.1f}s "
            f"class={evidence['classification']:20s} "
            f"sources={evidence['cutoff_compatible_sources']} "
            f"targets={evidence['allowed_targets']} edges={edges}"
        )
    print("classification:", dict(class_counts))
    print(
        f"summary: samples={total} groups={report['summary']['independent_group_keys']} "
        f"suspected={suspected} ({report['summary']['suspected_rate']:.1%}) "
        f"allowed_targets={report['summary']['allowed_targets_samples']} "
        f"unchanged={unchanged} observation_only=True formal_gate=NOT_MET"
    )
    print(f"report: {report_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
