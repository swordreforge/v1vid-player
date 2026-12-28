//! Strict, read-only Monkey's Audio (`.ape`) input for the audio-test layer.
//!
//! The playback reader maps the whole file and hands a whole-file slice to
//! `oxideav-ape`. This module instead reads only the bounded header prefix and
//! one bounded frame window at a time, then calls the crate's frame/PCM
//! primitives directly. It validates the container layout, frame byte ranges,
//! native integer PCM shape, and every decoded frame CRC (`crc32(PCM) >> 1`).
//! Hybrid/float-style formats do not exist for APE; unsupported old versions
//! (< 3930), 8-bit/32-bit depths, multichannel files, malformed metadata and
//! trailing garbage are rejected.

use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom};

use oxideav_ape::file_header::{DESCRIPTOR_LEN, NEW_ERA_VERSION, NEW_HEADER_LEN};
use oxideav_ape::frame::decode_frame_residuals;
use oxideav_ape::pcm::{frame_pcm, interleave_pcm_bytes};
use oxideav_ape::{
    CompressionLevel, Error as ApeError, FileInfo, FormatFlags, PREDICTOR_MIN_VERSION,
};

use super::error::{AudioTestError, ErrorCode, Result};
use super::identity::OpenFile;
use super::strict::{
    AudioChunk, AudioProbe, CodecKind, ContainerKind, FlacSpanMode, FrameSpan,
    SUPPORTED_SAMPLE_RATES, SampleFormat,
};

const MAGIC: &[u8; 4] = b"MAC ";
const MAX_HEADER_BYTES: u64 = 16 * 1024 * 1024;
const MAX_FRAMES: u32 = 1_000_000;
const MAX_FRAME_BLOCKS: u32 = 294_912;
const MAX_FRAME_BYTES: u64 = 16 * 1024 * 1024;
const MAX_WINDOW_BYTES: u64 = MAX_FRAME_BYTES + 128;
const WINDOW_LOOKAHEAD: u64 = 64;

#[derive(Debug, Clone, Copy)]
struct FrameEntry {
    offset: u64,
    len: u64,
    first_frame: u64,
    blocks: u32,
}

impl FrameEntry {
    fn end_frame(&self) -> u64 {
        self.first_frame + u64::from(self.blocks)
    }
}

