//! Strict, read-only Apple Core Audio Format (CAF) input for audio-test.
//!
//! The container is parsed here with bounded chunk reads before any codec
//! work: `desc` must be the first chunk, chunk sizes must stay inside the
//! file, `data` must carry a zero edit count, and packet tables / magic
//! cookies / channel layouts are validated structurally. Uncompressed LPCM
//! is streamed directly into native integer/float planes; ALAC is decoded
//! through the same low-level Symphonia decoder path as MP4 ALAC, keeping
//! native integer samples and exact frame accounting.

use std::io::{Read, Seek, SeekFrom};

use symphonia::core::codecs::audio::well_known::CODEC_ID_ALAC;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

use super::alac;
use super::error::{AudioTestError, ErrorCode, Result};
use super::identity::OpenFile;
use super::lossy;
use super::strict::{
    AudioChunk, AudioProbe, CodecKind, ContainerKind, FlacSpanMode, FrameSpan, MAX_AUDIO_CHANNELS,
    SUPPORTED_SAMPLE_RATES, SampleFormat, decode_pcm_bytes,
};

const MAGIC: &[u8; 4] = b"caff";
const HEADER_LEN: u64 = 8;
const CHUNK_HEADER_LEN: u64 = 12;
const MAX_CHUNKS: usize = 4096;
const MAX_INFO_BYTES: u64 = 1024 * 1024;
const MAX_COOKIE_BYTES: u64 = 1024 * 1024;
const MAX_CHANNEL_DESCRIPTIONS: u32 = 1024;

pub(super) enum CafState {
    Lpcm(CafLpcmState),
    Alac(Box<alac::AlacState>),
    Lossy(Box<lossy::LossyState>),
}

pub(super) struct CafLpcmState {
    data_offset: u64,
    block_align: u64,
    channels: u16,
    bits_per_sample: u16,
    sample_format: SampleFormat,
    big_endian: bool,
    chunk_frames: usize,
    next_frame: u64,
    end_frame: u64,
}

struct CafDesc {
    sample_rate: u32,
    format_id: [u8; 4],
    flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    channels: u32,
    bits_per_channel: u32,
}

struct PaktSummary {
    packets: u64,
    valid_frames: u64,
    priming: i32,
    remainder: i32,
    total_bytes: u64,
    frames_sum: Option<u64>,
    entries: Vec<PaktEntry>,
}

struct PaktEntry {
    size: u64,
    frames: u64,
}

enum CafCodec {
    Lpcm {
        float: bool,
        big_endian: bool,
        bits: u16,
    },
    Alac {
        total_frames: u64,
    },
    Lossy(lossy::CafLossySpec),
}

struct ParsedCaf {
    sample_rate: u32,
    channels: u16,
    codec: CafCodec,
    data_offset: u64,
    total_frames: u64,
    blocks: Vec<String>,
}

pub(super) fn open(
    open_file: &mut OpenFile,
    span_ms: Option<(u64, u64)>,
    chunk_frames: usize,
    span_mode: FlacSpanMode,
) -> Result<(AudioProbe, CafState)> {
    let file_len = open_file.snapshot().size;
    let parsed = parse_caf(open_file, file_len)?;
    match parsed.codec {
        CafCodec::Lpcm {
            float,
            big_endian,
            bits,
        } => {
            let sample_format = if float {
                SampleFormat::Float
            } else {
                SampleFormat::Integer
            };
            let span = match span_ms {
                Some((start_ms, end_ms)) => {
                    let span = FrameSpan::from_milliseconds(start_ms, end_ms, parsed.sample_rate)?;
                    span.validate_against(parsed.total_frames)?;
                    Some(span)
                }
                None => None,
            };
            let (read_start, read_end) = match span {
                Some(span) => (span.start_frame, span.end_frame),
                None => (0, parsed.total_frames),
            };
            let source_frames = read_end - read_start;
            let block_align = u64::from(parsed.channels) * u64::from(bits / 8);
            let probe = AudioProbe {
                container: ContainerKind::Caf,
                codec: if float {
                    CodecKind::PcmFloat
                } else {
                    CodecKind::PcmInteger
                },
                sample_format,
                lossy: false,
                sample_rate: parsed.sample_rate,
                channels: parsed.channels,
                downmixed_from_channels: None,
                bits_per_sample: bits,
                total_frames: parsed.total_frames,
                span,
                source_frames,
                metadata_blocks: parsed.blocks,
            };
            let state = CafLpcmState {
                data_offset: parsed.data_offset,
                block_align,
                channels: parsed.channels,
                bits_per_sample: bits,
                sample_format,
                big_endian,
                chunk_frames,
                next_frame: read_start,
                end_frame: read_end,
            };
            Ok((probe, CafState::Lpcm(state)))
        }
        CafCodec::Alac { total_frames } => {
            open_file.file_mut().seek(SeekFrom::Start(0))?;
            let file = open_file.file().try_clone()?;
            let source = MediaSourceStream::new(Box::new(file), Default::default());
            let mut hint = Hint::new();
            hint.with_extension("caf");
            let format = symphonia::default::get_probe()
                .probe(
                    &hint,
                    source,
                    FormatOptions::default(),
                    MetadataOptions::default(),
                )
                .map_err(|error| map_probe_error("caf probe", error))?;
            let (track_id, params, reported_frames) = {
                let track = format.default_track(TrackType::Audio).ok_or_else(|| {
                    AudioTestError::new(ErrorCode::UnsupportedContainer, "CAF has no audio track")
                })?;
                let params = track
                    .codec_params
                    .as_ref()
                    .and_then(|params| params.audio())
                    .cloned()
                    .ok_or_else(|| {
                        AudioTestError::new(
                            ErrorCode::UnsupportedCodec,
                            "CAF track has no codec params",
                        )
                    })?;
                (track.id, params, track.num_frames)
            };
            if params.codec != CODEC_ID_ALAC {
                return Err(AudioTestError::new(
                    ErrorCode::UnsupportedCodec,
                    "CAF track is not ALAC",
                ));
            }
            if let Some(reported) = reported_frames
                && reported != total_frames
            {
                return Err(AudioTestError::new(
                    ErrorCode::SpecMismatch,
                    format!(
                        "CAF packet table declares {total_frames} frames but decoder track reports {reported}"
                    ),
                ));
            }
            let (probe, state) = alac::open_with(
                format,
                track_id,
                params,
                ContainerKind::Caf,
                parsed.blocks,
                Some(total_frames),
                false,
                span_ms,
                chunk_frames,
                span_mode,
            )?;
            Ok((probe, CafState::Alac(Box::new(state))))
        }
        CafCodec::Lossy(spec) => {
            let (probe, state) = lossy::open_caf(spec, span_ms, chunk_frames, span_mode)?;
            Ok((probe, CafState::Lossy(Box::new(state))))
        }
    }
}

