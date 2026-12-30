//! Strict, read-only Shorten (`.shn`) input for the audio-test layer.
//!
//! Uses the independent Shorten integer driver directly (never the playback
//! `decode::Reader`): bounded v2/v3 header and command parsing, WAV/AIFF
//! verbatim-header validation, per-block predictor/history/mean state, and
//! sequential decoding from the first block. Shorten has no seek index or
//! stream checksum; `SeekSpan`/quick decode sequentially from the beginning
//! and stop at the span end, while `FullFile` verifies every block through
//! `QUIT` and the host header's declared frame count.

use std::collections::VecDeque;

use crate::decode::shn::{FileBitReader, HostContainer, ShnDecoder, ShnError, ShnEvent};

use super::error::{AudioTestError, ErrorCode, Result};
use super::identity::OpenFile;
use super::strict::{
    AudioChunk, AudioProbe, CodecKind, ContainerKind, FlacSpanMode, FrameSpan,
    SUPPORTED_SAMPLE_RATES, SampleFormat,
};

pub(super) struct ShnState {
    decoder: ShnDecoder,
    body_offset: u64,
    file_len: u64,
    channels: usize,
    unsigned_u8: bool,
    skip_frames: u64,
    total_frames: u64,
    span_start: u64,
    span_end: u64,
    source_frames: u64,
    span_mode: FlacSpanMode,
    chunk_frames: usize,
    pending: VecDeque<AudioChunk>,
    pending_round: Vec<Option<Vec<i32>>>,
    round_len: Option<usize>,
    stream_frame_base: u64,
    emitted_frames: u64,
    stop_after_round: bool,
    finished: bool,
}

fn map_open_error(error: ShnError) -> AudioTestError {
    let code = match &error {
        ShnError::InvalidMagic => ErrorCode::UnsupportedContainer,
        ShnError::UnsupportedVersion(_)
        | ShnError::UnsupportedFiletype(_)
        | ShnError::UnsupportedSkipBytes(_)
        | ShnError::LossyBitshift(_) => ErrorCode::UnsupportedCodec,
        ShnError::UnsupportedChannels(_) => ErrorCode::UnsupportedSampleFormat,
        ShnError::UnsupportedBlockSize(_)
        | ShnError::UnsupportedLpcOrder(_)
        | ShnError::UnsupportedMeanBlocks(_)
        | ShnError::InvalidHeader(_)
        | ShnError::InvalidHostHeader(_)
        | ShnError::InvalidVerbatim(_) => ErrorCode::InvalidMetadata,
        ShnError::LimitExceeded(_) => ErrorCode::LimitExceeded,
        ShnError::Truncated => ErrorCode::Truncated,
        _ => ErrorCode::DecodeFailed,
    };
    AudioTestError::new(code, error.to_string())
}

fn map_runtime_error(error: ShnError) -> AudioTestError {
    let code = match &error {
        ShnError::Truncated => ErrorCode::Truncated,
        ShnError::LimitExceeded(_) => ErrorCode::LimitExceeded,
        ShnError::InvalidCommand(_)
        | ShnError::InvalidBlocksize(_)
        | ShnError::InvalidEnergy(_)
        | ShnError::InvalidLpcOrder { .. }
        | ShnError::InvalidVerbatim(_)
        | ShnError::DecodeFailed(_) => ErrorCode::DecodeFailed,
        ShnError::LossyBitshift(_) => ErrorCode::UnsupportedCodec,
        _ => ErrorCode::InvalidMetadata,
    };
    AudioTestError::new(code, error.to_string())
}

