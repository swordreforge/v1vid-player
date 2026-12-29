//! Strict, read-only WavPack input for the audio-test layer.
//!
//! This deliberately does not use the playback `decode::WavpackReader` or
//! `StreamIndex`: the playback path is permissive (it skips trailing bytes,
//! applies playback downmix and exposes only float samples), while audio-test
//! evidence needs native integer PCM, bounded block reads, exact frame
//! accounting and hard failures on corruption.
//!
//! Only the WavPack block layer from `oxideav-wavpack` is used. The strict
//! scanner walks the 32-byte block headers without mapping the whole file,
//! caches only one bounded block at a time, and decodes each block through
//! the CRC-gated path. Lossless integer 16/24/32-bit (including shifted/large
//! integer profiles), 32-bit float and DSD blocks are supported. PCM may use
//! multichannel sets grouped by the block markers and declared through the
//! first member's `0x0D` channel info; DSD is limited to mono/stereo native
//! 1-bit streams (DSD64–1024) with exact bit-level spans and no spectral
//! inference. Hybrid blocks are rejected explicitly.

use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom};

use oxideav_wavpack::{
    Error as WavPackError, Flags, SubBlockId, TOTAL_SAMPLES_UNKNOWN, parse_block,
    parse_block_header,
};

use super::dsd::{DSD_RATES, slice_dsd_bits};
use super::error::{AudioTestError, ErrorCode, Result};
use super::identity::OpenFile;
use super::strict::{
    AudioChunk, AudioProbe, CodecKind, ContainerKind, FlacSpanMode, FrameSpan, MAX_AUDIO_CHANNELS,
    SUPPORTED_SAMPLE_RATES, SampleFormat,
};

const MAGIC: &[u8; 4] = b"wvpk";
const HEADER_LEN: u64 = 32;
const MAX_BLOCK_BYTES: u64 = 32 * 1024 * 1024;
const MAX_BLOCK_FRAMES: u32 = 1 << 20;
const MAX_BLOCKS: usize = 1_000_000;

#[derive(Debug, Clone, Copy)]
struct BlockEntry {
    offset: u64,
    byte_len: u64,
    channels: u16,
}

#[derive(Debug, Clone)]
struct SetEntry {
    first_frame: u64,
    frames: u32,
    channels: u16,
    members: Vec<BlockEntry>,
}

impl SetEntry {
    fn end_frame(&self) -> u64 {
        self.first_frame + u64::from(self.frames)
    }
}

struct OpenSet {
    first_frame: u64,
    frames: u32,
    channels: u16,
    members: Vec<BlockEntry>,
}

pub(super) enum WavPackState {
    Pcm(Box<WavPackPcmState>),
    Dsd(Box<WavPackDsdState>),
}

pub(super) struct WavPackPcmState {
    sets: Vec<SetEntry>,
    float: bool,
    span_start: u64,
    source_frames: u64,
    span_mode: FlacSpanMode,
    chunk_frames: usize,
    next_set: usize,
    decoded_frames: u64,
    emitted_frames: u64,
    pending: VecDeque<AudioChunk>,
    stop_after_pending: bool,
    finished: bool,
}

pub(super) struct WavPackDsdState {
    sets: Vec<SetEntry>,
    native_rate: u32,
    span_start: u64,
    source_frames: u64,
    span_mode: FlacSpanMode,
    chunk_frames: usize,
    next_set: usize,
    decoded_bytes: u64,
    emitted_frames: u64,
    pending: VecDeque<AudioChunk>,
    stop_after_pending: bool,
    finished: bool,
}

struct FirstBlockFacts {
    sample_rate: u32,
    metadata_blocks: Vec<String>,
    is_dsd: bool,
}

