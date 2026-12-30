#!/usr/bin/env python3
"""Generate deterministic Shorten (.shn) fixtures from synthetic PCM.

The stream writer implements only the public v2/v3 integer algorithm
(DIFF0..3/QLPC/ZERO/VERBATIM/BLOCKSIZE/QUIT) with a deterministic
synthetic PCM source, so the fixtures carry no external or private audio.
"""

from __future__ import annotations

import argparse
import math
import struct
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

FN_DIFF0 = 0
FN_DIFF1 = 1
FN_DIFF2 = 2
FN_DIFF3 = 3
FN_QUIT = 4
FN_BLOCKSIZE = 5
FN_QLPC = 7
FN_ZERO = 8
FN_VERBATIM = 9


class BitWriter:
    def __init__(self) -> None:
        self.out = bytearray()
        self.current = 0
        self.bits = 0
        self.total_bits = 0

    def write_bit(self, bit: int) -> None:
        self.current = (self.current << 1) | (bit & 1)
        self.bits += 1
        self.total_bits += 1
        if self.bits == 8:
            self.out.append(self.current)
            self.current = 0
            self.bits = 0

    def write_bits(self, value: int, count: int) -> None:
        for shift in range(count - 1, -1, -1):
            self.write_bit((value >> shift) & 1)

    def write_uvar(self, value: int, k: int) -> None:
        zeros = value >> k
        for _ in range(zeros):
            self.write_bit(0)
        self.write_bit(1)
        if k:
            self.write_bits(value & ((1 << k) - 1), k)

    def write_svar(self, value: int, k: int) -> None:
        folded = value * 2 if value >= 0 else (-value) * 2 - 1
        self.write_uvar(folded, k + 1)

    def write_ulong(self, value: int) -> None:
        width = value.bit_length()
        self.write_uvar(width, 2)
        self.write_uvar(value, width)

    def write_verbatim(self, data: bytes) -> None:
        self.write_uvar(FN_VERBATIM, 2)
        self.write_uvar(len(data), 5)
        for byte in data:
            self.write_uvar(byte, 8)

    def finish_word_aligned(self) -> bytes:
        # The stream proper ends at QUIT, followed by a stop bit and zero
        # padding to a 32-bit word (body offsets start after the version byte).
        self.write_bit(1)
        while self.total_bits % 32:
            self.write_bit(0)
        if self.bits:
            self.current <<= 8 - self.bits
            self.out.append(self.current)
            self.current = 0
            self.bits = 0
        return bytes(self.out)


def trunc_div(value: int, divisor: int) -> int:
    quotient = abs(value) // divisor
    return quotient if value >= 0 else -quotient


def energy_for(residuals: list[int]) -> int:
    folded = [2 * r if r >= 0 else (-r) * 2 - 1 for r in residuals]
    maximum = max(folded, default=0)
    bits = maximum.bit_length()
    return max(0, bits - 1)


