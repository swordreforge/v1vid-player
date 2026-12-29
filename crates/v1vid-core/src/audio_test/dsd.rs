//! Strict, read-only DSF / DSDIFF (DSD) input for the audio-test layer.
//!
//! DSF and raw DSDIFF expose native one-bit DSD samples; DSDIFF `DST `
//! frames are decompressed with the low-level MIT `decode::dst` decoder
//! directly (never through `decode::Reader` or the playback DSD readers,
//! whose permissive headers and silence substitution are not acceptable as
//! evidence). There is no container checksum in DSF/DSDIFF/DST, so integrity
//! is structural plus successful DST frame decompression.
//!
//! Chunks carry packed MSB-first bit planes with exact valid-bit accounting.
//! FullFile validates the entire stream; SeekSpan reads only the requested
//! span (DSF block-aligned reads, DSDIFF byte reads, or DST frame decode when
//! needed) and stops at the span end. No spectral evidence is inferred here
//! or by the current evidence layer for DSD.

use std::io::{Read, Seek, SeekFrom};

use crate::decode::dsd::{dff_is_context_id, dff_named_position, dsf_channel_positions};
use crate::decode::dst::DstDecoder;

use super::error::{AudioTestError, ErrorCode, Result};
use super::identity::OpenFile;
use super::strict::{
    AudioChunk, AudioProbe, CodecKind, ContainerKind, FlacSpanMode, FrameSpan, MAX_AUDIO_CHANNELS,
    SampleFormat,
};

pub(super) const DSD_RATES: [u32; 5] = [2_822_400, 5_644_800, 11_289_600, 22_579_200, 45_158_400];
const DSF_HEADER_LEN: u64 = 92;
const DSF_DATA_OFFSET: u64 = 92;
const DSF_MAX_BLOCK_SIZE: usize = 1 << 20;
const DFF_MAX_CHUNKS: usize = 4_096;
const DFF_MAX_PROP_CHUNKS: usize = 256;
const DFF_MAX_DST_FRAMES: usize = 1_000_000;
const DFF_MAX_DST_FRAME_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy)]
struct DsfLayout {
    data_offset: u64,
    block_size: usize,
    channels: usize,
    total_bits: u64,
}

#[derive(Debug, Clone, Copy)]
struct DffRawLayout {
    data_offset: u64,
    channels: usize,
    total_bits: u64,
}

#[derive(Debug, Clone, Copy)]
struct DstFrame {
    offset: u64,
    length: u32,
}

struct DstLayout {
    frames: Vec<DstFrame>,
    per_channel_bytes: usize,
    frame_bits: u64,
    total_bits: u64,
}

enum DsdSource {
    Dsf(DsfLayout),
    DffRaw(DffRawLayout),
    Dst(DstLayout),
}

pub(super) struct DsdState {
    source: DsdSource,
    channels: u16,
    source_frames: u64,
    chunk_frames: usize,
    read_cursor: u64,
    read_end: u64,
    emit_start: u64,
    emit_end: u64,
    emitted: u64,
    dst_decoder: Option<DstDecoder>,
    dst_current_frame: Option<usize>,
    dst_input: Vec<u8>,
    dst_decoded: Vec<u8>,
    finished: bool,
}

struct ParsedDsd {
    source: DsdSource,
    sample_rate: u32,
    channels: usize,
    total_bits: u64,
    metadata: Vec<String>,
}

pub(super) fn open(
    open_file: &mut OpenFile,
    span_ms: Option<(u64, u64)>,
    chunk_frames: usize,
    span_mode: FlacSpanMode,
) -> Result<(AudioProbe, DsdState)> {
    let file_len = open_file.snapshot().size;
    let parsed = parse_container(open_file, file_len)?;
    let total_bits = parsed.total_bits;
    let span = match span_ms {
        Some((start_ms, end_ms)) => {
            let span = FrameSpan::from_milliseconds(start_ms, end_ms, parsed.sample_rate)?;
            span.validate_against(total_bits)?;
            Some(span)
        }
        None => None,
    };
    if span_mode == FlacSpanMode::SeekSpan && span.is_none() {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            "DSD SeekSpan mode requires a finite span",
        ));
    }
    let (emit_start, emit_end) = match span {
        Some(span) => (span.start_frame, span.end_frame),
        None => (0, total_bits),
    };
    let (read_cursor, read_end) = if span_mode == FlacSpanMode::SeekSpan {
        (emit_start, emit_end)
    } else {
        (0, total_bits)
    };
    let source_frames = emit_end - emit_start;
    let (container, codec) = match &parsed.source {
        DsdSource::Dsf(_) => (ContainerKind::Dsf, CodecKind::DsdRaw),
        DsdSource::DffRaw(_) => (ContainerKind::Dff, CodecKind::DsdRaw),
        DsdSource::Dst(_) => (ContainerKind::Dff, CodecKind::DsdDst),
    };
    let is_dst = matches!(parsed.source, DsdSource::Dst(_));
    let dst_decoder = if is_dst {
        Some(DstDecoder::new(parsed.channels).ok_or_else(|| {
            AudioTestError::new(
                ErrorCode::UnsupportedSampleFormat,
                format!("unsupported DST channel count {}", parsed.channels),
            )
        })?)
    } else {
        None
    };
    let probe = AudioProbe {
        container,
        codec,
        sample_format: SampleFormat::Dsd,
        lossy: false,
        sample_rate: parsed.sample_rate,
        channels: parsed.channels as u16,
        downmixed_from_channels: None,
        bits_per_sample: 1,
        total_frames: total_bits,
        span,
        source_frames,
        metadata_blocks: parsed.metadata,
    };
    let state = DsdState {
        source: parsed.source,
        channels: parsed.channels as u16,
        source_frames,
        chunk_frames,
        read_cursor,
        read_end,
        emit_start,
        emit_end,
        emitted: 0,
        dst_decoder,
        dst_current_frame: None,
        dst_input: Vec::new(),
        dst_decoded: Vec::new(),
        finished: false,
    };
    Ok((probe, state))
}