pub(super) fn open(
    open_file: &mut OpenFile,
    span_ms: Option<(u64, u64)>,
    chunk_frames: usize,
    span_mode: FlacSpanMode,
) -> Result<(AudioProbe, WavPackState)> {
    let file_len = open_file.snapshot().size;
    let scan = scan_blocks(open_file, file_len)?;
    let first_set = scan.sets.first().ok_or_else(|| {
        AudioTestError::new(ErrorCode::SpecMismatch, "WavPack has no audio blocks")
    })?;
    let first_member = *first_set.members.first().ok_or_else(|| {
        AudioTestError::new(ErrorCode::SpecMismatch, "WavPack set has no member blocks")
    })?;
    let facts = inspect_first_block(open_file, first_member, first_set.channels)?;
    let total_bytes = scan.total_frames;
    if let Some(declared) = scan.declared_total
        && declared != total_bytes
    {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            format!("WavPack header declares {declared} frames but blocks contain {total_bytes}"),
        ));
    }
    let channels = scan.channels;
    if facts.is_dsd {
        if !DSD_RATES.contains(&facts.sample_rate) {
            return Err(AudioTestError::new(
                ErrorCode::UnsupportedSampleRate,
                format!("unsupported WavPack DSD sample rate {}", facts.sample_rate),
            ));
        }
        if channels == 0 || channels > 2 {
            return Err(AudioTestError::new(
                ErrorCode::UnsupportedSampleFormat,
                format!("unsupported WavPack DSD channel count {channels}"),
            ));
        }
        let total_bits = total_bytes.checked_mul(8).ok_or_else(|| {
            AudioTestError::new(ErrorCode::LimitExceeded, "WavPack DSD bit count overflow")
        })?;
        let sample_rate = facts.sample_rate;
        let span = match span_ms {
            Some((start_ms, end_ms)) => {
                let span = FrameSpan::from_milliseconds(start_ms, end_ms, sample_rate)?;
                span.validate_against(total_bits)?;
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
        let span_end = span.map_or(total_bits, |span| span.end_frame);
        let start_set = if span_mode == FlacSpanMode::SeekSpan {
            scan.sets
                .partition_point(|set| set.end_frame().saturating_mul(8) <= span_start)
        } else {
            0
        };
        let source_frames = span_end - span_start;
        let probe = AudioProbe {
            container: ContainerKind::WavPack,
            codec: CodecKind::WavPackDsd,
            sample_format: SampleFormat::Dsd,
            lossy: false,
            sample_rate,
            channels,
            downmixed_from_channels: None,
            bits_per_sample: 1,
            total_frames: total_bits,
            span,
            source_frames,
            metadata_blocks: facts.metadata_blocks,
        };
        let state = WavPackDsdState {
            sets: scan.sets,
            native_rate: sample_rate,
            span_start,
            source_frames,
            span_mode,
            chunk_frames,
            next_set: start_set,
            decoded_bytes: 0,
            emitted_frames: 0,
            pending: VecDeque::new(),
            stop_after_pending: false,
            finished: false,
        };
        return Ok((probe, WavPackState::Dsd(Box::new(state))));
    }

    if !SUPPORTED_SAMPLE_RATES.contains(&facts.sample_rate) {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleRate,
            format!("unsupported WavPack sample rate {}", facts.sample_rate),
        ));
    }
    let total_frames = total_bytes;
    let sample_rate = facts.sample_rate;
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
    let start_set = if span_mode == FlacSpanMode::SeekSpan {
        scan.sets
            .partition_point(|set| set.end_frame() <= span_start)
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
    let state = WavPackPcmState {
        sets: scan.sets,
        float,
        span_start,
        source_frames,
        span_mode,
        chunk_frames,
        next_set: start_set,
        decoded_frames: 0,
        emitted_frames: 0,
        pending: VecDeque::new(),
        stop_after_pending: false,
        finished: false,
    };
    Ok((probe, WavPackState::Pcm(Box::new(state))))
}

struct ScanResult {
    sets: Vec<SetEntry>,
    channels: u16,
    bits_per_sample: u16,
    float: bool,
    total_frames: u64,
    declared_total: Option<u64>,
}

