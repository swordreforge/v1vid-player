//! Strict, read-only WavPack input for the audio-test layer.
//!
//! This deliberately does not use the playback `decode::WavpackReader` or
//! `StreamIndex`: the playback path is permissive (it skips trailing bytes,
//! accepts multichannel first-member truncation and exposes only float
//! samples), while audio-test evidence needs native integer PCM, bounded
//! block reads, exact frame accounting and hard failures on corruption.
//!
//! Only the WavPack block layer from `oxideav-wavpack` is used. The strict
//! scanner walks the 32-byte block headers without mapping the whole file,
//! caches only one bounded block at a time, and decodes each block through
//! the CRC-gated path. Lossless integer 16/24/32-bit and 32-bit float blocks
//! are supported; hybrid, multichannel, DSD and low-latency blocks are
//! rejected explicitly.

use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom};

use oxideav_wavpack::{
    Error as WavPackError, Flags, SubBlockId, TOTAL_SAMPLES_UNKNOWN, parse_block,
    parse_block_header,
};

use super::error::{AudioTestError, ErrorCode, Result};
use super::identity::OpenFile;
use super::strict::{
    AudioChunk, AudioProbe, CodecKind, ContainerKind, FlacSpanMode, FrameSpan,
    SUPPORTED_SAMPLE_RATES, SampleFormat,
};

const MAGIC: &[u8; 4] = b"wvpk";
const HEADER_LEN: u64 = 32;
const MAX_BLOCK_BYTES: u64 = 32 * 1024 * 1024;
const MAX_BLOCK_FRAMES: u32 = 1 << 20;
const MAX_BLOCKS: usize = 1_000_000;
const DSD_SUB_BLOCK: u8 = 0x0e;

#[derive(Debug, Clone, Copy)]
struct BlockEntry {
    offset: u64,
    byte_len: u64,
    first_frame: u64,
    frames: u32,
}

impl BlockEntry {
    fn end_frame(&self) -> u64 {
        self.first_frame + u64::from(self.frames)
    }
}

pub(super) struct WavPackState {
    blocks: Vec<BlockEntry>,
    channels: u16,
    float: bool,
    span_start: u64,
    source_frames: u64,
    span_mode: FlacSpanMode,
    chunk_frames: usize,
    next_block: usize,
    decoded_frames: u64,
    emitted_frames: u64,
    pending: VecDeque<AudioChunk>,
    stop_after_pending: bool,
    finished: bool,
}

struct FirstBlockFacts {
    sample_rate: u32,
    metadata_blocks: Vec<String>,
}

pub(super) fn open(
    open_file: &mut OpenFile,
    span_ms: Option<(u64, u64)>,
    chunk_frames: usize,
    span_mode: FlacSpanMode,
) -> Result<(AudioProbe, WavPackState)> {
    let file_len = open_file.snapshot().size;
    let scan = scan_blocks(open_file, file_len)?;
    let first_audio = *scan.audio_blocks.first().ok_or_else(|| {
        AudioTestError::new(ErrorCode::SpecMismatch, "WavPack has no audio blocks")
    })?;
    let facts = inspect_first_block(open_file, first_audio)?;
    if !SUPPORTED_SAMPLE_RATES.contains(&facts.sample_rate) {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleRate,
            format!("unsupported WavPack sample rate {}", facts.sample_rate),
        ));
    }

    let total_frames = scan.total_frames;
    if let Some(declared) = scan.declared_total
        && declared != total_frames
    {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            format!("WavPack header declares {declared} frames but blocks contain {total_frames}"),
        ));
    }

    let sample_rate = facts.sample_rate;
    let channels = scan.channels;
    let bits_per_sample = scan.bits_per_sample;
    let float = scan.float;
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
            "WavPack SeekSpan mode requires a finite span",
        ));
    }
    let span_start = span.map_or(0, |span| span.start_frame);
    let span_end = span.map_or(total_frames, |span| span.end_frame);
    let start_block = if span_mode == FlacSpanMode::SeekSpan {
        scan.audio_blocks
            .partition_point(|block| block.end_frame() <= span_start)
    } else {
        0
    };
    let source_frames = span_end - span_start;
    let metadata_blocks = facts.metadata_blocks;
    let probe = AudioProbe {
        container: ContainerKind::WavPack,
        codec: if float {
            CodecKind::WavPackFloat
        } else {
            CodecKind::WavPackInteger
        },
        sample_format: if float {
            SampleFormat::Float
        } else {
            SampleFormat::Integer
        },
        lossy: false,
        sample_rate,
        channels,
        downmixed_from_channels: None,
        bits_per_sample,
        total_frames,
        span,
        source_frames,
        metadata_blocks,
    };
    let state = WavPackState {
        blocks: scan.audio_blocks,
        channels,
        float,
        span_start,
        source_frames,
        span_mode,
        chunk_frames,
        next_block: start_block,
        decoded_frames: 0,
        emitted_frames: 0,
        pending: VecDeque::new(),
        stop_after_pending: false,
        finished: false,
    };
    Ok((probe, state))
}