class ShortenEncoder:
    def __init__(
        self,
        *,
        version: int,
        filetype: int,
        channels: int,
        blocksize: int,
        max_lpc_order: int,
        mean_blocks: int,
    ) -> None:
        self.version = version
        self.filetype = filetype
        self.channels = channels
        self.blocksize = blocksize
        self.max_lpc_order = max_lpc_order
        self.mean_blocks = mean_blocks
        self.nwrap = max(3, max_lpc_order)
        self.start_mean = 128 if filetype == 2 else 0
        self.writer = BitWriter()
        self.history = [[0] * self.nwrap for _ in range(channels)]
        self.means = [
            [self.start_mean] * mean_blocks if mean_blocks else []
            for _ in range(channels)
        ]
        self.current_blocksize = blocksize
        self.channel = 0

    def write_header(self) -> None:
        self.writer.write_ulong(self.filetype)
        self.writer.write_ulong(self.channels)
        self.writer.write_ulong(self.blocksize)
        self.writer.write_ulong(self.max_lpc_order)
        self.writer.write_ulong(self.mean_blocks)
        self.writer.write_ulong(0)

    def mean_estimate(self, channel: int) -> int:
        if not self.mean_blocks:
            return self.start_mean
        slots = self.means[channel]
        total = len(slots) // 2 + sum(slots)
        return trunc_div(total, len(slots))

    def record_mean(self, channel: int, block: list[int]) -> None:
        if not self.mean_blocks:
            return
        total = len(block) // 2 + sum(block)
        mean = trunc_div(total, len(block))
        slots = self.means[channel]
        slots.pop(0)
        slots.append(mean)

    def past(self, block: list[int], channel: int, index: int, lag: int) -> int:
        position = index - lag - 1
        if position >= 0:
            return block[position]
        return self.history[channel][-position - 1]

    def update_history(self, channel: int, block: list[int]) -> None:
        newest = list(reversed(block[-self.nwrap :]))
        if len(newest) < self.nwrap:
            newest += self.history[channel][: self.nwrap - len(newest)]
        self.history[channel] = newest

    def commit(self, channel: int, block: list[int]) -> None:
        self.record_mean(channel, block)
        self.update_history(channel, block)
        self.channel = (self.channel + 1) % self.channels

    def write_fixed(self, channel: int, block: list[int], command: int) -> None:
        mean = self.mean_estimate(channel) if command == FN_DIFF0 else 0
        residuals = []
        for index, sample in enumerate(block):
            if command == FN_DIFF0:
                prediction = mean
            elif command == FN_DIFF1:
                prediction = self.past(block, channel, index, 0)
            elif command == FN_DIFF2:
                a = self.past(block, channel, index, 0)
                b = self.past(block, channel, index, 1)
                prediction = 2 * a - b
            else:
                a = self.past(block, channel, index, 0)
                b = self.past(block, channel, index, 1)
                c = self.past(block, channel, index, 2)
                prediction = 3 * (a - b) + c
            residuals.append(sample - prediction)
        energy = energy_for(residuals)
        assert energy <= 30
        self.writer.write_uvar(command, 2)
        self.writer.write_uvar(energy, 3)
        for residual in residuals:
            self.writer.write_svar(residual, energy)
        self.commit(channel, block)

    def write_qlpc(
        self,
        channel: int,
        block: list[int],
        coefficients: list[int],
    ) -> None:
        order = len(coefficients)
        mean = self.mean_estimate(channel)
        if mean:
            for index in range(order):
                self.history[channel][index] -= mean
        residuals = []
        for index, sample in enumerate(block):
            total = 32
            for lag, coefficient in enumerate(coefficients):
                total += coefficient * self.past(block, channel, index, lag)
            prediction = (total >> 5) + mean
            residuals.append(sample - prediction)
        energy = energy_for(residuals)
        assert energy <= 30
        self.writer.write_uvar(FN_QLPC, 2)
        self.writer.write_uvar(energy, 3)
        self.writer.write_uvar(order, 2)
        for coefficient in coefficients:
            self.writer.write_svar(coefficient, 5)
        for residual in residuals:
            self.writer.write_svar(residual, energy)
        self.commit(channel, block)

    def write_zero(self, channel: int, block: list[int]) -> None:
        assert all(sample == 0 for sample in block)
        self.writer.write_uvar(FN_ZERO, 2)
        self.commit(channel, block)

    def write_block(
        self,
        channel: int,
        block: list[int],
        *,
        mode: str,
        coefficients: list[int] | None = None,
    ) -> None:
        if all(sample == 0 for sample in block):
            self.write_zero(channel, block)
        elif mode == "diff0":
            self.write_fixed(channel, block, FN_DIFF0)
        elif mode == "diff1":
            self.write_fixed(channel, block, FN_DIFF1)
        elif mode == "diff2":
            self.write_fixed(channel, block, FN_DIFF2)
        elif mode == "diff3":
            self.write_fixed(channel, block, FN_DIFF3)
        elif mode == "qlpc":
            assert coefficients
            self.write_qlpc(channel, block, coefficients)
        else:
            raise ValueError(mode)

    def set_blocksize(self, size: int) -> None:
        if size == self.current_blocksize:
            return
        self.writer.write_uvar(FN_BLOCKSIZE, 2)
        self.writer.write_ulong(size)
        self.current_blocksize = size

    def finish(self) -> bytes:
        self.writer.write_uvar(FN_QUIT, 2)
        body = self.writer.finish_word_aligned()
        return b"ajkg" + bytes([self.version]) + body


def lcg_samples(
    frames: int,
    channels: int,
    bits: int,
    seed: int,
) -> list[list[int]]:
    state = seed & 0xFFFF_FFFF
    planes = [[] for _ in range(channels)]
    for _ in range(frames):
        for plane in planes:
            state = (state * 1_664_525 + 1_013_904_223) & 0xFFFF_FFFF
            if bits == 16:
                value = (state >> 16) - 0x8000
            elif bits == 8:
                value = (state >> 24) & 0xFF
            else:  # pragma: no cover - fixture generator guard
                raise ValueError(bits)
            plane.append(value)
    return planes


