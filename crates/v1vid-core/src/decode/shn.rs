//! Independent Shorten (`.shn`) decoder for the integer v2/v3 format.
//!
//! The driver follows the public Shorten format description: the `ajkg`
//! marker and version byte, the six `ulong()` header fields, the per-block
//! functions `DIFF0..DIFF3`, `QLPC`, `ZERO`, `VERBATIM`, `BLOCKSIZE`,
//! `BITSHIFT` and `QUIT`, the per-channel sample history, the running mean
//! estimator, and the version-2 QLPC offset and arithmetic. Only lossless
//! v2/v3 streams with the pinned `u8`/`s16hl`/`s16lh` sample types, 1–2
//! channels, and a leading WAV or AIFF verbatim header are accepted; version
//! 0/1, other sample types, lossy nonzero `BITSHIFT`, and nonzero
//! `H_skipbytes` are rejected explicitly. No seek table is parsed: decoding
//! is sequential from the first block. The implementation is written from the
//! public Shorten format/algorithm description and does not link the reference
//! encoder or another Shorten decoder crate.

use std::fmt;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::decode::mmap::MappedFile;
use crate::error::{Error, Result as CoreResult};

const MAGIC: &[u8; 4] = b"ajkg";
const MAX_SINGLE_LEN: u64 = 10;
/// Prefix bytes searched for the `ajkg` marker (plus an optional exact ID3v2
/// prefix jump). Keeps a malformed file from turning marker discovery into a
/// full-file scan.
const MAX_PREFIX_SCAN: u64 = 1024 * 1024;
const MAX_HEADER_LONG_WIDTH: u32 = 32;
const MAX_CHANNELS: u16 = 2;
const MAX_BLOCK_SIZE: u32 = 65_535;
const MAX_LPC_ORDER: u32 = 1_024;
const MAX_MEAN_BLOCKS: u32 = 32_768;
const MAX_VERBATIM_LEN: usize = 65_536;
const MAX_LEADING_VERBATIM: usize = 16 * 1024 * 1024;
const MAX_PRELUDE_COMMANDS: u32 = 1_000_000;
const MAX_COMMANDS: u32 = 16_777_216;
const MAX_ENERGY: u32 = 30;
const MAX_BITSHIFT: u32 = 32;
const MAX_CHUNKS: usize = 4_096;
const MAX_UNARY_ZEROS: u32 = 64;
const MAX_ID3V2_SIZE: u64 = 0x0fff_ffff;
const LPC_FRACTION_BITS: u32 = 5;
const V2_LPC_OFFSET: i32 = 1 << LPC_FRACTION_BITS;
const WRAP_FLOOR: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ShnError {
    InvalidMagic,
    UnsupportedVersion(u8),
    Truncated,
    OverflowingUvar,
    InvalidHeader(&'static str),
    UnsupportedFiletype(u32),
    UnsupportedChannels(u32),
    UnsupportedBlockSize(u32),
    UnsupportedLpcOrder(u32),
    UnsupportedMeanBlocks(u32),
    UnsupportedSkipBytes(u32),
    LimitExceeded(&'static str),
    InvalidCommand(u32),
    InvalidBlocksize(u32),
    InvalidEnergy(u32),
    InvalidBitshift(u32),
    LossyBitshift(u32),
    InvalidLpcOrder { order: u32, max: u32 },
    InvalidVerbatim(&'static str),
    InvalidHostHeader(&'static str),
    DecodeFailed(&'static str),
}

impl fmt::Display for ShnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMagic => f.write_str("missing Shorten 'ajkg' marker"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported Shorten version {v}"),
            Self::Truncated => f.write_str("truncated Shorten stream"),
            Self::OverflowingUvar => f.write_str("Shorten variable-length integer overflow"),
            Self::InvalidHeader(message) => write!(f, "invalid Shorten header: {message}"),
            Self::UnsupportedFiletype(t) => write!(f, "unsupported Shorten file type {t}"),
            Self::UnsupportedChannels(c) => {
                write!(
                    f,
                    "unsupported Shorten channel count {c} (only mono/stereo)"
                )
            }
            Self::UnsupportedBlockSize(b) => write!(f, "unsupported Shorten block size {b}"),
            Self::UnsupportedLpcOrder(o) => write!(f, "unsupported Shorten max LPC order {o}"),
            Self::UnsupportedMeanBlocks(m) => {
                write!(f, "unsupported Shorten mean block count {m}")
            }
            Self::UnsupportedSkipBytes(s) => {
                write!(f, "Shorten H_skipbytes={s} is not supported")
            }
            Self::LimitExceeded(message) => write!(f, "Shorten limit exceeded: {message}"),
            Self::InvalidCommand(code) => write!(f, "unknown Shorten command {code}"),
            Self::InvalidBlocksize(size) => write!(f, "invalid Shorten block size {size}"),
            Self::InvalidEnergy(value) => write!(f, "invalid Shorten residual energy {value}"),
            Self::InvalidBitshift(value) => write!(f, "invalid Shorten bit shift {value}"),
            Self::LossyBitshift(value) => {
                write!(f, "lossy Shorten bitshift {value} is not supported")
            }
            Self::InvalidLpcOrder { order, max } => {
                write!(f, "Shorten QLPC order {order} exceeds history length {max}")
            }
            Self::InvalidVerbatim(message) => {
                write!(f, "invalid Shorten verbatim payload: {message}")
            }
            Self::InvalidHostHeader(message) => {
                write!(f, "invalid Shorten host header: {message}")
            }
            Self::DecodeFailed(message) => write!(f, "Shorten decode failed: {message}"),
        }
    }
}

impl std::error::Error for ShnError {}

impl From<ShnError> for Error {
    fn from(error: ShnError) -> Self {
        Error::Audio(format!("shn: {error}"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShnFiletype {
    U8,
    S16HL,
    S16LH,
}

impl ShnFiletype {
    fn from_wire(value: u32) -> Option<Self> {
        match value {
            2 => Some(Self::U8),
            3 => Some(Self::S16HL),
            5 => Some(Self::S16LH),
            _ => None,
        }
    }

    pub(crate) fn bits_per_sample(self) -> u16 {
        match self {
            Self::U8 => 8,
            Self::S16HL | Self::S16LH => 16,
        }
    }

    pub(crate) fn bytes_per_sample(self) -> usize {
        usize::from(self.bits_per_sample() / 8)
    }

    fn start_mean(self) -> i32 {
        match self {
            Self::U8 => 128,
            Self::S16HL | Self::S16LH => 0,
        }
    }

    pub(crate) fn is_unsigned_u8(self) -> bool {
        matches!(self, Self::U8)
    }

    pub(crate) fn is_big_endian_s16(self) -> bool {
        matches!(self, Self::S16HL)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostContainer {
    Wav,
    Aiff,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShnHeader {
    pub version: u8,
    pub filetype: ShnFiletype,
    pub channels: u16,
    pub blocksize: u32,
    pub max_lpc_order: u32,
    pub mean_blocks: u32,
    pub nwrap: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HostHeader {
    pub container: HostContainer,
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub total_frames: u64,
    pub skip_frames: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Prelude {
    pub block_size: u32,
    pub verbatim: Vec<u8>,
    pub audio_start_bit: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedShn {
    pub header: ShnHeader,
    pub host: HostHeader,
    /// Absolute byte offset of the first body byte (after the version byte).
    pub body_offset: u64,
    /// Bit position relative to `body_offset` of the first audio command.
    pub audio_start_bit: Option<u64>,
    pub prelude_block_size: u32,
}

impl ParsedShn {
    pub(crate) fn audio_start_bit(&self) -> Result<u64, ShnError> {
        self.audio_start_bit
            .ok_or(ShnError::InvalidHeader("stream quits before audio"))
    }
}

pub(crate) trait BitRead {
    fn read_bit(&mut self) -> Result<u32, ShnError>;
    fn read_bits(&mut self, n: u32) -> Result<u32, ShnError>;
    fn position_bits(&self) -> u64;

    fn read_uvar(&mut self, n: u32) -> Result<u32, ShnError> {
        if n > 32 {
            return Err(ShnError::OverflowingUvar);
        }
        let mut zeros = 0u32;
        loop {
            if self.read_bit()? == 1 {
                break;
            }
            zeros += 1;
            if zeros > MAX_UNARY_ZEROS {
                return Err(ShnError::OverflowingUvar);
            }
        }
        let mantissa = if n == 0 { 0 } else { self.read_bits(n)? as u64 };
        let value = (u64::from(zeros) << n)
            .checked_add(mantissa)
            .ok_or(ShnError::OverflowingUvar)?;
        if value > u64::from(u32::MAX) {
            return Err(ShnError::OverflowingUvar);
        }
        Ok(value as u32)
    }

    /// `svar(k)` per the public format description: `uvar(k + 1)` then
    /// one's-complement unfolding (0, -1, 1, -2, 2, ...).
    fn read_svar(&mut self, k: u32) -> Result<i32, ShnError> {
        if k >= 32 {
            return Err(ShnError::OverflowingUvar);
        }
        let u = self.read_uvar(k + 1)?;
        Ok(if u & 1 == 0 {
            (u >> 1) as i32
        } else {
            !((u >> 1) as i32)
        })
    }

    fn read_ulong(&mut self) -> Result<u32, ShnError> {
        let width = self.read_uvar(2)?;
        if width > MAX_HEADER_LONG_WIDTH {
            return Err(ShnError::OverflowingUvar);
        }
        self.read_uvar(width)
    }
}

pub(crate) struct SliceBitReader<'a> {
    bytes: &'a [u8],
    bit_pos: u64,
}

impl<'a> SliceBitReader<'a> {
    pub(crate) fn new_at(bytes: &'a [u8], bit_pos: u64) -> Result<Self, ShnError> {
        if bit_pos > bytes.len() as u64 * 8 {
            return Err(ShnError::Truncated);
        }
        Ok(Self { bytes, bit_pos })
    }

    fn byte_at(&self, index: u64) -> Result<u8, ShnError> {
        usize::try_from(index)
            .ok()
            .and_then(|index| self.bytes.get(index).copied())
            .ok_or(ShnError::Truncated)
    }
}

impl BitRead for SliceBitReader<'_> {
    fn read_bit(&mut self) -> Result<u32, ShnError> {
        if self.bit_pos >= self.bytes.len() as u64 * 8 {
            return Err(ShnError::Truncated);
        }
        let byte = u32::from(self.byte_at(self.bit_pos / 8)?);
        let bit = (byte >> (7 - (self.bit_pos % 8))) & 1;
        self.bit_pos += 1;
        Ok(bit)
    }

    fn read_bits(&mut self, n: u32) -> Result<u32, ShnError> {
        if n > 32 {
            return Err(ShnError::OverflowingUvar);
        }
        if self.bit_pos.saturating_add(u64::from(n)) > self.bytes.len() as u64 * 8 {
            return Err(ShnError::Truncated);
        }
        let mut remaining = n;
        let mut value = 0u32;
        while remaining > 0 {
            let byte_index = self.bit_pos / 8;
            let bit_offset = (self.bit_pos % 8) as u32;
            let take = remaining.min(8 - bit_offset);
            let shift = 8 - bit_offset - take;
            let mask = (1u32 << take) - 1;
            let bits = (u32::from(self.byte_at(byte_index)?) >> shift) & mask;
            value = (value << take) | bits;
            self.bit_pos += u64::from(take);
            remaining -= take;
        }
        Ok(value)
    }

    fn position_bits(&self) -> u64 {
        self.bit_pos
    }
}

pub(crate) struct FileBitReader<'a> {
    file: &'a mut File,
    base_offset: u64,
    body_len: u64,
    bit_pos: u64,
    buffer: [u8; 32 * 1024],
    buffer_start: u64,
    buffer_len: usize,
}

impl<'a> FileBitReader<'a> {
    pub(crate) fn new(
        file: &'a mut File,
        body_len: u64,
        base_offset: u64,
        start_bit: u64,
    ) -> Result<Self, ShnError> {
        if start_bit > body_len.saturating_mul(8) {
            return Err(ShnError::Truncated);
        }
        Ok(Self {
            file,
            base_offset,
            body_len,
            bit_pos: start_bit,
            buffer: [0u8; 32 * 1024],
            buffer_start: 0,
            buffer_len: 0,
        })
    }

    fn byte_at(&mut self, index: u64) -> Result<u8, ShnError> {
        if index >= self.body_len {
            return Err(ShnError::Truncated);
        }
        let in_buffer = index >= self.buffer_start
            && index < self.buffer_start.saturating_add(self.buffer_len as u64);
        if !in_buffer {
            let remaining = self.body_len - index;
            let want = usize::try_from(remaining.min(self.buffer.len() as u64))
                .map_err(|_| ShnError::LimitExceeded("file read size"))?;
            self.file
                .seek(SeekFrom::Start(self.base_offset + index))
                .map_err(|_| ShnError::DecodeFailed("seek in Shorten stream"))?;
            let mut filled = 0usize;
            while filled < want {
                let read = self
                    .file
                    .read(&mut self.buffer[filled..want])
                    .map_err(|_| ShnError::DecodeFailed("read Shorten stream"))?;
                if read == 0 {
                    return Err(ShnError::Truncated);
                }
                filled += read;
            }
            self.buffer_start = index;
            self.buffer_len = filled;
        }
        let offset = usize::try_from(index - self.buffer_start)
            .map_err(|_| ShnError::LimitExceeded("buffer offset"))?;
        self.buffer.get(offset).copied().ok_or(ShnError::Truncated)
    }
}

impl BitRead for FileBitReader<'_> {
    fn read_bit(&mut self) -> Result<u32, ShnError> {
        if self.bit_pos >= self.body_len.saturating_mul(8) {
            return Err(ShnError::Truncated);
        }
        let byte = u32::from(self.byte_at(self.bit_pos / 8)?);
        let bit = (byte >> (7 - (self.bit_pos % 8))) & 1;
        self.bit_pos += 1;
        Ok(bit)
    }

    fn read_bits(&mut self, n: u32) -> Result<u32, ShnError> {
        if n > 32 {
            return Err(ShnError::OverflowingUvar);
        }
        if self.bit_pos.saturating_add(u64::from(n)) > self.body_len.saturating_mul(8) {
            return Err(ShnError::Truncated);
        }
        let mut remaining = n;
        let mut value = 0u32;
        while remaining > 0 {
            let byte_index = self.bit_pos / 8;
            let bit_offset = (self.bit_pos % 8) as u32;
            let take = remaining.min(8 - bit_offset);
            let shift = 8 - bit_offset - take;
            let mask = (1u32 << take) - 1;
            let bits = (u32::from(self.byte_at(byte_index)?) >> shift) & mask;
            value = (value << take) | bits;
            self.bit_pos += u64::from(take);
            remaining -= take;
        }
        Ok(value)
    }

    fn position_bits(&self) -> u64 {
        self.bit_pos
    }
}

fn id3v2_prefix_len_from_header(header: &[u8], file_len: u64) -> Option<u64> {
    if header.len() < MAX_SINGLE_LEN as usize || &header[..3] != b"ID3" {
        return None;
    }
    let major = header[3];
    if !(2..=4).contains(&major) || header[6..10].iter().any(|byte| byte & 0x80 != 0) {
        return None;
    }
    let size = u64::from(
        (u32::from(header[6]) << 21)
            | (u32::from(header[7]) << 14)
            | (u32::from(header[8]) << 7)
            | u32::from(header[9]),
    );
    if size > MAX_ID3V2_SIZE {
        return None;
    }
    let footer = if major == 4 && header[5] & 0x10 != 0 {
        10u64
    } else {
        0
    };
    let offset = 10u64.checked_add(size)?.checked_add(footer)?;
    (offset <= file_len).then_some(offset)
}

fn find_magic_in_slice(bytes: &[u8]) -> Result<(usize, u8), ShnError> {
    if bytes.len() < 5 {
        return Err(ShnError::InvalidMagic);
    }
    if &bytes[..4] == MAGIC {
        return Ok((0, bytes[4]));
    }
    if let Some(offset) = id3v2_prefix_len_from_header(bytes, bytes.len() as u64) {
        let offset = offset as usize;
        if offset.checked_add(5).is_some_and(|end| end <= bytes.len())
            && &bytes[offset..offset + 4] == MAGIC
        {
            return Ok((offset, bytes[offset + 4]));
        }
    }
    let scan_end = bytes.len().min(MAX_PREFIX_SCAN as usize + 5);
    for offset in 0..scan_end.saturating_sub(4) {
        if &bytes[offset..offset + 4] == MAGIC && bytes[offset + 4] <= 7 {
            return Ok((offset, bytes[offset + 4]));
        }
    }
    Err(ShnError::InvalidMagic)
}

fn find_stream_start_file(file: &mut File, file_len: u64) -> Result<(u64, u8), ShnError> {
    let prefix_len = usize::try_from(file_len.min(MAX_PREFIX_SCAN + 5))
        .map_err(|_| ShnError::LimitExceeded("file prefix size"))?;
    let mut prefix = vec![0u8; prefix_len];
    file.seek(SeekFrom::Start(0))
        .map_err(|_| ShnError::DecodeFailed("seek Shorten prefix"))?;
    let mut filled = 0usize;
    while filled < prefix_len {
        let read = file
            .read(&mut prefix[filled..])
            .map_err(|_| ShnError::DecodeFailed("read Shorten prefix"))?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    prefix.truncate(filled);
    if filled < 5 {
        return Err(ShnError::InvalidMagic);
    }
    if let Some(offset) = id3v2_prefix_len_from_header(&prefix, file_len)
        && offset.checked_add(5).is_some_and(|end| end <= file_len)
    {
        file.seek(SeekFrom::Start(offset))
            .map_err(|_| ShnError::DecodeFailed("seek Shorten marker"))?;
        let mut marker = [0u8; 5];
        if file.read_exact(&mut marker).is_err() {
            return Err(ShnError::Truncated);
        }
        if &marker[..4] == MAGIC {
            return Ok((offset, marker[4]));
        }
    }
    let (offset, version) = find_magic_in_slice(&prefix)?;
    Ok((offset as u64, version))
}

fn read_verbatim<R: BitRead>(reader: &mut R) -> Result<Vec<u8>, ShnError> {
    let len = reader.read_uvar(5)?;
    let len = usize::try_from(len).map_err(|_| ShnError::LimitExceeded("verbatim length"))?;
    if len > MAX_VERBATIM_LEN {
        return Err(ShnError::LimitExceeded("verbatim length"));
    }
    let mut bytes = Vec::with_capacity(len);
    for _ in 0..len {
        let value = reader.read_uvar(8)?;
        if value > u32::from(u8::MAX) {
            return Err(ShnError::InvalidVerbatim("byte value exceeds 255"));
        }
        bytes.push(value as u8);
    }
    Ok(bytes)
}

fn parse_body<R: BitRead>(reader: &mut R, version: u8) -> Result<(ShnHeader, Prelude), ShnError> {
    if !matches!(version, 2..=3) {
        return Err(ShnError::UnsupportedVersion(version));
    }
    let filetype_value = reader.read_ulong()?;
    let channels_value = reader.read_ulong()?;
    let blocksize = reader.read_ulong()?;
    let max_lpc_order = reader.read_ulong()?;
    let mean_blocks = reader.read_ulong()?;
    let skip_bytes = reader.read_ulong()?;

    let filetype = ShnFiletype::from_wire(filetype_value)
        .ok_or(ShnError::UnsupportedFiletype(filetype_value))?;
    if channels_value == 0 || channels_value > u32::from(MAX_CHANNELS) {
        return Err(ShnError::UnsupportedChannels(channels_value));
    }
    if blocksize == 0 || blocksize > MAX_BLOCK_SIZE {
        return Err(ShnError::UnsupportedBlockSize(blocksize));
    }
    if max_lpc_order > MAX_LPC_ORDER {
        return Err(ShnError::UnsupportedLpcOrder(max_lpc_order));
    }
    if mean_blocks > MAX_MEAN_BLOCKS {
        return Err(ShnError::UnsupportedMeanBlocks(mean_blocks));
    }
    if skip_bytes != 0 {
        return Err(ShnError::UnsupportedSkipBytes(skip_bytes));
    }

    let header = ShnHeader {
        version,
        filetype,
        channels: channels_value as u16,
        blocksize,
        max_lpc_order,
        mean_blocks,
        nwrap: usize::try_from(max_lpc_order.max(WRAP_FLOOR as u32))
            .map_err(|_| ShnError::LimitExceeded("history length"))?,
    };

    let mut current_block_size = blocksize;
    let mut verbatim = Vec::new();
    let mut prelude_commands = 0u32;
    loop {
        if prelude_commands >= MAX_PRELUDE_COMMANDS {
            return Err(ShnError::LimitExceeded("prelude command count"));
        }
        prelude_commands += 1;
        let command_bit = reader.position_bits();
        let command = reader.read_uvar(2)?;
        match command {
            4 => {
                return Ok((
                    header,
                    Prelude {
                        block_size: current_block_size,
                        verbatim,
                        audio_start_bit: None,
                    },
                ));
            }
            5 => {
                let new_size = reader.read_ulong()?;
                if new_size == 0 || new_size > blocksize || new_size > current_block_size {
                    return Err(ShnError::InvalidBlocksize(new_size));
                }
                current_block_size = new_size;
            }
            6 => {
                let shift = reader.read_uvar(2)?;
                if shift > MAX_BITSHIFT {
                    return Err(ShnError::InvalidBitshift(shift));
                }
                if shift != 0 {
                    return Err(ShnError::LossyBitshift(shift));
                }
            }
            9 => {
                let chunk = read_verbatim(reader)?;
                let new_len = verbatim
                    .len()
                    .checked_add(chunk.len())
                    .ok_or(ShnError::LimitExceeded("leading verbatim size"))?;
                if new_len > MAX_LEADING_VERBATIM {
                    return Err(ShnError::LimitExceeded("leading verbatim size"));
                }
                verbatim.extend_from_slice(&chunk);
            }
            0..=3 | 7 | 8 => {
                return Ok((
                    header,
                    Prelude {
                        block_size: current_block_size,
                        verbatim,
                        audio_start_bit: Some(command_bit),
                    },
                ));
            }
            other => return Err(ShnError::InvalidCommand(other)),
        }
    }
}

fn expected_host_bits(filetype: ShnFiletype) -> u16 {
    filetype.bits_per_sample()
}

fn parse_extended80(bytes: &[u8]) -> Result<u32, ShnError> {
    if bytes.len() != 10 {
        return Err(ShnError::InvalidHostHeader(
            "AIFF sample rate is not a 10-byte extended value",
        ));
    }
    let sign = bytes[0] & 0x80 != 0;
    let exponent = (u16::from(bytes[0] & 0x7f) << 8) | u16::from(bytes[1]);
    let mantissa = u64::from_be_bytes(
        bytes[2..10]
            .try_into()
            .map_err(|_| ShnError::InvalidHostHeader("AIFF sample rate"))?,
    );
    if sign || exponent == 0x7fff || (exponent == 0 && mantissa == 0) || exponent == 0 {
        return Err(ShnError::InvalidHostHeader(
            "invalid AIFF extended sample rate",
        ));
    }
    let power = i32::from(exponent) - 16_383 - 63;
    let value = (mantissa as f64) * 2.0_f64.powi(power);
    let rounded = value.round();
    if !value.is_finite()
        || rounded < 1.0
        || rounded > f64::from(u32::MAX)
        || (value - rounded).abs() > 1e-6
    {
        return Err(ShnError::InvalidHostHeader(
            "AIFF extended sample rate is out of range or not integral",
        ));
    }
    Ok(rounded as u32)
}

fn parse_wav_host(verbatim: &[u8], header: &ShnHeader) -> Result<HostHeader, ShnError> {
    if verbatim.len() < 12 || &verbatim[..4] != b"RIFF" || &verbatim[8..12] != b"WAVE" {
        return Err(ShnError::InvalidHostHeader("missing RIFF/WAVE signature"));
    }
    if header.filetype.is_big_endian_s16() {
        return Err(ShnError::InvalidHostHeader(
            "WAV header does not match s16hl stream type",
        ));
    }
    let mut position = 12usize;
    let mut format: Option<(u16, u32, u16)> = None;
    let mut chunks = 0usize;
    while position + 8 <= verbatim.len() {
        chunks += 1;
        if chunks > MAX_CHUNKS {
            return Err(ShnError::LimitExceeded("WAV header chunk count"));
        }
        let id = &verbatim[position..position + 4];
        let size = u32::from_le_bytes(
            verbatim[position + 4..position + 8]
                .try_into()
                .map_err(|_| ShnError::InvalidHostHeader("WAV chunk size"))?,
        ) as usize;
        let payload = position + 8;
        match id {
            b"fmt " => {
                if size < 16 || payload + 16 > verbatim.len() {
                    return Err(ShnError::InvalidHostHeader("truncated WAV fmt chunk"));
                }
                let format_tag = u16::from_le_bytes([verbatim[payload], verbatim[payload + 1]]);
                let channels = u16::from_le_bytes([verbatim[payload + 2], verbatim[payload + 3]]);
                let sample_rate = u32::from_le_bytes(
                    verbatim[payload + 4..payload + 8]
                        .try_into()
                        .map_err(|_| ShnError::InvalidHostHeader("WAV sample rate"))?,
                );
                let bits = u16::from_le_bytes([verbatim[payload + 14], verbatim[payload + 15]]);
                if format_tag != 1 {
                    return Err(ShnError::InvalidHostHeader("WAV format is not PCM"));
                }
                if channels != header.channels {
                    return Err(ShnError::InvalidHostHeader(
                        "WAV channel count does not match Shorten header",
                    ));
                }
                if bits != expected_host_bits(header.filetype) {
                    return Err(ShnError::InvalidHostHeader(
                        "WAV bits per sample does not match Shorten file type",
                    ));
                }
                if sample_rate == 0 {
                    return Err(ShnError::InvalidHostHeader("WAV sample rate is zero"));
                }
                if format.replace((channels, sample_rate, bits)).is_some() {
                    return Err(ShnError::InvalidHostHeader("duplicate WAV fmt chunk"));
                }
            }
            b"data" => {
                let (channels, sample_rate, bits) =
                    format.ok_or(ShnError::InvalidHostHeader("WAV data before fmt chunk"))?;
                if payload != verbatim.len() {
                    return Err(ShnError::InvalidHostHeader(
                        "WAV stored header does not end at data chunk",
                    ));
                }
                let block_align = u32::from(channels) * header.filetype.bytes_per_sample() as u32;
                if block_align == 0 {
                    return Err(ShnError::InvalidHostHeader("WAV block align is zero"));
                }
                let data_size = u64::try_from(size)
                    .map_err(|_| ShnError::InvalidHostHeader("WAV data size"))?;
                if data_size % u64::from(block_align) != 0 {
                    return Err(ShnError::InvalidHostHeader(
                        "WAV data size is not frame aligned",
                    ));
                }
                return Ok(HostHeader {
                    container: HostContainer::Wav,
                    sample_rate,
                    channels,
                    bits_per_sample: bits,
                    total_frames: data_size / u64::from(block_align),
                    skip_frames: 0,
                });
            }
            _ => {}
        }
        let next = payload
            .checked_add(size)
            .and_then(|value| value.checked_add(size & 1))
            .ok_or(ShnError::InvalidHostHeader("WAV chunk offset overflow"))?;
        if next > verbatim.len() {
            return Err(ShnError::InvalidHostHeader("WAV chunk runs past header"));
        }
        position = next;
    }
    Err(ShnError::InvalidHostHeader("WAV header has no data chunk"))
}

fn parse_aiff_host(verbatim: &[u8], header: &ShnHeader) -> Result<HostHeader, ShnError> {
    if verbatim.len() < 12
        || &verbatim[..4] != b"FORM"
        || (&verbatim[8..12] != b"AIFF" && &verbatim[8..12] != b"AIFC")
    {
        return Err(ShnError::InvalidHostHeader("missing FORM/AIFF signature"));
    }
    if !matches!(header.filetype, ShnFiletype::U8 | ShnFiletype::S16HL) {
        return Err(ShnError::InvalidHostHeader(
            "AIFF header does not match little-endian stream type",
        ));
    }
    let mut position = 12usize;
    let mut comm: Option<(u16, u64, u16, u32)> = None;
    let mut chunks = 0usize;
    while position + 8 <= verbatim.len() {
        chunks += 1;
        if chunks > MAX_CHUNKS {
            return Err(ShnError::LimitExceeded("AIFF header chunk count"));
        }
        let id = &verbatim[position..position + 4];
        let size = u64::from(u32::from_be_bytes(
            verbatim[position + 4..position + 8]
                .try_into()
                .map_err(|_| ShnError::InvalidHostHeader("AIFF chunk size"))?,
        ));
        let payload = position + 8;
        match id {
            b"COMM" => {
                if size < 18 || payload + 18 > verbatim.len() {
                    return Err(ShnError::InvalidHostHeader("truncated AIFF COMM chunk"));
                }
                let channels = u16::from_be_bytes([verbatim[payload], verbatim[payload + 1]]);
                let num_frames = u64::from(u32::from_be_bytes(
                    verbatim[payload + 2..payload + 6]
                        .try_into()
                        .map_err(|_| ShnError::InvalidHostHeader("AIFF frame count"))?,
                ));
                let sample_size =
                    u16::from_be_bytes([verbatim[payload + 6], verbatim[payload + 7]]);
                let sample_rate = parse_extended80(&verbatim[payload + 8..payload + 18])?;
                if channels != header.channels {
                    return Err(ShnError::InvalidHostHeader(
                        "AIFF channel count does not match Shorten header",
                    ));
                }
                if sample_size != expected_host_bits(header.filetype) {
                    return Err(ShnError::InvalidHostHeader(
                        "AIFF sample size does not match Shorten file type",
                    ));
                }
                if sample_rate == 0 {
                    return Err(ShnError::InvalidHostHeader("AIFF sample rate is zero"));
                }
                if comm
                    .replace((channels, num_frames, sample_size, sample_rate))
                    .is_some()
                {
                    return Err(ShnError::InvalidHostHeader("duplicate AIFF COMM chunk"));
                }
                let chunk_end = payload
                    .checked_add(
                        usize::try_from(size)
                            .map_err(|_| ShnError::InvalidHostHeader("AIFF chunk size"))?,
                    )
                    .ok_or(ShnError::InvalidHostHeader("AIFF chunk offset overflow"))?;
                if chunk_end > verbatim.len() {
                    return Err(ShnError::InvalidHostHeader(
                        "AIFF COMM chunk runs past header",
                    ));
                }
                position = chunk_end
                    .checked_add((size as usize) & 1)
                    .ok_or(ShnError::InvalidHostHeader("AIFF chunk offset overflow"))?;
                if position > verbatim.len() {
                    return Err(ShnError::InvalidHostHeader(
                        "AIFF chunk padding runs past header",
                    ));
                }
                continue;
            }
            b"SSND" => {
                let (channels, num_frames, sample_size, sample_rate) =
                    comm.ok_or(ShnError::InvalidHostHeader("AIFF SSND before COMM chunk"))?;
                let remaining = verbatim.len() - payload;
                let frame_bytes = usize::from(channels) * header.filetype.bytes_per_sample();
                if frame_bytes == 0 || 8 % frame_bytes != 0 {
                    return Err(ShnError::InvalidHostHeader(
                        "AIFF frame size does not divide SSND subheader",
                    ));
                }
                let skip_frames = if remaining == 0 {
                    u64::try_from(8 / frame_bytes)
                        .map_err(|_| ShnError::InvalidHostHeader("AIFF skip frames"))?
                } else if remaining == 8 {
                    0
                } else {
                    return Err(ShnError::InvalidHostHeader(
                        "unexpected bytes after AIFF SSND header",
                    ));
                };
                return Ok(HostHeader {
                    container: HostContainer::Aiff,
                    sample_rate,
                    channels,
                    bits_per_sample: sample_size,
                    total_frames: num_frames,
                    skip_frames,
                });
            }
            _ => {}
        }
        let chunk_end = payload
            .checked_add(
                usize::try_from(size)
                    .map_err(|_| ShnError::InvalidHostHeader("AIFF chunk size"))?,
            )
            .and_then(|value| value.checked_add((size as usize) & 1))
            .ok_or(ShnError::InvalidHostHeader("AIFF chunk offset overflow"))?;
        if chunk_end > verbatim.len() {
            return Err(ShnError::InvalidHostHeader("AIFF chunk runs past header"));
        }
        position = chunk_end;
    }
    Err(ShnError::InvalidHostHeader("AIFF header has no SSND chunk"))
}

fn parse_host_header(verbatim: &[u8], header: &ShnHeader) -> Result<HostHeader, ShnError> {
    if verbatim.len() >= 4 && &verbatim[..4] == b"RIFF" {
        return parse_wav_host(verbatim, header);
    }
    if verbatim.len() >= 4 && &verbatim[..4] == b"FORM" {
        return parse_aiff_host(verbatim, header);
    }
    Err(ShnError::InvalidHostHeader(
        "leading verbatim payload is not a WAV or AIFF header",
    ))
}

pub(crate) fn parse_bytes(bytes: &[u8]) -> Result<ParsedShn, ShnError> {
    let (start, version) = find_magic_in_slice(bytes)?;
    let body_offset = start
        .checked_add(5)
        .ok_or(ShnError::LimitExceeded("stream offset"))?;
    let body = bytes.get(body_offset..).ok_or(ShnError::Truncated)?;
    let mut reader = SliceBitReader::new_at(body, 0)?;
    let (header, prelude) = parse_body(&mut reader, version)?;
    let host = parse_host_header(&prelude.verbatim, &header)?;
    Ok(ParsedShn {
        header,
        host,
        body_offset: body_offset as u64,
        audio_start_bit: prelude.audio_start_bit,
        prelude_block_size: prelude.block_size,
    })
}

pub(crate) fn parse_file(file: &mut File, file_len: u64) -> Result<ParsedShn, ShnError> {
    let (start, version) = find_stream_start_file(file, file_len)?;
    let body_offset = start
        .checked_add(5)
        .ok_or(ShnError::LimitExceeded("stream offset"))?;
    if body_offset > file_len {
        return Err(ShnError::Truncated);
    }
    let body_len = file_len - body_offset;
    let mut reader = FileBitReader::new(file, body_len, body_offset, 0)?;
    let (header, prelude) = parse_body(&mut reader, version)?;
    let host = parse_host_header(&prelude.verbatim, &header)?;
    Ok(ParsedShn {
        header,
        host,
        body_offset,
        audio_start_bit: prelude.audio_start_bit,
        prelude_block_size: prelude.block_size,
    })
}

pub(crate) fn stream_offset(file: &mut File, file_len: u64) -> Result<Option<u64>, ShnError> {
    match find_stream_start_file(file, file_len) {
        Ok((offset, _)) => Ok(Some(offset)),
        Err(ShnError::InvalidMagic) => Ok(None),
        Err(error) => Err(error),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ShnEvent {
    Verbatim(Vec<u8>),
    Samples { channel: usize, samples: Vec<i32> },
    End,
}

pub(crate) struct ShnDecoder {
    header: ShnHeader,
    bit_pos: u64,
    block_size: u32,
    cursor: usize,
    carries: Vec<Vec<i32>>,
    means: Vec<Vec<i32>>,
    commands: u32,
    finished: bool,
}

impl ShnDecoder {
    pub(crate) fn new(header: ShnHeader, block_size: u32, start_bit: u64) -> Self {
        let start_mean = header.filetype.start_mean();
        let channels = usize::from(header.channels);
        let means = if header.mean_blocks == 0 {
            Vec::new()
        } else {
            vec![vec![start_mean; header.mean_blocks as usize]; channels]
        };
        let carries = vec![vec![0i32; header.nwrap]; channels];
        Self {
            header,
            bit_pos: start_bit,
            block_size,
            cursor: 0,
            carries,
            means,
            commands: 0,
            finished: false,
        }
    }

    pub(crate) fn bit_pos(&self) -> u64 {
        self.bit_pos
    }

    fn mean_estimate(&self, channel: usize) -> i32 {
        if self.header.mean_blocks == 0 {
            return self.header.filetype.start_mean();
        }
        let slots = &self.means[channel];
        let divisor = slots.len() as i32;
        let mut sum = divisor / 2;
        for &slot in slots {
            sum = sum.wrapping_add(slot);
        }
        sum / divisor
    }

    fn record_mean(&mut self, channel: usize, block: &[i32]) {
        if self.header.mean_blocks == 0 {
            return;
        }
        let size = block.len() as i64;
        let mut sum = size / 2;
        for &sample in block {
            sum += i64::from(sample);
        }
        let mean = (sum / size) as i32;
        let slots = &mut self.means[channel];
        let len = slots.len();
        if len > 1 {
            slots.copy_within(1.., 0);
        }
        if let Some(last) = slots.last_mut() {
            *last = mean;
        }
    }

    fn finish_block(&mut self, channel: usize, block: Vec<i32>) -> Vec<i32> {
        self.record_mean(channel, &block);
        let nwrap = self.header.nwrap;
        let mut next_history = Vec::with_capacity(nwrap);
        for &sample in block.iter().rev().take(nwrap) {
            next_history.push(sample);
        }
        if next_history.len() < nwrap {
            let old = &self.carries[channel];
            let missing = nwrap - next_history.len();
            next_history.extend_from_slice(&old[..missing.min(old.len())]);
        }
        self.carries[channel] = next_history;
        self.cursor = (self.cursor + 1) % self.header.channels as usize;
        block
    }

    fn past_sample(block: &[i32], carry: &[i32], index: usize, lag: usize) -> i32 {
        let position = index as isize - lag as isize - 1;
        if position >= 0 {
            block[position as usize]
        } else {
            let history_index = (-position - 1) as usize;
            carry.get(history_index).copied().unwrap_or(0)
        }
    }

    fn decode_fixed<R: BitRead>(
        &mut self,
        command: u32,
        reader: &mut R,
    ) -> Result<Vec<i32>, ShnError> {
        let size = self.block_size as usize;
        let channel = self.cursor;
        let energy = reader.read_uvar(3)?;
        if energy > MAX_ENERGY {
            return Err(ShnError::InvalidEnergy(energy));
        }
        let mean = if command == 0 {
            self.mean_estimate(channel)
        } else {
            0
        };
        let carry = self.carries[channel].clone();
        let mut block = Vec::with_capacity(size);
        for index in 0..size {
            let prediction = match command {
                0 => mean,
                1 => Self::past_sample(&block, &carry, index, 0),
                2 => {
                    let a = Self::past_sample(&block, &carry, index, 0);
                    let b = Self::past_sample(&block, &carry, index, 1);
                    a.wrapping_mul(2).wrapping_sub(b)
                }
                3 => {
                    let a = Self::past_sample(&block, &carry, index, 0);
                    let b = Self::past_sample(&block, &carry, index, 1);
                    let c = Self::past_sample(&block, &carry, index, 2);
                    a.wrapping_sub(b).wrapping_mul(3).wrapping_add(c)
                }
                _ => unreachable!(),
            };
            let residual = reader.read_svar(energy)?;
            block.push(prediction.wrapping_add(residual));
        }
        Ok(self.finish_block(channel, block))
    }

    fn decode_qlpc<R: BitRead>(&mut self, reader: &mut R) -> Result<Vec<i32>, ShnError> {
        let size = self.block_size as usize;
        let channel = self.cursor;
        let energy = reader.read_uvar(3)?;
        if energy > MAX_ENERGY {
            return Err(ShnError::InvalidEnergy(energy));
        }
        let order = reader.read_uvar(2)?;
        if order as usize > self.header.nwrap {
            return Err(ShnError::InvalidLpcOrder {
                order,
                max: self.header.nwrap as u32,
            });
        }
        let mut coefficients = Vec::with_capacity(order as usize);
        for _ in 0..order {
            coefficients.push(reader.read_svar(LPC_FRACTION_BITS)?);
        }
        let mean = self.mean_estimate(channel);
        if mean != 0 {
            for slot in &mut self.carries[channel][..order as usize] {
                *slot = slot.wrapping_sub(mean);
            }
        }
        let carry = self.carries[channel].clone();
        let mut block = Vec::with_capacity(size);
        for index in 0..size {
            // Reference v2/v3 order-0 QLPC predicts mean + (32 >> 5) = mean + 1;
            // FFmpeg's old order-0 shortcut predicts mean + (mean >> 5) instead.
            let mut sum = V2_LPC_OFFSET;
            for (lag, &coefficient) in coefficients.iter().enumerate() {
                let past = Self::past_sample(&block, &carry, index, lag);
                sum = sum.wrapping_add(coefficient.wrapping_mul(past));
            }
            let residual = reader.read_svar(energy)?;
            let centered = residual.wrapping_add(sum >> LPC_FRACTION_BITS);
            block.push(centered);
        }
        if mean != 0 {
            for sample in &mut block {
                *sample = sample.wrapping_add(mean);
            }
        }
        Ok(self.finish_block(channel, block))
    }

    pub(crate) fn next_event<R: BitRead>(&mut self, reader: &mut R) -> Result<ShnEvent, ShnError> {
        if self.finished {
            return Ok(ShnEvent::End);
        }
        let result = self.next_event_inner(reader);
        self.bit_pos = reader.position_bits();
        result
    }

    fn next_event_inner<R: BitRead>(&mut self, reader: &mut R) -> Result<ShnEvent, ShnError> {
        loop {
            if self.commands >= MAX_COMMANDS {
                return Err(ShnError::LimitExceeded("command count"));
            }
            self.commands += 1;
            let command = reader.read_uvar(2)?;
            match command {
                0..=3 => {
                    let channel = self.cursor;
                    let block = self.decode_fixed(command, reader)?;
                    return Ok(ShnEvent::Samples {
                        channel,
                        samples: block,
                    });
                }
                4 => {
                    self.finished = true;
                    return Ok(ShnEvent::End);
                }
                5 => {
                    let new_size = reader.read_ulong()?;
                    if new_size == 0
                        || new_size > self.header.blocksize
                        || new_size > self.block_size
                    {
                        return Err(ShnError::InvalidBlocksize(new_size));
                    }
                    self.block_size = new_size;
                }
                6 => {
                    let shift = reader.read_uvar(2)?;
                    if shift > MAX_BITSHIFT {
                        return Err(ShnError::InvalidBitshift(shift));
                    }
                    if shift != 0 {
                        return Err(ShnError::LossyBitshift(shift));
                    }
                }
                7 => {
                    let channel = self.cursor;
                    let block = self.decode_qlpc(reader)?;
                    return Ok(ShnEvent::Samples {
                        channel,
                        samples: block,
                    });
                }
                8 => {
                    let channel = self.cursor;
                    let block = vec![0i32; self.block_size as usize];
                    let block = self.finish_block(channel, block);
                    return Ok(ShnEvent::Samples {
                        channel,
                        samples: block,
                    });
                }
                9 => {
                    let bytes = read_verbatim(reader)?;
                    return Ok(ShnEvent::Verbatim(bytes));
                }
                other => return Err(ShnError::InvalidCommand(other)),
            }
        }
    }
}

pub struct ShnReader {
    map: MappedFile,
    header: ShnHeader,
    host: HostHeader,
    body_offset: usize,
    audio_start_bit: Option<u64>,
    prelude_block_size: u32,
    decoder: ShnDecoder,
    pending_round: Vec<Option<Vec<i32>>>,
    queued: Vec<f32>,
    skip_frames_left: u64,
    finished: bool,
}

impl ShnReader {
    pub fn open(path: &Path) -> CoreResult<Self> {
        let map = MappedFile::open(path)?;
        let bytes = map.bytes()?;
        let parsed = parse_bytes(bytes)?;
        let audio_start_bit = parsed.audio_start_bit;
        let decoder = ShnDecoder::new(
            parsed.header.clone(),
            parsed.prelude_block_size,
            audio_start_bit.unwrap_or(0),
        );
        let channels = usize::from(parsed.header.channels);
        let skip_frames_left = parsed.host.skip_frames;
        Ok(Self {
            map,
            header: parsed.header,
            host: parsed.host,
            body_offset: usize::try_from(parsed.body_offset)
                .map_err(|_| Error::Audio("shn: stream offset exceeds address space".into()))?,
            audio_start_bit,
            prelude_block_size: parsed.prelude_block_size,
            decoder,
            pending_round: vec![None; channels],
            queued: Vec::new(),
            skip_frames_left,
            finished: audio_start_bit.is_none(),
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.host.sample_rate
    }

    pub fn channels(&self) -> usize {
        usize::from(self.header.channels)
    }

    pub fn bit_depth(&self) -> u8 {
        self.header.filetype.bits_per_sample() as u8
    }

    pub fn duration_ms(&self) -> u64 {
        self.host.total_frames.saturating_mul(1000) / u64::from(self.host.sample_rate.max(1))
    }

    fn validate_sample(&self, sample: i32) -> CoreResult<()> {
        let valid = match self.header.filetype {
            ShnFiletype::U8 => (0..=255).contains(&sample),
            ShnFiletype::S16HL | ShnFiletype::S16LH => (-32_768..=32_767).contains(&sample),
        };
        if valid {
            Ok(())
        } else {
            Err(Error::Audio(format!(
                "shn: decoded sample {sample} is outside the file type's range"
            )))
        }
    }

    fn normalized_sample(&self, sample: i32) -> f32 {
        match self.header.filetype {
            ShnFiletype::U8 => (sample as f32 - 128.0) / 128.0,
            ShnFiletype::S16HL | ShnFiletype::S16LH => sample as f32 / 32_768.0,
        }
    }

    pub fn next_pcm(&mut self) -> CoreResult<Option<Vec<f32>>> {
        if !self.queued.is_empty() {
            return Ok(Some(std::mem::take(&mut self.queued)));
        }
        if self.finished {
            return Ok(None);
        }
        let channels = usize::from(self.header.channels);
        loop {
            let bytes = self.map.bytes()?;
            let body = bytes
                .get(self.body_offset..)
                .ok_or_else(|| Error::Audio("shn: stream offset is outside file".into()))?;
            let mut reader = SliceBitReader::new_at(body, self.decoder.bit_pos())
                .map_err(|error| Error::Audio(format!("shn: {error}")))?;
            let event = self
                .decoder
                .next_event(&mut reader)
                .map_err(|error| Error::Audio(format!("shn: {error}")))?;
            match event {
                ShnEvent::Verbatim(_) => continue,
                ShnEvent::End => {
                    if self.pending_round.iter().any(Option::is_some) {
                        return Err(Error::Audio(
                            "shn: stream ends in the middle of a channel round".into(),
                        ));
                    }
                    if self.skip_frames_left > 0 {
                        return Err(Error::Audio(
                            "shn: stream ended before host header skip frames".into(),
                        ));
                    }
                    self.finished = true;
                    return Ok(None);
                }
                ShnEvent::Samples { channel, samples } => {
                    if self.pending_round[channel].is_some() {
                        return Err(Error::Audio(
                            "shn: duplicate channel block inside a round".into(),
                        ));
                    }
                    let len = samples.len();
                    if len == 0 {
                        return Err(Error::Audio("shn: empty audio block".into()));
                    }
                    if let Some(existing) = self.pending_round.iter().flatten().next()
                        && existing.len() != len
                    {
                        return Err(Error::Audio(
                            "shn: channel block lengths differ within a round".into(),
                        ));
                    }
                    self.pending_round[channel] = Some(samples);
                    if self.pending_round.iter().all(Option::is_some) {
                        let blocks: Vec<Vec<i32>> = self
                            .pending_round
                            .iter_mut()
                            .map(|slot| slot.take().expect("all channels present"))
                            .collect();
                        for block in &blocks {
                            for &sample in block {
                                self.validate_sample(sample)?;
                            }
                        }
                        let frames = blocks[0].len();
                        let skip = usize::try_from(self.skip_frames_left.min(frames as u64))
                            .map_err(|_| Error::Audio("shn: skip frame count overflow".into()))?;
                        self.skip_frames_left -= skip as u64;
                        if skip == frames {
                            continue;
                        }
                        let mut output = Vec::with_capacity((frames - skip) * channels);
                        for frame in skip..frames {
                            for block in &blocks {
                                output.push(self.normalized_sample(block[frame]));
                            }
                        }
                        return Ok(Some(output));
                    }
                }
            }
        }
    }

    fn reset(&mut self) {
        let channels = usize::from(self.header.channels);
        self.decoder = ShnDecoder::new(
            self.header.clone(),
            self.prelude_block_size,
            self.audio_start_bit.unwrap_or(0),
        );
        self.pending_round = vec![None; channels];
        self.queued.clear();
        self.skip_frames_left = self.host.skip_frames;
        self.finished = self.audio_start_bit.is_none();
    }

    pub fn seek(&mut self, position_ms: u64) -> CoreResult<()> {
        let target = crate::decode::ms_to_frames(position_ms, self.host.sample_rate);
        self.reset();
        if target == 0 {
            return Ok(());
        }
        let channels = usize::from(self.header.channels);
        let mut position = 0u64;
        loop {
            let Some(pcm) = self.next_pcm()? else {
                return Ok(());
            };
            let frames = (pcm.len() / channels) as u64;
            if position + frames > target {
                let skip = (target - position) as usize;
                self.queued = pcm[skip * channels..].to_vec();
                return Ok(());
            }
            position += frames;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_header(version: u8, filetype: ShnFiletype) -> ShnHeader {
        ShnHeader {
            version,
            filetype,
            channels: 1,
            blocksize: 4,
            max_lpc_order: 0,
            mean_blocks: 4,
            nwrap: 3,
        }
    }

    fn put_uvar(bits: &mut Vec<u32>, value: u32, n: u32) {
        let span = 1u32 << n;
        let zeros = value / span;
        let mantissa = value % span;
        bits.extend(std::iter::repeat_n(0, zeros as usize));
        bits.push(1);
        for shift in (0..n).rev() {
            bits.push((mantissa >> shift) & 1);
        }
    }

    fn put_svar(bits: &mut Vec<u32>, value: i64, k: u32) {
        let folded = if value >= 0 {
            (value as u64) * 2
        } else {
            ((!value) as u64) * 2 + 1
        };
        put_uvar(bits, folded as u32, k + 1);
    }

    fn put_ulong(bits: &mut Vec<u32>, value: u32) {
        let width = if value == 0 {
            0
        } else {
            32 - value.leading_zeros()
        };
        put_uvar(bits, width, 2);
        put_uvar(bits, value, width);
    }

    fn pack(bits: &[u32]) -> Vec<u8> {
        let mut out = Vec::new();
        for chunk in bits.chunks(8) {
            let mut byte = 0u8;
            for (index, &bit) in chunk.iter().enumerate() {
                byte |= ((bit & 1) as u8) << (7 - index);
            }
            out.push(byte);
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn custom_stream(
        version: u8,
        filetype: u32,
        channels: u32,
        blocksize: u32,
        max_lpc_order: u32,
        mean_blocks: u32,
        skip_bytes: u32,
        body: &[u32],
    ) -> Vec<u8> {
        let mut bits = Vec::new();
        put_ulong(&mut bits, filetype);
        put_ulong(&mut bits, channels);
        put_ulong(&mut bits, blocksize);
        put_ulong(&mut bits, max_lpc_order);
        put_ulong(&mut bits, mean_blocks);
        put_ulong(&mut bits, skip_bytes);
        bits.extend_from_slice(body);
        let mut out = b"ajkg".to_vec();
        out.push(version);
        out.extend_from_slice(&pack(&bits));
        out
    }

    fn stream(header: &ShnHeader, body: &[u32]) -> Vec<u8> {
        let filetype = match header.filetype {
            ShnFiletype::U8 => 2,
            ShnFiletype::S16HL => 3,
            ShnFiletype::S16LH => 5,
        };
        custom_stream(
            header.version,
            filetype,
            u32::from(header.channels),
            header.blocksize,
            header.max_lpc_order,
            header.mean_blocks,
            0,
            body,
        )
    }

    fn wav_header(rate: u32, channels: u16, bits: u16, data_len: u32) -> Vec<u8> {
        let block_align = channels * (bits / 8);
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * u32::from(block_align)).to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        out
    }

    fn verbatim_bits(bits: &mut Vec<u32>, bytes: &[u8]) {
        put_uvar(bits, 9, 2);
        put_uvar(bits, bytes.len() as u32, 5);
        for &byte in bytes {
            put_uvar(bits, u32::from(byte), 8);
        }
    }

    fn diff_block(bits: &mut Vec<u32>, command: u32, energy: u32, residuals: &[i64]) {
        put_uvar(bits, command, 2);
        put_uvar(bits, energy, 3);
        for &residual in residuals {
            put_svar(bits, residual, energy);
        }
    }

    fn decode_all(bytes: &[u8]) -> Result<Vec<Vec<i32>>, ShnError> {
        let parsed = parse_bytes(bytes)?;
        let mut decoder = ShnDecoder::new(
            parsed.header.clone(),
            parsed.prelude_block_size,
            parsed.audio_start_bit()?,
        );
        let body = &bytes[parsed.body_offset as usize..];
        let channels = parsed.header.channels as usize;
        let mut output = vec![Vec::new(); channels];
        loop {
            let mut reader = SliceBitReader::new_at(body, decoder.bit_pos())?;
            match decoder.next_event(&mut reader)? {
                ShnEvent::Samples { channel, samples } => {
                    output[channel].extend(samples);
                }
                ShnEvent::Verbatim(_) => {}
                ShnEvent::End => break,
            }
        }
        Ok(output)
    }

    fn lcg_samples(frames: usize, channels: usize, bits: u16, seed: u32) -> Vec<Vec<i32>> {
        let mut state = seed;
        let mut planes = vec![Vec::with_capacity(frames); channels];
        for _ in 0..frames {
            for plane in &mut planes {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let value = match bits {
                    16 => ((state >> 16) as i32) - 0x8000,
                    8 => ((state >> 24) & 0xFF) as i32,
                    _ => unreachable!(),
                };
                plane.push(value);
            }
        }
        planes
    }

    fn collect(reader: &mut ShnReader) -> CoreResult<Vec<f32>> {
        let mut output = Vec::new();
        while let Some(pcm) = reader.next_pcm()? {
            output.extend_from_slice(&pcm);
        }
        Ok(output)
    }

    #[test]
    fn fixtures_decode_and_route_through_reader() -> CoreResult<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audio_test");

        let mut stereo = ShnReader::open(&root.join("shn_44k_16b_stereo.shn"))?;
        assert_eq!(stereo.sample_rate(), 44_100);
        assert_eq!(stereo.bit_depth(), 16);
        assert_eq!(stereo.channels(), 2);
        assert_eq!(stereo.duration_ms(), 279);
        let mut planes = lcg_samples(12_345, 2, 16, 0x1234_5678);
        for plane in &mut planes {
            for sample in &mut plane[5 * 256..6 * 256] {
                *sample = 0;
            }
        }
        let decoded = collect(&mut stereo)?;
        let stereo_first = decoded[0];
        assert_eq!(decoded.len(), 12_345 * 2);
        for frame in 0..12_345 {
            for channel in 0..2 {
                let expected = planes[channel][frame] as f32 / 32_768.0;
                assert_eq!(decoded[frame * 2 + channel], expected);
            }
        }
        // Seek is linear for Shorten; check a mid-file position and EOF.
        stereo.seek(100)?;
        let tail = collect(&mut stereo)?;
        let start = crate::decode::ms_to_frames(100, 44_100) as usize;
        assert_eq!(tail.len(), (12_345 - start) * 2);
        assert_eq!(tail[0], planes[0][start] as f32 / 32_768.0);

        let mut qlpc = ShnReader::open(&root.join("shn_48k_16b_mono_qlpc.shn"))?;
        assert_eq!(qlpc.sample_rate(), 48_000);
        assert_eq!(qlpc.duration_ms(), 26);
        let mut planes = lcg_samples(1_280, 1, 16, 0x2468_ACE0);
        for sample in &mut planes[0][3 * 256..4 * 256] {
            *sample = 0;
        }
        let decoded = collect(&mut qlpc)?;
        assert_eq!(decoded.len(), 1_280);
        for (decoded, expected) in decoded.iter().zip(&planes[0]) {
            assert_eq!(*decoded, *expected as f32 / 32_768.0);
        }

        let mut u8_reader = ShnReader::open(&root.join("shn_22k_8b_mono.shn"))?;
        assert_eq!(u8_reader.sample_rate(), 22_050);
        assert_eq!(u8_reader.bit_depth(), 8);
        assert_eq!(u8_reader.duration_ms(), 27);
        let mut planes = lcg_samples(600, 1, 8, 0x0BAD_F00D);
        for sample in &mut planes[0][256..512] {
            *sample = 0;
        }
        let decoded = collect(&mut u8_reader)?;
        assert_eq!(decoded.len(), 600);
        for (decoded, expected) in decoded.iter().zip(&planes[0]) {
            assert_eq!(*decoded, (*expected as f32 - 128.0) / 128.0);
        }

        let mut aiff = ShnReader::open(&root.join("shn_44k_16b_aiff_mono.shn"))?;
        assert_eq!(aiff.sample_rate(), 44_100);
        assert_eq!(aiff.bit_depth(), 16);
        assert_eq!(aiff.duration_ms(), 11);
        let planes = lcg_samples(500, 1, 16, 0x1357_9BDF);
        let decoded = collect(&mut aiff)?;
        assert_eq!(decoded.len(), 500);
        for (decoded, expected) in decoded.iter().zip(&planes[0]) {
            assert_eq!(*decoded, *expected as f32 / 32_768.0);
        }

        // Route through the public playback Reader too.
        let mut routed = crate::decode::Reader::open(&root.join("shn_44k_16b_stereo.shn"))?;
        routed.set_target_rate(44_100);
        assert_eq!(routed.rate(), 44_100);
        assert_eq!(routed.output_bits(), 16);
        let block = routed.next_audio()?.expect("shn audio block");
        assert_eq!(block.channels, 2);
        assert_eq!(block.samples.len(), 256 * 2);
        assert_eq!(block.samples[0], stereo_first);
        Ok(())
    }

    #[test]
    fn rejects_unsupported_headers_transports_and_host_headers() {
        let mut body = Vec::new();
        verbatim_bits(&mut body, &wav_header(48_000, 1, 16, 16));
        put_uvar(&mut body, 4, 2);
        assert_eq!(
            parse_bytes(&custom_stream(1, 5, 1, 4, 0, 4, 0, &body)).unwrap_err(),
            ShnError::UnsupportedVersion(1)
        );
        assert_eq!(
            parse_bytes(&custom_stream(2, 4, 1, 4, 0, 4, 0, &body)).unwrap_err(),
            ShnError::UnsupportedFiletype(4)
        );
        assert_eq!(
            parse_bytes(&custom_stream(2, 5, 3, 4, 0, 4, 0, &body)).unwrap_err(),
            ShnError::UnsupportedChannels(3)
        );
        assert_eq!(
            parse_bytes(&custom_stream(2, 5, 1, 0, 0, 4, 0, &body)).unwrap_err(),
            ShnError::UnsupportedBlockSize(0)
        );
        assert_eq!(
            parse_bytes(&custom_stream(2, 5, 1, 4, 1025, 4, 0, &body)).unwrap_err(),
            ShnError::UnsupportedLpcOrder(1025)
        );
        assert_eq!(
            parse_bytes(&custom_stream(2, 5, 1, 4, 0, 32_769, 0, &body)).unwrap_err(),
            ShnError::UnsupportedMeanBlocks(32_769)
        );
        assert_eq!(
            parse_bytes(&custom_stream(2, 5, 1, 4, 0, 4, 1, &body)).unwrap_err(),
            ShnError::UnsupportedSkipBytes(1)
        );
        assert_eq!(parse_bytes(b"ajkg\x02").unwrap_err(), ShnError::Truncated);

        let mut empty_verbatim = Vec::new();
        verbatim_bits(&mut empty_verbatim, b"XXXX");
        put_uvar(&mut empty_verbatim, 4, 2);
        assert!(matches!(
            parse_bytes(&custom_stream(2, 5, 1, 4, 0, 4, 0, &empty_verbatim)),
            Err(ShnError::InvalidHostHeader(_))
        ));

        let mut no_verbatim = Vec::new();
        diff_block(&mut no_verbatim, 0, 3, &[1, 2, 3, 4]);
        put_uvar(&mut no_verbatim, 4, 2);
        assert!(matches!(
            parse_bytes(&custom_stream(2, 5, 1, 4, 0, 4, 0, &no_verbatim)),
            Err(ShnError::InvalidHostHeader(_))
        ));

        let mut lossy = Vec::new();
        verbatim_bits(&mut lossy, &wav_header(48_000, 1, 16, 16));
        put_uvar(&mut lossy, 6, 2);
        put_uvar(&mut lossy, 4, 2);
        assert_eq!(
            parse_bytes(&custom_stream(2, 5, 1, 4, 0, 4, 0, &lossy)).unwrap_err(),
            ShnError::LossyBitshift(4)
        );

        let mut increased = Vec::new();
        verbatim_bits(&mut increased, &wav_header(48_000, 1, 16, 16));
        put_uvar(&mut increased, 5, 2);
        put_ulong(&mut increased, 8);
        put_uvar(&mut increased, 4, 2);
        assert_eq!(
            parse_bytes(&custom_stream(2, 5, 1, 4, 0, 4, 0, &increased)).unwrap_err(),
            ShnError::InvalidBlocksize(8)
        );

        let mut bad_command = Vec::new();
        verbatim_bits(&mut bad_command, &wav_header(48_000, 1, 16, 16));
        put_uvar(&mut bad_command, 10, 2);
        assert_eq!(
            parse_bytes(&custom_stream(2, 5, 1, 4, 0, 4, 0, &bad_command)).unwrap_err(),
            ShnError::InvalidCommand(10)
        );

        let mut bits_mismatch = Vec::new();
        verbatim_bits(&mut bits_mismatch, &wav_header(48_000, 1, 8, 4));
        put_uvar(&mut bits_mismatch, 4, 2);
        assert!(matches!(
            parse_bytes(&custom_stream(2, 5, 1, 4, 0, 4, 0, &bits_mismatch)),
            Err(ShnError::InvalidHostHeader(_))
        ));
    }

    #[test]
    fn zero_command_is_silence_and_u8_mean_starts_at_128() {
        // s16lh mono: DIFF1 [1000,1000,1000,1000], then ZERO.
        let header = ShnHeader {
            channels: 1,
            ..base_header(2, ShnFiletype::S16LH)
        };
        let mut body = Vec::new();
        verbatim_bits(&mut body, &wav_header(48_000, 1, 16, 16));
        diff_block(&mut body, 1, 11, &[1000, 0, 0, 0]);
        put_uvar(&mut body, 8, 2);
        put_uvar(&mut body, 4, 2);
        let channels = decode_all(&stream(&header, &body)).unwrap();
        assert_eq!(channels, vec![vec![1000, 1000, 1000, 1000, 0, 0, 0, 0]]);

        // u8 mono: DIFF0 residuals centered on the 0x80 start mean.
        let header = ShnHeader {
            channels: 1,
            mean_blocks: 0,
            ..base_header(2, ShnFiletype::U8)
        };
        let mut body = Vec::new();
        verbatim_bits(&mut body, &wav_header(48_000, 1, 8, 4));
        diff_block(&mut body, 0, 3, &[-28, -18, -8, 2]);
        put_uvar(&mut body, 4, 2);
        let channels = decode_all(&stream(&header, &body)).unwrap();
        assert_eq!(channels, vec![vec![100, 110, 120, 130]]);
    }

    #[test]
    fn qlpc_order_zero_uses_reference_plus_one_and_order_one_scales_by_32() {
        let header = ShnHeader {
            channels: 1,
            blocksize: 4,
            max_lpc_order: 1,
            mean_blocks: 0,
            nwrap: 3,
            ..base_header(2, ShnFiletype::S16LH)
        };
        let mut body = Vec::new();
        verbatim_bits(&mut body, &wav_header(48_000, 1, 16, 16));
        // QLPC order 0, energy 4, residuals [9, 19, 29, 39] -> prediction +1 each.
        put_uvar(&mut body, 7, 2);
        put_uvar(&mut body, 4, 3);
        put_uvar(&mut body, 0, 2);
        for residual in [9, 19, 29, 39] {
            put_svar(&mut body, residual, 4);
        }
        // QLPC order 1 coefficient 32, energy 4: prediction = prev + 1.
        put_uvar(&mut body, 7, 2);
        put_uvar(&mut body, 4, 3);
        put_uvar(&mut body, 1, 2);
        put_svar(&mut body, 32, 5);
        for residual in [-1, 0, 1, 2] {
            put_svar(&mut body, residual, 4);
        }
        put_uvar(&mut body, 4, 2);
        let channels = decode_all(&stream(&header, &body)).unwrap();
        assert_eq!(channels, vec![vec![10, 20, 30, 40, 40, 41, 43, 46]]);
    }
}