struct ScanResult {
    audio_blocks: Vec<BlockEntry>,
    channels: u16,
    bits_per_sample: u16,
    float: bool,
    total_frames: u64,
    declared_total: Option<u64>,
}

fn scan_blocks(open_file: &mut OpenFile, file_len: u64) -> Result<ScanResult> {
    let mut offset = 0u64;
    let mut audio_blocks = Vec::new();
    let mut first_audio_flags: Option<Flags> = None;
    let mut first_audio_version = 0u16;
    let mut expected_frame = 0u64;
    let mut declared_total = None;
    let mut block_count = 0usize;

    loop {
        if offset == file_len {
            break;
        }
        if block_count >= MAX_BLOCKS {
            return Err(AudioTestError::new(
                ErrorCode::LimitExceeded,
                "too many WavPack blocks",
            ));
        }
        let remaining = file_len - offset;
        if remaining < HEADER_LEN {
            let mut prefix = vec![0u8; remaining as usize];
            read_at(open_file, offset, &mut prefix)?;
            if prefix.starts_with(MAGIC) {
                return Err(AudioTestError::new(
                    ErrorCode::Truncated,
                    "truncated WavPack block header",
                ));
            }
            super::tags::validate_trailing_tags(open_file, offset, file_len)?;
            break;
        }

        let mut header = [0u8; HEADER_LEN as usize];
        read_at(open_file, offset, &mut header)?;
        if &header[..4] != MAGIC {
            super::tags::validate_trailing_tags(open_file, offset, file_len)?;
            break;
        }
        let (parsed, _) = parse_block_header(&header)
            .map_err(|error| map_parse_error("wavpack header", error))?;
        let block_len = 8u64.checked_add(u64::from(parsed.ck_size)).ok_or_else(|| {
            AudioTestError::new(ErrorCode::LimitExceeded, "WavPack block overflow")
        })?;
        if block_len > MAX_BLOCK_BYTES {
            return Err(AudioTestError::new(
                ErrorCode::LimitExceeded,
                format!("WavPack block is {block_len} bytes, above the strict limit"),
            ));
        }
        let block_end = offset.checked_add(block_len).ok_or_else(|| {
            AudioTestError::new(ErrorCode::LimitExceeded, "WavPack offset overflow")
        })?;
        if block_end > file_len {
            return Err(AudioTestError::new(
                ErrorCode::Truncated,
                "WavPack block runs past end of file",
            ));
        }
        block_count += 1;

        if parsed.block_samples == 0 {
            offset = block_end;
            continue;
        }
        if parsed.block_samples > MAX_BLOCK_FRAMES {
            return Err(AudioTestError::new(
                ErrorCode::LimitExceeded,
                format!(
                    "WavPack block declares {} frames, above the strict limit",
                    parsed.block_samples
                ),
            ));
        }
        validate_audio_flags(&parsed.flags, parsed.version, first_audio_flags)?;

        if first_audio_flags.is_none() {
            first_audio_flags = Some(parsed.flags);
            first_audio_version = parsed.version;
            if parsed.total_samples != TOTAL_SAMPLES_UNKNOWN {
                declared_total = Some(u64::from(parsed.total_samples));
            }
        } else if parsed.version != first_audio_version {
            return Err(AudioTestError::new(
                ErrorCode::SpecMismatch,
                format!(
                    "WavPack stream version changed mid-file (0x{first_audio_version:04x} -> 0x{:04x})",
                    parsed.version
                ),
            ));
        }

        let first_frame = u64::from(parsed.block_index);
        if first_frame != expected_frame {
            return Err(AudioTestError::new(
                ErrorCode::FrameGap,
                format!("WavPack block starts at frame {first_frame}, expected {expected_frame}"),
            ));
        }
        expected_frame = expected_frame
            .checked_add(u64::from(parsed.block_samples))
            .ok_or_else(|| {
                AudioTestError::new(ErrorCode::SpecMismatch, "WavPack frame overflow")
            })?;
        audio_blocks.push(BlockEntry {
            offset,
            byte_len: block_len,
            first_frame,
            frames: parsed.block_samples,
        });
        offset = block_end;
    }

    let first_flags = first_audio_flags.ok_or_else(|| {
        AudioTestError::new(ErrorCode::SpecMismatch, "WavPack has no audio blocks")
    })?;
    let channels = if first_flags.mono { 1 } else { 2 };
    let bits_per_sample = u16::from(first_flags.bytes_per_sample()) * 8;

    Ok(ScanResult {
        audio_blocks,
        channels,
        bits_per_sample,
        float: first_flags.float_data,
        total_frames: expected_frame,
        declared_total,
    })
}