pub(super) struct ApeState {
    frames: Vec<FrameEntry>,
    version: u16,
    compression_level: CompressionLevel,
    channels: u16,
    bits_per_sample: u16,
    audio_start: u64,
    audio_end: u64,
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

pub(super) fn open(
    open_file: &mut OpenFile,
    span_ms: Option<(u64, u64)>,
    chunk_frames: usize,
    span_mode: FlacSpanMode,
) -> Result<(AudioProbe, ApeState)> {
    let file_len = open_file.snapshot().size;
    let mut info = read_header_info(open_file, file_len)?;
    validate_header(&info)?;
    info.seek_table.truncate(info.total_frames as usize);

    let audio_start = u64::try_from(info.audio_data_offset).map_err(|_| {
        AudioTestError::new(ErrorCode::LimitExceeded, "APE audio offset exceeds 64 bits")
    })?;
    let trailing_start = super::tags::trailing_tag_start(open_file, file_len)?;
    if info.descriptor.is_some() {
        let audio_end = audio_start
            .checked_add(info.audio_data_len)
            .ok_or_else(|| {
                AudioTestError::new(ErrorCode::InvalidMetadata, "APE audio end overflow")
            })?;
        let payload_end = audio_end
            .checked_add(u64::from(info.terminating_data_bytes))
            .ok_or_else(|| {
                AudioTestError::new(ErrorCode::InvalidMetadata, "APE terminating data overflow")
            })?;
        if payload_end > file_len {
            return Err(AudioTestError::new(
                ErrorCode::Truncated,
                "APE descriptor audio/terminating region runs past end of file",
            ));
        }
        match trailing_start {
            Some(start) if start == payload_end => {}
            Some(_) => {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "APE trailing tag does not follow the declared payload",
                ));
            }
            None if payload_end == file_len => {}
            None => {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "unexpected bytes after APE audio/terminating payload",
                ));
            }
        }
    } else {
        // The old-era header has no audio byte length. Derive it from EOF,
        // subtracting the terminating blob and a valid trailing tag when
        // present (the playback helper similarly derives it from the input
        // length).
        let content_end = trailing_start.unwrap_or(file_len);
        let terminating = u64::from(info.terminating_data_bytes);
        let audio_end = content_end.checked_sub(terminating).ok_or_else(|| {
            AudioTestError::new(
                ErrorCode::InvalidMetadata,
                "APE terminating data overlaps the header or audio",
            )
        })?;
        let audio_len = audio_end.checked_sub(audio_start).ok_or_else(|| {
            AudioTestError::new(
                ErrorCode::InvalidMetadata,
                "APE audio region precedes the header end",
            )
        })?;
        if audio_len == 0 {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                "APE has no compressed audio bytes",
            ));
        }
        info.audio_data_len = audio_len;
    }
    if info.audio_data_len == 0 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "APE has no compressed audio bytes",
        ));
    }
    let audio_end = audio_start
        .checked_add(info.audio_data_len)
        .ok_or_else(|| AudioTestError::new(ErrorCode::InvalidMetadata, "APE audio end overflow"))?;
    if audio_end > file_len {
        return Err(AudioTestError::new(
            ErrorCode::Truncated,
            "APE audio region runs past end of file",
        ));
    }

    let frames = build_frame_index(&info, audio_start, audio_end)?;
    let total_frames = frames
        .last()
        .map(FrameEntry::end_frame)
        .ok_or_else(|| AudioTestError::new(ErrorCode::SpecMismatch, "APE has no frames"))?;
    if total_frames != info.total_blocks() {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            format!(
                "APE frame index covers {total_frames} frames, header declares {}",
                info.total_blocks()
            ),
        ));
    }
    let sample_rate = info.sample_rate;
    let channels = info.channels;
    let bits_per_sample = info.bits_per_sample;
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
            "APE SeekSpan mode requires a finite span",
        ));
    }
    let span_start = span.map_or(0, |span| span.start_frame);
    let span_end = span.map_or(total_frames, |span| span.end_frame);
    let start_frame = if span_mode == FlacSpanMode::SeekSpan {
        frames.partition_point(|frame| frame.end_frame() <= span_start)
    } else {
        0
    };
    let probe = AudioProbe {
        container: ContainerKind::Ape,
        codec: CodecKind::ApeInteger,
        sample_format: SampleFormat::Integer,
        lossy: false,
        sample_rate,
        channels,
        downmixed_from_channels: None,
        bits_per_sample,
        total_frames,
        span,
        source_frames: span_end - span_start,
        metadata_blocks: vec![format!("ape_v{}", info.version), "seek_table".to_string()],
    };
    let state = ApeState {
        frames,
        version: info.version,
        compression_level: info.compression_level,
        channels,
        bits_per_sample,
        audio_start,
        audio_end,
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

fn read_header_info(open_file: &mut OpenFile, file_len: u64) -> Result<FileInfo> {
    let mut head = [0u8; 64];
    let head_len = usize::try_from(file_len.min(head.len() as u64)).unwrap();
    read_at(open_file, 0, &mut head[..head_len])?;
    if head_len < 8 || &head[..4] != MAGIC {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "missing APE 'MAC ' magic",
        ));
    }
    let version = u16::from_le_bytes([head[4], head[5]]);
    let header_len = if version >= NEW_ERA_VERSION {
        if file_len < 52 {
            return Err(AudioTestError::new(
                ErrorCode::Truncated,
                "truncated APE descriptor",
            ));
        }
        let descriptor_bytes = u64::from(u32_at(&head, 8)?);
        let header_bytes = u64::from(u32_at(&head, 12)?);
        let seek_table_bytes = u64::from(u32_at(&head, 16)?);
        let header_data_bytes = u64::from(u32_at(&head, 20)?);
        if descriptor_bytes < DESCRIPTOR_LEN as u64 || header_bytes < NEW_HEADER_LEN as u64 {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                "APE descriptor/header block is shorter than its minimum",
            ));
        }
        if !seek_table_bytes.is_multiple_of(4) {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                "APE seek table byte length is not a multiple of four",
            ));
        }
        checked_header_len(
            descriptor_bytes,
            &[header_bytes, seek_table_bytes, header_data_bytes],
        )?
    } else {
        if file_len < 32 {
            return Err(AudioTestError::new(
                ErrorCode::Truncated,
                "truncated APE old-era header",
            ));
        }
        let format_flags = FormatFlags(u16::from_le_bytes([head[8], head[9]]));
        let wav_header_bytes = u64::from(u32_at(&head, 16)?);
        let total_frames = u64::from(u32_at(&head, 24)?);
        let mut header_len = 32u64;
        if format_flags.has(FormatFlags::HAS_PEAK_LEVEL) {
            header_len += 4;
        }
        let seek_elements = if format_flags.has(FormatFlags::HAS_SEEK_ELEMENTS) {
            if header_len + 4 > file_len {
                return Err(AudioTestError::new(
                    ErrorCode::Truncated,
                    "truncated APE seek-element count",
                ));
            }
            let offset = usize::try_from(header_len).unwrap();
            let count = u64::from(u32_at(&head, offset)?);
            header_len += 4;
            count
        } else {
            total_frames
        };
        let wav_blob = if format_flags.has(FormatFlags::CREATE_WAV_HEADER) {
            0
        } else {
            wav_header_bytes
        };
        let seek_table_bytes = seek_elements.checked_mul(4).ok_or_else(|| {
            AudioTestError::new(ErrorCode::LimitExceeded, "APE seek table overflow")
        })?;
        let seek_bit_bytes = if version <= 3800 { seek_elements } else { 0 };
        checked_header_len(header_len, &[wav_blob, seek_table_bytes, seek_bit_bytes])?
    };
    if header_len > file_len {
        return Err(AudioTestError::new(
            ErrorCode::Truncated,
            "APE header runs past end of file",
        ));
    }
    let header_len_usize = usize::try_from(header_len).map_err(|_| {
        AudioTestError::new(
            ErrorCode::LimitExceeded,
            "APE header length exceeds address space",
        )
    })?;
    let mut bytes = vec![0u8; header_len_usize];
    read_at(open_file, 0, &mut bytes)?;
    FileInfo::parse(&bytes).map_err(|error| map_header_error("ape header", error))
}

