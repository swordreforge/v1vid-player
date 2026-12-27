#!/usr/bin/env python3
"""FLAC encoder / metadata prototype bench (P2, D03/D04/D06/D07 subset).

Uses the local `flac` and `metaflac` command-line tools (1.5.0 on the
reference host) as candidate encoder/oracle. No real music is read or written.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import shutil
import subprocess
import tempfile
from pathlib import Path

import numpy as np

from filter_bench import (
    ALLOWED_COMBOS,
    design_filter,
    downsample_filtered,
    output_frame_count,
    quantize_with_dither,
    synth_signal,
)

TAG_HEADER = {
    0: "STREAMINFO",
    1: "PADDING",
    2: "APPLICATION",
    3: "SEEKTABLE",
    4: "VORBIS_COMMENT",
    5: "CUESHEET",
    6: "PICTURE",
}
SUPPORTED_BLOCKS = {"STREAMINFO", "PADDING", "SEEKTABLE", "VORBIS_COMMENT", "PICTURE"}
BLOCKED_TAG_PREFIXES = ("REPLAYGAIN_",)
SPACE_SAFETY_BYTES = 64 * 1024


def run(
    command: list[str],
    *,
    input_bytes: bytes | None = None,
    check: bool = True,
) -> subprocess.CompletedProcess:
    result = subprocess.run(
        command,
        input=input_bytes,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    if check and result.returncode != 0:
        raise RuntimeError(
            f"command failed ({result.returncode}): {' '.join(command)}\n"
            f"stdout={result.stdout.decode(errors='replace')}\n"
            f"stderr={result.stderr.decode(errors='replace')}"
        )
    return result


def tool_version(name: str) -> str:
    result = run([name, "--version"], check=False)
    return (
        result.stdout.decode(errors="replace").strip()
        or result.stderr.decode(errors="replace").strip()
    )


def quantize_int(samples: np.ndarray, bit_depth: int) -> np.ndarray:
    if samples.ndim == 1:
        samples = samples[None, :]
    scale = float(2 ** (bit_depth - 1))
    q = np.rint(samples.astype(np.float64) * scale)
    return np.clip(q, -scale, scale - 1).astype(np.int64)


def write_raw_pcm(path: Path, samples: np.ndarray, bit_depth: int) -> None:
    q = quantize_int(samples, bit_depth)
    interleaved = q.T.reshape(-1)
    if bit_depth == 16:
        payload = interleaved.astype("<i2").tobytes()
    elif bit_depth == 24:
        wide = interleaved.astype("<i4")
        payload = wide.view(np.uint8).reshape(-1, 4)[:, :3].reshape(-1).tobytes()
    else:
        raise ValueError(f"unsupported prototype bit depth {bit_depth}")
    path.write_bytes(payload)


def encode_raw(
    raw_path: Path,
    flac_path: Path,
    *,
    rate: int,
    channels: int,
    bit_depth: int,
    tags: list[str] | None = None,
    extra: list[str] | None = None,
) -> None:
    command = [
        "flac",
        "--silent",
        "--force",
        "--force-raw-format",
        "--endian=little",
        "--sign=signed",
        f"--channels={channels}",
        f"--bps={bit_depth}",
        f"--sample-rate={rate}",
        "--compression-level-5",
        "--verify",
        "--no-padding",
        "--no-seektable",
    ]
    for tag in tags or []:
        command.append(f"--tag={tag}")
    command.extend(extra or [])
    command.extend(["--output-name", str(flac_path), str(raw_path)])
    run(command)


def decode_raw(flac_path: Path, raw_path: Path, *, check: bool = True) -> subprocess.CompletedProcess:
    return run(
        [
            "flac",
            "--silent",
            "--force",
            "--decode",
            "--force-raw-format",
            "--endian=little",
            "--sign=signed",
            "--output-name",
            str(raw_path),
            str(flac_path),
        ],
        check=check,
    )


def flac_test(path: Path) -> bool:
    return run(["flac", "--silent", "--test", str(path)], check=False).returncode == 0


def sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def parse_flac_blocks(path: Path) -> dict:
    data = path.read_bytes()
    if data[:4] != b"fLaC":
        raise ValueError(f"not a native FLAC file: {path}")
    position = 4
    blocks = []
    audio_offset = None
    while True:
        if position + 4 > len(data):
            raise ValueError("truncated FLAC metadata")
        header = data[position : position + 4]
        last = bool(header[0] & 0x80)
        block_type = header[0] & 0x7F
        length = int.from_bytes(header[1:4], "big")
        position += 4
        payload = data[position : position + length]
        position += length
        blocks.append(
            {
                "type_id": block_type,
                "name": TAG_HEADER.get(block_type, f"UNKNOWN_{block_type}"),
                "length": length,
                "payload": payload,
            }
        )
        if last:
            audio_offset = position
            break
    return {
        "blocks": blocks,
        "audio_offset": audio_offset,
        "audio": data[audio_offset:],
    }


def block_summary(parsed: dict) -> list[str]:
    return [f"{block['name']}({block['length']})" for block in parsed["blocks"]]


def parse_streaminfo(parsed: dict) -> dict:
    streaminfo = next(
        block["payload"] for block in parsed["blocks"] if block["type_id"] == 0
    )
    if len(streaminfo) != 34:
        raise ValueError("invalid STREAMINFO length")
    packed = int.from_bytes(streaminfo[10:18], "big")
    return {
        "min_block_size": int.from_bytes(streaminfo[0:2], "big"),
        "max_block_size": int.from_bytes(streaminfo[2:4], "big"),
        "sample_rate": (packed >> 44) & 0xFFFFF,
        "channels": ((packed >> 41) & 0x07) + 1,
        "bits_per_sample": ((packed >> 36) & 0x1F) + 1,
        "total_samples": packed & ((1 << 36) - 1),
        "md5": streaminfo[18:34].hex(),
    }


def export_tags(path: Path) -> bytes:
    return run(
        ["metaflac", "--no-utf8-convert", "--export-tags-to=-", str(path)]
    ).stdout


def import_tags(path: Path, tag_bytes: bytes) -> None:
    run(
        [
            "metaflac",
            "--no-utf8-convert",
            "--remove-all-tags",
            "--import-tags-from=-",
            str(path),
        ],
        input_bytes=tag_bytes,
    )


def import_picture(path: Path, picture: Path) -> None:
    run(["metaflac", f"--import-picture-from={picture}", str(path)])


def export_picture(path: Path, output: Path) -> bytes:
    run(["metaflac", f"--export-picture-to={output}", str(path)])
    return output.read_bytes()


def metadata_policy(blocks: list[str], tags: bytes) -> list[str]:
    reasons = []
    for item in blocks:
        name = item.split("(", 1)[0]
        if name not in SUPPORTED_BLOCKS:
            reasons.append(f"unsupported_block:{name}")
    for line in tags.decode("utf-8", errors="replace").splitlines():
        if "=" not in line:
            continue
        field = line.split("=", 1)[0].strip().upper()
        if field.startswith(BLOCKED_TAG_PREFIXES):
            reasons.append(f"sample_dependent_tag:{field}")
    return reasons


def insert_block(flac_path: Path, output_path: Path, block_type: int, payload: bytes) -> None:
    parsed = parse_flac_blocks(flac_path)
    blocks = [(block["type_id"], block["payload"]) for block in parsed["blocks"]]
    # Insert after STREAMINFO.
    blocks.insert(1, (block_type, payload))
    header = bytearray(b"fLaC")
    for index, (kind, data) in enumerate(blocks):
        last = 0x80 if index == len(blocks) - 1 else 0
        header.append(last | (kind & 0x7F))
        header.extend(len(data).to_bytes(3, "big"))
        header.extend(data)
    header.extend(parsed["audio"])
    output_path.write_bytes(bytes(header))


def space_decision(
    original_bytes: int,
    candidate_bytes: int,
    available_bytes: int | None,
) -> dict:
    result = {
        "original_bytes": original_bytes,
        "candidate_bytes": candidate_bytes,
        "backup_extra_bytes": candidate_bytes,
        "net_saved_bytes": original_bytes - candidate_bytes,
        "required_peak_extra_bytes": candidate_bytes + SPACE_SAFETY_BYTES,
        "available_bytes": available_bytes,
        "allowed": False,
        "reason": None,
    }
    if candidate_bytes >= original_bytes:
        result["reason"] = "not_smaller"
        return result
    if available_bytes is None:
        result["reason"] = "available_space_unknown"
        return result
    if available_bytes < result["required_peak_extra_bytes"]:
        result["reason"] = "insufficient_space"
        return result
    result["allowed"] = True
    result["reason"] = "ok"
    return result


def run_encoder_bench(work_dir: Path) -> dict:
    work_dir.mkdir(parents=True, exist_ok=True)
    picture_source = Path(__file__).resolve().parents[2] / "assets/icon/v1vid-32.png"
    checks = []

    def check(name: str, passed: bool, detail: str) -> None:
        checks.append({"name": name, "passed": bool(passed), "detail": detail})

    tags = [
        "ARTIST=Artist A",
        "ARTIST=Artist B",
        "TITLE=测试曲目",
        "X-V1VID-UNKNOWN=keep me",
        "COMPOSER=多值/作曲",
        "ALBUM=Prototype Album",
    ]

    # --- Main 96->48 kHz 24-bit stereo metadata/size workflow ---
    rate, target, channels, bit_depth = 96_000, 48_000, 2, 24
    frames = rate * 2
    source_pcm = synth_signal(frames, rate, channels, seed=101, bandlimit_hz=20_000)
    source_pcm, source_clipped, _ = quantize_with_dither(source_pcm, bit_depth, seed=9)
    source_raw = work_dir / "source_96k.raw"
    write_raw_pcm(source_raw, source_pcm, bit_depth)
    source_flac = work_dir / "source_96k.flac"
    source_flac_2 = work_dir / "source_96k_repeat.flac"
    encode_raw(
        source_raw,
        source_flac,
        rate=rate,
        channels=channels,
        bit_depth=bit_depth,
        tags=tags,
    )
    encode_raw(
        source_raw,
        source_flac_2,
        rate=rate,
        channels=channels,
        bit_depth=bit_depth,
        tags=tags,
    )
    check(
        "source:deterministic_encode",
        sha256_file(source_flac) == sha256_file(source_flac_2),
        f"sha={sha256_file(source_flac)[:16]}",
    )
    run(["metaflac", "--add-seekpoint=10x", str(source_flac)])
    import_picture(source_flac, picture_source)
    parsed_source = parse_flac_blocks(source_flac)
    blocks_source = block_summary(parsed_source)
    tags_source = export_tags(source_flac)
    picture_export = work_dir / "source_picture.png"
    picture_bytes_source = export_picture(source_flac, picture_export)
    check(
        "source:tags_multi_value_unknown",
        tags_source.decode("utf-8").count("ARTIST=") == 2
        and "X-V1VID-UNKNOWN=keep me" in tags_source.decode("utf-8")
        and "TITLE=测试曲目" in tags_source.decode("utf-8"),
        f"tags={tags_source.decode('utf-8').splitlines()}",
    )
    check(
        "source:picture_and_seektable",
        picture_bytes_source == picture_source.read_bytes()
        and any("SEEKTABLE" in item for item in blocks_source),
        f"blocks={blocks_source}",
    )
    check(
        "source:policy_allows",
        metadata_policy(blocks_source, tags_source) == [],
        f"blocks={blocks_source}",
    )
    stream_source = parse_streaminfo(parsed_source)
    check(
        "source:streaminfo_matches",
        stream_source["sample_rate"] == rate
        and stream_source["channels"] == channels
        and stream_source["bits_per_sample"] == bit_depth
        and stream_source["total_samples"] == frames
        and source_clipped == 0,
        f"streaminfo={stream_source}, clipped={source_clipped}",
    )
    decoded_source = work_dir / "source_decoded.raw"
    decode_raw(source_flac, decoded_source)
    check(
        "source:lossless_decode_exact",
        decoded_source.read_bytes() == source_raw.read_bytes(),
        f"bytes={len(source_raw.read_bytes())}",
    )

    # Downsample using the candidate filter, then encode/decode/verify.
    h = design_filter(rate, target)
    downsampled = downsample_filtered(source_pcm, rate, target, h)
    expected_frames = output_frame_count(frames, rate // target)
    output_pcm, output_clipped, _ = quantize_with_dither(
        downsampled, bit_depth, seed=11
    )
    output_raw = work_dir / "target_48k.raw"
    write_raw_pcm(output_raw, output_pcm, bit_depth)
    output_flac = work_dir / "target_48k.flac"
    output_flac_2 = work_dir / "target_48k_repeat.flac"
    encode_raw(
        output_raw,
        output_flac,
        rate=target,
        channels=channels,
        bit_depth=bit_depth,
    )
    encode_raw(
        output_raw,
        output_flac_2,
        rate=target,
        channels=channels,
        bit_depth=bit_depth,
    )
    check(
        "target:deterministic_encode",
        sha256_file(output_flac) == sha256_file(output_flac_2),
        f"sha={sha256_file(output_flac)[:16]}",
    )
    decoded_output = work_dir / "target_decoded.raw"
    decode_raw(output_flac, decoded_output)
    parsed_output = parse_flac_blocks(output_flac)
    stream_output = parse_streaminfo(parsed_output)
    check(
        "target:lossless_decode_exact",
        decoded_output.read_bytes() == output_raw.read_bytes(),
        f"bytes={len(output_raw.read_bytes())}",
    )
    check(
        "target:streaminfo_and_frame_count",
        stream_output["sample_rate"] == target
        and stream_output["channels"] == channels
        and stream_output["bits_per_sample"] == bit_depth
        and stream_output["total_samples"] == expected_frames
        and output_clipped == 0,
        f"expected_frames={expected_frames}, streaminfo={stream_output}",
    )

    # Metadata roundtrip: comments (multi-value/unknown/unicode), picture, and
    # a regenerated technical SEEKTABLE block.
    run(["metaflac", "--add-seekpoint=10x", str(output_flac)])
    import_tags(output_flac, tags_source)
    import_picture(output_flac, picture_source)
    parsed_output = parse_flac_blocks(output_flac)
    blocks_output = block_summary(parsed_output)
    tags_output = export_tags(output_flac)
    picture_output = export_picture(output_flac, work_dir / "target_picture.png")
    seektable = next(
        (block for block in parsed_output["blocks"] if block["type_id"] == 3),
        None,
    )
    check(
        "metadata:tags_exact_roundtrip",
        tags_output == tags_source,
        f"source={tags_source.decode('utf-8').splitlines()} "
        f"output={tags_output.decode('utf-8').splitlines()}",
    )
    check(
        "metadata:picture_exact_roundtrip",
        picture_output == picture_bytes_source,
        f"size={len(picture_output)}",
    )
    check(
        "metadata:seektable_regenerated",
        seektable is not None
        and seektable["length"] > 0
        and seektable["length"] % 18 == 0
        and flac_test(output_flac),
        f"blocks={blocks_output}",
    )
    check(
        "metadata:policy_allows_output",
        metadata_policy(blocks_output, tags_output) == [],
        f"blocks={blocks_output}",
    )

    # ReplayGain tag policy rejection.
    replaygain_copy = work_dir / "replaygain.flac"
    shutil.copyfile(output_flac, replaygain_copy)
    run(
        [
            "metaflac",
            "--set-tag=REPLAYGAIN_TRACK_GAIN=-6.5 dB",
            "--set-tag=REPLAYGAIN_TRACK_PEAK=0.9",
            str(replaygain_copy),
        ]
    )
    replaygain_tags = export_tags(replaygain_copy)
    replaygain_reasons = metadata_policy(
        block_summary(parse_flac_blocks(replaygain_copy)), replaygain_tags
    )
    check(
        "metadata:replaygain_blocked",
        any("sample_dependent_tag:REPLAYGAIN_" in reason for reason in replaygain_reasons),
        f"reasons={replaygain_reasons}",
    )

    # Unsupported APPLICATION metadata block policy rejection.
    app_copy = work_dir / "application_block.flac"
    insert_block(output_flac, app_copy, 2, b"V1T1prototype")
    app_blocks = block_summary(parse_flac_blocks(app_copy))
    app_reasons = metadata_policy(app_blocks, tags_output)
    check(
        "metadata:application_block_blocked",
        "unsupported_block:APPLICATION" in app_reasons and flac_test(app_copy),
        f"blocks={app_blocks}, reasons={app_reasons}",
    )

    # CUESHEET block: create a small CD-style FLAC with an embedded cuesheet.
    cue_rate, cue_frames = 44_100, 44_100 // 2
    cue_pcm = synth_signal(cue_frames, cue_rate, 2, seed=77, bandlimit_hz=15_000)
    cue_raw = work_dir / "cue_source.raw"
    write_raw_pcm(cue_raw, cue_pcm, 16)
    cue_flac = work_dir / "cue_source.flac"
    encode_raw(cue_raw, cue_flac, rate=cue_rate, channels=2, bit_depth=16)
    cue_file = work_dir / "cue_source.cue"
    cue_file.write_text(
        'FILE "cue_source.flac" WAVE\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n',
        encoding="utf-8",
    )
    cue_result = run(
        ["metaflac", f"--import-cuesheet-from={cue_file}", str(cue_flac)],
        check=False,
    )
    cue_blocks = block_summary(parse_flac_blocks(cue_flac)) if cue_result.returncode == 0 else []
    cue_tags = export_tags(cue_flac) if cue_result.returncode == 0 else b""
    cue_reasons = metadata_policy(cue_blocks, cue_tags) if cue_result.returncode == 0 else []
    check(
        "metadata:cuesheet_block_blocked",
        cue_result.returncode == 0
        and "unsupported_block:CUESHEET" in cue_reasons
        and flac_test(cue_flac),
        f"import_rc={cue_result.returncode}, blocks={cue_blocks}, reasons={cue_reasons}",
    )

    # Corrupted/truncated files must be rejected by the verifier/decoder.
    corrupted = work_dir / "target_corrupt.flac"
    data = bytearray(output_flac.read_bytes())
    if len(data) > 64:
        data[len(data) - 16] ^= 0xFF
    corrupted.write_bytes(bytes(data))
    check(
        "verification:corrupted_byte_rejected",
        not flac_test(corrupted),
        f"path={corrupted.name}",
    )
    truncated = work_dir / "target_truncated.flac"
    truncated.write_bytes(output_flac.read_bytes()[:-100])
    check(
        "verification:truncated_rejected",
        not flac_test(truncated),
        f"path={truncated.name}",
    )
    tampered_rate = work_dir / "target_tampered_rate.flac"
    tampered_data = bytearray(output_flac.read_bytes())
    # STREAMINFO is always the first metadata block: "fLaC" + 4-byte header,
    # then its 34-byte payload; the packed sample-rate field starts at +10.
    packed_offset = 4 + 4 + 10
    packed = int.from_bytes(tampered_data[packed_offset : packed_offset + 8], "big")
    new_packed = (packed & ((1 << 44) - 1)) | (96_000 << 44)
    tampered_data[packed_offset : packed_offset + 8] = new_packed.to_bytes(8, "big")
    tampered_rate.write_bytes(bytes(tampered_data))
    check(
        "verification:header_rate_tamper_rejected",
        not flac_test(tampered_rate),
        f"path={tampered_rate.name}",
    )

    # Size accounting and space-decision policy.
    original_size = source_flac.stat().st_size
    candidate_size = output_flac.stat().st_size
    free_bytes = shutil.disk_usage(work_dir).free
    actual_space = space_decision(original_size, candidate_size, free_bytes)
    check(
        "size:actual_downsample_smaller",
        candidate_size < original_size and actual_space["allowed"],
        f"source={original_size}, target={candidate_size}, saved={original_size - candidate_size}",
    )
    check(
        "size:equal_or_larger_rejected",
        not space_decision(1_000, 1_000, 10_000)["allowed"]
        and space_decision(1_000, 1_000, 10_000)["reason"] == "not_smaller"
        and not space_decision(1_000, 1_200, 10_000)["allowed"],
        "synthetic D=S and D>S cases",
    )
    check(
        "size:space_unknown_or_low_rejected",
        not space_decision(1_000_000, 600_000, None)["allowed"]
        and space_decision(1_000_000, 600_000, None)["reason"]
        == "available_space_unknown"
        and not space_decision(
            1_000_000, 600_000, 600_000 + SPACE_SAFETY_BYTES - 1
        )["allowed"]
        and space_decision(
            1_000_000, 600_000, 600_000 + SPACE_SAFETY_BYTES
        )["allowed"],
        "synthetic unknown/exact-boundary space cases",
    )

    # --- All allowed combinations: encode/decode/frame-count smoke test ---
    combination_results = {}
    for combo_input, combo_target in ALLOWED_COMBOS:
        combo_frames = max(4096, combo_input // 4)
        signal = synth_signal(combo_frames, combo_input, 1, seed=301, bandlimit_hz=15_000)
        signal, clipped_in, _ = quantize_with_dither(signal, 24, seed=13)
        combo_h = design_filter(combo_input, combo_target)
        out_pcm = downsample_filtered(signal, combo_input, combo_target, combo_h)
        out_pcm, clipped_out, _ = quantize_with_dither(out_pcm, 24, seed=17)
        in_raw = work_dir / f"combo_{combo_input}_in.raw"
        out_raw = work_dir / f"combo_{combo_target}_out.raw"
        in_flac = work_dir / f"combo_{combo_input}_{combo_target}_in.flac"
        out_flac = work_dir / f"combo_{combo_input}_{combo_target}_out.flac"
        write_raw_pcm(in_raw, signal, 24)
        write_raw_pcm(out_raw, out_pcm, 24)
        encode_raw(in_raw, in_flac, rate=combo_input, channels=1, bit_depth=24)
        encode_raw(out_raw, out_flac, rate=combo_target, channels=1, bit_depth=24)
        decoded = work_dir / f"combo_{combo_input}_{combo_target}_decoded.raw"
        decode_raw(out_flac, decoded)
        stream = parse_streaminfo(parse_flac_blocks(out_flac))
        expected = output_frame_count(combo_frames, combo_input // combo_target)
        passed = (
            decoded.read_bytes() == out_raw.read_bytes()
            and stream["sample_rate"] == combo_target
            and stream["total_samples"] == expected
            and clipped_in == 0
            and clipped_out == 0
            and flac_test(out_flac)
        )
        combination_results[f"{combo_input}->{combo_target}"] = {
            "passed": passed,
            "frames_in": combo_frames,
            "frames_out": expected,
            "source_flac_bytes": in_flac.stat().st_size,
            "output_flac_bytes": out_flac.stat().st_size,
        }
        check(
            f"combo:{combo_input}->{combo_target}:encode_decode_exact",
            passed,
            f"frames_out={expected}, stream={stream}",
        )

    # --- A smaller 16-bit path for bit-depth coverage ---
    pcm16 = synth_signal(48_000, 96_000, 2, seed=211, bandlimit_hz=18_000)
    pcm16, clip16_in, _ = quantize_with_dither(pcm16, 16, seed=21)
    pcm16_down = downsample_filtered(pcm16, 96_000, 48_000, h)
    pcm16_down, clip16_out, _ = quantize_with_dither(pcm16_down, 16, seed=23)
    raw16 = work_dir / "target_48k_16bit.raw"
    flac16 = work_dir / "target_48k_16bit.flac"
    write_raw_pcm(raw16, pcm16_down, 16)
    encode_raw(raw16, flac16, rate=48_000, channels=2, bit_depth=16)
    decoded16 = work_dir / "target_48k_16bit_decoded.raw"
    decode_raw(flac16, decoded16)
    stream16 = parse_streaminfo(parse_flac_blocks(flac16))
    check(
        "16bit:encode_decode_exact",
        decoded16.read_bytes() == raw16.read_bytes()
        and stream16["bits_per_sample"] == 16
        and stream16["sample_rate"] == 48_000
        and clip16_in == 0
        and clip16_out == 0
        and flac_test(flac16),
        f"stream={stream16}",
    )

    results = {
        "tools": {"flac": tool_version("flac"), "metaflac": tool_version("metaflac")},
        "checks": checks,
        "main": {
            "source_flac_bytes": original_size,
            "target_flac_bytes": candidate_size,
            "net_saved_bytes": original_size - candidate_size,
            "source_blocks": blocks_source,
            "target_blocks": blocks_output,
            "stream_source": stream_source,
            "stream_target": stream_output,
            "space_decision": actual_space,
        },
        "combos": combination_results,
    }
    failed = [item for item in checks if not item["passed"]]
    results["summary"] = {
        "checks": len(checks),
        "passed": len(checks) - len(failed),
        "failed": len(failed),
    }
    return results


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work-dir", type=Path)
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()
    work_dir = args.work_dir or Path(tempfile.mkdtemp(prefix="v1vid-p2-bench-"))
    work_dir.mkdir(parents=True, exist_ok=True)
    results = run_encoder_bench(work_dir.resolve())
    if args.report:
        args.report.parent.mkdir(parents=True, exist_ok=True)
        args.report.write_text(json.dumps(results, indent=2, sort_keys=True) + "\n")
    print(f"flac={results['tools']['flac']}")
    print(
        f"main size: source={results['main']['source_flac_bytes']} "
        f"target={results['main']['target_flac_bytes']} "
        f"saved={results['main']['net_saved_bytes']}"
    )
    print(
        f"checks: {results['summary']['passed']}/{results['summary']['checks']} passed"
    )
    if results["summary"]["failed"]:
        for check in results["checks"]:
            if not check["passed"]:
                print(f"FAIL {check['name']}: {check['detail']}")
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
