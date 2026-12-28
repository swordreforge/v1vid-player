#!/usr/bin/env python3
"""P1 read-only pilot on authorized local model-generated audio artifacts.

Reads the manifest, decodes the listed FLACs with the external `flac` oracle,
runs the frozen P0 prototype analyzer without changing thresholds, and writes
an auditable JSON report. Derived ideal 48->96 kHz copies are analyzed in
memory only and reported separately; they are not independent recordings.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import platform
import subprocess
import sys
import time
from pathlib import Path

sys.dont_write_bytecode = True

import numpy as np

SCRIPT_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPT_DIR))
import analyze_proto  # noqa: E402
import analyze_v2  # noqa: E402
import generate_fixtures  # noqa: E402


def run_command(cmd: list[str], *, binary: bool = False) -> bytes | str:
    result = subprocess.run(cmd, check=True, capture_output=True)
    if binary:
        return result.stdout
    return result.stdout.decode("utf-8", errors="replace")


def tool_version(executable: str) -> str:
    result = subprocess.run(
        [executable, "--version"], capture_output=True, text=True, check=True
    )
    text = (result.stdout + result.stderr).strip().splitlines()
    return text[0] if text else "unknown"


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def flac_spec(path: Path) -> dict:
    output = run_command(
        [
            "metaflac",
            "--show-sample-rate",
            "--show-channels",
            "--show-bps",
            "--show-total-samples",
            "--show-md5sum",
            str(path),
        ]
    )
    lines = output.strip().splitlines()
    if len(lines) != 5:
        raise RuntimeError(f"unexpected metaflac output for {path.name}: {lines!r}")
    return {
        "sample_rate": int(lines[0]),
        "channels": int(lines[1]),
        "bits_per_sample": int(lines[2]),
        "total_frames": int(lines[3]),
        "streaminfo_md5": lines[4],
    }


def decode_flac(path: Path, spec: dict) -> tuple[np.ndarray, str]:
    channels = spec["channels"]
    bits = spec["bits_per_sample"]
    frames = spec["total_frames"]
    if channels not in (1, 2):
        raise RuntimeError(f"{path.name}: unsupported channel count {channels}")
    if bits not in (16, 24):
        raise RuntimeError(f"{path.name}: unsupported bit depth {bits}")
    raw = run_command(
        [
            "flac",
            "-d",
            "-c",
            "--force-raw-format",
            "--endian=little",
            "--sign=signed",
            str(path),
        ],
        binary=True,
    )
    assert isinstance(raw, bytes)
    bytes_per_sample = bits // 8
    expected = frames * channels * bytes_per_sample
    if len(raw) != expected:
        raise RuntimeError(
            f"{path.name}: decoded {len(raw)} bytes, expected {expected}"
        )
    if bits == 16:
        pcm = (
            np.frombuffer(raw, dtype="<i2")
            .reshape(frames, channels)
            .T.astype(np.float32)
            / np.float32(32768.0)
        )
    else:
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
    return np.ascontiguousarray(pcm, dtype=np.float32), sha256_bytes(raw)


def wilson_interval(successes: int, total: int, z: float = 1.96) -> list[float]:
    if total == 0:
        return [0.0, 1.0]
    p = successes / total
    denominator = 1.0 + z * z / total
    center = (p + z * z / (2 * total)) / denominator
    half = (
        z
        * math.sqrt(p * (1.0 - p) / total + z * z / (4.0 * total * total))
        / denominator
    )
    return [round(max(0.0, center - half), 4), round(min(1.0, center + half), 4)]


def compact_evidence(evidence: dict) -> dict:
    compact = {
        "classification": evidence["classification"],
        "cutoff_compatible_sources": evidence["cutoff_compatible_sources"],
        "allowed_targets": evidence["allowed_targets"],
        "channels": [
            {
                "classification": channel["classification"],
                "active_seconds": channel["active_seconds"],
                "excitation_fraction": channel["excitation_fraction"],
                "estimated_edge_hz": channel["estimated_edge_hz"],
                "cutoff_candidates": channel["cutoff_candidates"],
                "oob_max_db_by_target": channel["oob_max_db_by_target"],
                **{
                    key: channel[key]
                    for key in (
                        "cliffs",
                        "mirrors",
                        "fixed_tones",
                        "above_24khz_rms_dbfs",
                        "above_24khz_relative_db",
                        "reasons",
                    )
                    if key in channel
                },
            }
            for channel in evidence["channels"]
        ],
    }
    for key in ("analyzer", "reasons", "fixed_tones"):
        if key in evidence:
            compact[key] = evidence[key]
    return compact


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--samples-dir", required=True, type=Path)
    parser.add_argument("--manifest", required=True, type=Path)
    parser.add_argument("--report", type=Path)
    parser.add_argument("--analyzer", choices=("v1", "v2"), default="v2")
    args = parser.parse_args()
    analyzer = analyze_proto if args.analyzer == "v1" else analyze_v2

    samples_dir = args.samples_dir.resolve()
    manifest_path = args.manifest.resolve()
    manifest_bytes = manifest_path.read_bytes()
    manifest = json.loads(manifest_bytes)
    samples = manifest["samples"]
    derived_specs = manifest.get("derived", [])

    baseline: dict[str, dict] = {}
    for sample in samples:
        path = samples_dir / sample["file"]
        if not path.is_file():
            raise SystemExit(f"missing sample: {path}")
        stat = path.stat()
        digest = sha256_bytes(path.read_bytes())
        baseline[sample["id"]] = {
            "path": path,
            "size": stat.st_size,
            "mtime_ns": stat.st_mtime_ns,
            "sha256": digest,
        }

    report = {
        "generator": "p1_pilot.py",
        "analyzer": args.analyzer,
        "platform": platform.platform(),
        "python": platform.python_version(),
        "numpy": np.__version__,
        "tools": {
            "flac": tool_version("flac"),
            "metaflac": tool_version("metaflac"),
        },
        "manifest": args.manifest.name,
        "manifest_sha256": sha256_bytes(manifest_bytes),
        "dataset": manifest.get("dataset"),
        "provenance": manifest.get("provenance"),
        "authorization": manifest.get("authorization"),
        "prototype_parameters": {
            "analyzer": args.analyzer,
            "EDGE_DROP_DB": analyze_proto.EDGE_DROP_DB,
            "PASS_FLOOR_DBFS": analyze_proto.PASS_FLOOR_DBFS,
            "MIN_ACTIVE_DBFS": analyze_proto.MIN_ACTIVE_DBFS,
            "ACTIVE_RELATIVE_DB": analyze_proto.ACTIVE_RELATIVE_DB,
            "MIN_SUPPORTED_SECONDS": analyze_proto.MIN_SUPPORTED_SECONDS,
            "MIN_STABILITY": analyze_proto.MIN_STABILITY,
            "MIN_EXCITATION_FRACTION": analyze_proto.MIN_EXCITATION_FRACTION,
            "FINE_BAND_HZ": analyze_proto.FINE_BAND_HZ,
            "EDGE_REF_DROP_DB": analyze_proto.EDGE_REF_DROP_DB,
            "EDGE_TRANSITION_ALLOWED_HZ": analyze_proto.EDGE_TRANSITION_ALLOWED_HZ,
            "EDGE_OVERSHOOT_ALLOWED_HZ": analyze_proto.EDGE_OVERSHOOT_ALLOWED_HZ,
            "OOB_LIMIT_DBFS": analyze_proto.OOB_LIMIT_DBFS,
            "PASSBAND_FRACTION": analyze_proto.PASSBAND_FRACTION,
        },
        "direct_samples": [],
        "derived_samples": [],
        "group_summary": {},
        "summary": {},
    }

    for sample in samples:
        info = baseline[sample["id"]]
        path = info["path"]
        spec = flac_spec(path)
        started = time.perf_counter()
        pcm, pcm_sha = decode_flac(path, spec)
        decode_seconds = time.perf_counter() - started
        analyze_started = time.perf_counter()
        evidence = analyzer.analyze_fixture(pcm, spec["sample_rate"])
        analyze_seconds = time.perf_counter() - analyze_started
        report["direct_samples"].append(
            {
                "id": sample["id"],
                "group": sample["group"],
                "cluster": sample.get("cluster", sample["group"]),
                "role": sample["role"],
                "source": sample["source"],
                "variant": sample["variant"],
                "file": sample["file"],
                "expected_suspected": bool(sample["expected_suspected"]),
                "bytes": info["size"],
                "mtime_ns": info["mtime_ns"],
                "sha256": info["sha256"],
                "pcm_sha256": pcm_sha,
                "spec": spec,
                "decode_seconds": round(decode_seconds, 4),
                "analyze_seconds": round(analyze_seconds, 4),
                "evidence": compact_evidence(evidence),
            }
        )

    direct_by_id = {item["id"]: item for item in report["direct_samples"]}
    for derived in derived_specs:
        base = direct_by_id[derived["base_id"]]
        base_path = baseline[derived["base_id"]]["path"]
        base_info = baseline[derived["base_id"]]
        base_spec = flac_spec(base_path)
        if base_spec["sample_rate"] != 48000:
            raise SystemExit(f"derived source {derived['base_id']} is not 48 kHz")
        pcm, _base_pcm_sha = decode_flac(base_path, base_spec)
        started = time.perf_counter()
        upsampled = generate_fixtures.resample_fft(
            pcm.astype(np.float64), 48000, 96000
        ).astype(np.float32)
        transform_seconds = time.perf_counter() - started
        analyze_started = time.perf_counter()
        evidence = analyzer.analyze_fixture(upsampled, 96000)
        analyze_seconds = time.perf_counter() - analyze_started
        report["derived_samples"].append(
            {
                "id": derived["id"],
                "group": derived["group"],
                "base_id": derived["base_id"],
                "base_sha256": base_info["sha256"],
                "base_pcm_sha256": base["pcm_sha256"],
                "transform": derived["transform"],
                "target_rate": 96000,
                "frames": int(upsampled.shape[1]),
                "expected_suspected": bool(derived["expected_suspected"]),
                "expected_source_rate": int(derived["expected_source_rate"]),
                "transform_seconds": round(transform_seconds, 4),
                "analyze_seconds": round(analyze_seconds, 4),
                "evidence": compact_evidence(evidence),
            }
        )

    grouped: dict[str, list[dict]] = {}
    for item in report["direct_samples"]:
        grouped.setdefault(item["group"], []).append(item)
    group_summary = {}
    for group, items in grouped.items():
        primary = next(item for item in items if item["role"] == "primary")
        observed = primary["evidence"]["classification"]
        expected = primary["expected_suspected"]
        if expected:
            outcome = "true_positive" if observed == "suspected_upsample" else "false_negative"
        elif observed == "suspected_upsample":
            outcome = "false_positive"
        elif observed == "insufficient":
            outcome = "insufficient"
        else:
            outcome = "true_negative"
        variant_classes = {
            item["id"]: item["evidence"]["classification"] for item in items
        }
        group_summary[group] = {
            "independent_samples": 1,
            "files": [item["id"] for item in items],
            "clusters": sorted({item.get("cluster", item["group"]) for item in items}),
            "primary": primary["id"],
            "expected_suspected": bool(expected),
            "primary_classification": observed,
            "primary_compatible_sources": primary["evidence"][
                "cutoff_compatible_sources"
            ],
            "primary_allowed_targets": primary["evidence"]["allowed_targets"],
            "variant_classifications": variant_classes,
            "variant_classes_consistent": len(set(variant_classes.values())) == 1,
            "outcome": outcome,
        }
    report["group_summary"] = group_summary

    direct_outcomes = [item["outcome"] for item in group_summary.values()]
    direct_groups = len(group_summary)
    independent_clusters = len(
        {item.get("cluster", item["group"]) for item in report["direct_samples"]}
    )
    false_positive_groups = direct_outcomes.count("false_positive")
    false_negative_groups = direct_outcomes.count("false_negative")
    true_positive_groups = direct_outcomes.count("true_positive")
    true_negative_groups = direct_outcomes.count("true_negative")
    insufficient_direct_groups = direct_outcomes.count("insufficient")
    positive_groups = sum(
        1 for item in group_summary.values() if item["expected_suspected"]
    )
    negative_groups = direct_groups - positive_groups
    observed_insufficient_groups = sum(
        1
        for item in group_summary.values()
        if item["primary_classification"] == "insufficient"
    )
    direct_files = report["direct_samples"]
    direct_suspected_files = sum(
        1
        for item in direct_files
        if item["evidence"]["classification"] == "suspected_upsample"
    )

    derived_rows = report["derived_samples"]
    derived_any_suspected = sum(
        1
        for item in derived_rows
        if item["evidence"]["classification"] == "suspected_upsample"
    )
    derived_source_match = sum(
        1
        for item in derived_rows
        if item["evidence"]["classification"] == "suspected_upsample"
        and item["expected_source_rate"]
        in item["evidence"]["cutoff_compatible_sources"]
    )
    derived_targets = sum(
        1 for item in derived_rows if item["evidence"]["allowed_targets"]
    )

    direct_rates = sorted(
        {item["spec"]["sample_rate"] for item in report["direct_samples"]}
    )
    direct_bits = sorted(
        {item["spec"]["bits_per_sample"] for item in report["direct_samples"]}
    )
    blockers = []
    if independent_clusters < 20:
        blockers.append(
            f"only {independent_clusters} independent source clusters (<20 minimum pilot target)"
        )
    if positive_groups == 0:
        blockers.append("no independent known-upsampled positive recordings")
    if negative_groups == 0:
        blockers.append("no expected-negative control recordings")
    blockers.extend(
        [
            f"direct sample rates={direct_rates}, bits={direct_bits}; formal stratified calibration still needs labelled native high-rate/low-pass/analog/lossy/DSD partitions",
            "no holdout partition; thresholds remain prototype-only",
        ]
    )
    if false_negative_groups:
        blockers.append(
            f"known-positive misses: {false_negative_groups}/{positive_groups} groups"
        )
    if false_positive_groups:
        blockers.append(
            f"prototype false-positive groups: {false_positive_groups}/{direct_groups}"
        )
    if derived_rows and derived_source_match < len(derived_rows):
        blockers.append(
            f"derived 48->96 source match failed: {derived_source_match}/{len(derived_rows)}"
        )
    report["summary"] = {
        "direct_groups": direct_groups,
        "independent_source_clusters": independent_clusters,
        "direct_files": len(direct_files),
        "direct_group_outcomes": {
            "false_positive": false_positive_groups,
            "true_negative": true_negative_groups,
            "insufficient": insufficient_direct_groups,
            "true_positive": true_positive_groups,
            "false_negative": false_negative_groups,
        },
        "direct_positive_groups": positive_groups,
        "direct_negative_groups": negative_groups,
        "direct_observed_insufficient_groups": observed_insufficient_groups,
        "direct_positive_recall": round(true_positive_groups / positive_groups, 4)
        if positive_groups
        else None,
        "direct_false_positive_groups": false_positive_groups,
        "direct_false_positive_rate": round(
            false_positive_groups / negative_groups, 4
        )
        if negative_groups
        else None,
        "direct_false_positive_rate_wilson_95": wilson_interval(
            false_positive_groups, negative_groups
        )
        if negative_groups
        else None,
        "direct_suspected_files": direct_suspected_files,
        "direct_variant_consistency": all(
            item["variant_classes_consistent"] for item in group_summary.values()
        ),
        "derived_groups": len(derived_rows),
        "derived_any_suspected": derived_any_suspected,
        "derived_expected_source_match": derived_source_match,
        "derived_allowed_targets": derived_targets,
        "threshold_tuning_performed": False,
        "p0_analyzer_frozen": True,
        "formal_calibration_gate_met": False,
        "formal_calibration_blockers": blockers,
    }

    source_checks = {}
    unchanged = True
    for sample in samples:
        info = baseline[sample["id"]]
        path = info["path"]
        stat = path.stat()
        digest = sha256_bytes(path.read_bytes())
        same = (
            stat.st_size == info["size"]
            and stat.st_mtime_ns == info["mtime_ns"]
            and digest == info["sha256"]
        )
        source_checks[sample["id"]] = {
            "unchanged": same,
            "sha256_before": info["sha256"],
            "sha256_after": digest,
        }
        unchanged = unchanged and same
    report["source_unchanged"] = unchanged
    report["source_checks"] = source_checks

    report_path = args.report or Path("/tmp/opencode/audio-test-proto-p1/report.json")
    report_path.parent.mkdir(parents=True, exist_ok=True)
    report_path.write_text(
        json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )

    for item in report["direct_samples"]:
        evidence = item["evidence"]
        print(
            f"{item['id']:28s} group={item['group']:20s} "
            f"class={evidence['classification']:20s} "
            f"sources={evidence['cutoff_compatible_sources']} "
            f"targets={evidence['allowed_targets']}"
        )
    for item in report["derived_samples"]:
        evidence = item["evidence"]
        print(
            f"{item['id']:28s} derived={item['transform']:22s} "
            f"class={evidence['classification']:20s} "
            f"sources={evidence['cutoff_compatible_sources']} "
            f"targets={evidence['allowed_targets']}"
        )
    print(
        "summary: "
        f"direct groups={direct_groups} clusters={independent_clusters} "
        f"false_positives={false_positive_groups} true_negatives={true_negative_groups} "
        f"true_positives={true_positive_groups} false_negatives={false_negative_groups} "
        f"insufficient={insufficient_direct_groups} "
        f"derived suspected={derived_any_suspected}/{len(derived_rows)} "
        f"source_match={derived_source_match}/{len(derived_rows)} "
        f"unchanged={unchanged} formal_gate=NOT_MET"
    )
    print(f"report: {report_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