fn checked_header_len(first: u64, rest: &[u64]) -> Result<u64> {
    let mut total = first;
    for &part in rest {
        total = total.checked_add(part).ok_or_else(|| {
            AudioTestError::new(ErrorCode::LimitExceeded, "APE header size overflow")
        })?;
    }
    if total > MAX_HEADER_BYTES {
        return Err(AudioTestError::new(
            ErrorCode::LimitExceeded,
            format!("APE header is {total} bytes, above the strict limit"),
        ));
    }
    Ok(total)
}

fn u32_at(bytes: &[u8], offset: usize) -> Result<u32> {
    bytes
        .get(offset..offset + 4)
        .map(|slice| u32::from_le_bytes(slice.try_into().unwrap()))
        .ok_or_else(|| AudioTestError::new(ErrorCode::Truncated, "truncated APE header field"))
}

fn validate_header(info: &FileInfo) -> Result<()> {
    if info.junk_bytes != 0 {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedContainer,
            "leading junk before APE magic is not supported",
        ));
    }
    if info.version < PREDICTOR_MIN_VERSION {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedCodec,
            format!(
                "APE version {} is below the supported minimum {}",
                info.version, PREDICTOR_MIN_VERSION
            ),
        ));
    }
    if !matches!(info.channels, 1 | 2) {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            format!("unsupported APE channel count {}", info.channels),
        ));
    }
    if !matches!(info.bits_per_sample, 16 | 24) {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            format!("unsupported APE bits per sample {}", info.bits_per_sample),
        ));
    }
    if !SUPPORTED_SAMPLE_RATES.contains(&info.sample_rate) {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleRate,
            format!("unsupported APE sample rate {}", info.sample_rate),
        ));
    }
    if info.total_frames == 0 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "APE header declares no frames",
        ));
    }
    if info.total_frames > MAX_FRAMES {
        return Err(AudioTestError::new(
            ErrorCode::LimitExceeded,
            format!(
                "APE header declares {} frames, above the strict limit",
                info.total_frames
            ),
        ));
    }
    if info.blocks_per_frame == 0 || info.blocks_per_frame > MAX_FRAME_BLOCKS {
        return Err(AudioTestError::new(
            ErrorCode::LimitExceeded,
            format!(
                "APE blocks per frame {} is outside 1..={MAX_FRAME_BLOCKS}",
                info.blocks_per_frame
            ),
        ));
    }
    if info.final_frame_blocks == 0 || info.final_frame_blocks > info.blocks_per_frame {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            format!(
                "invalid APE final-frame block count {}",
                info.final_frame_blocks
            ),
        ));
    }
    if info.seek_table.len() < info.total_frames as usize {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "APE seek table is shorter than the frame count",
        ));
    }
    Ok(())
}