pub(super) fn next_chunk(
    open_file: &mut OpenFile,
    state: &mut DsdState,
) -> Result<Option<AudioChunk>> {
    if state.finished {
        return Ok(None);
    }
    loop {
        if state.read_cursor >= state.read_end {
            if state.emitted != state.source_frames {
                return Err(AudioTestError::new(
                    ErrorCode::FrameGap,
                    format!(
                        "DSD decoded {} bits, expected {}",
                        state.emitted, state.source_frames
                    ),
                ));
            }
            state.finished = true;
            return Ok(None);
        }
        let take = (state.read_end - state.read_cursor).min(state.chunk_frames as u64) as usize;
        let chunk_start = state.read_cursor;
        let packed = read_source_bits(open_file, state, chunk_start, take)?;
        let chunk_end = chunk_start + take as u64;
        state.read_cursor = chunk_end;
        let overlap_start = chunk_start.max(state.emit_start);
        let overlap_end = chunk_end.min(state.emit_end);
        if overlap_start >= overlap_end {
            continue;
        }
        let offset = (overlap_start - chunk_start) as usize;
        let output_bits = (overlap_end - overlap_start) as usize;
        let channels = usize::from(state.channels);
        let chunk_planes = if offset == 0 && output_bits == take {
            packed
        } else {
            slice_dsd_bits(&packed, channels, offset, output_bits)
        };
        let chunk = AudioChunk::new_dsd(chunk_planes, output_bits)?;
        state.emitted = state.emitted.saturating_add(output_bits as u64);
        return Ok(Some(chunk));
    }
}

fn parse_container(open_file: &mut OpenFile, file_len: u64) -> Result<ParsedDsd> {
    let mut header = [0u8; 16];
    if file_len < 4 {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedContainer,
            "DSD input is too short",
        ));
    }
    let header_len = read_up_to_at(open_file, 0, &mut header, "DSD header")?;
    if header_len >= 4 && &header[..4] == b"DSD " {
        return parse_dsf(open_file, file_len);
    }
    if header_len >= 16 && &header[..4] == b"FRM8" && &header[12..16] == b"DSD " {
        return parse_dff(open_file, file_len);
    }
    Err(AudioTestError::new(
        ErrorCode::UnsupportedContainer,
        "not a DSF or DSDIFF (DSD) container",
    ))
}

fn parse_dsf(open_file: &mut OpenFile, file_len: u64) -> Result<ParsedDsd> {
    if file_len < DSF_HEADER_LEN {
        return Err(AudioTestError::new(
            ErrorCode::Truncated,
            "DSF header is shorter than 92 bytes",
        ));
    }
    let mut header = [0u8; 92];
    read_exact_at(open_file, 0, &mut header, "DSF header")?;
    if &header[0..4] != b"DSD " || &header[28..32] != b"fmt " || &header[80..84] != b"data" {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "DSF is missing the DSD/fmt/data chunk layout",
        ));
    }
    let dsd_chunk_size = le_u64(&header[4..12]);
    if dsd_chunk_size != 28 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            format!("DSF DSD chunk size {dsd_chunk_size} is not 28"),
        ));
    }
    let declared_file_size = le_u64(&header[12..20]);
    if declared_file_size > file_len {
        return Err(AudioTestError::new(
            ErrorCode::Truncated,
            format!("DSF header declares {declared_file_size} bytes but file has {file_len}"),
        ));
    }
    if declared_file_size < file_len {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            format!(
                "DSF has {} unexpected trailing bytes",
                file_len - declared_file_size
            ),
        ));
    }
    let metadata_offset = le_u64(&header[20..28]);
    let fmt_chunk_size = le_u64(&header[32..40]);
    if fmt_chunk_size != 52 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            format!("DSF fmt chunk size {fmt_chunk_size} is not 52"),
        ));
    }
    let format_version = le_u32(&header[40..44]);
    let format_id = le_u32(&header[44..48]);
    let channel_type = le_u32(&header[48..52]);
    let channel_num = le_u32(&header[52..56]);
    let sample_rate = le_u32(&header[56..60]);
    let bits_per_sample = le_u32(&header[60..64]);
    let sample_bits = le_u64(&header[64..72]);
    let block_size = le_u32(&header[72..76]) as usize;
    let reserved = le_u32(&header[76..80]);
    if format_version != 1 || format_id != 0 || reserved != 0 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            format!(
                "DSF fmt version/id/reserved {format_version}/{format_id}/{reserved} is unsupported"
            ),
        ));
    }
    if channel_num == 0 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "DSF declares zero channels",
        ));
    }
    let expected_channels = dsf_channel_positions(channel_type)
        .map(|positions| positions.len())
        .ok_or_else(|| {
            AudioTestError::new(
                ErrorCode::InvalidMetadata,
                format!("unsupported DSF channel type {channel_type}"),
            )
        })?;
    if channel_num as usize != expected_channels {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            format!(
                "DSF channel type {channel_type} expects {expected_channels} channels, file has {channel_num}"
            ),
        ));
    }
    if bits_per_sample != 1 {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            format!("DSF bits per sample {bits_per_sample} is not 1-bit DSD"),
        ));
    }
    if !DSD_RATES.contains(&sample_rate) {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleRate,
            format!("unsupported DSD sample rate {sample_rate}"),
        ));
    }
    if sample_bits == 0 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "DSF has no DSD samples",
        ));
    }
    if block_size == 0 || !block_size.is_multiple_of(4) {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            format!("DSF block size {block_size} is not a positive multiple of 4"),
        ));
    }
    if block_size > DSF_MAX_BLOCK_SIZE {
        return Err(AudioTestError::new(
            ErrorCode::LimitExceeded,
            format!(
                "DSF block size {block_size} exceeds the supported maximum {DSF_MAX_BLOCK_SIZE}"
            ),
        ));
    }
    let block_bits = (block_size as u64)
        .checked_mul(8)
        .ok_or_else(|| AudioTestError::new(ErrorCode::LimitExceeded, "DSF block size overflow"))?;
    let blocks = sample_bits.div_ceil(block_bits);
    let channels = usize::from(channel_num as u16);
    let expected_data_size = blocks
        .checked_mul(channels as u64)
        .and_then(|value| value.checked_mul(block_size as u64))
        .ok_or_else(|| AudioTestError::new(ErrorCode::LimitExceeded, "DSF data length overflow"))?;
    let data_size = le_u64(&header[84..92]);
    if data_size != expected_data_size {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            format!(
                "DSF data chunk has {data_size} bytes; {blocks} blocks × {channels} channels × {block_size} bytes requires {expected_data_size}"
            ),
        ));
    }
    let data_end = DSF_DATA_OFFSET
        .checked_add(data_size)
        .ok_or_else(|| AudioTestError::new(ErrorCode::LimitExceeded, "DSF data end overflow"))?;
    if data_end > file_len {
        return Err(AudioTestError::new(
            ErrorCode::Truncated,
            format!("DSF data ends at {data_end}, past file length {file_len}"),
        ));
    }
    let mut metadata = vec!["DSD ".into(), "fmt ".into(), "data".into()];
    if metadata_offset == 0 {
        if data_end != file_len {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                format!(
                    "DSF has {} unexpected bytes after data without a metadata pointer",
                    file_len - data_end
                ),
            ));
        }
    } else {
        if metadata_offset != data_end {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                format!(
                    "DSF metadata offset {metadata_offset} does not immediately follow data at {data_end}"
                ),
            ));
        }
        validate_dsf_id3(open_file, metadata_offset, file_len)?;
        metadata.push("ID3".into());
    }
    let total_bits = sample_bits;
    Ok(ParsedDsd {
        source: DsdSource::Dsf(DsfLayout {
            data_offset: DSF_DATA_OFFSET,
            block_size,
            channels,
            total_bits,
        }),
        sample_rate,
        channels,
        total_bits,
        metadata,
    })
}