pub(super) fn next_chunk(
    open_file: &mut OpenFile,
    state: &mut CafState,
) -> Result<Option<AudioChunk>> {
    match state {
        CafState::Lpcm(lpcm) => next_lpcm_chunk(open_file, lpcm),
        CafState::Alac(alac) => alac::next_chunk(open_file, alac),
        CafState::Lossy(lossy) => lossy::next_chunk(open_file, lossy),
    }
}

fn next_lpcm_chunk(
    open_file: &mut OpenFile,
    state: &mut CafLpcmState,
) -> Result<Option<AudioChunk>> {
    if state.next_frame >= state.end_frame {
        return Ok(None);
    }
    let remaining = state.end_frame - state.next_frame;
    let frames = usize::try_from(remaining.min(state.chunk_frames as u64))
        .map_err(|_| AudioTestError::new(ErrorCode::LimitExceeded, "CAF chunk too large"))?;
    let byte_len = u64::try_from(frames)
        .ok()
        .and_then(|frames| frames.checked_mul(state.block_align))
        .ok_or_else(|| AudioTestError::new(ErrorCode::LimitExceeded, "CAF byte length overflow"))?;
    let offset = state
        .data_offset
        .checked_add(
            state
                .next_frame
                .checked_mul(state.block_align)
                .ok_or_else(|| {
                    AudioTestError::new(ErrorCode::SpecMismatch, "CAF offset overflow")
                })?,
        )
        .ok_or_else(|| AudioTestError::new(ErrorCode::SpecMismatch, "CAF offset overflow"))?;
    open_file.file_mut().seek(SeekFrom::Start(offset))?;
    let mut bytes = vec![
        0u8;
        usize::try_from(byte_len).map_err(|_| {
            AudioTestError::new(
                ErrorCode::LimitExceeded,
                "CAF chunk exceeds addressable memory",
            )
        })?
    ];
    if let Err(error) = open_file.file_mut().read_exact(&mut bytes) {
        return Err(if error.kind() == std::io::ErrorKind::UnexpectedEof {
            AudioTestError::new(ErrorCode::Truncated, "CAF data truncated while reading")
        } else {
            error.into()
        });
    }
    let chunk = decode_pcm_bytes(
        &bytes,
        usize::from(state.channels),
        state.bits_per_sample,
        state.sample_format,
        state.big_endian,
    )?;
    state.next_frame += frames as u64;
    Ok(Some(chunk))
}