fn validate_audio_flags(flags: &Flags, version: u16, first: Option<Flags>) -> Result<()> {
    if !flags.is_standalone_block() {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            "multichannel WavPack is not supported",
        ));
    }
    if !flags.is_lossless() {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedCodec,
            "hybrid/lossy WavPack is not supported",
        ));
    }
    if flags.low_latency_block {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedCodec,
            "low-latency WavPack blocks are not supported",
        ));
    }
    if flags.false_stereo && (flags.mono || version < 0x0410) {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "invalid WavPack false-stereo flag",
        ));
    }
    if flags.float_data && flags.int32_mode {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            "WavPack block declares both float and int32 modes",
        ));
    }
    if flags.left_shift != 0 {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            "non-byte-aligned WavPack bit depth is not supported",
        ));
    }
    let bytes_per_sample = flags.bytes_per_sample();
    let bits_per_sample = u16::from(bytes_per_sample) * 8;
    let supported = if flags.float_data {
        bits_per_sample == 32
    } else {
        matches!(bits_per_sample, 16 | 24 | 32) && (!flags.int32_mode || bits_per_sample == 32)
    };
    if !supported {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            format!("unsupported WavPack bits per sample {bits_per_sample}"),
        ));
    }
    if let Some(first) = first
        && (flags.mono != first.mono
            || flags.bytes_per_sample() != first.bytes_per_sample()
            || flags.left_shift != first.left_shift
            || flags.float_data != first.float_data
            || flags.int32_mode != first.int32_mode
            || flags.hybrid != first.hybrid
            || flags.sample_rate_index != first.sample_rate_index)
    {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            "WavPack sample format or sample rate changed mid-file",
        ));
    }
    Ok(())
}

fn inspect_first_block(open_file: &mut OpenFile, first: BlockEntry) -> Result<FirstBlockFacts> {
    let bytes = read_block(open_file, first)?;
    let (block, _) =
        parse_block(&bytes).map_err(|error| map_parse_error("wavpack first block", error))?;
    reject_dsd(&block)?;
    // Parse the optional MD5 and channel-info sub-blocks even when they are
    // not verified/used, so malformed metadata is rejected at open time.
    let _md5 = block
        .md5_checksum()
        .map_err(|error| map_parse_error("wavpack md5 metadata", error))?;
    if block
        .channel_info()
        .map_err(|error| map_parse_error("wavpack channel-info metadata", error))?
        .is_some()
    {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            "multichannel WavPack channel info is not supported",
        ));
    }
    let sample_rate = block
        .sample_rate()
        .map_err(|error| map_parse_error("wavpack sample rate metadata", error))?
        .ok_or_else(|| {
            AudioTestError::new(ErrorCode::InvalidMetadata, "WavPack sample rate is missing")
        })?;
    let mut metadata_blocks = Vec::new();
    for sub_block in block.sub_blocks() {
        let name = sub_block_name(sub_block.id);
        if !metadata_blocks.iter().any(|existing| existing == name) {
            metadata_blocks.push(name.to_string());
        }
    }
    Ok(FirstBlockFacts {
        sample_rate,
        metadata_blocks,
    })
}