fn validate_dsf_id3(open_file: &mut OpenFile, offset: u64, file_len: u64) -> Result<()> {
    let available = file_len.saturating_sub(offset);
    if available < 10 {
        return Err(AudioTestError::new(
            ErrorCode::Truncated,
            "DSF metadata ID3v2 header is truncated",
        ));
    }
    let mut header = [0u8; 10];
    read_exact_at(open_file, offset, &mut header, "DSF ID3 header")?;
    if &header[0..3] != b"ID3" {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "DSF metadata pointer does not point to an ID3v2 tag",
        ));
    }
    let major = header[3];
    let flags = header[5];
    if major == 0xff || major == 0 || headers_syncsafe_invalid(&header[6..10]) {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "DSF ID3v2 header is malformed",
        ));
    }
    let size = syncsafe_u32(&header[6..10]) as u64;
    let footer = if major == 4 && flags & 0x10 != 0 {
        10u64
    } else {
        0
    };
    let end = offset
        .checked_add(10)
        .and_then(|value| value.checked_add(size))
        .and_then(|value| value.checked_add(footer))
        .ok_or_else(|| AudioTestError::new(ErrorCode::LimitExceeded, "DSF ID3 length overflow"))?;
    if end > file_len {
        return Err(AudioTestError::new(
            ErrorCode::Truncated,
            format!("DSF ID3 tag ends at {end}, past file length {file_len}"),
        ));
    }
    if end != file_len {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            format!(
                "DSF has {} trailing bytes after its ID3 tag",
                file_len - end
            ),
        ));
    }
    Ok(())
}