fn parse_caf(open_file: &mut OpenFile, file_len: u64) -> Result<ParsedCaf> {
    if file_len < HEADER_LEN {
        return Err(AudioTestError::new(
            ErrorCode::Truncated,
            "CAF header is shorter than 8 bytes",
        ));
    }
    let mut header = [0u8; 8];
    read_at(open_file, 0, &mut header, "CAF header")?;
    if &header[..4] != MAGIC {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedContainer,
            "missing CAF magic",
        ));
    }
    let version = u16::from_be_bytes([header[4], header[5]]);
    if version != 1 {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedContainer,
            format!("unsupported CAF version {version}"),
        ));
    }
    let flags = u16::from_be_bytes([header[6], header[7]]);
    if flags != 0 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "CAF header flags must be zero",
        ));
    }

    let mut position = HEADER_LEN;
    let mut chunks = 0usize;
    let mut first = true;
    let mut desc: Option<CafDesc> = None;
    let mut data: Option<(u64, u64)> = None;
    let mut chan_seen = false;
    let mut kuki: Option<Vec<u8>> = None;
    let mut pakt: Option<PaktSummary> = None;
    let mut info_seen = false;
    let mut blocks = Vec::new();

    while position < file_len {
        chunks += 1;
        if chunks > MAX_CHUNKS {
            return Err(AudioTestError::new(
                ErrorCode::LimitExceeded,
                "too many CAF chunks",
            ));
        }
        if position
            .checked_add(CHUNK_HEADER_LEN)
            .is_none_or(|end| end > file_len)
        {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                "CAF file has trailing bytes after its last chunk",
            ));
        }
        let mut chunk = [0u8; 12];
        read_at(open_file, position, &mut chunk, "CAF chunk header")?;
        let id = [chunk[0], chunk[1], chunk[2], chunk[3]];
        let size = i64::from_be_bytes(chunk[4..12].try_into().unwrap());
        if size < -1 {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                format!("CAF chunk has invalid negative size {size}"),
            ));
        }
        let payload_start = position + CHUNK_HEADER_LEN;
        let payload_len = if size == -1 {
            if &id != b"data" {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "only the CAF data chunk may have an unbounded size",
                ));
            }
            file_len - payload_start
        } else {
            u64::try_from(size).map_err(|_| {
                AudioTestError::new(ErrorCode::LimitExceeded, "CAF chunk size overflow")
            })?
        };
        let payload_end = payload_start.checked_add(payload_len).ok_or_else(|| {
            AudioTestError::new(ErrorCode::InvalidMetadata, "CAF chunk size overflow")
        })?;
        if payload_end > file_len {
            return Err(AudioTestError::new(
                ErrorCode::Truncated,
                "CAF chunk runs past end of file",
            ));
        }
        if first && &id != b"desc" {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                "CAF desc chunk must be first",
            ));
        }
        first = false;

        match &id {
            b"desc" => {
                if desc.is_some() {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "duplicate CAF desc chunk",
                    ));
                }
                if payload_len != 32 {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        format!("CAF desc chunk length is {payload_len}, expected 32"),
                    ));
                }
                let mut bytes = [0u8; 32];
                read_at(open_file, payload_start, &mut bytes, "CAF desc chunk")?;
                let sample_rate = f64::from_be_bytes(bytes[0..8].try_into().unwrap());
                if !sample_rate.is_finite()
                    || sample_rate <= 0.0
                    || sample_rate.fract() != 0.0
                    || sample_rate > f64::from(u32::MAX)
                {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        format!("CAF sample rate {sample_rate} is invalid"),
                    ));
                }
                let sample_rate = sample_rate as u32;
                if !SUPPORTED_SAMPLE_RATES.contains(&sample_rate) {
                    return Err(AudioTestError::new(
                        ErrorCode::UnsupportedSampleRate,
                        format!("unsupported CAF sample rate {sample_rate}"),
                    ));
                }
                let format_id = [bytes[8], bytes[9], bytes[10], bytes[11]];
                let flags = u32::from_be_bytes(bytes[12..16].try_into().unwrap());
                let bytes_per_packet = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
                let frames_per_packet = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
                let channels = u32::from_be_bytes(bytes[24..28].try_into().unwrap());
                let bits_per_channel = u32::from_be_bytes(bytes[28..32].try_into().unwrap());
                if channels == 0 || channels > u32::from(MAX_AUDIO_CHANNELS) {
                    return Err(AudioTestError::new(
                        ErrorCode::UnsupportedSampleFormat,
                        format!("unsupported CAF channel count {channels}"),
                    ));
                }
                desc = Some(CafDesc {
                    sample_rate,
                    format_id,
                    flags,
                    bytes_per_packet,
                    frames_per_packet,
                    channels,
                    bits_per_channel,
                });
                blocks.push("desc".into());
            }
            b"data" => {
                if data.is_some() {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "multiple CAF data chunks are not supported",
                    ));
                }
                if payload_len < 4 {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "CAF data chunk is shorter than its edit-count word",
                    ));
                }
                let mut edit_count = [0u8; 4];
                read_at(open_file, payload_start, &mut edit_count, "CAF data header")?;
                if u32::from_be_bytes(edit_count) != 0 {
                    return Err(AudioTestError::new(
                        ErrorCode::UnsupportedSampleFormat,
                        "CAF data edit entries are not supported",
                    ));
                }
                let data_offset = payload_start + 4;
                let data_len = payload_len - 4;
                if data_len == 0 {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "CAF data chunk is empty",
                    ));
                }
                data = Some((data_offset, data_len));
                blocks.push("data".into());
            }
            b"chan" => {
                if chan_seen {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "duplicate CAF chan chunk",
                    ));
                }
                if payload_len < 12 {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "CAF chan chunk is shorter than 12 bytes",
                    ));
                }
                let mut bytes = [0u8; 12];
                read_at(open_file, payload_start, &mut bytes, "CAF chan chunk")?;
                let descriptions = u32::from_be_bytes(bytes[8..12].try_into().unwrap());
                if descriptions > MAX_CHANNEL_DESCRIPTIONS {
                    return Err(AudioTestError::new(
                        ErrorCode::LimitExceeded,
                        format!("too many CAF channel descriptions {descriptions}"),
                    ));
                }
                let expected =
                    12u64
                        .checked_add(u64::from(descriptions) * 20)
                        .ok_or_else(|| {
                            AudioTestError::new(ErrorCode::LimitExceeded, "CAF chan size overflow")
                        })?;
                if payload_len != expected {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        format!("CAF chan length {payload_len} does not match {expected}"),
                    ));
                }
                chan_seen = true;
                blocks.push("chan".into());
            }
            b"kuki" => {
                if kuki.is_some() {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "duplicate CAF kuki chunk",
                    ));
                }
                if payload_len == 0 || payload_len > MAX_COOKIE_BYTES {
                    return Err(AudioTestError::new(
                        ErrorCode::LimitExceeded,
                        format!("CAF kuki chunk length {payload_len} is out of range"),
                    ));
                }
                let mut cookie = vec![0u8; payload_len as usize];
                read_at(open_file, payload_start, &mut cookie, "CAF kuki chunk")?;
                kuki = Some(cookie);
                blocks.push("kuki".into());
            }
            b"pakt" => {
                if pakt.is_some() {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "duplicate CAF pakt chunk",
                    ));
                }
                let desc = desc.as_ref().ok_or_else(|| {
                    AudioTestError::new(ErrorCode::InvalidMetadata, "CAF pakt appears before desc")
                })?;
                if &desc.format_id == b"alac" && desc.bytes_per_packet != 0 {
                    return Err(AudioTestError::new(
                        ErrorCode::UnsupportedSampleFormat,
                        "CAF ALAC requires variable packet sizes (bytes per packet 0)",
                    ));
                }
                let mut payload = vec![0u8; payload_len as usize];
                read_at(open_file, payload_start, &mut payload, "CAF pakt chunk")?;
                pakt = Some(parse_pakt(&payload, desc)?);
                blocks.push("pakt".into());
            }
            b"info" => {
                if info_seen {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "duplicate CAF info chunk",
                    ));
                }
                if payload_len > MAX_INFO_BYTES {
                    return Err(AudioTestError::new(
                        ErrorCode::LimitExceeded,
                        "CAF info chunk exceeds the strict limit",
                    ));
                }
                let mut payload = vec![0u8; payload_len as usize];
                read_at(open_file, payload_start, &mut payload, "CAF info chunk")?;
                validate_info(&payload)?;
                info_seen = true;
                blocks.push("info".into());
            }
            b"free" => {}
            _ => {
                let name = String::from_utf8_lossy(&id).trim().to_string();
                let name = if name.is_empty() {
                    "unknown".into()
                } else {
                    name
                };
                if !blocks.iter().any(|existing| existing == &name) {
                    blocks.push(name);
                }
            }
        }

        if size == -1 {
            position = file_len;
            break;
        }
        position = payload_end;
    }

    if position != file_len {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "CAF file has trailing bytes after its last chunk",
        ));
    }
    let desc = desc
        .ok_or_else(|| AudioTestError::new(ErrorCode::InvalidMetadata, "CAF has no desc chunk"))?;
    let (data_offset, data_len) = data
        .ok_or_else(|| AudioTestError::new(ErrorCode::InvalidMetadata, "CAF has no data chunk"))?;
    let (codec, total_frames) = match &desc.format_id {
        b"lpcm" => {
            if desc.flags & !0b11 != 0 {
                return Err(AudioTestError::new(
                    ErrorCode::UnsupportedSampleFormat,
                    format!("unsupported CAF LPCM format flags 0x{:08x}", desc.flags),
                ));
            }
            let float = desc.flags & 0b01 != 0;
            let big_endian = desc.flags & 0b10 == 0;
            let bits = u16::try_from(desc.bits_per_channel).map_err(|_| {
                AudioTestError::new(
                    ErrorCode::UnsupportedSampleFormat,
                    format!("unsupported CAF bits per channel {}", desc.bits_per_channel),
                )
            })?;
            let supported = if float {
                matches!(bits, 32 | 64)
            } else {
                matches!(bits, 16 | 24 | 32)
            };
            if !supported {
                return Err(AudioTestError::new(
                    ErrorCode::UnsupportedSampleFormat,
                    format!("unsupported CAF bits per channel {bits}"),
                ));
            }
            if desc.frames_per_packet != 1 {
                return Err(AudioTestError::new(
                    ErrorCode::UnsupportedSampleFormat,
                    format!(
                        "CAF LPCM frames per packet {} is not supported",
                        desc.frames_per_packet
                    ),
                ));
            }
            let bytes_per_sample = u32::from(bits / 8);
            let expected_bpp = desc.channels.checked_mul(bytes_per_sample).ok_or_else(|| {
                AudioTestError::new(ErrorCode::LimitExceeded, "CAF packet size overflow")
            })?;
            if desc.bytes_per_packet != expected_bpp {
                return Err(AudioTestError::new(
                    ErrorCode::SpecMismatch,
                    format!(
                        "CAF LPCM bytes per packet {} does not match channels/bits ({expected_bpp})",
                        desc.bytes_per_packet
                    ),
                ));
            }
            if data_len % u64::from(expected_bpp) != 0 {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    format!(
                        "CAF LPCM data size {data_len} is not aligned to {expected_bpp}-byte frames"
                    ),
                ));
            }
            let total_frames = data_len / u64::from(expected_bpp);
            if let Some(pakt) = &pakt {
                if pakt.packets != 0 {
                    return Err(AudioTestError::new(
                        ErrorCode::SpecMismatch,
                        "CAF LPCM has an unexpected non-empty packet table",
                    ));
                }
                if pakt.valid_frames != 0 && pakt.valid_frames != total_frames {
                    return Err(AudioTestError::new(
                        ErrorCode::SpecMismatch,
                        format!(
                            "CAF packet table declares {} frames, LPCM data has {total_frames}",
                            pakt.valid_frames
                        ),
                    ));
                }
            }
            (
                CafCodec::Lpcm {
                    float,
                    big_endian,
                    bits,
                },
                total_frames,
            )
        }
        b"alac" => {
            if desc.flags != 0 {
                return Err(AudioTestError::new(
                    ErrorCode::UnsupportedSampleFormat,
                    "CAF ALAC format flags must be zero",
                ));
            }
            if desc.bytes_per_packet != 0 {
                return Err(AudioTestError::new(
                    ErrorCode::UnsupportedSampleFormat,
                    "CAF ALAC requires variable packet sizes (bytes per packet 0)",
                ));
            }
            if kuki.is_none() {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "CAF ALAC is missing its kuki magic cookie",
                ));
            }
            let pakt = pakt.as_ref().ok_or_else(|| {
                AudioTestError::new(ErrorCode::InvalidMetadata, "CAF ALAC is missing pakt")
            })?;
            if pakt.priming != 0 {
                return Err(AudioTestError::new(
                    ErrorCode::UnsupportedSampleFormat,
                    format!("CAF ALAC priming frames {} are not supported", pakt.priming),
                ));
            }
            if pakt.valid_frames == 0 {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "CAF ALAC packet table declares zero valid frames",
                ));
            }
            if pakt.total_bytes != data_len {
                return Err(AudioTestError::new(
                    ErrorCode::SpecMismatch,
                    format!(
                        "CAF packet sizes total {} bytes but data chunk carries {data_len}",
                        pakt.total_bytes
                    ),
                ));
            }
            if desc.frames_per_packet == 0 {
                if pakt.frames_sum != Some(pakt.valid_frames) {
                    return Err(AudioTestError::new(
                        ErrorCode::SpecMismatch,
                        "CAF variable-frame packet table does not sum to valid frames",
                    ));
                }
            } else {
                let expected = pakt
                    .packets
                    .checked_mul(u64::from(desc.frames_per_packet))
                    .ok_or_else(|| {
                        AudioTestError::new(ErrorCode::LimitExceeded, "CAF frame count overflow")
                    })?;
                if pakt.valid_frames > expected
                    || expected - pakt.valid_frames != u64::try_from(pakt.remainder).unwrap_or(0)
                {
                    return Err(AudioTestError::new(
                        ErrorCode::SpecMismatch,
                        format!(
                            "CAF ALAC packet table valid frames {} / remainder {} disagree with {} packets x {} frames",
                            pakt.valid_frames, pakt.remainder, pakt.packets, desc.frames_per_packet
                        ),
                    ));
                }
                let last_start = pakt
                    .packets
                    .saturating_sub(1)
                    .checked_mul(u64::from(desc.frames_per_packet))
                    .ok_or_else(|| {
                        AudioTestError::new(ErrorCode::LimitExceeded, "CAF frame count overflow")
                    })?;
                if pakt.valid_frames <= last_start {
                    return Err(AudioTestError::new(
                        ErrorCode::SpecMismatch,
                        "CAF ALAC packet table has trailing empty packets",
                    ));
                }
            }
            (
                CafCodec::Alac {
                    total_frames: pakt.valid_frames,
                },
                pakt.valid_frames,
            )
        }
        b"aac " | b".mp3" | b"opus" => {
            let spec = parse_lossy_caf(
                &desc,
                kuki.as_deref(),
                pakt.as_ref(),
                data_offset,
                data_len,
                &blocks,
            )?;
            let total_frames = spec.valid_frames;
            (CafCodec::Lossy(spec), total_frames)
        }
        _ => {
            return Err(AudioTestError::new(
                ErrorCode::UnsupportedCodec,
                format!(
                    "unsupported CAF codec {:?}",
                    String::from_utf8_lossy(&desc.format_id)
                ),
            ));
        }
    };
    Ok(ParsedCaf {
        sample_rate: desc.sample_rate,
        channels: u16::try_from(desc.channels).unwrap_or(u16::MAX),
        codec,
        data_offset,
        total_frames,
        blocks,
    })
}