fn scan_blocks(open_file: &mut OpenFile, file_len: u64) -> Result<ScanResult> {
    let mut offset = 0u64;
    let mut sets = Vec::new();
    let mut open: Option<OpenSet> = None;
    let mut stream_channels: Option<u16> = None;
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
        let is_first = parsed.flags.is_first_block();
        let is_final = parsed.flags.is_final_block();
        let member_channels = if parsed.flags.mono { 1u16 } else { 2u16 };
        if is_first {
            if open.is_some() {
                return Err(AudioTestError::new(
                    ErrorCode::SpecMismatch,
                    "nested WavPack multichannel set",
                ));
            }
            if first_frame != expected_frame {
                return Err(AudioTestError::new(
                    ErrorCode::FrameGap,
                    format!(
                        "WavPack block starts at frame {first_frame}, expected {expected_frame}"
                    ),
                ));
            }
            open = Some(OpenSet {
                first_frame,
                frames: parsed.block_samples,
                channels: 0,
                members: Vec::new(),
            });
        } else {
            let Some(current) = open.as_ref() else {
                return Err(AudioTestError::new(
                    ErrorCode::SpecMismatch,
                    "WavPack multichannel set continuation without a first block",
                ));
            };
            if first_frame != current.first_frame || parsed.block_samples != current.frames {
                return Err(AudioTestError::new(
                    ErrorCode::SpecMismatch,
                    format!(
                        "WavPack multichannel member at frame {first_frame}/{} frames disagrees with set start {}/{} frames",
                        parsed.block_samples, current.first_frame, current.frames
                    ),
                ));
            }
        }
        let current = open.as_mut().expect("set opened above");
        let new_channels = current
            .channels
            .checked_add(member_channels)
            .ok_or_else(|| {
                AudioTestError::new(ErrorCode::LimitExceeded, "WavPack channel count overflow")
            })?;
        if new_channels > MAX_AUDIO_CHANNELS {
            return Err(AudioTestError::new(
                ErrorCode::UnsupportedSampleFormat,
                format!("unsupported WavPack channel count {new_channels}"),
            ));
        }
        current.channels = new_channels;
        current.members.push(BlockEntry {
            offset,
            byte_len: block_len,
            channels: member_channels,
        });
        if is_final {
            let finished = open.take().expect("set opened above");
            match stream_channels {
                None => stream_channels = Some(finished.channels),
                Some(previous) if previous != finished.channels => {
                    return Err(AudioTestError::new(
                        ErrorCode::SpecMismatch,
                        format!(
                            "WavPack set channel count changed mid-file ({previous} -> {})",
                            finished.channels
                        ),
                    ));
                }
                Some(_) => {}
            }
            expected_frame = expected_frame
                .checked_add(u64::from(finished.frames))
                .ok_or_else(|| {
                    AudioTestError::new(ErrorCode::SpecMismatch, "WavPack frame overflow")
                })?;
            sets.push(SetEntry {
                first_frame: finished.first_frame,
                frames: finished.frames,
                channels: finished.channels,
                members: finished.members,
            });
        }
        offset = block_end;
    }

    if open.is_some() {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            "unterminated WavPack multichannel set",
        ));
    }
    let first_flags = first_audio_flags.ok_or_else(|| {
        AudioTestError::new(ErrorCode::SpecMismatch, "WavPack has no audio blocks")
    })?;
    let channels = stream_channels
        .ok_or_else(|| AudioTestError::new(ErrorCode::SpecMismatch, "WavPack has no audio sets"))?;
    let is_dsd = first_flags.is_dsd();
    let bits_per_sample = if is_dsd {
        1
    } else {
        u16::from(first_flags.bytes_per_sample()) * 8
    };
    let float = !is_dsd && first_flags.float_data;

    Ok(ScanResult {
        sets,
        channels,
        bits_per_sample,
        float,
        total_frames: expected_frame,
        declared_total,
    })
}