fn parse_dff(open_file: &mut OpenFile, file_len: u64) -> Result<ParsedDsd> {
    let mut header = [0u8; 16];
    read_exact_at(open_file, 0, &mut header, "DSDIFF header")?;
    if &header[0..4] != b"FRM8" || &header[12..16] != b"DSD " {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedContainer,
            "not a DSDIFF FRM8/DSD container",
        ));
    }
    let form_size = be_u64(&header[4..12]);
    let form_end = 12u64.checked_add(form_size).ok_or_else(|| {
        AudioTestError::new(ErrorCode::LimitExceeded, "DSDIFF FORM size overflow")
    })?;
    if form_end > file_len {
        return Err(AudioTestError::new(
            ErrorCode::Truncated,
            format!("DSDIFF FORM ends at {form_end}, past file length {file_len}"),
        ));
    }
    if form_end < file_len {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            format!(
                "DSDIFF has {} trailing bytes after its FORM",
                file_len - form_end
            ),
        ));
    }
    if form_end < 16 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "DSDIFF FORM is too short",
        ));
    }

    let mut position = 16u64;
    let mut chunk_count = 0usize;
    let mut props: Option<DffProps> = None;
    let mut raw_data: Option<(u64, u64)> = None;
    let mut dst_chunk: Option<(u64, u64)> = None;
    let mut metadata = Vec::new();
    let mut seen_fver = false;
    let mut seen_id3 = false;

    while position < form_end {
        let (id, size, payload) = read_dff_chunk(open_file, position, form_end)?;
        let end = checked_chunk_end(payload, size, "DSDIFF chunk")?;
        if end > form_end {
            return Err(AudioTestError::new(
                ErrorCode::Truncated,
                "DSDIFF chunk runs past the FORM",
            ));
        }
        chunk_count += 1;
        if chunk_count > DFF_MAX_CHUNKS {
            return Err(AudioTestError::new(
                ErrorCode::LimitExceeded,
                format!("DSDIFF exceeds {DFF_MAX_CHUNKS} top-level chunks"),
            ));
        }
        match &id {
            b"FVER" => {
                if seen_fver {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "DSDIFF has duplicate FVER chunks",
                    ));
                }
                if size != 4 {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        format!("DSDIFF FVER chunk size {size} is not 4"),
                    ));
                }
                seen_fver = true;
                metadata.push("FVER".into());
            }
            b"PROP" => {
                if props.is_some() {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "DSDIFF has duplicate PROP chunks",
                    ));
                }
                props = Some(parse_dff_prop(open_file, payload, size)?);
                metadata.push("PROP".into());
            }
            b"DSD " => {
                if raw_data.is_some() {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "DSDIFF has duplicate DSD chunks",
                    ));
                }
                raw_data = Some((payload, size));
                metadata.push("DSD".into());
            }
            b"DST " => {
                if dst_chunk.is_some() {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "DSDIFF has duplicate DST chunks",
                    ));
                }
                dst_chunk = Some((payload, size));
                metadata.push("DST".into());
            }
            b"ID3 " => {
                if seen_id3 {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "DSDIFF has duplicate ID3 chunks",
                    ));
                }
                if size > 0 {
                    let mut id3 = [0u8; 3];
                    read_exact_at(open_file, payload, &mut id3, "DSDIFF ID3 chunk")?;
                    if &id3 != b"ID3" {
                        return Err(AudioTestError::new(
                            ErrorCode::InvalidMetadata,
                            "DSDIFF ID3 chunk does not contain an ID3v2 tag",
                        ));
                    }
                }
                seen_id3 = true;
                metadata.push("ID3".into());
            }
            _ => metadata.push(String::from_utf8_lossy(&id).trim_end().to_string()),
        }
        position = next_even_end(end, "DSDIFF chunk")?;
        if position > form_end {
            return Err(AudioTestError::new(
                ErrorCode::Truncated,
                "DSDIFF chunk padding runs past the FORM",
            ));
        }
    }
    if position != form_end {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "DSDIFF FORM has trailing bytes after its last chunk",
        ));
    }
    let props = props.ok_or_else(|| {
        AudioTestError::new(ErrorCode::InvalidMetadata, "DSDIFF has no PROP chunk")
    })?;
    match props.compression {
        super::strict::DsdCompression::Raw => {
            if dst_chunk.is_some() {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "DSDIFF has a DST chunk but CMPR is raw DSD",
                ));
            }
            let (offset, size) = raw_data.ok_or_else(|| {
                AudioTestError::new(ErrorCode::InvalidMetadata, "DSDIFF has no DSD sound data")
            })?;
            if size == 0 {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "DSDIFF DSD sound data is empty",
                ));
            }
            if size % props.channels as u64 != 0 {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    format!(
                        "DSDIFF DSD data length {size} is not divisible by {} channels",
                        props.channels
                    ),
                ));
            }
            let bytes_per_channel = size / props.channels as u64;
            let total_bits = bytes_per_channel.checked_mul(8).ok_or_else(|| {
                AudioTestError::new(ErrorCode::LimitExceeded, "DSDIFF bit count overflow")
            })?;
            if total_bits == 0 {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "DSDIFF has no DSD bits",
                ));
            }
            Ok(ParsedDsd {
                source: DsdSource::DffRaw(DffRawLayout {
                    data_offset: offset,
                    channels: props.channels,
                    total_bits,
                }),
                sample_rate: props.sample_rate,
                channels: props.channels,
                total_bits,
                metadata,
            })
        }
        super::strict::DsdCompression::Dst => {
            if raw_data.is_some() {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "DSDIFF has a raw DSD chunk but CMPR is DST",
                ));
            }
            let (offset, size) = dst_chunk.ok_or_else(|| {
                AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "DSDIFF CMPR is DST but has no DST chunk",
                )
            })?;
            let (frames, frame_bits, frame_metadata) =
                parse_dst_chunk(open_file, offset, size, props.sample_rate)?;
            metadata.extend(frame_metadata);
            let total_bits = (frames.len() as u64)
                .checked_mul(frame_bits)
                .ok_or_else(|| {
                    AudioTestError::new(ErrorCode::LimitExceeded, "DSDIFF DST bit count overflow")
                })?;
            if total_bits == 0 {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "DSDIFF DST stream is empty",
                ));
            }
            let per_channel_bytes = (frame_bits / 8) as usize;
            Ok(ParsedDsd {
                source: DsdSource::Dst(DstLayout {
                    frames,
                    per_channel_bytes,
                    frame_bits,
                    total_bits,
                }),
                sample_rate: props.sample_rate,
                channels: props.channels,
                total_bits,
                metadata,
            })
        }
        super::strict::DsdCompression::WavPack => Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            "DSDIFF cannot report WavPack DSD compression",
        )),
    }
}

struct DffProps {
    sample_rate: u32,
    channels: usize,
    compression: super::strict::DsdCompression,
}