fn parse_lossy_caf(
    desc: &CafDesc,
    kuki: Option<&[u8]>,
    pakt: Option<&PaktSummary>,
    data_offset: u64,
    data_len: u64,
    blocks: &[String],
) -> Result<lossy::CafLossySpec> {
    if desc.bits_per_channel != 0 {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            format!(
                "CAF lossy bits per channel {} must be zero",
                desc.bits_per_channel
            ),
        ));
    }
    let (codec, opus_pre_skip) = match &desc.format_id {
        b"aac " => {
            if desc.flags > 5 {
                return Err(AudioTestError::new(
                    ErrorCode::UnsupportedSampleFormat,
                    format!("unsupported CAF AAC format flags {}", desc.flags),
                ));
            }
            if !matches!(desc.channels, 1 | 2) {
                return Err(AudioTestError::new(
                    ErrorCode::UnsupportedSampleFormat,
                    format!("unsupported CAF AAC channel count {}", desc.channels),
                ));
            }
            let cookie = kuki.ok_or_else(|| {
                AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "CAF AAC is missing its kuki magic cookie",
                )
            })?;
            let asc = parse_esds_asc(cookie)?;
            (lossy::CafLossyCodec::Aac { asc }, None)
        }
        b".mp3" => {
            if desc.flags != 0 {
                return Err(AudioTestError::new(
                    ErrorCode::UnsupportedSampleFormat,
                    format!("CAF MP3 format flags {} must be zero", desc.flags),
                ));
            }
            if !matches!(desc.channels, 1 | 2) {
                return Err(AudioTestError::new(
                    ErrorCode::UnsupportedSampleFormat,
                    format!("unsupported CAF MP3 channel count {}", desc.channels),
                ));
            }
            if kuki.is_some() {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "CAF MP3 has an unexpected kuki magic cookie",
                ));
            }
            (lossy::CafLossyCodec::Mp3, None)
        }
        b"opus" => {
            if desc.flags != 0 {
                return Err(AudioTestError::new(
                    ErrorCode::UnsupportedSampleFormat,
                    format!("CAF Opus format flags {} must be zero", desc.flags),
                ));
            }
            if desc.sample_rate != 48_000 {
                return Err(AudioTestError::new(
                    ErrorCode::UnsupportedSampleRate,
                    format!("CAF Opus sample rate {} is not 48000 Hz", desc.sample_rate),
                ));
            }
            if desc.channels == 0 || desc.channels > u32::from(super::strict::MAX_AUDIO_CHANNELS) {
                return Err(AudioTestError::new(
                    ErrorCode::UnsupportedSampleFormat,
                    format!("unsupported CAF Opus channel count {}", desc.channels),
                ));
            }
            let head = match kuki {
                Some(cookie) => lossy::parse_opus_head(Some(cookie))?,
                None => lossy::opus_head_for_channels(desc.channels as u16)?,
            };
            if head.channels != desc.channels as usize {
                return Err(AudioTestError::new(
                    ErrorCode::SpecMismatch,
                    format!(
                        "CAF Opus channel count {} disagrees with OpusHead {}",
                        desc.channels, head.channels
                    ),
                ));
            }
            let pre_skip = u64::from(head.pre_skip);
            (lossy::CafLossyCodec::Opus { head }, Some(pre_skip))
        }
        _ => unreachable!("parse_lossy_caf is only called for lossy format ids"),
    };
    let (table, total_raw_frames, priming, valid_frames) = match pakt {
        Some(pakt) => {
            let (table, total_raw_frames, expected_data_bytes) = if !pakt.entries.is_empty() {
                if pakt.packets != pakt.entries.len() as u64 {
                    return Err(AudioTestError::new(
                        ErrorCode::SpecMismatch,
                        "CAF packet table entry count disagrees with packet count",
                    ));
                }
                let mut total_raw = 0u64;
                for entry in &pakt.entries {
                    total_raw = total_raw.checked_add(entry.frames).ok_or_else(|| {
                        AudioTestError::new(ErrorCode::LimitExceeded, "CAF frame count overflow")
                    })?;
                }
                if let Some(frames_sum) = pakt.frames_sum
                    && frames_sum != total_raw
                {
                    return Err(AudioTestError::new(
                        ErrorCode::SpecMismatch,
                        "CAF packet table frame sum mismatch",
                    ));
                }
                let entries = pakt
                    .entries
                    .iter()
                    .map(|entry| lossy::CafPacketEntry {
                        size: entry.size,
                        frames: entry.frames,
                    })
                    .collect();
                (
                    lossy::CafPacketTable::Variable { entries },
                    total_raw,
                    pakt.total_bytes,
                )
            } else if desc.bytes_per_packet > 0 && desc.frames_per_packet > 0 {
                if pakt.packets != 0 {
                    return Err(AudioTestError::new(
                        ErrorCode::SpecMismatch,
                        "CAF constant-rate format carries a non-empty packet table",
                    ));
                }
                let bytes_per_packet = u64::from(desc.bytes_per_packet);
                if !data_len.is_multiple_of(bytes_per_packet) {
                    return Err(AudioTestError::new(
                        ErrorCode::SpecMismatch,
                        format!(
                            "CAF lossy data size {data_len} is not aligned to {bytes_per_packet}-byte packets"
                        ),
                    ));
                }
                let packets = data_len / bytes_per_packet;
                if packets == 0 {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "CAF lossy data chunk has no packets",
                    ));
                }
                let total_raw = packets
                    .checked_mul(u64::from(desc.frames_per_packet))
                    .ok_or_else(|| {
                        AudioTestError::new(ErrorCode::LimitExceeded, "CAF frame count overflow")
                    })?;
                (
                    lossy::CafPacketTable::Fixed {
                        bytes_per_packet,
                        frames_per_packet: u64::from(desc.frames_per_packet),
                        packets,
                    },
                    total_raw,
                    data_len,
                )
            } else {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "CAF lossy variable-packet stream has no packet table entries",
                ));
            };
            if expected_data_bytes != data_len {
                return Err(AudioTestError::new(
                    ErrorCode::SpecMismatch,
                    format!(
                        "CAF packet sizes total {expected_data_bytes} bytes but data chunk carries {data_len}"
                    ),
                ));
            }
            if pakt.valid_frames == 0 {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "CAF lossy packet table declares zero valid frames",
                ));
            }
            let mut priming = u64::try_from(pakt.priming).map_err(|_| {
                AudioTestError::new(ErrorCode::InvalidMetadata, "CAF negative priming frames")
            })?;
            let remainder = u64::try_from(pakt.remainder).map_err(|_| {
                AudioTestError::new(ErrorCode::InvalidMetadata, "CAF negative remainder frames")
            })?;
            let valid_frames = pakt.valid_frames;
            let relation = |start: u64| {
                start
                    .checked_add(valid_frames)
                    .and_then(|value| value.checked_add(remainder))
            };
            if relation(priming) != Some(total_raw_frames) {
                if let Some(pre_skip) = opus_pre_skip
                    && pre_skip != priming
                    && relation(pre_skip) == Some(total_raw_frames)
                {
                    priming = pre_skip;
                } else {
                    return Err(AudioTestError::new(
                        ErrorCode::SpecMismatch,
                        format!(
                            "CAF packet table priming {priming} + valid {valid_frames} + remainder {remainder} does not match decoded frames {total_raw_frames}"
                        ),
                    ));
                }
            }
            (table, total_raw_frames, priming, valid_frames)
        }
        None => {
            let bytes_per_packet = u64::from(desc.bytes_per_packet);
            let frames_per_packet = u64::from(desc.frames_per_packet);
            if bytes_per_packet == 0 || frames_per_packet == 0 {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "CAF variable-packet lossy stream is missing its pakt chunk",
                ));
            }
            if !data_len.is_multiple_of(bytes_per_packet) {
                return Err(AudioTestError::new(
                    ErrorCode::SpecMismatch,
                    format!(
                        "CAF lossy data size {data_len} is not aligned to {bytes_per_packet}-byte packets"
                    ),
                ));
            }
            let packets = data_len / bytes_per_packet;
            if packets == 0 {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "CAF lossy data chunk has no packets",
                ));
            }
            let total_raw = packets.checked_mul(frames_per_packet).ok_or_else(|| {
                AudioTestError::new(ErrorCode::LimitExceeded, "CAF frame count overflow")
            })?;
            let priming = opus_pre_skip.unwrap_or(0);
            if priming >= total_raw {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "CAF Opus pre-skip exceeds decoded frame count",
                ));
            }
            let valid_frames = total_raw - priming;
            (
                lossy::CafPacketTable::Fixed {
                    bytes_per_packet,
                    frames_per_packet,
                    packets,
                },
                total_raw,
                priming,
                valid_frames,
            )
        }
    };
    Ok(lossy::CafLossySpec {
        codec,
        sample_rate: desc.sample_rate,
        channels: u16::try_from(desc.channels).map_err(|_| {
            AudioTestError::new(
                ErrorCode::UnsupportedSampleFormat,
                "CAF channel count overflow",
            )
        })?,
        data_offset,
        data_len,
        table,
        total_raw_frames,
        priming,
        valid_frames,
        blocks: blocks.to_vec(),
    })
}

