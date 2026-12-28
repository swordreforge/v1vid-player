#!/usr/bin/env python3
"""Long-file streaming memory/throughput bench (P2).

Streams a real WavPack file through `wvunpack -r -o -` (read-only) into a
chunked zero-phase FIR decimator. Never stores the full PCM or output on disk;
records bounded parent/child RSS, frame counts, cancellation-safe chunk sizes,
and a deterministic output hash for each allowed target rate.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import resource
import subprocess
import time
from pathlib import Path

import numpy as np

from filter_bench import (
    ALLOWED_COMBOS,
    design_filter,
    downsample_filtered,
    output_frame_count,
    synth_signal,
)


def read_exact(stream, size: int) -> bytes:
    chunks = []
    remaining = size
    while remaining > 0:
        data = stream.read(remaining)
        if not data:
            break
        chunks.append(data)
        remaining -= len(data)
    return b"".join(chunks)


def read_status_kb(pid: int | str, field: str) -> int | None:
    try:
        for line in Path(f"/proc/{pid}/status").read_text().splitlines():
            if line.startswith(field + ":"):
                return int(line.split()[1])
    except OSError:
        return None
    return None


def wavpack_metadata(path: Path) -> dict:
    result = subprocess.run(
        ["wvunpack", "-f", str(path)],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=True,
    )
    text = result.stdout.decode("utf-8", errors="replace").strip()
    fields = text.split(";")
    if len(fields) < 6:
        raise ValueError(f"unexpected wvunpack -f output: {text!r}")
    return {
        "sample_rate": int(fields[0]),
        "bits_per_sample": int(fields[1]),
        "sample_type": fields[2],
        "channels": int(fields[3]),
        "total_frames": int(fields[5]),
        "raw_field": text,
    }


def parse_raw_pcm(data: bytes, channels: int, bit_depth: int) -> np.ndarray:
    if bit_depth == 24:
        triples = np.frombuffer(data, dtype=np.uint8).reshape(-1, 3)
        ints = (
            triples[:, 0].astype(np.int32)
            | (triples[:, 1].astype(np.int32) << 8)
            | (triples[:, 2].astype(np.int32) << 16)
        )
        ints = (ints ^ 0x800000) - 0x800000
        samples = ints.astype(np.float64) / float(2**23)
    elif bit_depth == 16:
        ints = np.frombuffer(data, dtype="<i2").astype(np.int32)
        samples = ints.astype(np.float64) / float(2**15)
    else:
        raise ValueError(f"unsupported bit depth {bit_depth}")
    return samples.reshape(-1, channels).T


class StreamingFIR:
    """Chunked equivalent of filter_bench's symmetric-padded zero-phase FIR."""

    def __init__(
        self,
        input_rate: int,
        target_rate: int,
        h: np.ndarray,
        chunk_frames: int,
        expected_total_frames: int,
    ) -> None:
        self.input_rate = input_rate
        self.target_rate = target_rate
        self.h = h
        self.half = len(h) // 2
        self.factor = input_rate // target_rate
        assert chunk_frames % self.factor == 0
        assert chunk_frames > self.half
        self.chunk_frames = chunk_frames
        self.expected_total_frames = expected_total_frames
        self.expected_output_frames = output_frame_count(
            expected_total_frames, self.factor
        )
        self.buffer: np.ndarray | None = None
        self.prev_tail: np.ndarray | None = None
        self.processed_frames = 0
        self.emitted_frames = 0
        self._kernel_fft: dict[int, np.ndarray] = {}

    def _kernel_spectrum(self, nfft: int) -> np.ndarray:
        spectrum = self._kernel_fft.get(nfft)
        if spectrum is None:
            spectrum = np.fft.rfft(self.h, nfft)
            self._kernel_fft[nfft] = spectrum
        return spectrum

    def _left_pad(self, samples: np.ndarray) -> np.ndarray:
        return np.pad(
            samples, ((0, 0), (self.half, 0)), mode="symmetric"
        )[:, : self.half]

    def _right_pad(self, tail: np.ndarray) -> np.ndarray:
        return np.pad(
            tail, ((0, 0), (0, self.half)), mode="symmetric"
        )[:, -self.half :]

    def _filter_block(
        self, left: np.ndarray, current: np.ndarray, right: np.ndarray
    ) -> np.ndarray:
        block = np.concatenate([left, current, right], axis=1)
        length = block.shape[1]
        total = length + len(self.h) - 1
        nfft = 1 << (total - 1).bit_length()
        kernel_fft = self._kernel_spectrum(nfft)
        output = np.empty((current.shape[0], current.shape[1]), dtype=np.float64)
        for channel in range(current.shape[0]):
            spectrum = np.fft.rfft(block[channel], nfft) * kernel_fft
            full = np.fft.irfft(spectrum, nfft)[:total]
            output[channel] = full[
                2 * self.half : 2 * self.half + current.shape[1]
            ]
        return output

    def _emit(self, filtered: np.ndarray, global_start: int) -> np.ndarray:
        offset = (-global_start) % self.factor
        selected = filtered[:, offset :: self.factor]
        remaining = self.expected_output_frames - self.emitted_frames
        if selected.shape[1] > remaining:
            selected = selected[:, :remaining]
        self.emitted_frames += selected.shape[1]
        return selected

    def feed(self, samples: np.ndarray) -> list[np.ndarray]:
        if samples.shape[1] == 0:
            return []
        self.buffer = (
            samples.copy()
            if self.buffer is None
            else np.concatenate([self.buffer, samples], axis=1)
        )
        outputs = []
        while self.buffer.shape[1] >= self.chunk_frames + self.half:
            current = self.buffer[:, : self.chunk_frames]
            right = self.buffer[
                :, self.chunk_frames : self.chunk_frames + self.half
            ]
            if self.processed_frames == 0:
                left = self._left_pad(current)
            else:
                assert self.prev_tail is not None
                left = self.prev_tail
            filtered = self._filter_block(left, current, right)
            output = self._emit(filtered, self.processed_frames)
            if output.shape[1]:
                outputs.append(output)
            self.prev_tail = current[:, -self.half :].copy()
            self.processed_frames += self.chunk_frames
            self.buffer = self.buffer[:, self.chunk_frames :].copy()
        return outputs

    def finish(self) -> list[np.ndarray]:
        outputs = []
        if self.buffer is not None and self.buffer.shape[1] > 0:
            current = self.buffer
            if self.processed_frames == 0:
                left = self._left_pad(current)
            else:
                assert self.prev_tail is not None
                left = self.prev_tail
            tail_source = (
                current
                if self.processed_frames == 0
                else np.concatenate([self.prev_tail, current], axis=1)
            )
            tail = tail_source[:, -min(self.half, tail_source.shape[1]) :]
            if tail.shape[1] < self.half:
                tail = np.pad(
                    tail,
                    ((0, 0), (self.half - tail.shape[1], 0)),
                    mode="symmetric",
                )
            right = self._right_pad(tail)
            filtered = self._filter_block(left, current, right)
            output = self._emit(filtered, self.processed_frames)
            if output.shape[1]:
                outputs.append(output)
            self.processed_frames += current.shape[1]
            self.buffer = None
        if self.processed_frames != self.expected_total_frames:
            raise ValueError(
                f"processed {self.processed_frames} frames, expected "
                f"{self.expected_total_frames}"
            )
        if self.emitted_frames != self.expected_output_frames:
            raise ValueError(
                f"emitted {self.emitted_frames} output frames, expected "
                f"{self.expected_output_frames}"
            )
        return outputs