fn build_frame_index(info: &FileInfo, audio_start: u64, audio_end: u64) -> Result<Vec<FrameEntry>> {
    let total_frames = info.total_frames;
    let mut frames = Vec::with_capacity(total_frames as usize);
    let mut first_frame = 0u64;
    for index in 0..total_frames {
        let start = u64::from(info.seek_table[index as usize]);
        let end = if index + 1 < total_frames {
            u64::from(info.seek_table[(index + 1) as usize])
        } else {
            audio_end
        };
        if index == 0 && start != audio_start {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                format!("APE first frame starts at {start}, expected audio start {audio_start}"),
            ));
        }
        if start < audio_start || end <= start || end > audio_end {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                format!("APE frame {index} byte range [{start}, {end}) is outside audio payload"),
            ));
        }
        let len = end - start;
        if len > MAX_FRAME_BYTES {
            return Err(AudioTestError::new(
                ErrorCode::LimitExceeded,
                format!("APE frame {index} is {len} bytes, above the strict limit"),
            ));
        }
        let blocks = info
            .frame_blocks(index)
            .map_err(|error| map_header_error("ape frame layout", error))?;
        if blocks == 0 || blocks > MAX_FRAME_BLOCKS {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                format!("APE frame {index} has invalid block count {blocks}"),
            ));
        }
        frames.push(FrameEntry {
            offset: start,
            len,
            first_frame,
            blocks,
        });
        first_frame = first_frame.checked_add(u64::from(blocks)).ok_or_else(|| {
            AudioTestError::new(ErrorCode::SpecMismatch, "APE frame count overflow")
        })?;
    }
    Ok(frames)
}