fn parse_descriptor_header(bytes: &[u8]) -> Result<(u8, usize, usize)> {
    let tag = *bytes
        .first()
        .ok_or_else(|| AudioTestError::new(ErrorCode::Truncated, "truncated CAF AAC descriptor"))?;
    let mut length = 0usize;
    let mut position = 1usize;
    let mut terminated = false;
    for _ in 0..4 {
        let byte = *bytes.get(position).ok_or_else(|| {
            AudioTestError::new(ErrorCode::Truncated, "truncated CAF AAC descriptor length")
        })?;
        position += 1;
        length = length
            .checked_mul(128)
            .and_then(|value| value.checked_add(usize::from(byte & 0x7f)))
            .ok_or_else(|| {
                AudioTestError::new(
                    ErrorCode::LimitExceeded,
                    "CAF AAC descriptor length overflow",
                )
            })?;
        if byte & 0x80 == 0 {
            terminated = true;
            break;
        }
    }
    if !terminated {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "unterminated CAF AAC descriptor length",
        ));
    }
    Ok((tag, length, position))
}

fn parse_esds_asc(payload: &[u8]) -> Result<Vec<u8>> {
    let descriptor = if payload.first() == Some(&0x03) {
        payload
    } else if payload.len() >= 5 && payload[..4] == [0, 0, 0, 0] {
        &payload[4..]
    } else {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "CAF AAC magic cookie is not an ES descriptor",
        ));
    };
    let (tag, length, header_len) = parse_descriptor_header(descriptor)?;
    if tag != 0x03 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "CAF AAC magic cookie is not an ES descriptor",
        ));
    }
    let body_end = header_len.checked_add(length).ok_or_else(|| {
        AudioTestError::new(
            ErrorCode::LimitExceeded,
            "CAF AAC descriptor length overflow",
        )
    })?;
    if body_end != descriptor.len() {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "CAF AAC ES descriptor length disagrees with the magic cookie",
        ));
    }
    let body = &descriptor[header_len..];
    if body.len() < 3 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "CAF AAC ES descriptor is shorter than its header",
        ));
    }
    let flags = body[2];
    let mut position = 3usize;
    if flags & 0x80 != 0 {
        position = position.checked_add(2).ok_or_else(|| {
            AudioTestError::new(ErrorCode::LimitExceeded, "CAF AAC descriptor overflow")
        })?;
    }
    if flags & 0x40 != 0 {
        let url_len = usize::from(*body.get(position).ok_or_else(|| {
            AudioTestError::new(ErrorCode::Truncated, "truncated CAF AAC URL descriptor")
        })?);
        position = position
            .checked_add(1)
            .and_then(|value| value.checked_add(url_len))
            .ok_or_else(|| {
                AudioTestError::new(ErrorCode::LimitExceeded, "CAF AAC descriptor overflow")
            })?;
    }
    if flags & 0x20 != 0 {
        position = position.checked_add(2).ok_or_else(|| {
            AudioTestError::new(ErrorCode::LimitExceeded, "CAF AAC descriptor overflow")
        })?;
    }
    if position > body.len() {
        return Err(AudioTestError::new(
            ErrorCode::Truncated,
            "CAF AAC ES descriptor fields run past its end",
        ));
    }
    let mut asc = None;
    while position < body.len() {
        let (tag, length, header_len) = parse_descriptor_header(&body[position..])?;
        let payload_start = position.checked_add(header_len).ok_or_else(|| {
            AudioTestError::new(ErrorCode::LimitExceeded, "CAF AAC descriptor overflow")
        })?;
        let payload_end = payload_start.checked_add(length).ok_or_else(|| {
            AudioTestError::new(ErrorCode::LimitExceeded, "CAF AAC descriptor overflow")
        })?;
        if payload_end > body.len() {
            return Err(AudioTestError::new(
                ErrorCode::Truncated,
                "CAF AAC descriptor runs past the ES descriptor",
            ));
        }
        if tag == 0x04 {
            let config = &body[payload_start..payload_end];
            if config.len() < 13 {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "CAF AAC DecoderConfigDescriptor is shorter than 13 bytes",
                ));
            }
            let object_type = config[0];
            if !matches!(object_type, 0x40 | 0x66 | 0x67 | 0x68) {
                return Err(AudioTestError::new(
                    ErrorCode::UnsupportedCodec,
                    format!("unsupported AAC object type indication 0x{object_type:02x}"),
                ));
            }
            let mut nested = 13usize;
            while nested < config.len() {
                let (nested_tag, nested_len, nested_header) =
                    parse_descriptor_header(&config[nested..])?;
                let nested_start = nested.checked_add(nested_header).ok_or_else(|| {
                    AudioTestError::new(ErrorCode::LimitExceeded, "CAF AAC descriptor overflow")
                })?;
                let nested_end = nested_start.checked_add(nested_len).ok_or_else(|| {
                    AudioTestError::new(ErrorCode::LimitExceeded, "CAF AAC descriptor overflow")
                })?;
                if nested_end > config.len() {
                    return Err(AudioTestError::new(
                        ErrorCode::Truncated,
                        "CAF AAC nested descriptor runs past its parent",
                    ));
                }
                if nested_tag == 0x05 {
                    if asc.is_some() {
                        return Err(AudioTestError::new(
                            ErrorCode::InvalidMetadata,
                            "CAF AAC magic cookie has duplicate DecoderSpecificInfo",
                        ));
                    }
                    if nested_start == nested_end {
                        return Err(AudioTestError::new(
                            ErrorCode::InvalidMetadata,
                            "CAF AAC DecoderSpecificInfo is empty",
                        ));
                    }
                    asc = Some(config[nested_start..nested_end].to_vec());
                }
                nested = nested_end;
            }
        }
        position = payload_end;
    }
    asc.ok_or_else(|| {
        AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "CAF AAC ES descriptor has no DecoderSpecificInfo",
        )
    })
}

