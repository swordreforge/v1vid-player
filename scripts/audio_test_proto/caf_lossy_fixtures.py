#!/usr/bin/env python3
"""Generate deterministic lossy-CAF strict-layer fixtures from tracked sources.

The fixtures wrap the existing tracked read-only lossy samples in CAF
containers without any private or real-library files:

* AAC: `fuzz/corpus/pipeline/tone.m4a` raw AAC packets + AudioSpecificConfig
  from its ES descriptor; the edit list (priming 1024, valid duration 19200)
  is written into the CAF packet table.
* MP3: `fuzz/corpus/pipeline/tone.mp3` audio frames (the Xing/Info header
  frame is omitted) with the LAME encoder delay/padding written to the packet
  table.
* Opus: `fuzz/corpus/pipeline/tone.opus` and
  `crates/v1vid-core/tests/fixtures/opus_5_1.opus` Opus packets + OpusHead;
  the Ogg granule/pre-skip values become the CAF packet table priming and
  remainder, and multichannel Opus keeps its mapping family 1 layout.
"""

from __future__ import annotations

import argparse
import struct
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
AAC_SOURCE = ROOT / "fuzz/corpus/pipeline/tone.m4a"
MP3_SOURCE = ROOT / "fuzz/corpus/pipeline/tone.mp3"
OPUS_SOURCE = ROOT / "fuzz/corpus/pipeline/tone.opus"
OPUS_51_SOURCE = ROOT / "crates/v1vid-core/tests/fixtures/opus_5_1.opus"


def caf_chunk(tag: bytes, payload: bytes) -> bytes:
    return tag + struct.pack(">q", len(payload)) + payload


def caf_desc(rate: int, fmt: bytes, flags: int, bpp: int, fpp: int, channels: int, bits: int) -> bytes:
    return struct.pack(">d", float(rate)) + fmt + struct.pack(">IIIII", flags, bpp, fpp, channels, bits)


def varint(value: int) -> bytes:
    out = bytearray([value & 0x7F])
    value >>= 7
    while value:
        out.insert(0, 0x80 | (value & 0x7F))
        value >>= 7
    return bytes(out)


def caf_file(
    *,
    rate: int,
    fmt: bytes,
    flags: int,
    fpp: int,
    channels: int,
    kuki: bytes | None,
    entries: list[tuple[int, int]],
    priming: int,
    remainder: int,
    valid_frames: int,
    data: bytes,
) -> bytes:
    assert entries
    assert priming + valid_frames + remainder == sum(frames for _, frames in entries)
    assert sum(size for size, _ in entries) == len(data)
    out = bytearray(b"caff\x00\x01\x00\x00")
    out += caf_chunk(b"desc", caf_desc(rate, fmt, flags, 0, fpp, channels, 0))
    if kuki is not None:
        out += caf_chunk(b"kuki", kuki)
    out += caf_chunk(b"data", b"\0\0\0\0" + data)
    pakt = struct.pack(">qqii", len(entries), valid_frames, priming, remainder)
    for size, frames in entries:
        pakt += varint(size)
        if fpp == 0:
            pakt += varint(frames)
    out += caf_chunk(b"pakt", pakt)
    return bytes(out)


def boxes(data: bytes, start: int, end: int):
    position = start
    while position + 8 <= end:
        size = struct.unpack_from(">I", data, position)[0]
        kind = data[position + 4 : position + 8]
        header = 8
        if size == 1:
            size = struct.unpack_from(">Q", data, position + 8)[0]
            header = 16
        elif size == 0:
            size = end - position
        if size < header or position + size > end:
            break
        yield kind, position + header, position + size
        position += size


def find_boxes(data: bytes, wanted: set[bytes]):
    found = []

    def walk(start: int, end: int) -> None:
        for kind, payload, box_end in boxes(data, start, end):
            if kind in wanted:
                found.append((kind, payload, box_end))
            if kind in (b"moov", b"trak", b"mdia", b"minf", b"stbl", b"udta", b"edts"):
                walk(payload, box_end)
            elif kind == b"meta":
                walk(payload + 4, box_end)
            elif kind == b"stsd":
                entry_data = data[payload + 8 : box_end]
                entry_size = struct.unpack_from(">I", entry_data, 0)[0]
                for child in boxes(data, payload + 8 + 36, payload + 8 + entry_size):
                    if child[0] in wanted:
                        found.append(child)

    walk(0, len(data))
    return found


def read_descriptor(data: bytes, position: int) -> tuple[int, bytes, int]:
    tag = data[position]
    position += 1
    length = 0
    for _ in range(4):
        byte = data[position]
        position += 1
        length = (length << 7) | (byte & 0x7F)
        if not byte & 0x80:
            break
    else:
        raise ValueError("unterminated descriptor length")
    if position + length > len(data):
        raise ValueError("descriptor runs past data")
    return tag, data[position : position + length], position + length


