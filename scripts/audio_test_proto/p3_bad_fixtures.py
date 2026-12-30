#!/usr/bin/env python3
"""Deterministic malformed container fixtures for the P3 strict harness.

The script derives bad FLAC/ALAC/WAV/RF64/Wave64/AIFF/WavPack/APE/TTA/SHN/lossy
(including lossy CAF) and DSD (DSF/DSDIFF/DST) cases from repository fixtures
and synthetic audio without reading any user music. It writes a manifest with SHA-256 hashes and can copy
a curated subset into the tracked libFuzzer corpus.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import struct
import sys
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(Path(__file__).resolve().parent))
import shn_fixtures as shnf  # noqa: E402
FLAC_16 = ROOT / "crates/v1vid-core/tests/fixtures/tag_test.flac"
FLAC_24 = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/stereo_96k_24b.flac"
WAVPACK_16 = ROOT / "fuzz/corpus/wavpack/tone.wv"
WAVPACK_24 = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/stereo_96k_24b.wv"
APE_16 = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/stereo_48k_16b.ape"
APE_24 = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/stereo_96k_24b.ape"
ALAC_16 = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/alac_44k_16b_mono.m4a"
ALAC_24 = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/alac_96k_24b_stereo.m4a"
MULTI_WAV = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/wav_51_48k_24b.wav"
MULTI_FLAC = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/flac_51_48k_24b.flac"
MULTI_ALAC = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/alac_51_48k_24b.m4a"
MULTI_AIFF = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/aiff_51_48k_24b.aiff"
MULTI_WAVPACK = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/wavpack_51_48k_24b.wv"
CAF_LPCM = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/caf_lpcm_51_48k_24b.caf"
CAF_ALAC = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/caf_alac_96k_24b_stereo.caf"
SHN_STEREO = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/shn_44k_16b_stereo.shn"
SHN_QLPC = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/shn_48k_16b_mono_qlpc.shn"
SHN_U8 = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/shn_22k_8b_mono.shn"
SHN_AIFF = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/shn_44k_16b_aiff_mono.shn"
TTA_16 = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/tta_22k_16b_stereo.tta"
TTA_24 = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/tta_48k_24b_mono.tta"
TTA_51 = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/tta_51_48k_16b.tta"
CAF_AAC = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/caf_aac_48k_stereo.caf"
CAF_MP3 = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/caf_mp3_48k_stereo.caf"
CAF_OPUS = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/caf_opus_48k_stereo.caf"
CAF_OPUS_51 = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/caf_opus_51_48k.caf"
DSD_WV_TONE = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/dsd64_tone.wv"
DSD_WV_STORED = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/dsd64_stored.wv"
DSD_WV_512 = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/dsd512_stereo.wv"
DSD_WV_MC4 = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/dsd64_mc4.wv"
DSD_WV_51 = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/dsd64_51.wv"
FLAC_32 = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/pcm32_48k_2ch.flac"
WV_32 = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/pcm32_48k_2ch.wv"
WV_F32 = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/float32_48k_2ch.wv"
WV_F32_NAN = ROOT / "crates/v1vid-core/tests/fixtures/audio_test/float32_nan_48k_2ch.wv"
LOSSY_MP3 = ROOT / "fuzz/corpus/pipeline/tone.mp3"
LOSSY_AAC = ROOT / "fuzz/corpus/pipeline/tone.m4a"
LOSSY_OPUS = ROOT / "fuzz/corpus/pipeline/tone.opus"
FATE_DST = ROOT / "fuzz/corpus/dff/fate-dst"
PCM_GUID = bytes(
    [0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71]
)
W64_RIFF_GUID = bytes(
    [0x72, 0x69, 0x66, 0x66, 0x2E, 0x91, 0xCF, 0x11, 0xA5, 0xD6, 0x28, 0xDB, 0x04, 0xC1, 0x00, 0x00]
)
W64_WAVE_GUID = bytes(
    [0x77, 0x61, 0x76, 0x65, 0xF3, 0xAC, 0xD3, 0x11, 0x8C, 0xD1, 0x00, 0xC0, 0x4F, 0x8E, 0xDB, 0x8A]
)
W64_FMT_GUID = bytes(
    [0x66, 0x6D, 0x74, 0x20, 0xF3, 0xAC, 0xD3, 0x11, 0x8C, 0xD1, 0x00, 0xC0, 0x4F, 0x8E, 0xDB, 0x8A]
)
W64_DATA_GUID = bytes(
    [0x64, 0x61, 0x74, 0x61, 0xF3, 0xAC, 0xD3, 0x11, 0x8C, 0xD1, 0x00, 0xC0, 0x4F, 0x8E, 0xDB, 0x8A]
)


def wave64_file(chunks: list[tuple[bytes, bytes]]) -> bytes:
    out = bytearray(W64_RIFF_GUID) + b"\0" * 8 + W64_WAVE_GUID
    for guid, payload in chunks:
        assert len(guid) == 16
        out += guid
        out += struct.pack("<Q", 24 + len(payload))
        out += payload
        while len(out) % 8:
            out.append(0)
    struct.pack_into("<Q", out, 16, len(out))
    return bytes(out)


def flac_audio_offset(data: bytes) -> int:
    assert data[:4] == b"fLaC"
    position = 4
    while True:
        header = data[position : position + 4]
        last = bool(header[0] & 0x80)
        length = int.from_bytes(header[1:4], "big")
        position += 4 + length
        if last:
            return position


def mutate_streaminfo(data: bytes, mutate) -> bytes:
    mutated = bytearray(data)
    word = int.from_bytes(mutated[18:22], "big")
    mutated[18:22] = mutate(word).to_bytes(4, "big")
    return bytes(mutated)


def flac_crc8(payload: bytes) -> int:
    crc = 0
    for byte in payload:
        crc ^= byte
        for _ in range(8):
            crc = ((crc << 1) ^ 0x07) & 0xFF if crc & 0x80 else (crc << 1) & 0xFF
    return crc


def second_flac_frame_offset(data: bytes) -> int:
    start = flac_audio_offset(data)
    first = next(
        index
        for index in range(start, len(data) - 1)
        if data[index] == 0xFF and data[index + 1] & 0xFC == 0xF8
    )
    assert first == start
    return next(
        index
        for index in range(first + 2, len(data) - 1)
        if data[index] == 0xFF and data[index + 1] & 0xFC == 0xF8
    )


def mutate_frame_header(data: bytes, mutate) -> bytes:
    mutated = bytearray(data)
    frame = second_flac_frame_offset(mutated)
    mutate(mutated, frame)
    mutated[frame + 5] = flac_crc8(bytes(mutated[frame : frame + 5]))
    return bytes(mutated)


def wavpack_headers(data: bytes) -> list[int]:
    offsets: list[int] = []
    position = 0
    while position + 32 <= len(data) and data[position : position + 4] == b"wvpk":
        offsets.append(position)
        ck_size = struct.unpack_from("<I", data, position + 4)[0]
        position += 8 + ck_size
    return offsets


def old_silent_ape(version: int = 3930) -> bytes:
    """Minimal old-era stereo 16-bit APE with one all-silent frame."""
    pcm = bytes(4 * 2 * 2)
    crc31 = (zlib.crc32(pcm) & 0xFFFFFFFF) >> 1
    header = b"MAC " + struct.pack(
        "<HHHHIIIII",
        version,
        1000,
        0x20,
        2,
        44100,
        0,
        0,
        1,
        4,
    )
    assert len(header) == 32
    return (
        header
        + struct.pack("<I", 36)
        + struct.pack("<I", 0x80000000 | crc31)
        + struct.pack("<I", 3)
    )


def mutate_wavpack_all_flags(data: bytes, mutate) -> bytes:
    mutated = bytearray(data)
    for offset in wavpack_headers(mutated):
        flags = struct.unpack_from("<I", mutated, offset + 24)[0]
        struct.pack_into("<I", mutated, offset + 24, mutate(flags) & 0xFFFFFFFF)
    return bytes(mutated)


def wavpack_first_subblock(data: bytes, target: int) -> tuple[int, int]:
    """Return ``(id_offset, payload_offset)`` for the first metadata block."""
    block_end = 8 + struct.unpack_from("<I", data, 4)[0]
    offset = 32
    while offset + 2 <= block_end:
        id_start = offset
        id_byte = data[offset]
        offset += 1
        if id_byte & 0x80:
            words = data[offset] | (data[offset + 1] << 8) | (data[offset + 2] << 16)
            offset += 3
        else:
            words = data[offset]
            offset += 1
        payload = offset
        if id_byte & 0x1F == target and not id_byte & 0x20:
            return id_start, payload
        offset += words * 2
    raise ValueError(f"WavPack sub-block 0x{target:02x} not found")


def caf_chunk(ident: bytes, payload: bytes) -> bytes:
    return ident + struct.pack(">q", len(payload)) + payload


def caf_desc(rate: int, fmt: bytes, flags: int, bpp: int, fpp: int, channels: int, bits: int) -> bytes:
    return (
        struct.pack(">d", float(rate))
        + fmt
        + struct.pack(">IIIII", flags, bpp, fpp, channels, bits)
    )


def caf_small_pcm16() -> bytes:
    frames = 16
    data = bytearray()
    for frame in range(frames):
        data += struct.pack("<hh", (frame % 7) * 1000, -(frame % 5) * 1200)
    out = b"caff\x00\x01\x00\x00"
    out += caf_chunk(b"desc", caf_desc(48000, b"lpcm", 2, 4, 1, 2, 16))
    out += caf_chunk(b"data", b"\x00\x00\x00\x00" + bytes(data))
    return out


def find_caf_chunk(data: bytes, target: bytes) -> tuple[int, int, int]:
    position = 8
    while position + 12 <= len(data):
        ident = data[position : position + 4]
        size = struct.unpack_from(">q", data, position + 4)[0]
        if ident == target:
            return position, position + 12, size
        if size < 0:
            break
        position += 12 + size
    raise ValueError(f"CAF chunk {target!r} not found")


def alac_cookie_offset(data: bytes) -> int:
    position = 0
    while True:
        index = data.find(b"alac\0\0\0\0", position)
        if index < 0:
            raise ValueError("ALAC magic cookie not found")
        candidate = index + 8
        if data[candidate : candidate + 4] == b"\0\0\x10\0":
            return candidate
        position = candidate


def mutate_alac_cookie(data: bytes, offset: int, payload: bytes) -> bytes:
    mutated = bytearray(data)
    cookie = alac_cookie_offset(mutated)
    mutated[cookie + offset : cookie + offset + len(payload)] = payload
    return bytes(mutated)


def mutate_alac_stts_last_delta(data: bytes) -> bytes:
    mutated = bytearray(data)
    stts = find_bytes(mutated, b"stts", 0)
    count = struct.unpack_from(">I", mutated, stts + 8)[0]
    if count == 0:
        raise ValueError("stts has no entries")
    last_delta = stts + 12 + (count - 1) * 8 + 4
    delta = struct.unpack_from(">I", mutated, last_delta)[0]
    struct.pack_into(">I", mutated, last_delta, (delta + 1) & 0xFFFFFFFF)
    return bytes(mutated)


def riff_wave(chunks: list[tuple[bytes, bytes]], riff_size_override: int | None = None) -> bytes:
    body = bytearray()
    for ident, payload in chunks:
        assert len(ident) == 4
        body += ident
        body += struct.pack("<I", len(payload))
        body += payload
        if len(payload) & 1:
            body += b"\0"
    riff_size = 4 + len(body) if riff_size_override is None else riff_size_override
    return b"RIFF" + struct.pack("<I", riff_size) + b"WAVE" + bytes(body)


def wav_chunk(ident: bytes, payload: bytes) -> bytes:
    out = bytearray(ident)
    out += struct.pack("<I", len(payload))
    out += payload
    if len(payload) & 1:
        out.append(0)
    return bytes(out)


def rf64_wav(channels: int, rate: int, bits: int, data: bytes) -> bytes:
    fmt = wav_chunk(b"fmt ", fmt_pcm(channels, rate, bits))
    block_align = (bits // 8) * channels
    frames = len(data) // block_align
    data_chunk = b"data" + struct.pack("<I", 0xFFFFFFFF) + data
    if len(data) & 1:
        data_chunk += b"\0"
    body_size = 4 + 36 + len(fmt) + len(data_chunk)
    ds64_payload = struct.pack("<QQQI", body_size, len(data), frames, 0)
    body = b"WAVE" + wav_chunk(b"ds64", ds64_payload) + fmt + data_chunk
    return b"RF64" + struct.pack("<I", 0xFFFFFFFF) + body


def extended80(rate: int) -> bytes:
    leading = rate.bit_length() - 1
    exponent = 16383 + leading
    mantissa = rate << (63 - leading)
    return struct.pack(">H", exponent) + struct.pack(">Q", mantissa)


def aiff_chunk(ident: bytes, payload: bytes) -> bytes:
    out = bytearray(ident)
    out += struct.pack(">I", len(payload))
    out += payload
    if len(payload) & 1:
        out.append(0)
    return bytes(out)


def aiff_file(
    compression: bytes | None,
    channels: int,
    rate: int,
    bits: int,
    frames: int,
    sound: bytes,
) -> bytes:
    is_aifc = compression is not None
    chunks = bytearray()
    if is_aifc:
        chunks += aiff_chunk(b"FVER", struct.pack(">I", 0xA2805140))
    comm = bytearray(
        struct.pack(">HIH", channels, frames, bits) + extended80(rate)
    )
    if compression is not None:
        comm += compression + b"\0\0"
    chunks += aiff_chunk(b"COMM", bytes(comm))
    chunks += aiff_chunk(b"SSND", struct.pack(">II", 0, 0) + sound)
    body = (b"AIFC" if is_aifc else b"AIFF") + bytes(chunks)
    return b"FORM" + struct.pack(">I", len(body)) + body


def pcm16_bytes(channels: int, frames: int = 240, big_endian: bool = False) -> bytes:
    output = bytearray()
    for frame in range(frames):
        for channel in range(channels):
            value = int(round(12000 * math.sin(2 * math.pi * (440 + 90 * channel) * frame / 48000)))
            output += struct.pack(">h" if big_endian else "<h", value)
    return bytes(output)


def pcm24_bytes(channels: int, frames: int = 240, big_endian: bool = False) -> bytes:
    output = bytearray()
    for frame in range(frames):
        for channel in range(channels):
            value = int(round(4_000_000 * math.sin(2 * math.pi * (330 + 70 * channel) * frame / 96000)))
            raw = (value & 0xFFFFFF).to_bytes(3, "big" if big_endian else "little")
            output += raw
    return bytes(output)


def pcm32_bytes(channels: int, frames: int = 240) -> bytes:
    output = bytearray()
    for frame in range(frames):
        for channel in range(channels):
            value = int(round(1_000_000_000 * math.sin(2 * math.pi * (550 + 80 * channel) * frame / 96000)))
            output += struct.pack("<i", value)
    return bytes(output)


def float_wav_bytes(bits: int, channels: int, frames: int = 240, nan: bool = False) -> bytes:
    output = bytearray()
    fmt = "f" if bits == 32 else "d"
    pack = "<" + fmt
    for frame in range(frames):
        for channel in range(channels):
            value = 0.3 * math.sin(2 * math.pi * (440 + 110 * channel) * frame / 48000)
            if nan and frame == 5 and channel == 0:
                value = float("nan")
            output += struct.pack(pack, value)
    return bytes(output)


def aiff_float_bytes(bits: int, channels: int, frames: int = 240) -> bytes:
    output = bytearray()
    fmt = "f" if bits == 32 else "d"
    pack = ">" + fmt
    for frame in range(frames):
        for channel in range(channels):
            value = 0.25 * math.sin(2 * math.pi * (330 + 100 * channel) * frame / 48000)
            output += struct.pack(pack, value)
    return bytes(output)


def fmt_pcm(channels: int, rate: int, bits: int, tag: int = 1) -> bytes:
    block_align = (bits // 8) * channels
    return struct.pack(
        "<HHIIHH",
        tag,
        channels,
        rate,
        rate * block_align,
        block_align,
        bits,
    )


def fmt_extensible(channels: int, rate: int, bits: int) -> bytes:
    block_align = (bits // 8) * channels
    return (
        struct.pack(
            "<HHIIHHHHI",
            0xFFFE,
            channels,
            rate,
            rate * block_align,
            block_align,
            bits,
            22,
            bits,
            4,
        )
        + PCM_GUID
    )


def pcm_bytes(channels: int, bits: int, frames: int = 240) -> bytes:
    output = bytearray()
    for frame in range(frames):
        for channel in range(channels):
            value = int(
                round(
                    12000
                    * math.sin(2 * math.pi * (440 + 110 * channel) * frame / 48000)
                    + 700 * math.sin(2 * math.pi * 37 * frame / 48000)
                )
            )
            if bits == 16:
                output += struct.pack("<h", value)
            elif bits == 24:
                output += (value & 0xFFFFFF).to_bytes(3, "little")
            else:
                raise ValueError(bits)
    return bytes(output)


def dff_chunk(ident: bytes, payload: bytes) -> bytes:
    out = bytearray(ident)
    out += struct.pack(">Q", len(payload))
    out += payload
    if len(payload) & 1:
        out.append(0)
    return bytes(out)


def dff_channel_ids(channels: int) -> list[bytes]:
    layouts = {
        1: [b"SLFT"],
        2: [b"SLFT", b"SRGT"],
        3: [b"MLFT", b"MRGT", b"C   "],
        4: [b"MLFT", b"MRGT", b"LS  ", b"RS  "],
        5: [b"MLFT", b"MRGT", b"C   ", b"LS  ", b"RS  "],
        6: [b"MLFT", b"MRGT", b"C   ", b"LFE ", b"LS  ", b"RS  "],
    }
    return list(layouts[channels])


def dff_prop(rate: int, channels: int, compression: bytes | None) -> bytes:
    payload = bytearray(b"SND ")
    payload += dff_chunk(b"FS  ", struct.pack(">I", rate))
    channel_info = bytearray(struct.pack(">H", channels))
    for ident in dff_channel_ids(channels):
        channel_info += ident
    payload += dff_chunk(b"CHNL", bytes(channel_info))
    if compression is not None:
        payload += dff_chunk(b"CMPR", compression)
    return bytes(payload)


def dff_file(chunks: list[tuple[bytes, bytes]]) -> bytes:
    body = bytearray(b"DSD ")
    for ident, payload in chunks:
        body += dff_chunk(ident, payload)
    return b"FRM8" + struct.pack(">Q", len(body)) + bytes(body)


def dsd_planes(channels: int, bits: int, seed: int = 20261228) -> list[list[bool]]:
    mask = (1 << 64) - 1
    planes: list[list[bool]] = []
    for channel in range(channels):
        state = (seed ^ ((channel + 1) * 0x9E3779B97F4A7C15)) & mask
        plane: list[bool] = []
        for _ in range(bits):
            state = (state * 6364136223846793005 + 1442695040888963407) & mask
            plane.append(bool(state >> 63))
        planes.append(plane)
    return planes


def dsf_file(channels: int, rate: int, block_size: int, planes: list[list[bool]]) -> bytes:
    bits = len(planes[0])
    block_bits = block_size * 8
    blocks = max((bits + block_bits - 1) // block_bits, 1)
    data = bytearray()
    for block in range(blocks):
        for plane in planes:
            raw = bytearray(block_size)
            for byte_index in range(block_size):
                value = 0
                for bit in range(8):
                    index = block * block_bits + byte_index * 8 + bit
                    if index < bits and plane[index]:
                        value |= 1 << bit
                raw[byte_index] = value
            data += raw
    file_size = 92 + len(data)
    channel_types = {1: 1, 2: 2, 3: 3, 4: 4, 5: 6, 6: 7}
    header = bytearray(b"DSD ")
    header += struct.pack("<QQQ", 28, file_size, 0)
    header += b"fmt " + struct.pack("<Q", 52)
    header += struct.pack(
        "<IIIIIIQII",
        1,
        0,
        channel_types[channels],
        channels,
        rate,
        1,
        bits,
        block_size,
        0,
    )
    header += b"data" + struct.pack("<Q", len(data))
    assert len(header) == 92
    return bytes(header) + bytes(data)


def dff_raw_file(channels: int, rate: int, planes: list[list[bool]]) -> bytes:
    bits = len(planes[0])
    assert bits % 8 == 0
    bytes_per_channel = bits // 8
    data = bytearray(bytes_per_channel * channels)
    for byte_index in range(bytes_per_channel):
        for channel, plane in enumerate(planes):
            value = 0
            for bit in range(8):
                if plane[byte_index * 8 + bit]:
                    value |= 0x80 >> bit
            data[byte_index * channels + channel] = value
    return dff_file(
        [
            (b"FVER", struct.pack(">I", 0x01050000)),
            (b"PROP", dff_prop(rate, channels, b"DSD ")),
            (b"DSD ", bytes(data)),
        ]
    )


def find_bytes(haystack: bytes, needle: bytes, start: int = 0) -> int:
    position = haystack.find(needle, start)
    assert position >= 0
    return position


def build_cases() -> dict[str, tuple[bytes, str]]:
    cases: dict[str, tuple[bytes, str]] = {}
    flac16 = FLAC_16.read_bytes()
    flac24 = FLAC_24.read_bytes()
    audio24 = flac_audio_offset(flac24)

    cases["valid_16b_mono.flac"] = (flac16, "16-bit mono 44.1 kHz valid FLAC")
    cases["valid_96k_24b_stereo.flac"] = (flac24, "24-bit stereo 96 kHz valid FLAC")

    corrupt = bytearray(flac24)
    corrupt[audio24 + (len(corrupt) - audio24) // 2] ^= 0xFF
    cases["flac-corrupt-audio.flac"] = (bytes(corrupt), "flipped audio byte")
    cases["flac-truncated.flac"] = (flac24[:-100], "truncated FLAC tail")
    zero_md5 = bytearray(flac24)
    zero_md5[8 + 18 : 8 + 34] = b"\0" * 16
    cases["flac-zero-md5.flac"] = (bytes(zero_md5), "STREAMINFO MD5 cleared")
    cases["flac-bad-streaminfo-rate.flac"] = (
        mutate_streaminfo(flac24, lambda word: (12345 << 12) | (word & 0x0FFF)),
        "STREAMINFO sample rate 12345 Hz",
    )
    cases["flac-bad-streaminfo-bps.flac"] = (
        mutate_streaminfo(flac24, lambda word: (word & ~(0x1F << 4)) | ((20 - 1) << 4)),
        "STREAMINFO bits per sample 20",
    )
    cases["flac-bad-streaminfo-channels.flac"] = (
        mutate_streaminfo(flac24, lambda word: (word & ~(0x7 << 9)) | ((6 - 1) << 9)),
        "STREAMINFO channels 6 with 2-channel frames",
    )
    huge_header = bytearray(b"fLaC")
    first_block = bytearray(flac24[4:42])
    first_block[0] &= 0x7F
    huge_header += first_block
    huge_header += bytes([0x01, 0xFF, 0xFF, 0xFF])
    cases["flac-huge-metadata-header.flac"] = (
        bytes(huge_header),
        "padding block declares 16 MiB but file ends",
    )
    many = bytearray(b"fLaC")
    many += first_block
    for _ in range(4096):
        many += bytes([0x01, 0, 0, 0])
    cases["flac-many-metadata-blocks.flac"] = (bytes(many), "more than 4096 metadata blocks")
    def set_midstream_rate(data: bytearray, frame: int) -> None:
        data[frame + 2] = (data[frame + 2] & 0xF0) | 0x0A

    def set_midstream_channels(data: bytearray, frame: int) -> None:
        data[frame + 3] &= 0x0F

    cases["flac-midstream-rate.flac"] = (
        mutate_frame_header(flac24, set_midstream_rate),
        "second frame declares 48 kHz in a 96 kHz stream (CRC8 repaired)",
    )
    cases["flac-midstream-channels.flac"] = (
        mutate_frame_header(flac24, set_midstream_channels),
        "second frame declares mono in a stereo stream (CRC8 repaired)",
    )

    fmt48 = fmt_pcm(2, 48000, 16)
    data48 = pcm_bytes(2, 16)
    cases["valid_48k_16b_stereo.wav"] = (
        riff_wave([(b"fmt ", fmt48), (b"data", data48)]),
        "16-bit stereo 48 kHz valid WAV",
    )
    cases["wav-float.wav"] = (
        riff_wave([(b"fmt ", fmt_pcm(2, 48000, 32, tag=3)), (b"data", data48)]),
        "IEEE float WAV format tag",
    )
    cases["wav-9ch.wav"] = (
        riff_wave([(b"fmt ", fmt_pcm(9, 48000, 16)), (b"data", data48)]),
        "9-channel WAV above the strict channel limit",
    )
    valid = riff_wave([(b"fmt ", fmt48), (b"data", data48)])
    cases["wav-truncated.wav"] = (valid[:-1], "truncated WAV data/RIFF")
    huge_fmt = b"\0" * 4097
    cases["wav-huge-fmt.wav"] = (
        riff_wave([(b"fmt ", huge_fmt), (b"data", data48)]),
        "4097-byte fmt chunk over bound",
    )
    cases["wav-duplicate-data.wav"] = (
        riff_wave([(b"fmt ", fmt48), (b"data", data48), (b"data", data48)]),
        "two data chunks",
    )
    cases["wav-no-fmt.wav"] = (
        riff_wave([(b"data", data48)]),
        "data without fmt",
    )
    cases["wav-no-data.wav"] = (
        riff_wave([(b"fmt ", fmt48)]),
        "fmt without data",
    )
    cases["wav-unaligned-data.wav"] = (
        riff_wave([(b"fmt ", fmt48), (b"data", data48[:-1])]),
        "odd byte count for 16-bit stereo block align",
    )
    cases["wav-bad-rate.wav"] = (
        riff_wave([(b"fmt ", fmt_pcm(2, 12345, 16)), (b"data", data48)]),
        "unsupported 12345 Hz sample rate",
    )
    cases["wav-float-extensible.wav"] = (
        riff_wave(
            [
                (b"fmt ", fmt_extensible(2, 48000, 16)[:24] + struct.pack("<H", 3) + fmt_extensible(2, 48000, 16)[26:]),
                (b"data", data48),
            ]
        ),
        "WAVE_FORMAT_EXTENSIBLE float subformat",
    )
    bad_guid = bytearray(fmt_extensible(2, 48000, 16))
    bad_guid[26] ^= 1
    cases["wav-extensible-bad-guid.wav"] = (
        riff_wave([(b"fmt ", bytes(bad_guid)), (b"data", data48)]),
        "corrupt extensible PCM GUID tail",
    )
    cases["wav-odd-junk-padded.wav"] = (
        riff_wave(
            [
                (b"JUNK", b"\x01\x02\x03"),
                (b"fmt ", fmt48),
                (b"data", data48[: 24 * 8]),
            ]
        ),
        "odd-sized JUNK chunk with RIFF padding",
    )

    w64_fmt = fmt_pcm(2, 48000, 16)
    w64_data = pcm_bytes(2, 16)
    w64 = wave64_file([(W64_FMT_GUID, w64_fmt), (W64_DATA_GUID, w64_data)])
    cases["valid_wav64_16b.w64"] = (
        w64,
        "16-bit stereo 48 kHz valid Wave64",
    )
    cases["w64-truncated.w64"] = (w64[:30], "truncated Wave64 header")
    bad_w64_wave = bytearray(w64)
    bad_w64_wave[24:40] = b"\0" * 16
    cases["w64-bad-wave-guid.w64"] = (
        bytes(bad_w64_wave),
        "Wave64 with a corrupted WAVE GUID",
    )
    past = bytearray(w64)
    struct.pack_into("<Q", past, 16, len(w64) + 1)
    cases["w64-size-past-file.w64"] = (
        bytes(past),
        "Wave64 declared file size exceeds the file",
    )
    trailing = bytearray(w64 + b"x")
    cases["w64-trailing.w64"] = (
        bytes(trailing),
        "Wave64 with undeclared trailing byte",
    )
    small = bytearray(w64)
    struct.pack_into("<Q", small, 40 + 16, 23)
    cases["w64-small-chunk.w64"] = (
        bytes(small),
        "Wave64 chunk size smaller than its 24-byte header",
    )
    chunk_past = bytearray(w64)
    struct.pack_into("<Q", chunk_past, 40 + 16, len(w64))
    cases["w64-chunk-past-end.w64"] = (
        bytes(chunk_past),
        "Wave64 fmt chunk runs past the container",
    )
    cases["w64-duplicate-fmt.w64"] = (
        wave64_file(
            [
                (W64_FMT_GUID, w64_fmt),
                (W64_FMT_GUID, w64_fmt),
                (W64_DATA_GUID, w64_data),
            ]
        ),
        "Wave64 with duplicate fmt chunks",
    )
    cases["w64-missing-data.w64"] = (
        wave64_file([(W64_FMT_GUID, w64_fmt)]),
        "Wave64 without a data chunk",
    )
    cases["w64-unaligned-data.w64"] = (
        wave64_file(
            [
                (W64_FMT_GUID, w64_fmt),
                (W64_DATA_GUID, w64_data[:-1]),
            ]
        ),
        "Wave64 data not aligned to block align",
    )

    cases["valid_pcm32.wav"] = (
        riff_wave(
            [
                (b"fmt ", fmt_pcm(2, 96_000, 32, tag=1)),
                (b"data", pcm32_bytes(2)),
            ]
        ),
        "32-bit integer stereo 96 kHz WAV",
    )
    cases["valid_float32.wav"] = (
        riff_wave(
            [
                (b"fmt ", fmt_pcm(2, 48_000, 32, tag=3)),
                (b"data", float_wav_bytes(32, 2)),
            ]
        ),
        "32-bit IEEE float stereo WAV",
    )
    cases["valid_float64.wav"] = (
        riff_wave(
            [
                (b"fmt ", fmt_pcm(1, 96_000, 64, tag=3)),
                (b"data", float_wav_bytes(64, 1)),
            ]
        ),
        "64-bit IEEE float mono WAV",
    )
    cases["wav-float-nan.wav"] = (
        riff_wave(
            [
                (b"fmt ", fmt_pcm(2, 48_000, 32, tag=3)),
                (b"data", float_wav_bytes(32, 2, nan=True)),
            ]
        ),
        "float WAV containing NaN",
    )
    cases["valid_rf64_16b.wav"] = (
        rf64_wav(2, 48_000, 16, pcm16_bytes(2)),
        "16-bit stereo RF64 with ds64 and data size placeholder",
    )
    cases["valid_aiff_16b.aiff"] = (
        aiff_file(None, 2, 48_000, 16, 240, pcm16_bytes(2, big_endian=True)),
        "classic big-endian 16-bit stereo AIFF",
    )
    cases["valid_aifc_sowt_24b.aifc"] = (
        aiff_file(b"sowt", 2, 96_000, 24, 240, pcm24_bytes(2)),
        "AIFF-C sowt little-endian 24-bit stereo",
    )
    cases["valid_aifc_fl32.aifc"] = (
        aiff_file(b"fl32", 2, 48_000, 32, 240, aiff_float_bytes(32, 2)),
        "AIFF-C fl32 big-endian float stereo",
    )
    cases["valid_aifc_fl64.aifc"] = (
        aiff_file(b"fl64", 1, 96_000, 64, 240, aiff_float_bytes(64, 1)),
        "AIFF-C fl64 big-endian float mono",
    )
    cases["aiff-bad-compression.aifc"] = (
        aiff_file(b"alaw", 1, 48_000, 16, 240, pcm16_bytes(1, big_endian=True)),
        "unsupported AIFF-C alaw compression",
    )
    cases["aiff-truncated.aiff"] = (
        aiff_file(None, 1, 48_000, 16, 240, pcm16_bytes(1, big_endian=True))[:-5],
        "truncated AIFF SSND payload",
    )

    wavpack16 = WAVPACK_16.read_bytes()
    wavpack24 = WAVPACK_24.read_bytes()
    cases["valid_32bit_48k_stereo.flac"] = (
        FLAC_32.read_bytes(),
        "32-bit stereo 48 kHz lossless FLAC",
    )
    cases["valid_32bit_48k_stereo.wv"] = (
        WV_32.read_bytes(),
        "32-bit stereo 48 kHz int32 lossless WavPack",
    )
    cases["valid_float32_48k_stereo.wv"] = (
        WV_F32.read_bytes(),
        "32-bit float stereo 48 kHz lossless WavPack",
    )
    cases["wv-float-nan.wv"] = (
        WV_F32_NAN.read_bytes(),
        "32-bit float WavPack containing NaN",
    )

    cases["valid_48k_16b_stereo.wv"] = (
        wavpack16,
        "16-bit stereo 48 kHz lossless WavPack with APEv2 tag",
    )
    cases["valid_96k_24b_stereo.wv"] = (
        wavpack24,
        "24-bit stereo 96 kHz lossless WavPack",
    )
    wv_corrupt = bytearray(wavpack16)
    wv_corrupt[len(wv_corrupt) // 2] ^= 0xFF
    cases["wv-corrupt-crc.wv"] = (bytes(wv_corrupt), "flipped WavPack audio payload byte")
    cases["wv-truncated.wv"] = (wavpack16[:-200], "truncated WavPack block chain")
    cases["wv-hybrid.wv"] = (
        mutate_wavpack_all_flags(wavpack16, lambda flags: flags | (1 << 3)),
        "hybrid/lossy WavPack flag",
    )
    cases["wv-float.wv"] = (
        mutate_wavpack_all_flags(wavpack24, lambda flags: flags | (1 << 7)),
        "floating-point WavPack flag",
    )
    cases["wv-int32.wv"] = (
        mutate_wavpack_all_flags(wavpack24, lambda flags: flags | (1 << 8)),
        "int32 WavPack flag without an int32-info profile",
    )
    cases["wv-multichannel.wv"] = (
        mutate_wavpack_all_flags(
            wavpack16, lambda flags: (flags & ~(0b11 << 11)) | (0b01 << 11)
        ),
        "malformed multichannel WavPack grouping marker (lone first member)",
    )
    wavpack51 = MULTI_WAVPACK.read_bytes()
    info_offset, info_payload = wavpack_first_subblock(wavpack51, 0x0D)
    bad_info = bytearray(wavpack51)
    bad_info[info_payload] = 5
    cases["wv-channel-info-mismatch.wv"] = (
        bytes(bad_info),
        "WavPack 0x0D channel count disagrees with the decoded member width",
    )
    missing_info = bytearray(wavpack51)
    missing_info[info_offset] = 0x2D
    cases["wv-missing-channel-info.wv"] = (
        bytes(missing_info),
        "multichannel WavPack stream without 0x0D channel info",
    )
    cases["wv-bad-rate.wv"] = (
        mutate_wavpack_all_flags(wavpack16, lambda flags: flags & ~(0xF << 23)),
        "unsupported 6 kHz WavPack sample rate",
    )
    wv_huge = bytearray(wavpack16)
    struct.pack_into("<I", wv_huge, 4, 0x3FFFFFFF)
    cases["wv-huge-block.wv"] = (bytes(wv_huge), "WavPack block length above strict limit")
    cases["wv-trailing-garbage.wv"] = (
        wavpack16 + b"unexpected trailing bytes",
        "garbage after the APEv2 tag",
    )
    dsd_tone = DSD_WV_TONE.read_bytes()
    dsd_stored = DSD_WV_STORED.read_bytes()
    cases["valid_dsd64_wavpack_tone.wv"] = (
        dsd_tone,
        "DSD64 stereo lossless WavPack in fast mode (0x0E mode 1)",
    )
    cases["valid_dsd64_wavpack_stored.wv"] = (
        dsd_stored,
        "DSD64 stereo lossless WavPack in stored mode (0x0E mode 0)",
    )
    cases["valid_dsd512_wavpack.wv"] = (
        DSD_WV_512.read_bytes(),
        "DSD512 stereo lossless WavPack",
    )
    cases["valid_dsd64_wavpack_51.wv"] = (
        DSD_WV_51.read_bytes(),
        "DSD64 5.1-channel lossless WavPack with 0x0D speaker mask 0x3F",
    )
    cases["wv-dsd-multichannel.wv"] = (
        DSD_WV_MC4.read_bytes(),
        "4-channel DSD64 WavPack (multiple set members; partial speaker mask valid for strict per-channel analysis)",
    )
    dsd_51_info, _ = wavpack_first_subblock(DSD_WV_51.read_bytes(), 0x0D)
    missing_dsd_info = bytearray(DSD_WV_51.read_bytes())
    missing_dsd_info[dsd_51_info] = 0x2D
    cases["wv-dsd-multichannel-missing-info.wv"] = (
        bytes(missing_dsd_info),
        "multichannel DSD WavPack without 0x0D channel info",
    )
    _, dsd_payload = wavpack_first_subblock(dsd_stored, 0x0E)
    bad_dsd = bytearray(dsd_stored)
    bad_dsd[dsd_payload] = 7
    cases["wv-dsd-bad-rate.wv"] = (
        bytes(bad_dsd),
        "DSD WavPack with unsupported rate shift 7",
    )
    bad_dsd = bytearray(dsd_stored)
    bad_dsd[dsd_payload + 1] = 2
    cases["wv-dsd-bad-mode.wv"] = (
        bytes(bad_dsd),
        "DSD WavPack with undefined mode byte 2",
    )
    bad_dsd = bytearray(dsd_stored)
    bad_dsd[dsd_payload + 64] ^= 0x01
    cases["wv-dsd-corrupt.wv"] = (
        bytes(bad_dsd),
        "DSD WavPack with corrupted coded payload byte",
    )
    cases["wv-dsd-float-flag.wv"] = (
        mutate_wavpack_all_flags(dsd_stored, lambda flags: flags | (1 << 7)),
        "DSD WavPack with incompatible float flag",
    )

    ape16 = APE_16.read_bytes()
    ape24 = APE_24.read_bytes()
    cases["valid_48k_16b_stereo.ape"] = (
        ape16,
        "16-bit stereo 48 kHz lossless Monkey's Audio (10 frames)",
    )
    cases["valid_96k_24b_stereo.ape"] = (
        ape24,
        "24-bit stereo 96 kHz lossless Monkey's Audio (5 frames)",
    )
    cases["valid_old_era_silent.ape"] = (
        old_silent_ape(),
        "old-era v3.93 stereo 16-bit all-silent APE",
    )
    ape_corrupt = bytearray(ape16)
    ape_corrupt[len(ape_corrupt) // 2] ^= 0xFF
    cases["ape-corrupt-crc.ape"] = (bytes(ape_corrupt), "flipped APE frame payload byte")
    cases["ape-truncated.ape"] = (ape16[:-100], "truncated APE audio payload")
    ape_huge_header = bytearray(ape16)
    struct.pack_into("<I", ape_huge_header, 8, 0xFFFFFFFF)
    cases["ape-huge-header.ape"] = (
        bytes(ape_huge_header),
        "APE descriptor length above the strict header limit",
    )
    ape_bits8 = bytearray(ape16)
    struct.pack_into("<H", ape_bits8, 52 + 16, 8)
    cases["ape-bits-8.ape"] = (bytes(ape_bits8), "8-bit APE header")
    ape_channels6 = bytearray(ape16)
    struct.pack_into("<H", ape_channels6, 52 + 18, 6)
    cases["ape-channels-6.ape"] = (bytes(ape_channels6), "6-channel APE header")
    ape_bad_rate = bytearray(ape16)
    struct.pack_into("<I", ape_bad_rate, 52 + 20, 12345)
    cases["ape-bad-rate.ape"] = (bytes(ape_bad_rate), "unsupported 12345 Hz APE sample rate")
    ape_bad_seek = bytearray(ape16)
    struct.pack_into("<I", ape_bad_seek, 52 + 24 + 4, len(ape16) + 10)
    cases["ape-bad-seek.ape"] = (
        bytes(ape_bad_seek),
        "APE seek table entry beyond declared audio payload",
    )
    cases["ape-trailing-garbage.ape"] = (
        ape16 + b"unexpected trailing bytes",
        "garbage after an APE payload",
    )

    alac16 = ALAC_16.read_bytes()
    alac24 = ALAC_24.read_bytes()
    cases["valid_51_wav.wav"] = (
        MULTI_WAV.read_bytes(),
        "24-bit 5.1 48 kHz WAVE_FORMAT_EXTENSIBLE PCM",
    )
    cases["valid_51_flac.flac"] = (
        MULTI_FLAC.read_bytes(),
        "24-bit 5.1 48 kHz FLAC",
    )
    cases["valid_51_alac.m4a"] = (
        MULTI_ALAC.read_bytes(),
        "24-bit 5.1 48 kHz ALAC in M4A",
    )
    cases["valid_51_aiff.aiff"] = (
        MULTI_AIFF.read_bytes(),
        "24-bit 5.1 48 kHz AIFF",
    )
    cases["valid_51_wavpack.wv"] = (
        MULTI_WAVPACK.read_bytes(),
        "24-bit 5.1 48 kHz lossless WavPack with 0x0D channel mask",
    )
    caf_pcm = CAF_LPCM.read_bytes()
    caf_alac = CAF_ALAC.read_bytes()
    small_caf = caf_small_pcm16()
    cases["valid_caf_pcm_16b.caf"] = (
        small_caf,
        "16-bit stereo 48 kHz CAF LPCM",
    )
    cases["valid_51_caf_pcm.caf"] = (
        caf_pcm,
        "24-bit 5.1 48 kHz CAF LPCM",
    )
    cases["valid_caf_alac.caf"] = (
        caf_alac,
        "24-bit stereo 96 kHz CAF ALAC",
    )
    desc_payload = find_caf_chunk(small_caf, b"desc")[1]
    data_payload = find_caf_chunk(small_caf, b"data")[1]
    bad = bytearray(small_caf)
    struct.pack_into(">I", bad, desc_payload + 24, 9)
    cases["caf-bad-channels.caf"] = (bytes(bad), "CAF desc declares 9 channels")
    bad = bytearray(small_caf)
    struct.pack_into(">d", bad, desc_payload, 12345.0)
    cases["caf-bad-rate.caf"] = (bytes(bad), "unsupported CAF 12345 Hz rate")
    bad = bytearray(small_caf)
    struct.pack_into(">I", bad, data_payload, 1)
    cases["caf-edit-count.caf"] = (bytes(bad), "CAF data chunk with edit count 1")
    cases["caf-trailing.caf"] = (
        small_caf + b"\x00",
        "CAF trailing byte after last chunk",
    )
    cases["caf-truncated.caf"] = (
        caf_alac[:-1],
        "truncated CAF ALAC pakt chunk",
    )
    alac_pakt = find_caf_chunk(caf_alac, b"pakt")[1]
    bad = bytearray(caf_alac)
    struct.pack_into(">q", bad, alac_pakt + 8, 9601)
    cases["caf-pakt-mismatch.caf"] = (
        bytes(bad),
        "CAF ALAC packet table valid frames disagree with remainder",
    )
    bad = bytearray(caf_alac)
    kuki_chunk = find_caf_chunk(bad, b"kuki")[0]
    bad[kuki_chunk : kuki_chunk + 4] = b"junk"
    cases["caf-missing-kuki.caf"] = (
        bytes(bad),
        "CAF ALAC missing kuki magic cookie",
    )

    caf_aac = CAF_AAC.read_bytes()
    caf_mp3 = CAF_MP3.read_bytes()
    caf_opus = CAF_OPUS.read_bytes()
    caf_opus_51 = CAF_OPUS_51.read_bytes()
    cases["valid_caf_aac.caf"] = (caf_aac, "valid 48 kHz stereo CAF AAC-LC with ESDS cookie and pakt trim")
    cases["valid_caf_mp3.caf"] = (caf_mp3, "valid 48 kHz stereo CAF MP3 with pakt trim")
    cases["valid_caf_opus.caf"] = (caf_opus, "valid 48 kHz stereo CAF Opus with OpusHead and pakt trim")
    cases["valid_caf_opus_51.caf"] = (
        caf_opus_51,
        "valid 48 kHz 5.1 CAF Opus with OpusHead mapping family 1",
    )
    bad = bytearray(caf_aac)
    kuki_chunk = find_caf_chunk(bad, b"kuki")[0]
    bad[kuki_chunk : kuki_chunk + 4] = b"junk"
    cases["caf-aac-missing-kuki.caf"] = (bytes(bad), "CAF AAC missing kuki magic cookie")
    bad = bytearray(caf_aac)
    aac_pakt = find_caf_chunk(bad, b"pakt")[1]
    struct.pack_into(">q", bad, aac_pakt + 8, 19_201)
    cases["caf-aac-pakt-mismatch.caf"] = (
        bytes(bad),
        "CAF AAC packet table valid frames disagree with priming/remainder",
    )
    bad = bytearray(caf_mp3)
    mp3_desc = find_caf_chunk(bad, b"desc")[1]
    struct.pack_into(">I", bad, mp3_desc + 12, 1)
    cases["caf-mp3-flags.caf"] = (bytes(bad), "CAF MP3 desc has unexpected non-zero format flags")
    bad = bytearray(caf_opus)
    opus_desc = find_caf_chunk(bad, b"desc")[1]
    struct.pack_into(">I", bad, opus_desc + 24, 1)
    cases["caf-opus-channels.caf"] = (
        bytes(bad),
        "CAF Opus desc channel count disagrees with OpusHead",
    )
    cases["caf-opus-truncated.caf"] = (caf_opus[:-7], "truncated CAF Opus container")
    tta16 = TTA_16.read_bytes()
    tta24 = TTA_24.read_bytes()
    tta51 = TTA_51.read_bytes()
    cases["valid_tta_22k_16b_stereo.tta"] = (tta16, "valid 22.05 kHz stereo 16-bit TTA1 (two frames)")
    cases["valid_tta_48k_24b_mono.tta"] = (tta24, "valid 48 kHz mono 24-bit TTA1")
    cases["valid_tta_51_48k_16b.tta"] = (tta51, "valid 48 kHz 5.1 16-bit TTA1")
    bad = bytearray(tta16)
    bad[18] ^= 0xFF
    cases["tta-bad-header-crc.tta"] = (bytes(bad), "TTA1 stream header CRC mismatch")
    bad = bytearray(tta16)
    struct.pack_into("<H", bad, 4, 2)
    struct.pack_into("<I", bad, 18, zlib.crc32(bytes(bad[:18])) & 0xFFFFFFFF)
    cases["tta-format2.tta"] = (bytes(bad), "TTA1 password-protected format 2 rejected")
    bad = bytearray(tta16)
    total = struct.unpack_from("<I", bad, 14)[0]
    rate = struct.unpack_from("<I", bad, 10)[0]
    regular = rate * 256 // 245
    entries = (total + regular - 1) // regular
    bad[22 + entries * 4] ^= 0xFF
    cases["tta-bad-seek-crc.tta"] = (bytes(bad), "TTA1 seek table CRC mismatch")
    payload = 22 + entries * 4 + 4
    bad = bytearray(tta16)
    bad[payload + 16] ^= 0xFF
    cases["tta-bad-frame.tta"] = (bytes(bad), "TTA1 frame CRC mismatch")
    cases["tta-trailing.tta"] = (tta16 + b"junk", "TTA1 trailing garbage after frames")
    cases["tta-truncated.tta"] = (tta16[:-1], "truncated TTA1 frame payload")

    shn_stereo = SHN_STEREO.read_bytes()
    shn_qlpc = SHN_QLPC.read_bytes()
    shn_u8 = SHN_U8.read_bytes()
    shn_aiff = SHN_AIFF.read_bytes()
    cases["valid_shn_44k_16b_stereo.shn"] = (shn_stereo, "valid 44.1 kHz stereo 16-bit SHN v2")
    cases["valid_shn_48k_16b_qlpc.shn"] = (shn_qlpc, "valid 48 kHz mono 16-bit QLPC SHN v2")
    cases["valid_shn_22k_8b_mono.shn"] = (shn_u8, "valid 22.05 kHz mono 8-bit SHN v2")
    cases["valid_shn_44k_16b_aiff.shn"] = (shn_aiff, "valid 44.1 kHz AIFF-wrapped 16-bit SHN v2")
    bad = bytearray(shn_u8)
    bad[4] = 1
    cases["shn-bad-version.shn"] = (bytes(bad), "SHN v1 version rejected")
    cases["shn-truncated.shn"] = (shn_u8[:-60], "truncated SHN stream")

    def shn_header(writer, filetype, channels, blocksize, max_lpc, mean, skip=0):
        for value in (filetype, channels, blocksize, max_lpc, mean, skip):
            writer.write_ulong(value)

    writer = shnf.BitWriter()
    shn_header(writer, 2, 1, 4, 0, 4, skip=1)
    writer.write_verbatim(shnf.wav_header(22_050, 1, 8, 4))
    writer.write_uvar(shnf.FN_QUIT, 2)
    cases["shn-bad-skipbytes.shn"] = (
        b"ajkg\x02" + writer.finish_word_aligned(),
        "SHN nonzero H_skipbytes rejected",
    )
    writer = shnf.BitWriter()
    shn_header(writer, 4, 1, 4, 0, 4)
    writer.write_verbatim(shnf.wav_header(22_050, 1, 8, 4))
    writer.write_uvar(shnf.FN_QUIT, 2)
    cases["shn-bad-filetype.shn"] = (
        b"ajkg\x02" + writer.finish_word_aligned(),
        "SHN unsupported filetype 4 rejected",
    )
    writer = shnf.BitWriter()
    shn_header(writer, 2, 1, 4, 0, 4)
    writer.write_verbatim(b"XXXX")
    writer.write_uvar(shnf.FN_QUIT, 2)
    cases["shn-bad-host.shn"] = (
        b"ajkg\x02" + writer.finish_word_aligned(),
        "SHN leading verbatim is not a WAV/AIFF header",
    )
    writer = shnf.BitWriter()
    shn_header(writer, 2, 1, 4, 0, 0)
    writer.write_verbatim(shnf.wav_header(22_050, 1, 8, 4))
    writer.write_uvar(6, 2)
    writer.write_uvar(4, 2)
    writer.write_uvar(shnf.FN_QUIT, 2)
    cases["shn-lossy-bitshift.shn"] = (
        b"ajkg\x02" + writer.finish_word_aligned(),
        "SHN lossy nonzero BITSHIFT rejected",
    )
    writer = shnf.BitWriter()
    shn_header(writer, 2, 1, 4, 0, 4)
    writer.write_verbatim(shnf.wav_header(22_050, 1, 8, 4))
    writer.write_uvar(10, 2)
    cases["shn-bad-command.shn"] = (
        b"ajkg\x02" + writer.finish_word_aligned(),
        "SHN unknown function code rejected",
    )

    cases["valid_alac_44k_16b_mono.m4a"] = (
        alac16,
        "16-bit mono 44.1 kHz ALAC in M4A",
    )
    cases["valid_alac_96k_24b_stereo.m4a"] = (
        alac24,
        "24-bit stereo 96 kHz ALAC in M4A",
    )
    cases["alac-bad-bit-depth.m4a"] = (
        mutate_alac_cookie(alac24, 5, b"\x14"),
        "ALAC magic cookie declares 20-bit samples",
    )
    cases["alac-bad-channels.m4a"] = (
        mutate_alac_cookie(alac24, 9, b"\x09"),
        "ALAC magic cookie declares nine channels",
    )
    cases["alac-bad-rate.m4a"] = (
        mutate_alac_cookie(alac24, 20, struct.pack(">I", 12345)),
        "ALAC magic cookie declares 12345 Hz",
    )
    cases["alac-stts-mismatch.m4a"] = (
        mutate_alac_stts_last_delta(alac24),
        "ALAC stts last sample duration disagrees with decoded packet",
    )
    cases["alac-truncated.m4a"] = (
        alac24[: len(alac24) // 2],
        "truncated M4A container",
    )

    lossy_mp3 = LOSSY_MP3.read_bytes()
    lossy_aac = LOSSY_AAC.read_bytes()
    lossy_opus = LOSSY_OPUS.read_bytes()
    cases["valid_lossy_tone.mp3"] = (lossy_mp3, "short valid MP3 read-only comparison stream")
    cases["valid_lossy_tone.m4a"] = (lossy_aac, "short valid AAC-LC M4A read-only comparison stream")
    cases["valid_lossy_tone.opus"] = (lossy_opus, "short valid Opus read-only comparison stream")
    cases["lossy-mp3-truncated.mp3"] = (
        lossy_mp3[: len(lossy_mp3) * 2 // 3],
        "truncated MP3 stream",
    )
    cases["lossy-aac-truncated.m4a"] = (
        lossy_aac[: len(lossy_aac) * 2 // 3],
        "truncated AAC M4A stream",
    )
    cases["lossy-opus-truncated.opus"] = (
        lossy_opus[: len(lossy_opus) * 2 // 3],
        "truncated Opus stream",
    )

    dsd_planes_2ch = dsd_planes(2, 6000)
    dsf = dsf_file(2, 2_822_400, 64, dsd_planes_2ch)
    dff = dff_raw_file(2, 2_822_400, dsd_planes_2ch)
    dsd_planes_51 = dsd_planes(6, 6000)
    cases["valid_dsd64_51.dsf"] = (
        dsf_file(6, 2_822_400, 64, dsd_planes_51),
        "valid DSD64 5.1-channel DSF with last-block padding",
    )
    cases["valid_dsd64_51.dff"] = (
        dff_raw_file(6, 2_822_400, dsd_planes_51),
        "valid DSD64 5.1-channel raw DSDIFF",
    )
    fate_dst = FATE_DST.read_bytes()
    cases["valid_dsd64_stereo.dsf"] = (
        dsf,
        "valid DSD64 stereo DSF with last-block padding",
    )
    cases["valid_dsd64_stereo.dff"] = (
        dff,
        "valid DSD64 stereo raw DSDIFF",
    )
    cases["valid_dst_fate.dff"] = (
        fate_dst,
        "valid 10-frame DST-compressed DSDIFF (FATE reference sample)",
    )
    bad_rate = bytearray(dsf)
    struct.pack_into("<I", bad_rate, 56, 12_345)
    cases["dsd-dsf-bad-rate.dsf"] = (bytes(bad_rate), "DSF with unsupported 12345 Hz DSD rate")
    bad_bits = bytearray(dsf)
    struct.pack_into("<I", bad_bits, 60, 8)
    cases["dsd-dsf-bad-bits.dsf"] = (bytes(bad_bits), "DSF declared as 8-bit instead of 1-bit DSD")
    mismatch = bytearray(dsf)
    struct.pack_into("<I", mismatch, 52, 6)
    cases["dsd-dsf-channel-mismatch.dsf"] = (
        bytes(mismatch),
        "DSF channel count does not match its channel type",
    )
    bad_channel_type = bytearray(dsf)
    struct.pack_into("<I", bad_channel_type, 48, 8)
    cases["dsd-dsf-bad-channel-type.dsf"] = (
        bytes(bad_channel_type),
        "DSF with an undefined channel type",
    )
    cases["dsd-dsf-truncated.dsf"] = (dsf[:-5], "truncated DSF data payload")
    trailing = bytearray(dsf + b"garbage")
    struct.pack_into("<Q", trailing, 12, len(trailing))
    cases["dsd-dsf-trailing.dsf"] = (
        bytes(trailing),
        "DSF with undeclared trailing bytes after data",
    )
    missing_prop = bytearray(dff)
    prop_position = find_bytes(missing_prop, b"PROP", 16)
    missing_prop[prop_position : prop_position + 4] = b"XXXX"
    cases["dsd-dff-missing-prop.dff"] = (
        bytes(missing_prop),
        "DSDIFF without a PROP chunk",
    )
    bad_compression = bytearray(dff)
    cmpr_position = find_bytes(bad_compression, b"CMPR", 16)
    bad_compression[cmpr_position + 12 : cmpr_position + 16] = b"ABC "
    cases["dsd-dff-bad-compression.dff"] = (
        bytes(bad_compression),
        "DSDIFF with unknown compression tag",
    )
    bad_channel_id = bytearray(dff)
    id_position = find_bytes(bad_channel_id, b"SLFT", 16)
    bad_channel_id[id_position : id_position + 4] = b"XXXX"
    cases["dsd-dff-bad-channel-id.dff"] = (
        bytes(bad_channel_id),
        "DSDIFF with an unknown CHNL channel identifier",
    )
    duplicate_channel = bytearray(dff)
    id_position = find_bytes(duplicate_channel, b"SRGT", 16)
    duplicate_channel[id_position : id_position + 4] = b"SLFT"
    cases["dsd-dff-duplicate-channel.dff"] = (
        bytes(duplicate_channel),
        "DSDIFF CHNL repeats the stereo left channel identifier",
    )
    too_many = bytearray(dff)
    count_position = find_bytes(too_many, b"CHNL", 16) + 12
    too_many[count_position : count_position + 2] = struct.pack(">H", 9)
    cases["dsd-dff-too-many-channels.dff"] = (
        bytes(too_many),
        "DSDIFF CHNL declares more than 8 channels",
    )
    cases["dsd-dff-truncated.dff"] = (dff[:-1], "truncated DSDIFF FORM")
    cases["dsd-dff-trailing.dff"] = (dff + b"\x00", "DSDIFF with trailing byte after FORM")
    bad_count = bytearray(fate_dst)
    frte_position = find_bytes(bad_count, b"FRTE", 16)
    bad_count[frte_position + 12 : frte_position + 16] = struct.pack(">I", 99)
    cases["dsd-dff-dst-count-mismatch.dff"] = (
        bytes(bad_count),
        "DST FRTE frame count does not match DSTF count",
    )
    bad_dst_chunk = bytearray(b"FRTE" + struct.pack(">Q", 6) + struct.pack(">IH", 1, 75))
    bad_dst_chunk += dff_chunk(b"DSTF", b"\x00")
    bad_dst = dff_file(
        [
            (b"FVER", struct.pack(">I", 0x01050000)),
            (b"PROP", dff_prop(2_822_400, 2, b"DST ")),
            (b"DST ", bytes(bad_dst_chunk)),
        ]
    )
    cases["dsd-dff-dst-corrupt-frame.dff"] = (
        bad_dst,
        "DST frame too short to decode; strict layer must fail, not silence",
    )

    for name, (payload, _description) in cases.items():
        assert payload is not None and name
    return cases


CORPUS_SEEDS = [
    "valid_16b_mono.flac",
    "valid_96k_24b_stereo.flac",
    "valid_48k_16b_stereo.wav",
    "valid_wav64_16b.w64",
    "w64-truncated.w64",
    "w64-chunk-past-end.w64",
    "w64-duplicate-fmt.w64",
    "flac-corrupt-audio.flac",
    "flac-truncated.flac",
    "flac-zero-md5.flac",
    "flac-bad-streaminfo-rate.flac",
    "flac-many-metadata-blocks.flac",
    "flac-midstream-rate.flac",
    "wav-float.wav",
    "wav-truncated.wav",
    "wav-duplicate-data.wav",
    "wav-extensible-bad-guid.wav",
    "valid_48k_16b_stereo.wv",
    "valid_96k_24b_stereo.wv",
    "valid_32bit_48k_stereo.flac",
    "valid_32bit_48k_stereo.wv",
    "valid_float32_48k_stereo.wv",
    "wv-float-nan.wv",
    "wv-corrupt-crc.wv",
    "wv-truncated.wv",
    "wv-hybrid.wv",
    "wv-huge-block.wv",
    "valid_48k_16b_stereo.ape",
    "valid_96k_24b_stereo.ape",
    "valid_old_era_silent.ape",
    "ape-corrupt-crc.ape",
    "ape-truncated.ape",
    "ape-huge-header.ape",
    "valid_pcm32.wav",
    "valid_float32.wav",
    "valid_rf64_16b.wav",
    "valid_aiff_16b.aiff",
    "valid_aifc_fl32.aifc",
    "valid_alac_44k_16b_mono.m4a",
    "valid_alac_96k_24b_stereo.m4a",
    "valid_51_wav.wav",
    "valid_51_flac.flac",
    "valid_51_alac.m4a",
    "valid_51_aiff.aiff",
    "valid_51_wavpack.wv",
    "wv-channel-info-mismatch.wv",
    "wv-missing-channel-info.wv",
    "valid_dsd64_wavpack_tone.wv",
    "valid_dsd64_wavpack_stored.wv",
    "valid_dsd512_wavpack.wv",
    "valid_dsd64_wavpack_51.wv",
    "wv-dsd-multichannel.wv",
    "wv-dsd-multichannel-missing-info.wv",
    "wv-dsd-bad-rate.wv",
    "wv-dsd-bad-mode.wv",
    "wv-dsd-corrupt.wv",
    "wv-dsd-float-flag.wv",
    "valid_caf_pcm_16b.caf",
    "valid_caf_alac.caf",
    "valid_caf_aac.caf",
    "valid_caf_mp3.caf",
    "valid_caf_opus.caf",
    "valid_caf_opus_51.caf",
    "valid_tta_22k_16b_stereo.tta",
    "valid_tta_51_48k_16b.tta",
    "tta-bad-header-crc.tta",
    "valid_shn_44k_16b_stereo.shn",
    "valid_shn_48k_16b_qlpc.shn",
    "valid_shn_22k_8b_mono.shn",
    "valid_shn_44k_16b_aiff.shn",
    "shn-bad-version.shn",
    "shn-bad-skipbytes.shn",
    "shn-lossy-bitshift.shn",
    "shn-bad-command.shn",
    "caf-bad-channels.caf",
    "caf-pakt-mismatch.caf",
    "caf-aac-missing-kuki.caf",
    "caf-aac-pakt-mismatch.caf",
    "caf-opus-channels.caf",
    "caf-opus-truncated.caf",
    "alac-bad-bit-depth.m4a",
    "alac-stts-mismatch.m4a",
    "alac-truncated.m4a",
    "wav-float-nan.wav",
    "aiff-bad-compression.aifc",
    "valid_lossy_tone.mp3",
    "valid_lossy_tone.m4a",
    "valid_lossy_tone.opus",
    "lossy-mp3-truncated.mp3",
    "lossy-aac-truncated.m4a",
    "lossy-opus-truncated.opus",
    "valid_dsd64_stereo.dsf",
    "valid_dsd64_stereo.dff",
    "valid_dsd64_51.dsf",
    "valid_dsd64_51.dff",
    "valid_dst_fate.dff",
    "dsd-dsf-bad-rate.dsf",
    "dsd-dsf-truncated.dsf",
    "dsd-dff-missing-prop.dff",
    "dsd-dff-dst-count-mismatch.dff",
    "dsd-dff-dst-corrupt-frame.dff",
]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--corpus-dir", type=Path)
    args = parser.parse_args()

    args.output.mkdir(parents=True, exist_ok=True)
    cases = build_cases()
    manifest = {
        "generator": "p3_bad_fixtures.py",
        "sources": {
            "flac16": str(FLAC_16.relative_to(ROOT)),
            "flac24": str(FLAC_24.relative_to(ROOT)),
            "wavpack16": str(WAVPACK_16.relative_to(ROOT)),
            "wavpack24": str(WAVPACK_24.relative_to(ROOT)),
            "ape16": str(APE_16.relative_to(ROOT)),
            "ape24": str(APE_24.relative_to(ROOT)),
            "alac16": str(ALAC_16.relative_to(ROOT)),
            "alac24": str(ALAC_24.relative_to(ROOT)),
            "multi_wav": str(MULTI_WAV.relative_to(ROOT)),
            "multi_flac": str(MULTI_FLAC.relative_to(ROOT)),
            "multi_alac": str(MULTI_ALAC.relative_to(ROOT)),
            "multi_aiff": str(MULTI_AIFF.relative_to(ROOT)),
            "multi_wavpack": str(MULTI_WAVPACK.relative_to(ROOT)),
            "caf_lpcm": str(CAF_LPCM.relative_to(ROOT)),
            "caf_alac": str(CAF_ALAC.relative_to(ROOT)),
            "caf_aac": str(CAF_AAC.relative_to(ROOT)),
            "caf_mp3": str(CAF_MP3.relative_to(ROOT)),
            "caf_opus": str(CAF_OPUS.relative_to(ROOT)),
            "caf_opus_51": str(CAF_OPUS_51.relative_to(ROOT)),
            "tta_16": str(TTA_16.relative_to(ROOT)),
            "tta_24": str(TTA_24.relative_to(ROOT)),
            "tta_51": str(TTA_51.relative_to(ROOT)),
            "shn_stereo": str(SHN_STEREO.relative_to(ROOT)),
            "shn_qlpc": str(SHN_QLPC.relative_to(ROOT)),
            "shn_u8": str(SHN_U8.relative_to(ROOT)),
            "shn_aiff": str(SHN_AIFF.relative_to(ROOT)),
            "dsd_wv_tone": str(DSD_WV_TONE.relative_to(ROOT)),
            "dsd_wv_stored": str(DSD_WV_STORED.relative_to(ROOT)),
            "dsd_wv_512": str(DSD_WV_512.relative_to(ROOT)),
            "dsd_wv_mc4": str(DSD_WV_MC4.relative_to(ROOT)),
            "dsd_wv_51": str(DSD_WV_51.relative_to(ROOT)),
            "flac32": str(FLAC_32.relative_to(ROOT)),
            "wv32": str(WV_32.relative_to(ROOT)),
            "wv_f32": str(WV_F32.relative_to(ROOT)),
            "wv_f32_nan": str(WV_F32_NAN.relative_to(ROOT)),
            "lossy_mp3": str(LOSSY_MP3.relative_to(ROOT)),
            "lossy_aac": str(LOSSY_AAC.relative_to(ROOT)),
            "lossy_opus": str(LOSSY_OPUS.relative_to(ROOT)),
            "fate_dst": str(FATE_DST.relative_to(ROOT)),
        },
        "cases": [],
    }
    for name, (payload, description) in sorted(cases.items()):
        path = args.output / name
        path.write_bytes(payload)
        manifest["cases"].append(
            {
                "name": name,
                "bytes": len(payload),
                "sha256": hashlib.sha256(payload).hexdigest(),
                "description": description,
            }
        )
        if args.corpus_dir is not None and name in CORPUS_SEEDS:
            args.corpus_dir.mkdir(parents=True, exist_ok=True)
            (args.corpus_dir / name).write_bytes(payload)
    (args.output / "manifest.json").write_text(
        json.dumps(manifest, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
    )
    print(f"wrote {len(cases)} fixtures to {args.output}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