fn parse_dff_prop(open_file: &mut OpenFile, payload: u64, size: u64) -> Result<DffProps> {
    if size < 4 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "DSDIFF PROP chunk is too short",
        ));
    }
    let mut kind = [0u8; 4];
    read_exact_at(open_file, payload, &mut kind, "DSDIFF PROP type")?;
    if &kind != b"SND " {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "DSDIFF PROP is not an SND sound property set",
        ));
    }
    let end = checked_chunk_end(payload, size, "DSDIFF PROP")?;
    let mut position = payload + 4;
    let mut count = 0usize;
    let mut sample_rate: Option<u32> = None;
    let mut channels: Option<usize> = None;
    let mut compression: Option<super::strict::DsdCompression> = None;

    while position < end {
        let (id, sub_size, body) = read_dff_chunk(open_file, position, end)?;
        let sub_end = checked_chunk_end(body, sub_size, "DSDIFF PROP sub-chunk")?;
        if sub_end > end {
            return Err(AudioTestError::new(
                ErrorCode::Truncated,
                "DSDIFF PROP sub-chunk runs past PROP",
            ));
        }
        count += 1;
        if count > DFF_MAX_PROP_CHUNKS {
            return Err(AudioTestError::new(
                ErrorCode::LimitExceeded,
                format!("DSDIFF PROP exceeds {DFF_MAX_PROP_CHUNKS} sub-chunks"),
            ));
        }
        match &id {
            b"FS  " => {
                if sample_rate.is_some() || sub_size != 4 {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "DSDIFF PROP has duplicate or malformed FS",
                    ));
                }
                let mut bytes = [0u8; 4];
                read_exact_at(open_file, body, &mut bytes, "DSDIFF FS")?;
                let rate = u32::from_be_bytes(bytes);
                if !DSD_RATES.contains(&rate) {
                    return Err(AudioTestError::new(
                        ErrorCode::UnsupportedSampleRate,
                        format!("unsupported DSD sample rate {rate}"),
                    ));
                }
                sample_rate = Some(rate);
            }
            b"CHNL" => {
                if channels.is_some() || sub_size < 2 {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "DSDIFF PROP has duplicate or malformed CHNL",
                    ));
                }
                let mut count_bytes = [0u8; 2];
                read_exact_at(open_file, body, &mut count_bytes, "DSDIFF CHNL")?;
                let count_channels = u16::from_be_bytes(count_bytes) as usize;
                if count_channels == 0 {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "DSDIFF CHNL declares zero channels",
                    ));
                }
                if count_channels > usize::from(MAX_AUDIO_CHANNELS) {
                    return Err(AudioTestError::new(
                        ErrorCode::UnsupportedSampleFormat,
                        format!("unsupported DSD channel count {count_channels}"),
                    ));
                }
                let expected_size = 2u64 + 4u64 * count_channels as u64;
                if sub_size != expected_size {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        format!(
                            "DSDIFF CHNL size {sub_size} does not match {count_channels} channel IDs"
                        ),
                    ));
                }
                let mut raw_ids = vec![0u8; 4 * count_channels];
                read_exact_at(open_file, body + 2, &mut raw_ids, "DSDIFF CHNL IDs")?;
                let mut seen_positions = 0u64;
                let mut seen_ids: Vec<[u8; 4]> = Vec::with_capacity(count_channels);
                for id in raw_ids.as_chunks::<4>().0.iter().copied() {
                    if seen_ids.contains(&id) {
                        return Err(AudioTestError::new(
                            ErrorCode::InvalidMetadata,
                            format!(
                                "DSDIFF CHNL repeats channel ID {:?}",
                                String::from_utf8_lossy(&id)
                            ),
                        ));
                    }
                    seen_ids.push(id);
                    if let Some(position) = dff_named_position(id) {
                        if seen_positions & position.bits() != 0 {
                            return Err(AudioTestError::new(
                                ErrorCode::InvalidMetadata,
                                format!(
                                    "DSDIFF CHNL repeats speaker position for channel ID {:?}",
                                    String::from_utf8_lossy(&id)
                                ),
                            ));
                        }
                        seen_positions |= position.bits();
                    } else if !dff_is_context_id(id) {
                        return Err(AudioTestError::new(
                            ErrorCode::InvalidMetadata,
                            format!(
                                "unknown DSDIFF channel ID {:?}",
                                String::from_utf8_lossy(&id)
                            ),
                        ));
                    }
                }
                channels = Some(count_channels);
            }
            b"CMPR" => {
                if compression.is_some() || sub_size < 4 {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "DSDIFF PROP has duplicate or malformed CMPR",
                    ));
                }
                let mut tag = [0u8; 4];
                read_exact_at(open_file, body, &mut tag, "DSDIFF CMPR")?;
                let value = match &tag {
                    b"DSD " => super::strict::DsdCompression::Raw,
                    b"DST " => super::strict::DsdCompression::Dst,
                    _ => {
                        return Err(AudioTestError::new(
                            ErrorCode::UnsupportedCodec,
                            format!(
                                "unsupported DSDIFF compression tag {:?}",
                                String::from_utf8_lossy(&tag)
                            ),
                        ));
                    }
                };
                compression = Some(value);
            }
            _ => {}
        }
        position = next_even_end(sub_end, "DSDIFF PROP sub-chunk")?;
        if position > end {
            return Err(AudioTestError::new(
                ErrorCode::Truncated,
                "DSDIFF PROP sub-chunk padding runs past PROP",
            ));
        }
    }
    if position != end {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "DSDIFF PROP has trailing bytes after its last sub-chunk",
        ));
    }
    let sample_rate = sample_rate
        .ok_or_else(|| AudioTestError::new(ErrorCode::InvalidMetadata, "DSDIFF PROP lacks FS"))?;
    let channels = channels
        .ok_or_else(|| AudioTestError::new(ErrorCode::InvalidMetadata, "DSDIFF PROP lacks CHNL"))?;
    Ok(DffProps {
        sample_rate,
        channels,
        compression: compression.unwrap_or(super::strict::DsdCompression::Raw),
    })
}