def extract_m4a_asc(esds: bytes) -> bytes:
    payload = esds[4:] if esds[:4] == b"\0\0\0\0" else esds
    tag, body, _ = read_descriptor(payload, 0)
    assert tag == 0x03
    flags = body[2]
    pos = 3
    if flags & 0x80:
        pos += 2
    if flags & 0x40:
        pos += 1 + body[pos]
    if flags & 0x20:
        pos += 2
    while pos < len(body):
        tag, payload, pos = read_descriptor(body, pos)
        if tag == 0x04:
            assert payload[0] in (0x40, 0x66, 0x67, 0x68)
            nested = 13
            while nested < len(payload):
                ntag, npayload, nested = read_descriptor(payload, nested)
                if ntag == 0x05:
                    return npayload
    raise ValueError("no AudioSpecificConfig")


def parse_m4a(path: Path):
    data = path.read_bytes()
    wanted = {b"stsd", b"esds", b"stsz", b"stco", b"stsc", b"stts", b"mvhd", b"mdhd", b"elst"}
    found = {kind: (payload, end) for kind, payload, end in find_boxes(data, wanted)}
    esds = data[found[b"esds"][0] : found[b"esds"][1]]
    extract_m4a_asc(esds)
    kuki = esds[4:] if esds[:4] == b"\0\0\0\0" else esds
    stsz, end = found[b"stsz"]
    sample_size, sample_count = struct.unpack_from(">II", data, stsz + 4)
    sizes = (
        [sample_size] * sample_count
        if sample_size
        else list(struct.unpack_from(f">{sample_count}I", data, stsz + 12))
    )
    stco, _ = found[b"stco"]
    chunk_count = struct.unpack_from(">I", data, stco + 4)[0]
    offsets = list(struct.unpack_from(f">{chunk_count}I", data, stco + 8))
    stsc, _ = found[b"stsc"]
    sc_count = struct.unpack_from(">I", data, stsc + 4)[0]
    sc_entries = [
        struct.unpack_from(">III", data, stsc + 8 + index * 12)
        for index in range(sc_count)
    ]
    chunks = []
    sample_index = 0
    for chunk_number in range(1, chunk_count + 1):
        active = sc_entries[0][1]
        for first_chunk, samples_per_chunk, _ in sc_entries:
            if first_chunk <= chunk_number:
                active = samples_per_chunk
            else:
                break
        cursor = offsets[chunk_number - 1]
        for _ in range(active):
            size = sizes[sample_index]
            chunks.append(data[cursor : cursor + size])
            cursor += size
            sample_index += 1
    assert sample_index == sample_count
    stts, _ = found[b"stts"]
    entry_count = struct.unpack_from(">I", data, stts + 4)[0]
    durations = []
    for index in range(entry_count):
        count, delta = struct.unpack_from(">II", data, stts + 8 + index * 8)
        durations.extend([delta] * count)
    assert len(durations) == sample_count
    assert len(set(durations)) == 1
    fpp = durations[0]
    raw_frames = sample_count * fpp
    mvhd, _ = found[b"mvhd"]
    mvhd_version = data[mvhd]
    movie_timescale = struct.unpack_from(
        ">I", data, mvhd + (20 if mvhd_version else 12)
    )[0]
    mdhd, _ = found[b"mdhd"]
    mdhd_version = data[mdhd]
    media_timescale = struct.unpack_from(
        ">I", data, mdhd + (20 if mdhd_version else 12)
    )[0]
    elst, _ = found[b"elst"]
    assert data[elst] == 0 and struct.unpack_from(">I", data, elst + 4)[0] == 1
    segment_duration, media_time = struct.unpack_from(">Ii", data, elst + 8)
    valid_frames = segment_duration * media_timescale // movie_timescale
    priming = media_time
    remainder = raw_frames - priming - valid_frames
    assert remainder >= 0
    stsd_payload, _ = found[b"stsd"]
    entry_start = stsd_payload + 8
    audio_channels = struct.unpack_from(">H", data, entry_start + 8 + 16)[0]
    return media_timescale, audio_channels, fpp, kuki, chunks, priming, remainder, valid_frames


