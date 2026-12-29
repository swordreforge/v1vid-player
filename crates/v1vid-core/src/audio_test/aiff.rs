//! Strict, read-only AIFF / AIFF-C PCM input for the audio-test layer.
//!
//! Parses the big-endian FORM/COMM/SSND layout directly (no playback decoder)
//! and streams native integer or IEEE-float samples. Classic AIFF integer PCM
//! (big-endian), AIFF-C `NONE`/`twos`, `sowt` little-endian integer PCM and
//! `fl32`/`fl64` big-endian float are supported; unsupported compression
//! types, malformed COMM/SSND chunks, partial data frames and non-finite
//! floats are rejected.

use std::io::{Read, Seek, SeekFrom};

use super::error::{AudioTestError, ErrorCode, Result};
use super::identity::OpenFile;
use super::strict::{
    AudioChunk, AudioProbe, CodecKind, ContainerKind, FrameSpan, MAX_AUDIO_CHANNELS,
    SUPPORTED_SAMPLE_RATES, SampleFormat,
};

const MAX_AIFF_CHUNKS: usize = 4_096;
const MAX_AIFF_COMM_BYTES: u64 = 4_096;

pub(super) struct AiffState {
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

struct ParsedAiff {
    sample_format: SampleFormat,
    big_endian: bool,
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u16,
    block_align: u64,
    data_offset: u64,
    total_frames: u64,
    chunks: Vec<String>,
}

struct ParsedComm {
    sample_format: SampleFormat,
    big_endian: bool,
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u16,
    num_frames: u32,
}

pub(super) fn open(
    open_file: &mut OpenFile,
    span_ms: Option<(u64, u64)>,
    chunk_frames: usize,
) -> Result<(AudioProbe, AiffState)> {
    let file_len = open_file.snapshot().size;
    let parsed = parse_aiff(open_file, file_len)?;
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
    let probe = AudioProbe {
        container: ContainerKind::Aiff,
        codec: match parsed.sample_format {
            SampleFormat::Integer => CodecKind::PcmInteger,
            SampleFormat::Float => CodecKind::PcmFloat,
            SampleFormat::Dsd => unreachable!("AIFF never reports DSD"),
        },
        sample_format: parsed.sample_format,
        lossy: false,
        sample_rate: parsed.sample_rate,
        channels: parsed.channels,
        downmixed_from_channels: None,
        bits_per_sample: parsed.bits_per_sample,
        total_frames: parsed.total_frames,
        span,
        source_frames,
        metadata_blocks: parsed.chunks,
    };
    let state = AiffState {
        data_offset: parsed.data_offset,
        block_align: parsed.block_align,
        channels: parsed.channels,
        bits_per_sample: parsed.bits_per_sample,
        sample_format: parsed.sample_format,
        big_endian: parsed.big_endian,
        chunk_frames,
        next_frame: read_start,
        end_frame: read_end,
    };
    Ok((probe, state))
}

fn parse_aiff(open_file: &mut OpenFile, file_len: u64) -> Result<ParsedAiff> {
    let mut header = [0u8; 12];
    open_file.file_mut().seek(SeekFrom::Start(0))?;
    open_file.file_mut().read_exact(&mut header)?;
    if &header[..4] != b"FORM" || (&header[8..12] != b"AIFF" && &header[8..12] != b"AIFC") {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedContainer,
            "missing AIFF/AIFC FORM header",
        ));
    }
    let is_aifc = &header[8..12] == b"AIFC";
    let form_size = u64::from(u32::from_be_bytes(header[4..8].try_into().unwrap()));
    let form_end = 8u64.checked_add(form_size).ok_or_else(|| {
        AudioTestError::new(ErrorCode::InvalidMetadata, "AIFF FORM size overflow")
    })?;
    if form_end > file_len {
        return Err(AudioTestError::new(
            ErrorCode::Truncated,
            "AIFF FORM size exceeds file length",
        ));
    }
    if form_end < 12 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "AIFF FORM size is too small",
        ));
    }

    let mut position = 12u64;
    let mut chunks = Vec::new();
    let mut comm: Option<ParsedComm> = None;
    let mut data: Option<(u64, u64)> = None;
    while position < form_end {
        if chunks.len() >= MAX_AIFF_CHUNKS {
            return Err(AudioTestError::new(
                ErrorCode::LimitExceeded,
                "too many AIFF chunks",
            ));
        }
        if position.checked_add(8).is_none_or(|end| end > form_end) {
            return Err(AudioTestError::new(
                ErrorCode::Truncated,
                "truncated AIFF chunk header",
            ));
        }
        open_file.file_mut().seek(SeekFrom::Start(position))?;
        let mut chunk_header = [0u8; 8];
        open_file.file_mut().read_exact(&mut chunk_header)?;
        let id = [
            chunk_header[0],
            chunk_header[1],
            chunk_header[2],
            chunk_header[3],
        ];
        let size = u64::from(u32::from_be_bytes(chunk_header[4..8].try_into().unwrap()));
        let data_start = position + 8;
        let data_end = data_start.checked_add(size).ok_or_else(|| {
            AudioTestError::new(ErrorCode::InvalidMetadata, "AIFF chunk size overflow")
        })?;
        if data_end > form_end {
            return Err(AudioTestError::new(
                ErrorCode::Truncated,
                "AIFF chunk runs past FORM end",
            ));
        }
        match &id {
            b"COMM" => {
                if comm.is_some() {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "duplicate AIFF COMM chunk",
                    ));
                }
                if size > MAX_AIFF_COMM_BYTES {
                    return Err(AudioTestError::new(
                        ErrorCode::LimitExceeded,
                        "AIFF COMM chunk exceeds the strict limit",
                    ));
                }
                let mut bytes = vec![0u8; size as usize];
                open_file.file_mut().seek(SeekFrom::Start(data_start))?;
                open_file.file_mut().read_exact(&mut bytes)?;
                comm = Some(parse_comm(&bytes, is_aifc)?);
                chunks.push("comm".into());
            }
            b"SSND" => {
                if data.is_some() {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "multiple AIFF SSND chunks are not supported",
                    ));
                }
                if size < 8 {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "AIFF SSND chunk is shorter than 8 bytes",
                    ));
                }
                let mut ssnd = [0u8; 8];
                open_file.file_mut().seek(SeekFrom::Start(data_start))?;
                open_file.file_mut().read_exact(&mut ssnd)?;
                let offset = u64::from(u32::from_be_bytes(ssnd[0..4].try_into().unwrap()));
                let block_size = u32::from_be_bytes(ssnd[4..8].try_into().unwrap());
                if block_size != 0 {
                    return Err(AudioTestError::new(
                        ErrorCode::UnsupportedSampleFormat,
                        "AIFF SSND block-aligned sound data is not supported",
                    ));
                }
                let payload = size - 8;
                if offset > payload {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "AIFF SSND offset exceeds chunk payload",
                    ));
                }
                data = Some((data_start + 8 + offset, payload - offset));
                chunks.push("ssnd".into());
            }
            _ => {
                let name = String::from_utf8_lossy(&id).trim().to_ascii_lowercase();
                chunks.push(if name.is_empty() {
                    "unknown".into()
                } else {
                    name
                });
            }
        }
        let padded = data_end + (size & 1);
        position = if padded <= form_end { padded } else { data_end };
    }

    let comm = comm
        .ok_or_else(|| AudioTestError::new(ErrorCode::InvalidMetadata, "AIFF has no COMM chunk"))?;
    let (data_offset, data_size) = data
        .ok_or_else(|| AudioTestError::new(ErrorCode::InvalidMetadata, "AIFF has no SSND chunk"))?;
    let block_align = u64::from(comm.bits_per_sample / 8) * u64::from(comm.channels);
    if data_size == 0 || data_size % block_align != 0 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            format!(
                "AIFF sound data size {data_size} is empty or not aligned to block align {block_align}"
            ),
        ));
    }
    let total_frames = data_size / block_align;
    if u64::from(comm.num_frames) != total_frames {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            format!(
                "AIFF COMM declares {} frames but SSND contains {total_frames}",
                comm.num_frames
            ),
        ));
    }
    Ok(ParsedAiff {
        sample_format: comm.sample_format,
        big_endian: comm.big_endian,
        sample_rate: comm.sample_rate,
        channels: comm.channels,
        bits_per_sample: comm.bits_per_sample,
        block_align,
        data_offset,
        total_frames,
        chunks,
    })
}