fn reject_dsd(block: &oxideav_wavpack::WavPackBlock<'_>) -> Result<()> {
    if block
        .sub_blocks()
        .iter()
        .any(|sub| sub.id == SubBlockId::Unknown(DSD_SUB_BLOCK))
    {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedCodec,
            "DSD-in-WavPack streams are not supported",
        ));
    }
    Ok(())
}

fn sub_block_name(id: SubBlockId) -> &'static str {
    match id {
        SubBlockId::Dummy => "dummy",
        SubBlockId::DecorrelationTerms => "decorrelation_terms",
        SubBlockId::DecorrelationWeights => "decorrelation_weights",
        SubBlockId::DecorrelationSamples => "decorrelation_samples",
        SubBlockId::EntropyInfo => "entropy_info",
        SubBlockId::HybridProfile => "hybrid_profile",
        SubBlockId::NoiseShapingProfile => "noise_shaping_profile",
        SubBlockId::FloatInfo => "float_info",
        SubBlockId::Int32Info => "int32_info",
        SubBlockId::PackedSamples => "packed_samples",
        SubBlockId::PackedCorrectionData => "packed_correction_data",
        SubBlockId::PackedOverflowBits => "packed_overflow_bits",
        SubBlockId::MultichannelInfo => "multichannel_info",
        SubBlockId::RiffHeader => "riff_header",
        SubBlockId::RiffTrailer => "riff_trailer",
        SubBlockId::EncodingDetails => "encoding_details",
        SubBlockId::Md5Checksum => "md5_checksum",
        SubBlockId::NonStandardSampleRate => "non_standard_sample_rate",
        SubBlockId::Unknown(_) => "unknown",
    }
}