def streaming_arrays(
    samples: np.ndarray,
    input_rate: int,
    target_rate: int,
    chunk_frames: int,
) -> np.ndarray:
    h = design_filter(input_rate, target_rate)
    stream = StreamingFIR(
        input_rate,
        target_rate,
        h,
        chunk_frames,
        samples.shape[1],
    )
    pieces = []
    for start in range(0, samples.shape[1], chunk_frames):
        pieces.extend(stream.feed(samples[:, start : start + chunk_frames]))
    pieces.extend(stream.finish())
    return np.concatenate(pieces, axis=1) if pieces else np.zeros((samples.shape[0], 0))


def self_check_streaming() -> dict:
    rate, target = 96_000, 48_000
    frames = 9_503
    samples = synth_signal(frames, rate, 2, seed=55, bandlimit_hz=20_000)
    streaming = streaming_arrays(samples, rate, target, 2_048)
    offline = downsample_filtered(samples, rate, target)
    error = (
        float(np.max(np.abs(streaming - offline)))
        if streaming.shape == offline.shape
        else float("inf")
    )
    return {
        "shape": list(streaming.shape),
        "expected_shape": list(offline.shape),
        "max_abs_error": error,
        "passed": streaming.shape == offline.shape and error < 1e-9,
    }


def hash_quantized_chunk(
    hasher: "hashlib._Hash",
    block: np.ndarray,
    bit_depth: int,
) -> tuple[int, int]:
    scale = float(2 ** (bit_depth - 1))
    scaled = block * scale
    rounded = np.floor(scaled + 0.5)
    clipped = int(np.count_nonzero((rounded < -scale) | (rounded > scale - 1)))
    rounded = np.clip(rounded, -scale, scale - 1).astype(np.int64)
    interleaved = rounded.T.reshape(-1)
    if bit_depth == 24:
        wide = interleaved.astype("<i4")
        payload = wide.view(np.uint8).reshape(-1, 4)[:, :3].reshape(-1).tobytes()
    elif bit_depth == 16:
        payload = interleaved.astype("<i2").tobytes()
    else:
        raise ValueError(f"unsupported bit depth {bit_depth}")
    hasher.update(payload)
    return clipped, len(payload)