fn validate_audio_flags(flags: &Flags, version: u16, first: Option<Flags>) -> Result<()> {
    if !flags.is_lossless() {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedCodec,
            "hybrid/lossy WavPack is not supported",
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
    if flags.is_dsd() {
        if flags.float_data || flags.int32_mode || flags.bytes_per_sample() != 1 {
            return Err(AudioTestError::new(
                ErrorCode::UnsupportedSampleFormat,
                "malformed DSD WavPack block flags",
            ));
        }
    } else {
        let bits_per_sample = u16::from(flags.bytes_per_sample()) * 8;
        let supported = if flags.float_data {
            bits_per_sample == 32
        } else {
            matches!(bits_per_sample, 16 | 24 | 32)
        };
        if !supported {
            return Err(AudioTestError::new(
                ErrorCode::UnsupportedSampleFormat,
                format!("unsupported WavPack bits per sample {bits_per_sample}"),
            ));
        }
    }
    if let Some(first) = first
        && (flags.is_dsd() != first.is_dsd()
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

fn inspect_first_block(
    open_file: &mut OpenFile,
    first: BlockEntry,
    channels: u16,
) -> Result<FirstBlockFacts> {
    let bytes = read_block(open_file, first)?;
    let (block, _) =
        parse_block(&bytes).map_err(|error| map_parse_error("wavpack first block", error))?;
    // Parse the optional MD5 and channel-info sub-blocks even when they are
    // not verified/used, so malformed metadata is rejected at open time.
    let _md5 = block
        .md5_checksum()
        .map_err(|error| map_parse_error("wavpack md5 metadata", error))?;
    if block.flags().int32_mode {
        let profile = block.find_sub_block(SubBlockId::Int32Info).ok_or_else(|| {
            AudioTestError::new(
                ErrorCode::InvalidMetadata,
                "WavPack block sets int32 mode without an int32-info profile",
            )
        })?;
        oxideav_wavpack::expand_int32_info(profile.payload)
            .map_err(|error| map_parse_error("wavpack int32-info metadata", error))?;
    }
    validate_channel_info(&block, channels)?;
    let is_dsd = block.is_dsd();
    let sample_rate = if is_dsd {
        let _header = block
            .dsd_header()
            .map_err(|error| map_parse_error("wavpack DSD header", error))?
            .ok_or_else(|| {
                AudioTestError::new(ErrorCode::InvalidMetadata, "WavPack DSD header is missing")
            })?;
        let native_rate = block
            .dsd_native_sample_rate()
            .map_err(|error| map_parse_error("wavpack DSD rate", error))?
            .ok_or_else(|| {
                AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "WavPack DSD sample rate is missing",
                )
            })?;
        u32::try_from(native_rate).map_err(|_| {
            AudioTestError::new(
                ErrorCode::UnsupportedSampleRate,
                format!("unsupported WavPack DSD sample rate {native_rate}"),
            )
        })?
    } else {
        block
            .sample_rate()
            .map_err(|error| map_parse_error("wavpack sample rate metadata", error))?
            .ok_or_else(|| {
                AudioTestError::new(ErrorCode::InvalidMetadata, "WavPack sample rate is missing")
            })?
    };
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
        is_dsd,
    })
}