fn parse_dst_chunk(
    open_file: &mut OpenFile,
    payload: u64,
    size: u64,
    sample_rate: u32,
) -> Result<(Vec<DstFrame>, u64, Vec<String>)> {
    if sample_rate % 75 != 0 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            format!("DSD sample rate {sample_rate} is not an integer DST frame rate"),
        ));
    }
    let frame_bits = u64::from(sample_rate / 75);
    if !frame_bits.is_multiple_of(8) {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            format!("DST frame size for {sample_rate} Hz is not byte-aligned"),
        ));
    }
    let frame_bytes = (frame_bits / 8) as usize;
    if frame_bytes == 0 || frame_bytes > DSF_MAX_BLOCK_SIZE {
        return Err(AudioTestError::new(
            ErrorCode::LimitExceeded,
            format!("unsupported DST frame size {frame_bytes} bytes per channel"),
        ));
    }
    let end = checked_chunk_end(payload, size, "DSDIFF DST")?;
    let mut position = payload;
    let mut frames = Vec::new();
    let mut declared_frames: Option<u32> = None;
    let mut seen_frte = false;
    let mut metadata = Vec::new();

    while position < end {
        let (id, sub_size, body) = read_dff_chunk(open_file, position, end)?;
        let sub_end = checked_chunk_end(body, sub_size, "DSDIFF DST sub-chunk")?;
        if sub_end > end {
            return Err(AudioTestError::new(
                ErrorCode::Truncated,
                "DSDIFF DST sub-chunk runs past DST",
            ));
        }
        match &id {
            b"FRTE" => {
                if seen_frte || sub_size != 6 {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "DSDIFF DST has duplicate or malformed FRTE",
                    ));
                }
                let mut bytes = [0u8; 6];
                read_exact_at(open_file, body, &mut bytes, "DSDIFF FRTE")?;
                let count = u32::from_be_bytes(bytes[0..4].try_into().unwrap());
                let frame_rate = u16::from_be_bytes(bytes[4..6].try_into().unwrap());
                if count == 0 {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "DSDIFF FRTE declares zero frames",
                    ));
                }
                if frame_rate != 75 {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        format!("DSDIFF FRTE frame rate {frame_rate} is not 75"),
                    ));
                }
                if count as usize > DFF_MAX_DST_FRAMES {
                    return Err(AudioTestError::new(
                        ErrorCode::LimitExceeded,
                        format!("DSDIFF DST frame count {count} exceeds {DFF_MAX_DST_FRAMES}"),
                    ));
                }
                declared_frames = Some(count);
                seen_frte = true;
                metadata.push("FRTE".into());
            }
            b"DSTF" => {
                if sub_size == 0 {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "DSDIFF has an empty DSTF frame",
                    ));
                }
                if sub_size > DFF_MAX_DST_FRAME_BYTES {
                    return Err(AudioTestError::new(
                        ErrorCode::LimitExceeded,
                        format!(
                            "DSDIFF DSTF frame of {sub_size} bytes exceeds {DFF_MAX_DST_FRAME_BYTES}"
                        ),
                    ));
                }
                if frames.len() >= DFF_MAX_DST_FRAMES {
                    return Err(AudioTestError::new(
                        ErrorCode::LimitExceeded,
                        format!("DSDIFF DST exceeds {DFF_MAX_DST_FRAMES} frames"),
                    ));
                }
                frames.push(DstFrame {
                    offset: body,
                    length: u32::try_from(sub_size).map_err(|_| {
                        AudioTestError::new(ErrorCode::LimitExceeded, "DSDIFF DSTF frame too large")
                    })?,
                });
            }
            _ => {}
        }
        position = next_even_end(sub_end, "DSDIFF DST sub-chunk")?;
        if position > end {
            return Err(AudioTestError::new(
                ErrorCode::Truncated,
                "DSDIFF DST sub-chunk padding runs past DST",
            ));
        }
    }
    if position != end {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "DSDIFF DST has trailing bytes after its last sub-chunk",
        ));
    }
    let declared_frames = declared_frames.ok_or_else(|| {
        AudioTestError::new(ErrorCode::InvalidMetadata, "DSDIFF DST chunk lacks FRTE")
    })?;
    if frames.is_empty() {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "DSDIFF DST chunk has no DSTF frames",
        ));
    }
    if frames.len() != declared_frames as usize {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            format!(
                "DSDIFF FRTE declares {declared_frames} frames but DST chunk has {}",
                frames.len()
            ),
        ));
    }
    metadata.push(format!("DSTF x{}", frames.len()));
    Ok((frames, frame_bits, metadata))
}

fn read_dff_chunk(
    open_file: &mut OpenFile,
    position: u64,
    limit: u64,
) -> Result<([u8; 4], u64, u64)> {
    if limit.saturating_sub(position) < 12 {
        return Err(AudioTestError::new(
            ErrorCode::Truncated,
            "DSDIFF chunk header is truncated",
        ));
    }
    let mut header = [0u8; 12];
    read_exact_at(open_file, position, &mut header, "DSDIFF chunk header")?;
    let id: [u8; 4] = header[0..4].try_into().unwrap();
    let size = u64::from_be_bytes(header[4..12].try_into().unwrap());
    let payload = position.checked_add(12).ok_or_else(|| {
        AudioTestError::new(ErrorCode::LimitExceeded, "DSDIFF chunk offset overflow")
    })?;
    Ok((id, size, payload))
}

fn checked_chunk_end(start: u64, length: u64, what: &str) -> Result<u64> {
    start.checked_add(length).ok_or_else(|| {
        AudioTestError::new(ErrorCode::LimitExceeded, format!("{what} end overflow"))
    })
}

fn next_even_end(end: u64, what: &str) -> Result<u64> {
    end.checked_add(end & 1).ok_or_else(|| {
        AudioTestError::new(ErrorCode::LimitExceeded, format!("{what} padding overflow"))
    })
}

fn read_source_bits(
    open_file: &mut OpenFile,
    state: &mut DsdState,
    start_bit: u64,
    bits: usize,
) -> Result<Vec<Vec<u8>>> {
    let channels = usize::from(state.channels);
    let DsdState {
        source,
        dst_decoder,
        dst_current_frame,
        dst_input,
        dst_decoded,
        ..
    } = state;
    match source {
        DsdSource::Dsf(layout) => read_dsf_bits(open_file, layout, start_bit, bits),
        DsdSource::DffRaw(layout) => read_dff_raw_bits(open_file, layout, start_bit, bits),
        DsdSource::Dst(layout) => {
            let decoder = dst_decoder.as_mut().ok_or_else(|| {
                AudioTestError::new(ErrorCode::DecodeFailed, "DST decoder is missing")
            })?;
            read_dst_bits(
                open_file,
                layout,
                channels,
                decoder,
                dst_current_frame,
                dst_input,
                dst_decoded,
                start_bit,
                bits,
            )
        }
    }
}

