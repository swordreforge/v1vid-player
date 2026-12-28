#!/usr/bin/env python3
"""Generate a long deterministic FLAC/WavPack and run the ignored P3 stress test.

The test streams native 16-bit/44.1 kHz stereo with bounded memory, verifies
an early-cancel span seek and measures cancellation latency. External
`flac`/`wavpack` are only test fixture generators; playback does not depend
on them.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import shutil
import subprocess
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parents[2]
SEED = 20261228


def feed_pcm(stream, frames: int, channels: int, sample_rate: int) -> None:
    chunk_frames = sample_rate
    rng = np.random.default_rng(SEED)
    for start in range(0, frames, chunk_frames):
        count = min(chunk_frames, frames - start)
        t = (np.arange(count, dtype=np.float64) + start) / sample_rate
        left = (
            0.38 * np.sin(2.0 * np.pi * 220.0 * t)
            + 0.14 * np.sin(2.0 * np.pi * 1320.0 * t + 0.3)
            + 0.05 * np.sin(2.0 * np.pi * (100.0 + 0.7 * start / sample_rate) * t)
        )
        right = (
            0.34 * np.sin(2.0 * np.pi * 330.0 * t + 0.4)
            + 0.16 * np.sin(2.0 * np.pi * 1760.0 * t)
            + 0.04 * np.sin(2.0 * np.pi * 70.0 * t)
        )
        noise = rng.integers(-20, 21, size=(count, channels), dtype=np.int16)
        pcm = np.empty((count, channels), dtype="<i2")
        pcm[:, 0] = np.clip(
            np.rint(left * 32767.0).astype(np.int32) + noise[:, 0], -32768, 32767
        )
        pcm[:, 1] = np.clip(
            np.rint(right * 32767.0).astype(np.int32) + noise[:, 1], -32768, 32767
        )
        stream.write(pcm.tobytes())


def generate_flac(path: Path, minutes: float, sample_rate: int) -> dict:
    flac = shutil.which("flac")
    if flac is None:
        raise SystemExit("flac executable is required to generate the stress fixture")
    frames = int(round(minutes * 60 * sample_rate))
    channels = 2
    cmd = [
        flac,
        "--silent",
        "--force",
        "--force-raw-format",
        "--endian=little",
        "--sign=signed",
        "--channels=2",
        "--bps=16",
        f"--sample-rate={sample_rate}",
        "-5",
        "--verify",
        "-o",
        str(path),
        "-",
    ]
    proc = subprocess.Popen(cmd, stdin=subprocess.PIPE)
    assert proc.stdin is not None
    try:
        feed_pcm(proc.stdin, frames, channels, sample_rate)
    finally:
        proc.stdin.close()
    if proc.wait() != 0:
        raise SystemExit(f"flac fixture generation failed with status {proc.returncode}")
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    version = subprocess.run([flac, "--version"], capture_output=True, text=True, check=True)
    return {
        "path": str(path),
        "bytes": path.stat().st_size,
        "sha256": digest,
        "frames": frames,
        "sample_rate": sample_rate,
        "channels": channels,
        "bits_per_sample": 16,
        "seed": SEED,
        "flac_version": version.stdout.strip() or version.stderr.strip(),
    }


def generate_wavpack(path: Path, minutes: float, sample_rate: int) -> dict:
    wavpack = shutil.which("wavpack")
    if wavpack is None:
        raise SystemExit("wavpack executable is required to generate the stress fixture")
    frames = int(round(minutes * 60 * sample_rate))
    channels = 2
    cmd = [
        wavpack,
        "-q",
        "-y",
        f"--raw-pcm={sample_rate},16s,{channels},le",
        "-",
        "-o",
        str(path),
    ]
    proc = subprocess.Popen(cmd, stdin=subprocess.PIPE)
    assert proc.stdin is not None
    try:
        feed_pcm(proc.stdin, frames, channels, sample_rate)
    finally:
        proc.stdin.close()
    if proc.wait() != 0:
        raise SystemExit(f"wavpack fixture generation failed with status {proc.returncode}")
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    version = subprocess.run([wavpack, "--version"], capture_output=True, text=True, check=True)
    return {
        "path": str(path),
        "bytes": path.stat().st_size,
        "sha256": digest,
        "frames": frames,
        "sample_rate": sample_rate,
        "channels": channels,
        "bits_per_sample": 16,
        "seed": SEED,
        "wavpack_version": version.stdout.strip() or version.stderr.strip(),
    }


def parse_metrics(output: str) -> dict[str, int]:
    for line in output.splitlines():
        if line.startswith("P3_LONG_STRESS "):
            metrics: dict[str, int] = {}
            for token in line.split()[1:]:
                key, value = token.split("=", 1)
                metrics[key] = int(value)
            return metrics
    raise SystemExit("stress test did not print P3_LONG_STRESS metrics")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work-dir", type=Path, default=Path("/tmp/opencode/audio-test-proto-p3"))
    parser.add_argument("--minutes", type=float, default=10.0)
    parser.add_argument("--sample-rate", type=int, default=44100)
    parser.add_argument("--format", choices=("flac", "wavpack"), default="flac")
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()

    args.work_dir.mkdir(parents=True, exist_ok=True)
    minutes_label = f"{args.minutes:g}".replace(".", "p")
    if args.format == "flac":
        fixture_path = args.work_dir / f"long_{minutes_label}min_{args.sample_rate}hz_16b_stereo.flac"
        fixture = generate_flac(fixture_path, args.minutes, args.sample_rate)
        env_key = "V1VID_AUDIO_TEST_LONG_FLAC"
        test_name = "audio_test::tests::long_file_flac_stream_cancel_stress"
    else:
        fixture_path = args.work_dir / f"long_{minutes_label}min_{args.sample_rate}hz_16b_stereo.wv"
        fixture = generate_wavpack(fixture_path, args.minutes, args.sample_rate)
        env_key = "V1VID_AUDIO_TEST_LONG_WAVPACK"
        test_name = "audio_test::tests::long_file_wavpack_stream_cancel_stress"
    print(f"generated {fixture_path} ({fixture['bytes']} bytes, sha256 {fixture['sha256'][:16]}…)")

    env = os.environ.copy()
    env[env_key] = str(fixture_path)
    cmd = [
        "cargo",
        "test",
        "-p",
        "v1vid-core",
        "--lib",
        test_name,
        "--",
        "--ignored",
        "--nocapture",
    ]
    completed = subprocess.run(cmd, cwd=ROOT, env=env, capture_output=True, text=True)
    output = completed.stdout + completed.stderr
    print(output)
    if completed.returncode != 0:
        return completed.returncode
    metrics = parse_metrics(output)
    report = {
        "generator": "p3_long_stress.py",
        "format": args.format,
        "platform": platform.platform(),
        "fixture": fixture,
        "command": cmd,
        "metrics": metrics,
    }
    report_path = args.report or (args.work_dir / "p3-long-stress-report.json")
    report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(f"metrics: {json.dumps(metrics, sort_keys=True)}")
    print(f"report: {report_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