fn validate_channel_info(block: &oxideav_wavpack::WavPackBlock<'_>, channels: u16) -> Result<()> {
    let info = block
        .channel_info()
        .map_err(|error| map_parse_error("wavpack channel-info metadata", error))?;
    match info {
        Some(info) => {
            if u16::from(info.count) != channels {
                return Err(AudioTestError::new(
                    ErrorCode::SpecMismatch,
                    format!(
                        "WavPack channel-info declares {} channels, stream has {channels}",
                        info.count
                    ),
                ));
            }
            if info.mask >> 18 != 0 || info.assigned_positions() > u32::from(channels) {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "WavPack channel-info speaker mask is invalid",
                ));
            }
            Ok(())
        }
        None => {
            if channels > 2 {
                return Err(AudioTestError::new(
                    ErrorCode::SpecMismatch,
                    format!(
                        "multichannel WavPack stream with {channels} channels has no channel info"
                    ),
                ));
            }
            Ok(())
        }
    }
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
        SubBlockId::DsdBlock => "dsd_block",
        SubBlockId::RiffHeader => "riff_header",
        SubBlockId::RiffTrailer => "riff_trailer",
        SubBlockId::AltHeader => "alt_header",
        SubBlockId::AltTrailer => "alt_trailer",
        SubBlockId::EncodingDetails => "encoding_details",
        SubBlockId::Md5Checksum => "md5_checksum",
        SubBlockId::NonStandardSampleRate => "non_standard_sample_rate",
        SubBlockId::AltExtension => "alt_extension",
        SubBlockId::AltMd5Checksum => "alt_md5_checksum",
        SubBlockId::NewConfigBlock => "new_config_block",
        SubBlockId::ChannelIdentities => "channel_identities",
        SubBlockId::BlockChecksum => "block_checksum",
        _ => "unknown",
    }
}

pub(super) fn next_chunk(
    open_file: &mut OpenFile,
    state: &mut WavPackState,
) -> Result<Option<AudioChunk>> {
    match state {
        WavPackState::Pcm(state) => next_pcm_chunk(open_file, state),
        WavPackState::Dsd(state) => next_dsd_chunk(open_file, state),
    }
}

fn next_pcm_chunk(
    open_file: &mut OpenFile,
    state: &mut WavPackPcmState,
) -> Result<Option<AudioChunk>> {
    if let Some(chunk) = state.pending.pop_front() {
        return Ok(Some(chunk));
    }
    if state.finished {
        return Ok(None);
    }
    if state.stop_after_pending {
        return finish_pcm(state);
    }

    loop {
        let Some(set) = state.sets.get(state.next_set).cloned() else {
            return finish_pcm(state);
        };
        state.next_set += 1;
        let channels = usize::from(set.channels);
        let frames = usize::try_from(set.frames)
            .map_err(|_| AudioTestError::new(ErrorCode::LimitExceeded, "WavPack set too large"))?;

        let mut member_pcms: Vec<(usize, Vec<i32>)> = Vec::with_capacity(set.members.len());
        let mut member_channels_total = 0usize;
        for (slot, member) in set.members.iter().enumerate() {
            let bytes = read_block(open_file, *member)?;
            let (block, _) =
                parse_block(&bytes).map_err(|error| map_parse_error("wavpack block", error))?;
            if block.is_dsd() {
                return Err(AudioTestError::new(
                    ErrorCode::SpecMismatch,
                    "DSD WavPack block inside a PCM stream",
                ));
            }
            if slot == 0 {
                validate_channel_info(&block, set.channels)?;
            }
            let (pcm, crc_ok) = block
                .decode_member_samples_muted()
                .map_err(|error| map_decode_error("wavpack decode", error))?;
            if !crc_ok {
                return Err(AudioTestError::new(
                    ErrorCode::BadChecksum,
                    format!(
                        "WavPack block at frame {} failed its block CRC",
                        set.first_frame
                    ),
                ));
            }
            let member_channels = usize::from(member.channels);
            let expected_member_samples = frames.checked_mul(member_channels).ok_or_else(|| {
                AudioTestError::new(ErrorCode::LimitExceeded, "WavPack block too large")
            })?;
            if pcm.len() != expected_member_samples {
                return Err(AudioTestError::new(
                    ErrorCode::DecodeFailed,
                    format!(
                        "WavPack member block produced {} samples, expected {expected_member_samples}",
                        pcm.len()
                    ),
                ));
            }
            member_channels_total += member_channels;
            member_pcms.push((member_channels, pcm));
        }
        if member_channels_total != channels {
            return Err(AudioTestError::new(
                ErrorCode::DecodeFailed,
                format!(
                    "WavPack set members carry {member_channels_total} channels, expected {channels}"
                ),
            ));
        }

        let expected_samples = frames.checked_mul(channels).ok_or_else(|| {
            AudioTestError::new(ErrorCode::LimitExceeded, "WavPack set too large")
        })?;
        let mut pcm = vec![0i32; expected_samples];
        for frame in 0..frames {
            let out = &mut pcm[frame * channels..(frame + 1) * channels];
            let mut column = 0usize;
            for (member_channels, member_pcm) in &member_pcms {
                let start = frame * member_channels;
                out[column..column + member_channels]
                    .copy_from_slice(&member_pcm[start..start + member_channels]);
                column += member_channels;
            }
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
            .checked_add(u64::from(set.frames))
            .ok_or_else(|| {
                AudioTestError::new(ErrorCode::SpecMismatch, "WavPack frame overflow")
            })?;

        let span_end = state.span_start + state.source_frames;
        let output_start = set.first_frame.max(state.span_start);
        let output_end = set.end_frame().min(span_end);
        if output_start < output_end {
            let set_start = set.first_frame;
            let mut cursor = (output_start - set_start) as usize;
            let local_end = (output_end - set_start) as usize;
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
                return finish_pcm(state);
            }
        }
    }
}

