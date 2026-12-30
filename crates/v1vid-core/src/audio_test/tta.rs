//! Strict, read-only True Audio (`.tta`) input for the audio-test layer.
//!
//! This module parses the bounded TTA1 header and seek table itself, checks
//! the IEEE CRC32s, locates independently decodable audio frames, and uses
//! `oxideav-tta`'s low-level frame primitive directly (never the playback
//! `decode::Reader`). It supports integer PCM 16–24-bit, 1–6 channels,
//! format 1, optional leading ID3v2 and trailing APEv2/ID3v1 tags.
//! Password-protected format 2 and float format 3 are rejected explicitly;
//! `SeekSpan`/quick starts at the containing frame and stops at the span end,
//! while `FullFile` verifies every frame CRC and declared frame count.

use std::collections::VecDeque;
use std::io::{self, Read, Seek, SeekFrom};

use oxideav_tta::{FrameDescriptor, StreamHeader, decode_frame};

use super::error::{AudioTestError, ErrorCode, Result};
use super::identity::OpenFile;
use super::strict::{
    AudioChunk, AudioProbe, CodecKind, ContainerKind, FlacSpanMode, FrameSpan,
    SUPPORTED_SAMPLE_RATES, SampleFormat,
};

const MAGIC: &[u8; 4] = b"TTA1";
const HEADER_LEN: u64 = 22;
const MAX_ID3V2_SIZE: u64 = 0x0fff_ffff;
const MAX_FRAMES: u32 = 250_000;
const MAX_SEEK_BYTES: u64 = 2 * 1024 * 1024;
const MAX_FRAME_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy)]
struct FrameEntry {
    offset: u64,
    len: u64,
    first_frame: u64,
    samples: u32,
}

impl FrameEntry {
    fn end_frame(&self) -> u64 {
        self.first_frame + u64::from(self.samples)
    }
}

pub(super) struct TtaState {
    frames: Vec<FrameEntry>,
    header: StreamHeader,
    channels: u16,
    bits_per_sample: u16,
    span_start: u64,
    source_frames: u64,
    span_mode: FlacSpanMode,
    chunk_frames: usize,
    next_frame: usize,
    decoded_frames: u64,
    emitted_frames: u64,
    pending: VecDeque<AudioChunk>,
    stop_after_pending: bool,
    finished: bool,
}

pub(super) fn stream_offset(open_file: &mut OpenFile, file_len: u64) -> Result<Option<u64>> {
    if file_len < 4 {
        return Ok(None);
    }
    open_file.file_mut().seek(SeekFrom::Start(0))?;
    let mut head = [0u8; 16];
    let head_len = read_up_to(open_file.file_mut(), &mut head)?;
    if head_len >= 4 && head[..4] == *MAGIC {
        return Ok(Some(0));
    }
    if head_len < 10 || head[..3] != *b"ID3" {
        return Ok(None);
    }
    let Some(offset) = id3v2_prefix_len_from_header(&head, file_len) else {
        return Ok(None);
    };
    if offset.checked_add(4).is_none_or(|end| end > file_len) {
        return Ok(None);
    }
    open_file.file_mut().seek(SeekFrom::Start(offset))?;
    let mut magic = [0u8; 4];
    if open_file.file_mut().read_exact(&mut magic).is_err() {
        return Ok(None);
    }
    Ok((magic == *MAGIC).then_some(offset))
}