fn parse_pakt(payload: &[u8], desc: &CafDesc) -> Result<PaktSummary> {
    if payload.len() < 24 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "CAF pakt chunk is shorter than 24 bytes",
        ));
    }
    let packets = i64::from_be_bytes(payload[0..8].try_into().unwrap());
    let valid_frames = i64::from_be_bytes(payload[8..16].try_into().unwrap());
    let priming = i32::from_be_bytes(payload[16..20].try_into().unwrap());
    let remainder = i32::from_be_bytes(payload[20..24].try_into().unwrap());
    if packets < 0 || valid_frames < 0 || priming < 0 || remainder < 0 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "CAF pakt chunk has negative packet/frame counts",
        ));
    }
    let packets = packets as u64;
    let valid_frames = valid_frames as u64;
    if packets > 1_000_000 {
        return Err(AudioTestError::new(
            ErrorCode::LimitExceeded,
            "CAF packet table has too many packets",
        ));
    }
    let mut position = 24usize;
    let mut total_bytes = 0u64;
    let mut frames_sum = None;
    let mut entries = Vec::new();
    match (desc.bytes_per_packet, desc.frames_per_packet) {
        (0, 0) => {
            let mut frames = 0u64;
            for _ in 0..packets {
                let size = read_varint(payload, &mut position)?;
                let packet_frames = read_varint(payload, &mut position)?;
                if size == 0 || packet_frames == 0 {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "CAF packet table entry has zero size or frames",
                    ));
                }
                entries.push(PaktEntry {
                    size,
                    frames: packet_frames,
                });
                total_bytes = total_bytes.checked_add(size).ok_or_else(|| {
                    AudioTestError::new(ErrorCode::LimitExceeded, "CAF packet size overflow")
                })?;
                frames = frames.checked_add(packet_frames).ok_or_else(|| {
                    AudioTestError::new(ErrorCode::LimitExceeded, "CAF packet frame overflow")
                })?;
            }
            frames_sum = Some(frames);
        }
        (0, frames_per_packet) => {
            for _ in 0..packets {
                let size = read_varint(payload, &mut position)?;
                if size == 0 {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "CAF packet table entry has zero size",
                    ));
                }
                entries.push(PaktEntry {
                    size,
                    frames: u64::from(frames_per_packet),
                });
                total_bytes = total_bytes.checked_add(size).ok_or_else(|| {
                    AudioTestError::new(ErrorCode::LimitExceeded, "CAF packet size overflow")
                })?;
            }
        }
        (bytes_per_packet, 0) => {
            if packets != 0 && bytes_per_packet == 0 {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "CAF packet table is malformed",
                ));
            }
            let mut frames = 0u64;
            for _ in 0..packets {
                let packet_frames = read_varint(payload, &mut position)?;
                if packet_frames == 0 {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "CAF packet table entry has zero frames",
                    ));
                }
                entries.push(PaktEntry {
                    size: u64::from(bytes_per_packet),
                    frames: packet_frames,
                });
                frames = frames.checked_add(packet_frames).ok_or_else(|| {
                    AudioTestError::new(ErrorCode::LimitExceeded, "CAF packet frame overflow")
                })?;
                total_bytes = total_bytes
                    .checked_add(u64::from(bytes_per_packet))
                    .ok_or_else(|| {
                        AudioTestError::new(ErrorCode::LimitExceeded, "CAF packet size overflow")
                    })?;
            }
            frames_sum = Some(frames);
        }
        (_, _) => {
            if packets != 0 {
                return Err(AudioTestError::new(
                    ErrorCode::SpecMismatch,
                    "CAF constant-rate format carries a non-empty packet table",
                ));
            }
        }
    }
    if position != payload.len() {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "CAF pakt chunk has trailing bytes after its packet entries",
        ));
    }
    Ok(PaktSummary {
        packets,
        valid_frames,
        priming,
        remainder,
        total_bytes,
        frames_sum,
        entries,
    })
}