fn finish_pcm(state: &mut WavPackPcmState) -> Result<Option<AudioChunk>> {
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
        let total_frames = state.sets.last().map(SetEntry::end_frame).unwrap_or(0);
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

fn next_dsd_chunk(
    open_file: &mut OpenFile,
    state: &mut WavPackDsdState,
) -> Result<Option<AudioChunk>> {
    if let Some(chunk) = state.pending.pop_front() {
        return Ok(Some(chunk));
    }
    if state.finished {
        return Ok(None);
    }
    if state.stop_after_pending {
        return finish_dsd(state);
    }

    loop {
        let Some(set) = state.sets.get(state.next_set).cloned() else {
            return finish_dsd(state);
        };
        state.next_set += 1;
        let channels = usize::from(set.channels);
        let frames = usize::try_from(set.frames)
            .map_err(|_| AudioTestError::new(ErrorCode::LimitExceeded, "WavPack set too large"))?;

        let mut member_planes: Vec<(usize, Vec<u8>)> = Vec::with_capacity(set.members.len());
        let mut member_channels_total = 0usize;
        for (slot, member) in set.members.iter().enumerate() {
            let bytes = read_block(open_file, *member)?;
            let (block, _) =
                parse_block(&bytes).map_err(|error| map_parse_error("wavpack block", error))?;
            if !block.is_dsd() {
                return Err(AudioTestError::new(
                    ErrorCode::SpecMismatch,
                    "PCM WavPack block inside a DSD stream",
                ));
            }
            let native_rate = block
                .dsd_native_sample_rate()
                .map_err(|error| map_parse_error("wavpack DSD rate", error))?
                .and_then(|rate| u32::try_from(rate).ok());
            if native_rate != Some(state.native_rate) {
                return Err(AudioTestError::new(
                    ErrorCode::SpecMismatch,
                    "WavPack DSD sample rate changed mid-file",
                ));
            }
            if slot == 0 {
                validate_channel_info(&block, set.channels)?;
            }
            let (pcm, crc_ok) = block
                .decode_member_samples_muted()
                .map_err(|error| map_decode_error("wavpack decode", error))?;
            if !crc_ok {
                return Err(AudioTestError::new(
                    ErrorCode::BadChecksum,
                    format!(
                        "WavPack block at frame {} failed its block CRC",
                        set.first_frame
                    ),
                ));
            }
            let member_channels = usize::from(member.channels);
            let expected_member_samples = frames.checked_mul(member_channels).ok_or_else(|| {
                AudioTestError::new(ErrorCode::LimitExceeded, "WavPack block too large")
            })?;
            if pcm.len() != expected_member_samples {
                return Err(AudioTestError::new(
                    ErrorCode::DecodeFailed,
                    format!(
                        "WavPack DSD member block produced {} samples, expected {expected_member_samples}",
                        pcm.len()
                    ),
                ));
            }
            let mut member = Vec::with_capacity(pcm.len());
            for value in pcm {
                let byte = u8::try_from(value).map_err(|_| {
                    AudioTestError::new(ErrorCode::DecodeFailed, "WavPack DSD byte outside 0..=255")
                })?;
                member.push(byte);
            }
            member_channels_total += member_channels;
            member_planes.push((member_channels, member));
        }
        if member_channels_total != channels {
            return Err(AudioTestError::new(
                ErrorCode::DecodeFailed,
                format!(
                    "WavPack DSD set members carry {member_channels_total} channels, expected {channels}"
                ),
            ));
        }

        let mut planes = vec![Vec::with_capacity(frames); channels];
        for frame in 0..frames {
            let mut column = 0usize;
            for (member_channels, member) in &member_planes {
                let start = frame * member_channels;
                for index in 0..*member_channels {
                    planes[column + index].push(member[start + index]);
                }
                column += member_channels;
            }
        }

        state.decoded_bytes = state
            .decoded_bytes
            .checked_add(u64::from(set.frames))
            .ok_or_else(|| {
                AudioTestError::new(ErrorCode::SpecMismatch, "WavPack DSD frame overflow")
            })?;
        let set_start_bit = set.first_frame.checked_mul(8).ok_or_else(|| {
            AudioTestError::new(ErrorCode::LimitExceeded, "WavPack DSD bit offset overflow")
        })?;
        let set_end_bit = set.end_frame().checked_mul(8).ok_or_else(|| {
            AudioTestError::new(ErrorCode::LimitExceeded, "WavPack DSD bit offset overflow")
        })?;
        let span_end = state.span_start + state.source_frames;
        let output_start = set_start_bit.max(state.span_start);
        let output_end = set_end_bit.min(span_end);
        if output_start < output_end {
            let mut offset = (output_start - set_start_bit) as usize;
            let mut remaining = usize::try_from(output_end - output_start)
                .map_err(|_| AudioTestError::new(ErrorCode::LimitExceeded, "DSD span too long"))?;
            while remaining > 0 {
                let take = remaining.min(state.chunk_frames.max(1));
                let sliced = slice_dsd_bits(&planes, channels, offset, take);
                state.pending.push_back(AudioChunk::new_dsd(sliced, take)?);
                offset += take;
                remaining -= take;
            }
            state.emitted_frames = state
                .emitted_frames
                .checked_add(output_end - output_start)
                .ok_or_else(|| {
                    AudioTestError::new(ErrorCode::SpecMismatch, "WavPack DSD bit overflow")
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
                return finish_dsd(state);
            }
        }
    }
}

fn finish_dsd(state: &mut WavPackDsdState) -> Result<Option<AudioChunk>> {
    state.finished = true;
    if state.emitted_frames != state.source_frames {
        return Err(AudioTestError::new(
            ErrorCode::FrameGap,
            format!(
                "WavPack DSD emitted {} bits, expected {}",
                state.emitted_frames, state.source_frames
            ),
        ));
    }
    if state.span_mode == FlacSpanMode::FullFile {
        let total_bytes = state.sets.last().map(SetEntry::end_frame).unwrap_or(0);
        if state.decoded_bytes != total_bytes {
            return Err(AudioTestError::new(
                ErrorCode::FrameGap,
                format!(
                    "WavPack DSD decoded {} bytes, blocks contain {total_bytes}",
                    state.decoded_bytes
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