fn read_dsf_bits(
    open_file: &mut OpenFile,
    layout: &DsfLayout,
    start_bit: u64,
    bits: usize,
) -> Result<Vec<Vec<u8>>> {
    let end_bit = start_bit
        .checked_add(bits as u64)
        .ok_or_else(|| AudioTestError::new(ErrorCode::LimitExceeded, "DSF span overflow"))?;
    if end_bit > layout.total_bits {
        return Err(AudioTestError::new(
            ErrorCode::FrameGap,
            "DSF bit read runs past the declared sample count",
        ));
    }
    let first_byte = start_bit / 8;
    let last_byte = end_bit.div_ceil(8);
    let byte_count = usize::try_from(last_byte - first_byte)
        .map_err(|_| AudioTestError::new(ErrorCode::LimitExceeded, "DSF chunk too large"))?;
    let channels = layout.channels;
    let block_size = layout.block_size as u64;
    let mut raw = vec![Vec::with_capacity(byte_count); channels];
    let mut byte_index = first_byte;
    let mut remaining = byte_count as u64;
    while remaining > 0 {
        let block_index = byte_index / block_size;
        let in_block = byte_index % block_size;
        let take = remaining.min(block_size - in_block);
        for (channel, plane) in raw.iter_mut().enumerate() {
            let offset = layout
                .data_offset
                .checked_add(
                    block_index
                        .checked_mul(channels as u64 * block_size)
                        .ok_or_else(|| {
                            AudioTestError::new(
                                ErrorCode::LimitExceeded,
                                "DSF block offset overflow",
                            )
                        })?,
                )
                .and_then(|value| value.checked_add(channel as u64 * block_size))
                .and_then(|value| value.checked_add(in_block))
                .ok_or_else(|| {
                    AudioTestError::new(ErrorCode::LimitExceeded, "DSF data offset overflow")
                })?;
            let start = plane.len();
            plane.resize(start + take as usize, 0);
            read_exact_at(open_file, offset, &mut plane[start..], "DSF data")?;
        }
        byte_index += take;
        remaining -= take;
    }
    let first_offset = (start_bit % 8) as usize;
    let mut output = Vec::with_capacity(channels);
    for mut plane in raw {
        for byte in &mut plane {
            *byte = byte.reverse_bits();
        }
        output.push(pack_msb_bits(&plane, first_offset, bits));
    }
    Ok(output)
}

fn read_dff_raw_bits(
    open_file: &mut OpenFile,
    layout: &DffRawLayout,
    start_bit: u64,
    bits: usize,
) -> Result<Vec<Vec<u8>>> {
    let end_bit = start_bit
        .checked_add(bits as u64)
        .ok_or_else(|| AudioTestError::new(ErrorCode::LimitExceeded, "DSDIFF span overflow"))?;
    if end_bit > layout.total_bits {
        return Err(AudioTestError::new(
            ErrorCode::FrameGap,
            "DSDIFF bit read runs past the sound data",
        ));
    }
    let first_byte = start_bit / 8;
    let last_byte = end_bit.div_ceil(8);
    let byte_count = usize::try_from(last_byte - first_byte)
        .map_err(|_| AudioTestError::new(ErrorCode::LimitExceeded, "DSDIFF chunk too large"))?;
    let channels = layout.channels;
    let mut interleaved = vec![0u8; byte_count * channels];
    let offset = layout
        .data_offset
        .checked_add(first_byte * channels as u64)
        .ok_or_else(|| {
            AudioTestError::new(ErrorCode::LimitExceeded, "DSDIFF data offset overflow")
        })?;
    read_exact_at(open_file, offset, &mut interleaved, "DSDIFF DSD data")?;
    let mut planes = vec![vec![0u8; byte_count]; channels];
    for byte_index in 0..byte_count {
        for (channel, plane) in planes.iter_mut().enumerate() {
            plane[byte_index] = interleaved[byte_index * channels + channel];
        }
    }
    let first_offset = (start_bit % 8) as usize;
    Ok(planes
        .iter()
        .map(|plane| pack_msb_bits(plane, first_offset, bits))
        .collect())
}

#[allow(clippy::too_many_arguments)]
fn read_dst_bits(
    open_file: &mut OpenFile,
    layout: &DstLayout,
    channels: usize,
    decoder: &mut DstDecoder,
    current_frame: &mut Option<usize>,
    input: &mut Vec<u8>,
    decoded: &mut Vec<u8>,
    start_bit: u64,
    bits: usize,
) -> Result<Vec<Vec<u8>>> {
    let end_bit = start_bit
        .checked_add(bits as u64)
        .ok_or_else(|| AudioTestError::new(ErrorCode::LimitExceeded, "DST span overflow"))?;
    if end_bit > layout.total_bits {
        return Err(AudioTestError::new(
            ErrorCode::FrameGap,
            "DST bit read runs past the decoded stream",
        ));
    }
    let byte_count = bits.div_ceil(8);
    let mut output = vec![vec![0u8; byte_count]; channels];
    let mut cursor = start_bit;
    let mut copied = 0usize;
    let mut remaining = bits;
    while remaining > 0 {
        let frame_index = usize::try_from(cursor / layout.frame_bits).map_err(|_| {
            AudioTestError::new(ErrorCode::LimitExceeded, "DST frame index overflow")
        })?;
        let within = (cursor % layout.frame_bits) as usize;
        let take = remaining.min(layout.frame_bits as usize - within);
        ensure_dst_frame(
            open_file,
            layout,
            channels,
            decoder,
            current_frame,
            input,
            decoded,
            frame_index,
        )?;
        for (channel, plane) in output.iter_mut().enumerate() {
            or_strided_msb_bits(decoded, channel, channels, within, take, plane, copied);
        }
        cursor += take as u64;
        copied += take;
        remaining -= take;
    }
    Ok(output)
}