pub(super) fn next_chunk(
    open_file: &mut OpenFile,
    state: &mut WavPackState,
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
        let Some(entry) = state.blocks.get(state.next_block).copied() else {
            return finish(state);
        };
        state.next_block += 1;
        let bytes = read_block(open_file, entry)?;
        let (block, _) =
            parse_block(&bytes).map_err(|error| map_parse_error("wavpack block", error))?;
        reject_dsd(&block)?;
        let (pcm, crc_ok) = block
            .decode_samples_muted()
            .map_err(|error| map_decode_error("wavpack decode", error))?;
        if !crc_ok {
            return Err(AudioTestError::new(
                ErrorCode::BadChecksum,
                format!(
                    "WavPack block at frame {} failed its block CRC",
                    entry.first_frame
                ),
            ));
        }
        let channels = usize::from(state.channels);
        let expected_samples = usize::try_from(entry.frames)
            .ok()
            .and_then(|frames| frames.checked_mul(channels))
            .ok_or_else(|| {
                AudioTestError::new(ErrorCode::LimitExceeded, "WavPack block too large")
            })?;
        if pcm.len() != expected_samples {
            return Err(AudioTestError::new(
                ErrorCode::DecodeFailed,
                format!(
                    "WavPack block produced {} samples, expected {expected_samples}",
                    pcm.len()
                ),
            ));
        }
        let float_samples = if state.float {
            let mut samples = Vec::with_capacity(pcm.len());
            for value in &pcm {
                let sample = f32::from_bits(*value as u32);
                if !sample.is_finite() {
                    return Err(AudioTestError::new(
                        ErrorCode::DecodeFailed,
                        "WavPack floating-point sample is NaN or infinite",
                    ));
                }
                samples.push(f64::from(sample));
            }
            Some(samples)
        } else {
            None
        };
        state.decoded_frames = state
            .decoded_frames
            .checked_add(u64::from(entry.frames))
            .ok_or_else(|| {
                AudioTestError::new(ErrorCode::SpecMismatch, "WavPack frame overflow")
            })?;

        let span_end = state.span_start + state.source_frames;
        let output_start = entry.first_frame.max(state.span_start);
        let output_end = entry.end_frame().min(span_end);
        if output_start < output_end {
            let block_start = entry.first_frame;
            let mut cursor = (output_start - block_start) as usize;
            let local_end = (output_end - block_start) as usize;
            while cursor < local_end {
                let take = (local_end - cursor).min(state.chunk_frames);
                let mut planes = Vec::with_capacity(channels);
                for channel in 0..channels {
                    let mut plane = Vec::with_capacity(take);
                    for index in cursor..cursor + take {
                        plane.push(pcm[index * channels + channel]);
                    }
                    planes.push(plane);
                }
                if let Some(samples) = &float_samples {
                    let float_planes = (0..channels)
                        .map(|channel| {
                            (cursor..cursor + take)
                                .map(|index| samples[index * channels + channel])
                                .collect()
                        })
                        .collect();
                    state
                        .pending
                        .push_back(AudioChunk::new_float(float_planes)?);
                } else {
                    state.pending.push_back(AudioChunk::new(planes)?);
                }
                cursor += take;
            }
            state.emitted_frames = state
                .emitted_frames
                .checked_add(output_end - output_start)
                .ok_or_else(|| {
                    AudioTestError::new(ErrorCode::SpecMismatch, "WavPack frame overflow")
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

fn finish(state: &mut WavPackState) -> Result<Option<AudioChunk>> {
    state.finished = true;
    if state.emitted_frames != state.source_frames {
        return Err(AudioTestError::new(
            ErrorCode::FrameGap,
            format!(
                "WavPack emitted {} frames, expected {}",
                state.emitted_frames, state.source_frames
            ),
        ));
    }
    if state.span_mode == FlacSpanMode::FullFile {
        let total_frames = state.blocks.last().map(BlockEntry::end_frame).unwrap_or(0);
        if state.decoded_frames != total_frames {
            return Err(AudioTestError::new(
                ErrorCode::FrameGap,
                format!(
                    "WavPack decoded {} frames, blocks contain {total_frames}",
                    state.decoded_frames
                ),
            ));
        }
    }
    Ok(None)
}

fn read_block(open_file: &mut OpenFile, entry: BlockEntry) -> Result<Vec<u8>> {
    let len = usize::try_from(entry.byte_len)
        .map_err(|_| AudioTestError::new(ErrorCode::LimitExceeded, "WavPack block too large"))?;
    let mut bytes = vec![0u8; len];
    read_at(open_file, entry.offset, &mut bytes)?;
    Ok(bytes)
}

fn read_at(open_file: &mut OpenFile, offset: u64, buffer: &mut [u8]) -> Result<()> {
    open_file.file_mut().seek(SeekFrom::Start(offset))?;
    open_file.file_mut().read_exact(buffer).map_err(|error| {
        if error.kind() == std::io::ErrorKind::UnexpectedEof {
            AudioTestError::new(ErrorCode::Truncated, "WavPack file truncated while reading")
        } else {
            error.into()
        }
    })
}

fn map_parse_error(context: &str, error: WavPackError) -> AudioTestError {
    let code = match &error {
        WavPackError::Truncated | WavPackError::CkSizeExceedsBuffer { .. } => ErrorCode::Truncated,
        WavPackError::UnsupportedBlockFeature(_) => ErrorCode::UnsupportedCodec,
        WavPackError::BlockSamplesTooLarge(_)
        | WavPackError::DecodeBudgetExceeded { .. }
        | WavPackError::MetadataSubBlockTooLarge(_) => ErrorCode::LimitExceeded,
        _ => ErrorCode::InvalidMetadata,
    };
    AudioTestError::new(code, format!("{context}: {error}"))
}

fn map_decode_error(context: &str, error: WavPackError) -> AudioTestError {
    let code = match &error {
        WavPackError::UnsupportedBlockFeature(_) => ErrorCode::UnsupportedCodec,
        WavPackError::BlockSamplesTooLarge(_) | WavPackError::DecodeBudgetExceeded { .. } => {
            ErrorCode::LimitExceeded
        }
        WavPackError::Truncated => ErrorCode::Truncated,
        _ => ErrorCode::DecodeFailed,
    };
    AudioTestError::new(code, format!("{context}: {error}"))
}