fn parse_comm(bytes: &[u8], is_aifc: bool) -> Result<ParsedComm> {
    if bytes.len() < 18 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "AIFF COMM chunk is shorter than 18 bytes",
        ));
    }
    let channels = u16::from_be_bytes(bytes[0..2].try_into().unwrap());
    let num_frames = u32::from_be_bytes(bytes[2..6].try_into().unwrap());
    let sample_size = u16::from_be_bytes(bytes[6..8].try_into().unwrap());
    let sample_rate = parse_extended80(&bytes[8..18])?;
    if channels == 0 || channels > MAX_AUDIO_CHANNELS {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            format!("unsupported AIFF channel count {channels}"),
        ));
    }
    if !SUPPORTED_SAMPLE_RATES.contains(&sample_rate) {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleRate,
            format!("unsupported AIFF sample rate {sample_rate}"),
        ));
    }
    let (sample_format, big_endian) = if is_aifc {
        if bytes.len() < 23 {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                "AIFF-C COMM chunk is missing its compression name",
            ));
        }
        let name_len = usize::from(bytes[22]);
        if 23usize
            .checked_add(name_len)
            .is_none_or(|end| end > bytes.len())
        {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                "AIFF-C COMM compression name runs past the chunk",
            ));
        }
        match &bytes[18..22] {
            b"NONE" | b"twos" => (SampleFormat::Integer, true),
            b"sowt" => (SampleFormat::Integer, false),
            b"fl32" | b"FL32" => {
                if sample_size != 32 {
                    return Err(AudioTestError::new(
                        ErrorCode::UnsupportedSampleFormat,
                        format!("AIFF-C fl32 has {sample_size}-bit sample size"),
                    ));
                }
                (SampleFormat::Float, true)
            }
            b"fl64" | b"FL64" => {
                if sample_size != 64 {
                    return Err(AudioTestError::new(
                        ErrorCode::UnsupportedSampleFormat,
                        format!("AIFF-C fl64 has {sample_size}-bit sample size"),
                    ));
                }
                (SampleFormat::Float, true)
            }
            other => {
                return Err(AudioTestError::new(
                    ErrorCode::UnsupportedCodec,
                    format!(
                        "unsupported AIFF-C compression type {:?}",
                        String::from_utf8_lossy(other)
                    ),
                ));
            }
        }
    } else {
        (SampleFormat::Integer, true)
    };
    let supported_bits = match sample_format {
        SampleFormat::Integer => matches!(sample_size, 16 | 24 | 32),
        SampleFormat::Float => matches!(sample_size, 32 | 64),
        SampleFormat::Dsd => false,
    };
    if !supported_bits {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            format!("unsupported AIFF bits per sample {sample_size}"),
        ));
    }
    if num_frames == 0 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "AIFF COMM declares zero sample frames",
        ));
    }
    Ok(ParsedComm {
        sample_format,
        big_endian,
        sample_rate,
        channels,
        bits_per_sample: sample_size,
        num_frames,
    })
}