#[allow(clippy::too_many_arguments)]
fn ensure_dst_frame(
    open_file: &mut OpenFile,
    layout: &DstLayout,
    channels: usize,
    decoder: &mut DstDecoder,
    current_frame: &mut Option<usize>,
    input: &mut Vec<u8>,
    decoded: &mut Vec<u8>,
    frame_index: usize,
) -> Result<()> {
    if *current_frame == Some(frame_index) {
        return Ok(());
    }
    let frame = layout.frames.get(frame_index).ok_or_else(|| {
        AudioTestError::new(
            ErrorCode::FrameGap,
            format!("DST frame {frame_index} is missing"),
        )
    })?;
    input.resize(frame.length as usize, 0);
    read_exact_at(open_file, frame.offset, input, "DST frame")?;
    let decoded_len = channels
        .checked_mul(layout.per_channel_bytes)
        .ok_or_else(|| AudioTestError::new(ErrorCode::LimitExceeded, "DST frame size overflow"))?;
    decoded.resize(decoded_len, 0);
    if !decoder.decode_frame(input, decoded, layout.per_channel_bytes) {
        return Err(AudioTestError::new(
            ErrorCode::DecodeFailed,
            format!("DST frame {frame_index} failed to decode"),
        ));
    }
    *current_frame = Some(frame_index);
    Ok(())
}

pub(super) fn slice_dsd_bits(
    channels: &[Vec<u8>],
    channel_count: usize,
    offset_bits: usize,
    bits: usize,
) -> Vec<Vec<u8>> {
    let byte_count = bits.div_ceil(8);
    let mut output = vec![vec![0u8; byte_count]; channel_count];
    for (source, target) in channels.iter().zip(output.iter_mut()) {
        or_strided_msb_bits(source, 0, 1, offset_bits, bits, target, 0);
    }
    output
}

/// Copies `bits` MSB-first bits from channel `channel` of a strided byte
/// stream (`source[byte * stride + channel]`), starting at bit `first_bit`,
/// into `dest` at bit `dest_bit_offset` using OR. `dest` must be zeroed for
/// the destination range unless disjoint bits are intended to be combined.
fn or_strided_msb_bits(
    source: &[u8],
    channel: usize,
    stride: usize,
    first_bit: usize,
    bits: usize,
    dest: &mut [u8],
    dest_bit_offset: usize,
) {
    if bits == 0 {
        return;
    }
    let source_byte = |byte_index: usize| -> u8 {
        byte_index
            .checked_mul(stride)
            .and_then(|offset| offset.checked_add(channel))
            .and_then(|offset| source.get(offset))
            .copied()
            .unwrap_or(0)
    };
    let extract_byte = |bit_pos: usize| -> u8 {
        let byte_index = bit_pos / 8;
        let shift = (bit_pos % 8) as u32;
        let first = u16::from(source_byte(byte_index));
        let second = u16::from(source_byte(byte_index + 1));
        (((first << 8) | second) >> (8 - shift)) as u8
    };
    let mut source_bit = first_bit;
    let mut dest_bit = dest_bit_offset;
    let mut remaining = bits;
    let lead = ((8 - (dest_bit & 7)) & 7).min(remaining);
    if lead > 0 {
        for index in 0..lead {
            let bit_pos = source_bit + index;
            if source_byte(bit_pos / 8) & (0x80 >> (bit_pos & 7)) != 0 {
                let target = dest_bit + index;
                dest[target / 8] |= 0x80 >> (target & 7);
            }
        }
        source_bit += lead;
        dest_bit += lead;
        remaining -= lead;
    }
    let full_bytes = remaining / 8;
    let mut dest_index = dest_bit / 8;
    for _ in 0..full_bytes {
        dest[dest_index] |= extract_byte(source_bit);
        source_bit += 8;
        dest_index += 1;
    }
    let tail = remaining % 8;
    if tail > 0 {
        let mask = 0xFFu8 << (8 - tail);
        dest[dest_index] |= extract_byte(source_bit) & mask;
    }
}

/// Packs `bits` MSB-first bits from `raw` starting at `first_bit` into bytes.
fn pack_msb_bits(raw: &[u8], first_bit: usize, bits: usize) -> Vec<u8> {
    if bits == 0 {
        return Vec::new();
    }
    if first_bit.is_multiple_of(8) && bits.is_multiple_of(8) {
        let start = first_bit / 8;
        let byte_count = bits / 8;
        if let Some(slice) = raw.get(start..start + byte_count) {
            return slice.to_vec();
        }
    }
    let mut output = vec![0u8; bits.div_ceil(8)];
    or_strided_msb_bits(raw, 0, 1, first_bit, bits, &mut output, 0);
    output
}

fn read_exact_at(
    open_file: &mut OpenFile,
    offset: u64,
    buffer: &mut [u8],
    what: &str,
) -> Result<()> {
    open_file.file_mut().seek(SeekFrom::Start(offset))?;
    match open_file.file_mut().read_exact(buffer) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => Err(
            AudioTestError::new(ErrorCode::Truncated, format!("{what} is truncated")),
        ),
        Err(error) => Err(error.into()),
    }
}

fn read_up_to_at(
    open_file: &mut OpenFile,
    offset: u64,
    buffer: &mut [u8],
    what: &str,
) -> Result<usize> {
    open_file.file_mut().seek(SeekFrom::Start(offset))?;
    let mut read = 0usize;
    while read < buffer.len() {
        match open_file.file_mut().read(&mut buffer[read..]) {
            Ok(0) => break,
            Ok(count) => read += count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.into()),
        }
    }
    if read == 0 {
        return Err(AudioTestError::new(
            ErrorCode::Truncated,
            format!("{what} is empty"),
        ));
    }
    Ok(read)
}

fn le_u64(bytes: &[u8]) -> u64 {
    u64::from_le_bytes(bytes.try_into().unwrap())
}

fn le_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes.try_into().unwrap())
}

fn be_u64(bytes: &[u8]) -> u64 {
    u64::from_be_bytes(bytes.try_into().unwrap())
}

fn headers_syncsafe_invalid(bytes: &[u8]) -> bool {
    bytes.len() != 4 || bytes.iter().any(|byte| byte & 0x80 != 0)
}

fn syncsafe_u32(bytes: &[u8]) -> u32 {
    (u32::from(bytes[0]) << 21)
        | (u32::from(bytes[1]) << 14)
        | (u32::from(bytes[2]) << 7)
        | u32::from(bytes[3])
}