pub(super) fn open(
    open_file: &mut OpenFile,
    span_ms: Option<(u64, u64)>,
    chunk_frames: usize,
    span_mode: FlacSpanMode,
) -> Result<(AudioProbe, ShnState)> {
    let file_len = open_file.snapshot().size;
    let parsed =
        crate::decode::shn::parse_file(open_file.file_mut(), file_len).map_err(map_open_error)?;
    let host = &parsed.host;
    if !SUPPORTED_SAMPLE_RATES.contains(&host.sample_rate) {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleRate,
            format!("unsupported Shorten sample rate {}", host.sample_rate),
        ));
    }
    if host.total_frames == 0 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "Shorten host header declares zero frames",
        ));
    }
    let audio_start_bit = parsed.audio_start_bit().map_err(map_open_error)?;
    let total_frames = host.total_frames;
    let span = match span_ms {
        Some((start_ms, end_ms)) => {
            let span = FrameSpan::from_milliseconds(start_ms, end_ms, host.sample_rate)?;
            span.validate_against(total_frames)?;
            Some(span)
        }
        None => None,
    };
    if span_mode == FlacSpanMode::SeekSpan && span.is_none() {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            "Shorten SeekSpan mode requires a finite span",
        ));
    }
    let span_start = span.map_or(0, |span| span.start_frame);
    let span_end = span.map_or(total_frames, |span| span.end_frame);
    let source_frames = span_end - span_start;
    let mut metadata_blocks = Vec::new();
    if parsed.body_offset > 5 {
        metadata_blocks.push("leading_prefix".into());
    }
    metadata_blocks.push("stream_header".into());
    metadata_blocks.push(match host.container {
        HostContainer::Wav => "verbatim_wave".into(),
        HostContainer::Aiff => "verbatim_aiff".into(),
    });
    let probe = AudioProbe {
        container: ContainerKind::Shn,
        codec: CodecKind::ShnInteger,
        sample_format: SampleFormat::Integer,
        lossy: false,
        sample_rate: host.sample_rate,
        channels: host.channels,
        downmixed_from_channels: None,
        bits_per_sample: host.bits_per_sample,
        total_frames,
        span,
        source_frames,
        metadata_blocks,
    };
    let channels = usize::from(parsed.header.channels);
    let unsigned_u8 = parsed.header.filetype.is_unsigned_u8();
    let decoder = ShnDecoder::new(
        parsed.header.clone(),
        parsed.prelude_block_size,
        audio_start_bit,
    );
    let state = ShnState {
        decoder,
        body_offset: parsed.body_offset,
        file_len,
        channels,
        unsigned_u8,
        skip_frames: host.skip_frames,
        total_frames,
        span_start,
        span_end,
        source_frames,
        span_mode,
        chunk_frames,
        pending: VecDeque::new(),
        pending_round: vec![None; channels],
        round_len: None,
        stream_frame_base: 0,
        emitted_frames: 0,
        stop_after_round: false,
        finished: false,
    };
    Ok((probe, state))
}