fn parse_extended80(bytes: &[u8]) -> Result<u32> {
    if bytes.len() != 10 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "AIFF sample rate is not a 10-byte extended value",
        ));
    }
    let sign = bytes[0] & 0x80 != 0;
    let exponent = (u16::from(bytes[0] & 0x7f) << 8) | u16::from(bytes[1]);
    let mantissa = u64::from_be_bytes(bytes[2..10].try_into().unwrap());
    if sign || exponent == 0x7fff || (exponent == 0 && mantissa == 0) {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "invalid AIFF extended sample rate",
        ));
    }
    if exponent == 0 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "AIFF extended sample rate is subnormal",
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
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "AIFF extended sample rate is out of range or not integral",
        ));
    }
    Ok(rounded as u32)
}

pub(super) fn next_chunk(
    open_file: &mut OpenFile,
    state: &mut AiffState,
) -> Result<Option<AudioChunk>> {
    if state.next_frame >= state.end_frame {
        return Ok(None);
    }
    let remaining = state.end_frame - state.next_frame;
    let frames = usize::try_from(remaining.min(state.chunk_frames as u64))
        .map_err(|_| AudioTestError::new(ErrorCode::LimitExceeded, "AIFF chunk too large"))?;
    let byte_len = u64::try_from(frames)
        .ok()
        .and_then(|frames| frames.checked_mul(state.block_align))
        .ok_or_else(|| {
            AudioTestError::new(ErrorCode::LimitExceeded, "AIFF byte length overflow")
        })?;
    let offset = state
        .data_offset
        .checked_add(
            state
                .next_frame
                .checked_mul(state.block_align)
                .ok_or_else(|| {
                    AudioTestError::new(ErrorCode::SpecMismatch, "AIFF frame offset overflow")
                })?,
        )
        .ok_or_else(|| AudioTestError::new(ErrorCode::SpecMismatch, "AIFF data offset overflow"))?;
    open_file.file_mut().seek(SeekFrom::Start(offset))?;
    let mut bytes = vec![
        0u8;
        usize::try_from(byte_len).map_err(|_| {
            AudioTestError::new(
                ErrorCode::LimitExceeded,
                "AIFF chunk exceeds addressable memory",
            )
        })?
    ];
    if let Err(error) = open_file.file_mut().read_exact(&mut bytes) {
        return Err(if error.kind() == std::io::ErrorKind::UnexpectedEof {
            AudioTestError::new(ErrorCode::Truncated, "AIFF data truncated while reading")
        } else {
            error.into()
        });
    }
    let channels = usize::from(state.channels);
    let chunk = match state.sample_format {
        SampleFormat::Integer => {
            let mut planes = vec![Vec::with_capacity(frames); channels];
            let bytes_per = usize::from(state.bits_per_sample / 8);
            for frame in bytes.chunks_exact(bytes_per * channels) {
                for (channel, plane) in planes.iter_mut().enumerate() {
                    let offset = channel * bytes_per;
                    let value = match (state.bits_per_sample, state.big_endian) {
                        (16, true) => i32::from(i16::from_be_bytes(
                            frame[offset..offset + 2].try_into().unwrap(),
                        )),
                        (16, false) => i32::from(i16::from_le_bytes(
                            frame[offset..offset + 2].try_into().unwrap(),
                        )),
                        (24, true) => {
                            let raw = (u32::from(frame[offset]) << 16)
                                | (u32::from(frame[offset + 1]) << 8)
                                | u32::from(frame[offset + 2]);
                            if raw & 0x80_0000 != 0 {
                                (raw | 0xff00_0000) as i32
                            } else {
                                raw as i32
                            }
                        }
                        (24, false) => {
                            let raw = u32::from(frame[offset])
                                | (u32::from(frame[offset + 1]) << 8)
                                | (u32::from(frame[offset + 2]) << 16);
                            if raw & 0x80_0000 != 0 {
                                (raw | 0xff00_0000) as i32
                            } else {
                                raw as i32
                            }
                        }
                        (32, true) => {
                            i32::from_be_bytes(frame[offset..offset + 4].try_into().unwrap())
                        }
                        (32, false) => {
                            i32::from_le_bytes(frame[offset..offset + 4].try_into().unwrap())
                        }
                        _ => unreachable!("validated in AIFF parser"),
                    };
                    plane.push(value);
                }
            }
            AudioChunk::new(planes)?
        }
        SampleFormat::Dsd => {
            return Err(AudioTestError::new(
                ErrorCode::SpecMismatch,
                "AIFF stream unexpectedly reported DSD",
            ));
        }
        SampleFormat::Float => {
            let mut planes = vec![Vec::with_capacity(frames); channels];
            match state.bits_per_sample {
                32 => {
                    for frame in bytes.chunks_exact(4 * channels) {
                        for (channel, plane) in planes.iter_mut().enumerate() {
                            let offset = channel * 4;
                            let value =
                                f32::from_be_bytes(frame[offset..offset + 4].try_into().unwrap());
                            plane.push(f64::from(value));
                        }
                    }
                }
                64 => {
                    for frame in bytes.chunks_exact(8 * channels) {
                        for (channel, plane) in planes.iter_mut().enumerate() {
                            let offset = channel * 8;
                            let value =
                                f64::from_be_bytes(frame[offset..offset + 8].try_into().unwrap());
                            plane.push(value);
                        }
                    }
                }
                _ => unreachable!("validated in AIFF parser"),
            }
            AudioChunk::new_float(planes)?
        }
    };
    state.next_frame += frames as u64;
    Ok(Some(chunk))
}