def wav_header(rate: int, channels: int, bits: int, data_len: int) -> bytes:
    block_align = channels * (bits // 8)
    return (
        b"RIFF"
        + struct.pack("<I", 36 + data_len)
        + b"WAVEfmt "
        + struct.pack(
            "<IHHIIHH",
            16,
            1,
            channels,
            rate,
            rate * block_align,
            block_align,
            bits,
        )
        + b"data"
        + struct.pack("<I", data_len)
    )


def aiff_extended80(rate: int) -> bytes:
    exponent = int(math.floor(math.log2(rate)))
    biased = 16383 + exponent
    mantissa = rate << (63 - exponent)
    return struct.pack(">HQ", biased, mantissa)


def aiff_stored_header(rate: int, channels: int, bits: int, frames: int) -> bytes:
    comm = struct.pack(">HIH", channels, frames, bits) + aiff_extended80(rate)
    ssnd_size = 8 + frames * channels * (bits // 8)
    body_len = 4 + (8 + len(comm)) + (8 + 8 + frames * channels * (bits // 8))
    return (
        b"FORM"
        + struct.pack(">I", body_len)
        + b"AIFF"
        + b"COMM"
        + struct.pack(">I", len(comm))
        + comm
        + b"SSND"
        + struct.pack(">I", ssnd_size)
    )


def encode_blocks(
    encoder: ShortenEncoder,
    planes: list[list[int]],
    *,
    modes: list[tuple[str, list[int] | None]],
) -> None:
    frames = len(planes[0])
    rounds = (frames + encoder.blocksize - 1) // encoder.blocksize or 1
    for round_index in range(rounds):
        start = round_index * encoder.blocksize
        end = min(start + encoder.blocksize, frames)
        size = end - start
        if size == 0:
            break
        encoder.set_blocksize(size)
        mode, coefficients = modes[round_index % len(modes)]
        for channel in range(encoder.channels):
            encoder.write_block(
                channel,
                planes[channel][start:end],
                mode=mode,
                coefficients=coefficients,
            )


def build_stereo_44k() -> bytes:
    frames = 12_345
    planes = lcg_samples(frames, 2, 16, 0x1234_5678)
    for channel in range(2):
        for index in range(5 * 256, 6 * 256):
            planes[channel][index] = 0
    encoder = ShortenEncoder(
        version=2,
        filetype=5,
        channels=2,
        blocksize=256,
        max_lpc_order=0,
        mean_blocks=4,
    )
    encoder.write_header()
    encoder.writer.write_verbatim(wav_header(44_100, 2, 16, frames * 2 * 2))
    encode_blocks(encoder, planes, modes=[("diff0", None), ("diff1", None), ("diff2", None), ("diff3", None)])
    return encoder.finish()


def build_mono_48k_qlpc() -> bytes:
    frames = 1_280
    planes = lcg_samples(frames, 1, 16, 0x2468_ACE0)
    for index in range(3 * 256, 4 * 256):
        planes[0][index] = 0
    encoder = ShortenEncoder(
        version=2,
        filetype=5,
        channels=1,
        blocksize=256,
        max_lpc_order=2,
        mean_blocks=0,
    )
    encoder.write_header()
    encoder.writer.write_verbatim(wav_header(48_000, 1, 16, frames * 2))
    modes = [
        ("qlpc", [32]),
        ("diff3", None),
        ("qlpc", [40, -8]),
        ("zero", None),
        ("diff0", None),
    ]
    encode_blocks(encoder, planes, modes=modes)
    return encoder.finish()


def build_u8_22k() -> bytes:
    frames = 600
    planes = lcg_samples(frames, 1, 8, 0x0BAD_F00D)
    for index in range(256, 512):
        planes[0][index] = 0
    encoder = ShortenEncoder(
        version=2,
        filetype=2,
        channels=1,
        blocksize=256,
        max_lpc_order=0,
        mean_blocks=4,
    )
    encoder.write_header()
    encoder.writer.write_verbatim(wav_header(22_050, 1, 8, frames))
    encode_blocks(encoder, planes, modes=[("diff0", None)])
    return encoder.finish()


def build_aiff_mono_44k() -> bytes:
    actual_frames = 500
    skip_frames = 4  # 8-byte SSND offset/block-size fields, big-endian mono16
    planes = lcg_samples(actual_frames, 1, 16, 0x1357_9BDF)
    stream_plane = [[0] * skip_frames + planes[0]]
    encoder = ShortenEncoder(
        version=2,
        filetype=3,
        channels=1,
        blocksize=256,
        max_lpc_order=0,
        mean_blocks=4,
    )
    encoder.write_header()
    encoder.writer.write_verbatim(
        aiff_stored_header(44_100, 1, 16, actual_frames)
    )
    encode_blocks(
        encoder,
        stream_plane,
        modes=[("diff1", None), ("diff2", None)],
    )
    return encoder.finish()


def generate(output_dir: Path) -> list[Path]:
    output_dir.mkdir(parents=True, exist_ok=True)
    written = []
    for name, producer in [
        ("shn_44k_16b_stereo.shn", build_stereo_44k),
        ("shn_48k_16b_mono_qlpc.shn", build_mono_48k_qlpc),
        ("shn_22k_8b_mono.shn", build_u8_22k),
        ("shn_44k_16b_aiff_mono.shn", build_aiff_mono_44k),
    ]:
        path = output_dir / name
        path.write_bytes(producer())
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