pub(super) fn next_chunk(
    open_file: &mut OpenFile,
    state: &mut ApeState,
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
        state.next_frame += 1;
        let planes = decode_frame(open_file, state, entry)?;
        state.decoded_frames = state
            .decoded_frames
            .checked_add(u64::from(entry.blocks))
            .ok_or_else(|| AudioTestError::new(ErrorCode::SpecMismatch, "APE frame overflow"))?;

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
                    AudioTestError::new(ErrorCode::SpecMismatch, "APE frame overflow")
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

fn decode_frame(
    open_file: &mut OpenFile,
    state: &ApeState,
    entry: FrameEntry,
) -> Result<Vec<Vec<i32>>> {
    let aligned_relative = (entry.offset - state.audio_start) & !3;
    let window_start = state.audio_start + aligned_relative;
    let window_end = (state.audio_start + aligned_relative + entry.len + 3 + WINDOW_LOOKAHEAD)
        .min(state.audio_end);
    let window_len = window_end.checked_sub(window_start).ok_or_else(|| {
        AudioTestError::new(ErrorCode::InvalidMetadata, "APE frame window underflow")
    })?;
    if window_len == 0 || window_len > MAX_WINDOW_BYTES {
        return Err(AudioTestError::new(
            ErrorCode::LimitExceeded,
            format!("APE frame window is {window_len} bytes, above the strict limit"),
        ));
    }
    let mut window = vec![
        0u8;
        usize::try_from(window_len).map_err(|_| {
            AudioTestError::new(ErrorCode::LimitExceeded, "APE frame window too large")
        })?
    ];
    read_at(open_file, window_start, &mut window)?;
    let frame_offset = usize::try_from(entry.offset - window_start)
        .map_err(|_| AudioTestError::new(ErrorCode::LimitExceeded, "APE frame offset too large"))?;

    let residuals = decode_frame_residuals(
        &window,
        frame_offset,
        state.version,
        state.channels,
        entry.blocks,
    )
    .map_err(|error| map_decode_error("ape frame decode", error))?;
    let planes = if residuals.silent {
        residuals.arrays.clone()
    } else {
        frame_pcm(
            &residuals,
            state.version,
            state.compression_level,
            state.channels,
        )
        .map_err(|error| map_decode_error("ape PCM reconstruction", error))?
    };
    let channels = usize::from(state.channels);
    let frames = entry.blocks as usize;
    if planes.len() != channels || planes.iter().any(|plane| plane.len() != frames) {
        return Err(AudioTestError::new(
            ErrorCode::DecodeFailed,
            format!(
                "APE frame produced {} planes with mismatched lengths for {channels} channels x {frames} frames",
                planes.len()
            ),
        ));
    }
    let (minimum, maximum) = match state.bits_per_sample {
        16 => (-32_768i32, 32_767i32),
        24 => (-8_388_608i32, 8_388_607i32),
        _ => unreachable!("validated at open"),
    };
    if planes
        .iter()
        .flatten()
        .any(|&sample| sample < minimum || sample > maximum)
    {
        return Err(AudioTestError::new(
            ErrorCode::DecodeFailed,
            "APE frame produced a sample outside its declared bit depth",
        ));
    }
    let pcm_bytes = interleave_pcm_bytes(&planes, state.bits_per_sample)
        .map_err(|error| map_decode_error("ape PCM byte assembly", error))?;
    if !residuals.prologue.matches_pcm_crc(&pcm_bytes) {
        return Err(AudioTestError::new(
            ErrorCode::BadChecksum,
            format!("APE frame at {} failed its frame CRC", entry.first_frame),
        ));
    }
    Ok(planes)
}

fn finish(state: &mut ApeState) -> Result<Option<AudioChunk>> {
    state.finished = true;
    if state.emitted_frames != state.source_frames {
        return Err(AudioTestError::new(
            ErrorCode::FrameGap,
            format!(
                "APE emitted {} frames, expected {}",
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
                    "APE decoded {} frames, frame table contains {total_frames}",
                    state.decoded_frames
                ),
            ));
        }
    }
    Ok(None)
}

fn read_at(open_file: &mut OpenFile, offset: u64, buffer: &mut [u8]) -> Result<()> {
    open_file.file_mut().seek(SeekFrom::Start(offset))?;
    open_file.file_mut().read_exact(buffer).map_err(|error| {
        if error.kind() == std::io::ErrorKind::UnexpectedEof {
            AudioTestError::new(ErrorCode::Truncated, "APE file truncated while reading")
        } else {
            error.into()
        }
    })
}

fn map_header_error(context: &str, error: ApeError) -> AudioTestError {
    let code = match &error {
        ApeError::Truncated => ErrorCode::Truncated,
        ApeError::NotImplemented => ErrorCode::UnsupportedCodec,
        ApeError::InvalidMagic => ErrorCode::UnsupportedContainer,
        _ => ErrorCode::InvalidMetadata,
    };
    AudioTestError::new(code, format!("{context}: {error}"))
}

fn map_decode_error(context: &str, error: ApeError) -> AudioTestError {
    let code = match &error {
        ApeError::Truncated => ErrorCode::Truncated,
        ApeError::NotImplemented => ErrorCode::UnsupportedCodec,
        _ => ErrorCode::DecodeFailed,
    };
    AudioTestError::new(code, format!("{context}: {error}"))
}