pub(super) fn open(
    open_file: &mut OpenFile,
    span_ms: Option<(u64, u64)>,
    chunk_frames: usize,
    span_mode: FlacSpanMode,
) -> Result<(AudioProbe, TtaState)> {
    let file_len = open_file.snapshot().size;
    let stream_start = id3v2_prefix_len(open_file, file_len)?;
    let header_end = stream_start.checked_add(HEADER_LEN).ok_or_else(|| {
        AudioTestError::new(ErrorCode::LimitExceeded, "TTA header offset overflow")
    })?;
    if header_end > file_len {
        return Err(AudioTestError::new(
            ErrorCode::Truncated,
            "TTA stream header is truncated",
        ));
    }
    let mut bytes = [0u8; 22];
    read_at(open_file, stream_start, &mut bytes, "TTA stream header")?;
    if bytes[..4] != *MAGIC {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedContainer,
            "missing TTA1 magic",
        ));
    }
    let stored_crc = u32_at(&bytes, 18)?;
    if crate::decode::tta::crc32_ieee(&bytes[..18]) != stored_crc {
        return Err(AudioTestError::new(
            ErrorCode::BadChecksum,
            "TTA stream header CRC32 mismatch",
        ));
    }

    let format = u16_at(&bytes, 4)?;
    let channels = u16_at(&bytes, 6)?;
    let bits_per_sample = u16_at(&bytes, 8)?;
    let sample_rate = u32_at(&bytes, 10)?;
    let total_samples = u32_at(&bytes, 14)?;
    if format != 1 {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedCodec,
            format!("TTA format {format} is not supported (only format 1 integer PCM)"),
        ));
    }
    if channels == 0 || channels > 6 {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            format!("unsupported TTA channel count {channels}"),
        ));
    }
    if !(16..=24).contains(&bits_per_sample) {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            format!("unsupported TTA bits per sample {bits_per_sample}"),
        ));
    }
    if !SUPPORTED_SAMPLE_RATES.contains(&sample_rate) {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleRate,
            format!("unsupported TTA sample rate {sample_rate}"),
        ));
    }
    if total_samples == 0 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "TTA stream declares zero samples",
        ));
    }
    let regular = ((u64::from(sample_rate) * 256) / 245) as u32;
    if regular == 0 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "TTA regular frame length is zero",
        ));
    }
    let remainder = total_samples % regular;
    let frame_count = total_samples / regular + u32::from(remainder != 0);
    let last_samples = if remainder == 0 { regular } else { remainder };
    if frame_count == 0 || frame_count > MAX_FRAMES {
        return Err(AudioTestError::new(
            ErrorCode::LimitExceeded,
            format!("TTA frame count {frame_count} is out of range"),
        ));
    }
    let seek_len = u64::from(frame_count)
        .checked_mul(4)
        .and_then(|value| value.checked_add(4))
        .ok_or_else(|| {
            AudioTestError::new(ErrorCode::LimitExceeded, "TTA seek table size overflow")
        })?;
    if seek_len > MAX_SEEK_BYTES {
        return Err(AudioTestError::new(
            ErrorCode::LimitExceeded,
            format!("TTA seek table length {seek_len} exceeds the strict limit"),
        ));
    }
    let seek_start = header_end;
    let payload_start = seek_start.checked_add(seek_len).ok_or_else(|| {
        AudioTestError::new(ErrorCode::LimitExceeded, "TTA seek table offset overflow")
    })?;
    if payload_start > file_len {
        return Err(AudioTestError::new(
            ErrorCode::Truncated,
            "TTA seek table runs past end of file",
        ));
    }
    let mut seek = vec![
        0u8;
        usize::try_from(seek_len).map_err(|_| {
            AudioTestError::new(ErrorCode::LimitExceeded, "TTA seek table too large")
        })?
    ];
    read_at(open_file, seek_start, &mut seek, "TTA seek table")?;
    let entries_len = seek.len() - 4;
    let stored_seek_crc = u32_at(&seek, entries_len)?;
    if crate::decode::tta::crc32_ieee(&seek[..entries_len]) != stored_seek_crc {
        return Err(AudioTestError::new(
            ErrorCode::BadChecksum,
            "TTA seek table CRC32 mismatch",
        ));
    }

    let mut frames = Vec::with_capacity(frame_count as usize);
    let mut offset = payload_start;
    let mut first_frame = 0u64;
    for index in 0..frame_count {
        let entry_offset = (index as usize) * 4;
        let disk_size = u32_at(&seek, entry_offset)?;
        let len = u64::from(disk_size);
        if disk_size < 4 {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                format!("TTA frame {index} is shorter than its 4-byte CRC"),
            ));
        }
        if len > MAX_FRAME_BYTES {
            return Err(AudioTestError::new(
                ErrorCode::LimitExceeded,
                format!("TTA frame {index} is {len} bytes, above the strict limit"),
            ));
        }
        let end = offset.checked_add(len).ok_or_else(|| {
            AudioTestError::new(ErrorCode::LimitExceeded, "TTA frame offset overflow")
        })?;
        if end > file_len {
            return Err(AudioTestError::new(
                ErrorCode::Truncated,
                format!("TTA frame {index} runs past end of file"),
            ));
        }
        let samples = if index + 1 == frame_count {
            last_samples
        } else {
            regular
        };
        frames.push(FrameEntry {
            offset,
            len,
            first_frame,
            samples,
        });
        first_frame = first_frame.checked_add(u64::from(samples)).ok_or_else(|| {
            AudioTestError::new(ErrorCode::LimitExceeded, "TTA frame sample overflow")
        })?;
        offset = end;
    }
    if first_frame != u64::from(total_samples) {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            format!(
                "TTA frame table covers {first_frame} samples, header declares {total_samples}"
            ),
        ));
    }
    super::tags::validate_trailing_tags(open_file, offset, file_len)?;

    let header = StreamHeader {
        format,
        channels,
        bits_per_sample,
        sample_rate,
        total_samples,
    };
    let total_frames = u64::from(total_samples);
    let span = match span_ms {
        Some((start_ms, end_ms)) => {
            let span = FrameSpan::from_milliseconds(start_ms, end_ms, sample_rate)?;
            span.validate_against(total_frames)?;
            Some(span)
        }
        None => None,
    };
    if span_mode == FlacSpanMode::SeekSpan && span.is_none() {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            "TTA SeekSpan mode requires a finite span",
        ));
    }
    let span_start = span.map_or(0, |span| span.start_frame);
    let span_end = span.map_or(total_frames, |span| span.end_frame);
    let start_frame = if span_mode == FlacSpanMode::SeekSpan {
        frames.partition_point(|frame| frame.end_frame() <= span_start)
    } else {
        0
    };
    let mut metadata_blocks = Vec::new();
    if stream_start > 0 {
        metadata_blocks.push("id3v2".into());
    }
    metadata_blocks.push("stream_header".into());
    metadata_blocks.push("seek_table".into());
    let probe = AudioProbe {
        container: ContainerKind::Tta,
        codec: CodecKind::TtaInteger,
        sample_format: SampleFormat::Integer,
        lossy: false,
        sample_rate,
        channels,
        downmixed_from_channels: None,
        bits_per_sample,
        total_frames,
        span,
        source_frames: span_end - span_start,
        metadata_blocks,
    };
    let state = TtaState {
        frames,
        header,
        channels,
        bits_per_sample,
        span_start,
        source_frames: span_end - span_start,
        span_mode,
        chunk_frames,
        next_frame: start_frame,
        decoded_frames: 0,
        emitted_frames: 0,
        pending: VecDeque::new(),
        stop_after_pending: false,
        finished: false,
    };
    Ok((probe, state))
}