pub(super) fn next_chunk(
    open_file: &mut OpenFile,
    state: &mut ShnState,
) -> Result<Option<AudioChunk>> {
    if let Some(chunk) = state.pending.pop_front() {
        return Ok(Some(chunk));
    }
    if state.finished {
        return Ok(None);
    }
    let body_len = state
        .file_len
        .checked_sub(state.body_offset)
        .ok_or_else(|| AudioTestError::new(ErrorCode::Truncated, "Shorten body offset"))?;
    let mut reader = FileBitReader::new(
        open_file.file_mut(),
        body_len,
        state.body_offset,
        state.decoder.bit_pos(),
    )
    .map_err(map_runtime_error)?;

    loop {
        if state.stop_after_round {
            return finish(state);
        }
        let event = state
            .decoder
            .next_event(&mut reader)
            .map_err(map_runtime_error)?;
        match event {
            ShnEvent::Verbatim(_) => {}
            ShnEvent::End => {
                if state.pending_round.iter().any(Option::is_some) {
                    return Err(AudioTestError::new(
                        ErrorCode::FrameGap,
                        "Shorten stream ends in the middle of a channel round",
                    ));
                }
                if state.span_mode == FlacSpanMode::FullFile {
                    let declared_stream_frames = state
                        .skip_frames
                        .checked_add(state.total_frames)
                        .ok_or_else(|| {
                            AudioTestError::new(ErrorCode::LimitExceeded, "Shorten frame overflow")
                        })?;
                    if state.stream_frame_base != declared_stream_frames {
                        return Err(AudioTestError::new(
                            ErrorCode::SpecMismatch,
                            format!(
                                "Shorten stream has {} frames, host header declares {}",
                                state.stream_frame_base, declared_stream_frames
                            ),
                        ));
                    }
                }
                return finish(state);
            }
            ShnEvent::Samples { channel, samples } => {
                if channel >= state.channels {
                    return Err(AudioTestError::new(
                        ErrorCode::SpecMismatch,
                        format!("Shorten channel index {channel} is out of range"),
                    ));
                }
                if state.pending_round[channel].is_some() {
                    return Err(AudioTestError::new(
                        ErrorCode::SpecMismatch,
                        "Shorten stream emits a channel twice in one round",
                    ));
                }
                let len = samples.len();
                if len == 0 {
                    return Err(AudioTestError::new(
                        ErrorCode::DecodeFailed,
                        "Shorten block has zero samples",
                    ));
                }
                if let Some(expected) = state.round_len
                    && expected != len
                {
                    return Err(AudioTestError::new(
                        ErrorCode::SpecMismatch,
                        format!(
                            "Shorten channel block length {len} differs from round length {expected}"
                        ),
                    ));
                }
                state.round_len = Some(len);
                let mapped: Result<Vec<i32>> = samples
                    .into_iter()
                    .map(|sample| {
                        if state.unsigned_u8 {
                            if !(0..=255).contains(&sample) {
                                return Err(AudioTestError::new(
                                    ErrorCode::DecodeFailed,
                                    format!("Shorten 8-bit sample {sample} is out of range"),
                                ));
                            }
                            Ok(sample - 128)
                        } else {
                            if !(-32_768..=32_767).contains(&sample) {
                                return Err(AudioTestError::new(
                                    ErrorCode::DecodeFailed,
                                    format!("Shorten 16-bit sample {sample} is out of range"),
                                ));
                            }
                            Ok(sample)
                        }
                    })
                    .collect();
                state.pending_round[channel] = Some(mapped?);
                if state.pending_round.iter().all(Option::is_some) {
                    let blocks: Vec<Vec<i32>> = state
                        .pending_round
                        .iter_mut()
                        .map(|slot| slot.take().expect("all channels present"))
                        .collect();
                    state.round_len = None;
                    let round_frames = blocks[0].len() as u64;
                    let round_start = state.stream_frame_base;
                    let round_end = round_start.checked_add(round_frames).ok_or_else(|| {
                        AudioTestError::new(ErrorCode::LimitExceeded, "Shorten frame overflow")
                    })?;
                    let declared_stream_frames = state
                        .skip_frames
                        .checked_add(state.total_frames)
                        .ok_or_else(|| {
                            AudioTestError::new(ErrorCode::LimitExceeded, "Shorten frame overflow")
                        })?;
                    if round_end > declared_stream_frames {
                        return Err(AudioTestError::new(
                            ErrorCode::SpecMismatch,
                            "Shorten stream contains more frames than the host header declares",
                        ));
                    }
                    let actual_start = round_start.saturating_sub(state.skip_frames);
                    let actual_end = round_end.saturating_sub(state.skip_frames);
                    let out_start = actual_start.max(state.span_start);
                    let out_end = actual_end.min(state.span_end);
                    if out_start < out_end {
                        let local_start = usize::try_from(
                            (out_start + state.skip_frames)
                                .checked_sub(round_start)
                                .ok_or_else(|| {
                                    AudioTestError::new(
                                        ErrorCode::SpecMismatch,
                                        "Shorten span offset underflow",
                                    )
                                })?,
                        )
                        .map_err(|_| {
                            AudioTestError::new(
                                ErrorCode::LimitExceeded,
                                "Shorten span offset too large",
                            )
                        })?;
                        let local_end = usize::try_from(
                            (out_end + state.skip_frames)
                                .checked_sub(round_start)
                                .ok_or_else(|| {
                                    AudioTestError::new(
                                        ErrorCode::SpecMismatch,
                                        "Shorten span offset underflow",
                                    )
                                })?,
                        )
                        .map_err(|_| {
                            AudioTestError::new(
                                ErrorCode::LimitExceeded,
                                "Shorten span offset too large",
                            )
                        })?;
                        let mut cursor = local_start;
                        while cursor < local_end {
                            let take = (local_end - cursor).min(state.chunk_frames);
                            let channel_slices = blocks
                                .iter()
                                .map(|block| block[cursor..cursor + take].to_vec())
                                .collect();
                            state.pending.push_back(AudioChunk::new(channel_slices)?);
                            state.emitted_frames = state
                                .emitted_frames
                                .checked_add(take as u64)
                                .ok_or_else(|| {
                                    AudioTestError::new(
                                        ErrorCode::LimitExceeded,
                                        "Shorten emitted frame overflow",
                                    )
                                })?;
                            cursor += take;
                        }
                    }
                    state.stream_frame_base = round_end;
                    if state.span_mode == FlacSpanMode::SeekSpan
                        && state.emitted_frames >= state.source_frames
                    {
                        state.stop_after_round = true;
                    }
                    if let Some(chunk) = state.pending.pop_front() {
                        return Ok(Some(chunk));
                    }
                }
            }
        }
    }
}

fn finish(state: &mut ShnState) -> Result<Option<AudioChunk>> {
    if state.emitted_frames != state.source_frames {
        return Err(AudioTestError::new(
            ErrorCode::FrameGap,
            format!(
                "Shorten emitted {} frames, expected {}",
                state.emitted_frames, state.source_frames
            ),
        ));
    }
    state.finished = true;
    Ok(None)
}