fn read_varint(payload: &[u8], position: &mut usize) -> Result<u64> {
    let mut value = 0u64;
    for _ in 0..9 {
        let byte = *payload.get(*position).ok_or_else(|| {
            AudioTestError::new(ErrorCode::Truncated, "truncated CAF packet-table varint")
        })?;
        *position += 1;
        value = value
            .checked_shl(7)
            .and_then(|value| value.checked_add(u64::from(byte & 0x7f)))
            .ok_or_else(|| {
                AudioTestError::new(ErrorCode::LimitExceeded, "CAF packet-table varint overflow")
            })?;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(AudioTestError::new(
        ErrorCode::InvalidMetadata,
        "unterminated CAF packet-table varint",
    ))
}

fn validate_info(payload: &[u8]) -> Result<()> {
    if payload.len() < 4 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "CAF info chunk is shorter than its entry count",
        ));
    }
    let count = u32::from_be_bytes(payload[0..4].try_into().unwrap());
    let mut position = 4usize;
    for _ in 0..count {
        for _ in 0..2 {
            let rest = payload.get(position..).ok_or_else(|| {
                AudioTestError::new(ErrorCode::Truncated, "truncated CAF info entry")
            })?;
            let end = rest.iter().position(|&byte| byte == 0).ok_or_else(|| {
                AudioTestError::new(ErrorCode::InvalidMetadata, "unterminated CAF info string")
            })?;
            std::str::from_utf8(&rest[..end]).map_err(|_| {
                AudioTestError::new(ErrorCode::InvalidMetadata, "CAF info string is not UTF-8")
            })?;
            position += end + 1;
        }
    }
    if position != payload.len() {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "CAF info chunk has trailing bytes",
        ));
    }
    Ok(())
}

fn read_at(open_file: &mut OpenFile, offset: u64, buffer: &mut [u8], context: &str) -> Result<()> {
    open_file.file_mut().seek(SeekFrom::Start(offset))?;
    open_file.file_mut().read_exact(buffer).map_err(|error| {
        if error.kind() == std::io::ErrorKind::UnexpectedEof {
            AudioTestError::new(ErrorCode::Truncated, format!("{context} truncated"))
        } else {
            error.into()
        }
    })
}

fn map_probe_error(context: &str, error: symphonia::core::errors::Error) -> AudioTestError {
    AudioTestError::new(ErrorCode::DecodeFailed, format!("{context}: {error}"))
}