pub(super) fn next_chunk(
    open_file: &mut OpenFile,
    state: &mut TtaState,
) -> Result<Option<AudioChunk>> {
    if let Some(chunk) = state.pending.pop_front() {
        return Ok(Some(chunk));
    }
    if state.finished {
        return Ok(None);
    }
    if state.stop_after_pending {
        return finish(state);
    }

    loop {
        let Some(entry) = state.frames.get(state.next_frame).copied() else {
            return finish(state);
        };
        let index = state.next_frame;
        state.next_frame += 1;
        let planes = decode_entry(open_file, state, entry, index)?;
        state.decoded_frames = state
            .decoded_frames
            .checked_add(u64::from(entry.samples))
            .ok_or_else(|| AudioTestError::new(ErrorCode::SpecMismatch, "TTA frame overflow"))?;

        let span_end = state.span_start + state.source_frames;
        let output_start = entry.first_frame.max(state.span_start);
        let output_end = entry.end_frame().min(span_end);
        if output_start < output_end {
            let channels = usize::from(state.channels);
            let mut cursor = (output_start - entry.first_frame) as usize;
            let local_end = (output_end - entry.first_frame) as usize;
            while cursor < local_end {
                let take = (local_end - cursor).min(state.chunk_frames);
                let chunk_channels = (0..channels)
                    .map(|channel| planes[channel][cursor..cursor + take].to_vec())
                    .collect();
                state.pending.push_back(AudioChunk::new(chunk_channels)?);
                cursor += take;
            }
            state.emitted_frames = state
                .emitted_frames
                .checked_add(output_end - output_start)
                .ok_or_else(|| {
                    AudioTestError::new(ErrorCode::SpecMismatch, "TTA frame overflow")
                })?;
            if state.span_mode == FlacSpanMode::SeekSpan
                && state.emitted_frames >= state.source_frames
            {
                state.stop_after_pending = true;
            }
            if let Some(chunk) = state.pending.pop_front() {
                return Ok(Some(chunk));
            }
            if state.stop_after_pending {
                return finish(state);
            }
        }
    }
}