def run_target(
    wavpack: Path,
    metadata: dict,
    input_rate: int,
    target_rate: int,
    chunk_seconds: float,
    limit_frames: int | None = None,
) -> dict:
    h = design_filter(input_rate, target_rate)
    half = len(h) // 2
    factor = input_rate // target_rate
    chunk_frames = max(2 * half, int(round(chunk_seconds * input_rate)))
    chunk_frames = (chunk_frames // factor) * factor
    row_bytes = metadata["channels"] * metadata["bits_per_sample"] // 8
    chunk_bytes = chunk_frames * row_bytes
    expected_total = metadata["total_frames"]
    expected_output = output_frame_count(expected_total, factor)

    parent_rss_samples = []
    child_rss_max_kb = 0
    hasher = hashlib.sha256()
    stream = StreamingFIR(input_rate, target_rate, h, chunk_frames, expected_total)
    total_bytes = 0
    clipped_total = 0
    output_bytes = 0
    frames_read = 0
    started = time.monotonic()
    command = ["wvunpack", "-r", "-q"]
    if limit_frames is not None:
        command.append(f"--until={limit_frames}")
    command.extend(["-o", "-", str(wavpack)])
    process = subprocess.Popen(
        command,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    next_sample_at = 0.0
    sample_points = [0.0, 0.25, 0.5, 0.75, 0.99]
    sample_index = 0
    try:
        while True:
            data = read_exact(process.stdout, chunk_bytes)
            if not data:
                break
            total_bytes += len(data)
            if len(data) % row_bytes:
                raise ValueError(f"unaligned raw PCM chunk: {len(data)} bytes")
            frames = len(data) // row_bytes
            frames_read += frames
            chunk = parse_raw_pcm(
                data, metadata["channels"], metadata["bits_per_sample"]
            )
            for output in stream.feed(chunk):
                clipped, written = hash_quantized_chunk(hasher, output, metadata["bits_per_sample"])
                clipped_total += clipped
                output_bytes += written

            progress = frames_read / expected_total
            while sample_index < len(sample_points) and progress >= sample_points[sample_index]:
                rss = read_status_kb("self", "VmRSS")
                parent_rss_samples.append(
                    {"fraction": sample_points[sample_index], "vm_rss_kb": rss}
                )
                sample_index += 1
            child_rss = read_status_kb(process.pid, "VmHWM")
            if child_rss is None:
                child_rss = read_status_kb(process.pid, "VmRSS")
            if child_rss is not None:
                child_rss_max_kb = max(child_rss_max_kb, child_rss)

        for output in stream.finish():
            clipped, written = hash_quantized_chunk(hasher, output, metadata["bits_per_sample"])
            clipped_total += clipped
            output_bytes += written
        stderr = process.stderr.read()
        returncode = process.wait()
        elapsed = time.monotonic() - started
        if returncode != 0:
            raise RuntimeError(
                f"wvunpack failed ({returncode}): {stderr.decode(errors='replace')}"
            )
    except BaseException:
        process.kill()
        process.wait()
        raise

    parent_rss_samples.append(
        {
            "fraction": 1.0,
            "vm_rss_kb": read_status_kb("self", "VmRSS"),
            "vm_hwm_kb": read_status_kb("self", "VmHWM"),
        }
    )
    if child_rss_max_kb == 0:
        child_usage = resource.getrusage(resource.RUSAGE_CHILDREN)
        child_rss_max_kb = int(child_usage.ru_maxrss)
    self_usage = resource.getrusage(resource.RUSAGE_SELF)
    parent_peak_kb = max(
        int(self_usage.ru_maxrss),
        int(read_status_kb("self", "VmHWM") or 0),
    )
    return {
        "input_rate": input_rate,
        "target_rate": target_rate,
        "factor": factor,
        "taps": len(h),
        "chunk_seconds": chunk_frames / input_rate,
        "chunk_frames": chunk_frames,
        "frames_read": frames_read,
        "expected_frames": expected_total,
        "output_frames": stream.emitted_frames,
        "expected_output_frames": expected_output,
        "input_raw_bytes": total_bytes,
        "output_pcm_bytes": output_bytes,
        "output_sha256": hasher.hexdigest(),
        "clipped_samples": clipped_total,
        "elapsed_seconds": round(elapsed, 3),
        "realtime_factor": round(elapsed / (expected_total / input_rate), 4),
        "parent_peak_rss_mib": round(parent_peak_kb / 1024.0, 2),
        "parent_peak_rss_kb": parent_peak_kb,
        "child_peak_rss_mib": round(child_rss_max_kb / 1024.0, 2),
        "child_peak_rss_kb": child_rss_max_kb,
        "parent_rss_samples": parent_rss_samples,
        "stderr_bytes": len(stderr),
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--wavpack", required=True, type=Path)
    parser.add_argument("--target-rate", action="append", type=int, default=[])
    parser.add_argument("--chunk-seconds", type=float, default=2.0)
    parser.add_argument("--cue", type=Path)
    parser.add_argument("--report", type=Path)
    parser.add_argument("--max-parent-rss-mib", type=float, default=300.0)
    parser.add_argument("--max-child-rss-mib", type=float, default=512.0)
    parser.add_argument("--limit-seconds", type=float)
    args = parser.parse_args()

    wavpack = args.wavpack.resolve()
    if not wavpack.is_file():
        raise SystemExit(f"WavPack file not found: {wavpack}")
    before = wavpack.stat()
    metadata = wavpack_metadata(wavpack)
    input_rate = metadata["sample_rate"]
    targets = args.target_rate or [
        target for source, target in ALLOWED_COMBOS if source == input_rate
    ]
    if not targets:
        raise SystemExit(f"no allowed target rates configured for input rate {input_rate}")
    limit_frames = None
    if args.limit_seconds is not None:
        limit_frames = min(
            metadata["total_frames"], int(round(input_rate * args.limit_seconds))
        )
        metadata = dict(metadata)
        metadata["total_frames"] = limit_frames
    cue_info = None
    if args.cue:
        text = args.cue.read_text(errors="replace")
        cue_info = {
            "path": str(args.cue.resolve()),
            "track_count": text.count("TRACK "),
            "bytes": args.cue.stat().st_size,
        }

    self_check = self_check_streaming()
    target_results = {}
    checks = []

    def check(name: str, passed: bool, detail: str) -> None:
        checks.append({"name": name, "passed": bool(passed), "detail": detail})

    check(
        "self_check:streaming_matches_offline",
        bool(self_check["passed"]),
        f"shape={self_check['shape']} error={self_check['max_abs_error']}",
    )
    for target in targets:
        result = run_target(
            wavpack,
            metadata,
            input_rate,
            target,
            args.chunk_seconds,
            limit_frames,
        )
        key = f"{input_rate}->{target}"
        target_results[key] = result
        check(
            f"{key}:frames",
            result["frames_read"] == metadata["total_frames"]
            and result["output_frames"] == result["expected_output_frames"],
            f"read={result['frames_read']} out={result['output_frames']} "
            f"expected={result['expected_output_frames']}",
        )
        check(
            f"{key}:parent_memory_bounded",
            result["parent_peak_rss_mib"] <= args.max_parent_rss_mib,
            f"peak={result['parent_peak_rss_mib']} MiB limit={args.max_parent_rss_mib} MiB",
        )
        check(
            f"{key}:child_memory_bounded",
            result["child_peak_rss_mib"] <= args.max_child_rss_mib,
            f"peak={result['child_peak_rss_mib']} MiB limit={args.max_child_rss_mib} MiB",
        )

    after = wavpack.stat()
    unchanged = (
        before.st_size == after.st_size and before.st_mtime_ns == after.st_mtime_ns
    )
    check("input:read_only_unchanged", unchanged, f"size={after.st_size} mtime={after.st_mtime_ns}")

    report = {
        "wavpack": {
            "path": str(wavpack),
            "size_bytes": before.st_size,
            "mtime_ns": before.st_mtime_ns,
            "metadata": metadata,
            "cue": cue_info,
        },
        "tools": {
            "wvunpack": subprocess.run(
                ["wvunpack", "--version"], capture_output=True, text=True, check=True
            ).stdout.strip(),
            "python": os.sys.version.split()[0],
            "numpy": np.__version__,
        },
        "self_check": self_check,
        "targets": target_results,
        "checks": checks,
    }
    failed = [check for check in checks if not check["passed"]]
    report["summary"] = {
        "checks": len(checks),
        "passed": len(checks) - len(failed),
        "failed": len(failed),
    }
    if args.report:
        args.report.parent.mkdir(parents=True, exist_ok=True)
        args.report.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")

    print(
        f"wavpack={wavpack.name} rate={input_rate} bits={metadata['bits_per_sample']} "
        f"channels={metadata['channels']} frames={metadata['total_frames']} "
        f"duration_s={metadata['total_frames'] / input_rate:.2f} size={before.st_size}"
    )
    for key, result in target_results.items():
        print(
            f"{key}: out_frames={result['output_frames']} "
            f"elapsed={result['elapsed_seconds']}s "
            f"rtf={result['realtime_factor']} "
            f"parent_peak={result['parent_peak_rss_mib']}MiB "
            f"child_peak={result['child_peak_rss_mib']}MiB "
            f"clipped={result['clipped_samples']} sha={result['output_sha256'][:16]}"
        )
    print(f"checks: {report['summary']['passed']}/{report['summary']['checks']} passed")
    if failed:
        for item in failed:
            print(f"FAIL {item['name']}: {item['detail']}")
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