def parse_mp3(path: Path):
    data = path.read_bytes()
    position = 0
    while data[position : position + 3] == b"ID3":
        size = (
            ((data[position + 6] & 0x7F) << 21)
            | ((data[position + 7] & 0x7F) << 14)
            | ((data[position + 8] & 0x7F) << 7)
            | (data[position + 9] & 0x7F)
        )
        position += 10 + size
    frames = []
    sample_rates = [44100, 48000, 32000]
    bitrates = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0]
    rate = None
    channels = None
    while position + 4 <= len(data):
        header = struct.unpack_from(">I", data, position)[0]
        if (header >> 21) & 0x7FF != 0x7FF:
            raise ValueError(f"invalid MP3 frame sync at {position}")
        version = (header >> 19) & 3
        layer = (header >> 17) & 3
        bitrate_index = (header >> 12) & 0xF
        rate_index = (header >> 10) & 3
        padding = (header >> 9) & 1
        mode = (header >> 6) & 3
        assert version == 3 and layer == 1 and rate_index < 3 and bitrate_index not in (0, 15)
        rate = sample_rates[rate_index]
        channels = 1 if mode == 3 else 2
        size = 144000 * bitrates[bitrate_index] // rate + padding
        frames.append(data[position : position + size])
        position += size
    assert position == len(data)
    first = frames[0]
    tag_position = first.find(b"Info")
    if tag_position < 0:
        tag_position = first.find(b"Xing")
    assert tag_position >= 0
    flags = struct.unpack_from(">I", first, tag_position + 4)[0]
    cursor = tag_position + 8
    if flags & 0x1:
        cursor += 4
    if flags & 0x2:
        cursor += 4
    if flags & 0x4:
        cursor += 100
    if flags & 0x8:
        cursor += 4
    encoder = first[cursor : cursor + 9]
    trim = int.from_bytes(first[cursor + 21 : cursor + 24], "big")
    assert encoder[:4] in (b"LAME", b"Lavf", b"Lavc")
    delay = 528 + 1 + (trim >> 12)
    padding = max(0, (trim & 0xFFF) - 529)
    audio_frames = frames[1:]
    raw = len(audio_frames) * 1152
    valid = raw - delay - padding
    assert valid > 0
    return rate, channels, audio_frames, delay, padding, valid


def parse_ogg_opus(path: Path):
    data = path.read_bytes()
    position = 0
    packets = []
    current = bytearray()
    last_granule = 0
    while position < len(data):
        if data[position : position + 4] != b"OggS":
            raise ValueError("invalid Ogg page")
        last_granule = struct.unpack_from("<q", data, position + 6)[0]
        segments = data[position + 26]
        cursor = position + 27
        lacing = data[cursor : cursor + segments]
        cursor += segments
        for length in lacing:
            current += data[cursor : cursor + length]
            cursor += length
            if length < 255:
                packets.append(bytes(current))
                current.clear()
        position = cursor
    assert position == len(data)
    assert packets[0].startswith(b"OpusHead")
    assert packets[1].startswith(b"OpusTags")
    audio = packets[2:]
    head = packets[0]
    channels = head[9]
    pre_skip = struct.unpack_from("<H", head, 10)[0]
    frame_durations = [
        *([10, 20, 40, 60] * 4),
        *([2.5, 5, 10, 20] * 4),
    ]
    frames = []
    for packet in audio:
        toc = packet[0]
        config = toc >> 3
        code = toc & 3
        count = {0: 1, 1: 2, 2: 2}.get(code, packet[1] & 0x3F)
        frames.append(int(count * frame_durations[config] * 48))
    raw = sum(frames)
    valid = last_granule - pre_skip
    priming = pre_skip
    remainder = raw - last_granule
    assert valid > 0 and remainder >= 0 and priming + valid + remainder == raw
    return channels, head, audio, frames, priming, remainder, valid


def generate(output_dir: Path) -> list[Path]:
    output_dir.mkdir(parents=True, exist_ok=True)
    written = []

    rate, channels, fpp, kuki, packets, priming, remainder, valid = parse_m4a(AAC_SOURCE)
    entries = [(len(packet), fpp) for packet in packets]
    caf = caf_file(
        rate=rate,
        fmt=b"aac ",
        flags=2,
        fpp=fpp,
        channels=channels,
        kuki=kuki,
        entries=entries,
        priming=priming,
        remainder=remainder,
        valid_frames=valid,
        data=b"".join(packets),
    )
    path = output_dir / "caf_aac_48k_stereo.caf"
    path.write_bytes(caf)
    written.append(path)

    rate, channels, packets, priming, remainder, valid = parse_mp3(MP3_SOURCE)
    entries = [(len(packet), 1152) for packet in packets]
    caf = caf_file(
        rate=rate,
        fmt=b".mp3",
        flags=0,
        fpp=1152,
        channels=channels,
        kuki=None,
        entries=entries,
        priming=priming,
        remainder=remainder,
        valid_frames=valid,
        data=b"".join(packets),
    )
    path = output_dir / "caf_mp3_48k_stereo.caf"
    path.write_bytes(caf)
    written.append(path)

    for source, name in [
        (OPUS_SOURCE, "caf_opus_48k_stereo.caf"),
        (OPUS_51_SOURCE, "caf_opus_51_48k.caf"),
    ]:
        channels, head, packets, frames, priming, remainder, valid = parse_ogg_opus(source)
        entries = list(zip((len(packet) for packet in packets), frames))
        caf = caf_file(
            rate=48000,
            fmt=b"opus",
            flags=0,
            fpp=0,
            channels=channels,
            kuki=head,
            entries=entries,
            priming=priming,
            remainder=remainder,
            valid_frames=valid,
            data=b"".join(packets),
        )
        path = output_dir / name
        path.write_bytes(caf)
        written.append(path)
    return written


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--output-dir",
        type=Path,
        default=ROOT / "crates/v1vid-core/tests/fixtures/audio_test",
    )
    args = parser.parse_args()
    for path in generate(args.output_dir):
        print(f"wrote {path} ({path.stat().st_size} bytes)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