fn decode_entry(
    open_file: &mut OpenFile,
    state: &TtaState,
    entry: FrameEntry,
    index: usize,
) -> Result<Vec<Vec<i32>>> {
    let len = usize::try_from(entry.len).map_err(|_| {
        AudioTestError::new(ErrorCode::LimitExceeded, "TTA frame exceeds address space")
    })?;
    let mut bytes = vec![0u8; len];
    read_at(open_file, entry.offset, &mut bytes, "TTA frame")?;
    let descriptor = FrameDescriptor {
        file_offset: entry.offset,
        disk_size: entry.len as u32,
        sample_count: entry.samples,
        is_last: index + 1 == state.frames.len(),
    };
    let decoded = decode_frame(&state.header, &descriptor, &bytes).map_err(map_decode_error)?;
    let channels = usize::from(state.channels);
    let frames = entry.samples as usize;
    let expected = frames.checked_mul(channels).ok_or_else(|| {
        AudioTestError::new(ErrorCode::LimitExceeded, "TTA frame sample count overflow")
    })?;
    if decoded.len() != expected {
        return Err(AudioTestError::new(
            ErrorCode::DecodeFailed,
            format!(
                "TTA frame {index} produced {} samples, expected {expected}",
                decoded.len()
            ),
        ));
    }
    let minimum = -(1i32 << (state.bits_per_sample - 1));
    let maximum = (1i32 << (state.bits_per_sample - 1)) - 1;
    if decoded
        .iter()
        .any(|&sample| sample < minimum || sample > maximum)
    {
        return Err(AudioTestError::new(
            ErrorCode::DecodeFailed,
            format!("TTA frame {index} has a sample outside its declared bit depth"),
        ));
    }
    let mut planes = vec![Vec::with_capacity(frames); channels];
    for frame in decoded.chunks_exact(channels) {
        for (channel, &sample) in frame.iter().enumerate() {
            planes[channel].push(sample);
        }
    }
    Ok(planes)
}

fn finish(state: &mut TtaState) -> Result<Option<AudioChunk>> {
    state.finished = true;
    if state.emitted_frames != state.source_frames {
        return Err(AudioTestError::new(
            ErrorCode::FrameGap,
            format!(
                "TTA emitted {} frames, expected {}",
                state.emitted_frames, state.source_frames
            ),
        ));
    }
    if state.span_mode == FlacSpanMode::FullFile {
        let total_frames = state.frames.last().map(FrameEntry::end_frame).unwrap_or(0);
        if state.decoded_frames != total_frames {
            return Err(AudioTestError::new(
                ErrorCode::FrameGap,
                format!(
                    "TTA decoded {} frames, frame table contains {total_frames}",
                    state.decoded_frames
                ),
            ));
        }
    }
    Ok(None)
}

fn id3v2_prefix_len(open_file: &mut OpenFile, file_len: u64) -> Result<u64> {
    if file_len < 10 {
        return Ok(0);
    }
    let mut header = [0u8; 10];
    read_at(open_file, 0, &mut header, "TTA prefix check")?;
    if header[..3] != *b"ID3" {
        return Ok(0);
    }
    id3v2_prefix_len_from_header(&header, file_len).ok_or_else(|| {
        AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "malformed ID3v2 prefix before TTA stream",
        )
    })
}

fn id3v2_prefix_len_from_header(header: &[u8], file_len: u64) -> Option<u64> {
    if header.len() < 10 || header[..3] != *b"ID3" {
        return None;
    }
    let major = header[3];
    if !matches!(major, 2..=4) || header[6..10].iter().any(|byte| byte & 0x80 != 0) {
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

fn u16_at(bytes: &[u8], offset: usize) -> Result<u16> {
    bytes
        .get(offset..offset + 2)
        .map(|slice| u16::from_le_bytes(slice.try_into().unwrap()))
        .ok_or_else(|| AudioTestError::new(ErrorCode::Truncated, "truncated TTA header field"))
}

fn u32_at(bytes: &[u8], offset: usize) -> Result<u32> {
    bytes
        .get(offset..offset + 4)
        .map(|slice| u32::from_le_bytes(slice.try_into().unwrap()))
        .ok_or_else(|| AudioTestError::new(ErrorCode::Truncated, "truncated TTA header field"))
}

fn read_at(open_file: &mut OpenFile, offset: u64, buffer: &mut [u8], context: &str) -> Result<()> {
    open_file.file_mut().seek(SeekFrom::Start(offset))?;
    open_file.file_mut().read_exact(buffer).map_err(|error| {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            AudioTestError::new(ErrorCode::Truncated, format!("{context} is truncated"))
        } else {
            error.into()
        }
    })
}

fn read_up_to(file: &mut std::fs::File, buffer: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        let read = file.read(&mut buffer[filled..])?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    Ok(filled)
}

fn map_decode_error(error: oxideav_tta::Error) -> AudioTestError {
    let code = match &error {
        oxideav_tta::Error::Truncated => ErrorCode::Truncated,
        oxideav_tta::Error::Crc32Mismatch { .. } => ErrorCode::BadChecksum,
        _ => ErrorCode::DecodeFailed,
    };
    AudioTestError::new(code, format!("TTA frame decode: {error}"))
}
