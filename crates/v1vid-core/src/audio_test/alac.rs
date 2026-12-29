//! Strict, read-only Apple Lossless (ALAC) input for the audio-test layer.
//!
//! The playback `decode::Reader` pipeline is intentionally not used here.
//! Instead the ISO/MP4 demuxer and the low-level ALAC decoder from Symphonia
//! are driven directly, preserving native integer samples and the declared
//! frame count. Every packet must decode completely, timestamps must be
//! contiguous, and the full-file path must account for every declared frame.
//!
//! ALAC has no stream checksum, so corruption that still produces a valid
//! bitstream cannot be detected by the codec itself. `SeekSpan`/quick spans
//! still decode sequentially from the start to keep packet state exact and
//! stop after the requested span end.

use std::collections::VecDeque;
use std::io::{Seek, SeekFrom};

use symphonia::core::audio::GenericAudioBufferRef;
use symphonia::core::codecs::audio::well_known::CODEC_ID_ALAC;
use symphonia::core::codecs::audio::{AudioCodecParameters, AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

use super::error::{AudioTestError, ErrorCode, Result};
use super::identity::OpenFile;
use super::strict::{
    AudioChunk, AudioProbe, CodecKind, ContainerKind, FlacSpanMode, FrameSpan, MAX_AUDIO_CHANNELS,
    SUPPORTED_SAMPLE_RATES, SampleFormat,
};

const MAX_ALAC_FRAME_LENGTH: u32 = 65_536;

pub(super) struct AlacState {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u16,
    total_frames: u64,
    span_start: u64,
    source_frames: u64,
    span_mode: FlacSpanMode,
    chunk_frames: usize,
    position_frames: u64,
    emitted_frames: u64,
    pending: VecDeque<AudioChunk>,
    stop_after_pending: bool,
    finished: bool,
    strict_packet_duration: bool,
}

struct AlacCookie {
    bit_depth: u16,
    channels: u16,
    sample_rate: u32,
}

/// Tries to open an MP4/M4A input as strict lossless ALAC.
///
/// Returns `Ok(None)` when the container has no ALAC audio track or cannot be
/// probed as MP4 at all; the caller then falls through to the existing lossy
/// AAC/MP3/Opus path (which owns the final container error).
pub(super) fn open(
    open_file: &mut OpenFile,
    span_ms: Option<(u64, u64)>,
    chunk_frames: usize,
    span_mode: FlacSpanMode,
) -> Result<Option<(AudioProbe, AlacState)>> {
    open_file.file_mut().seek(SeekFrom::Start(0))?;
    let file = open_file.file().try_clone()?;
    let source = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = open_file
        .path()
        .extension()
        .and_then(|extension| extension.to_str())
    {
        hint.with_extension(extension);
    }
    let format = match symphonia::default::get_probe().probe(
        &hint,
        source,
        FormatOptions::default(),
        MetadataOptions::default(),
    ) {
        Ok(format) => format,
        Err(_) => return Ok(None),
    };
    let Some(track) = format.default_track(TrackType::Audio) else {
        return Ok(None);
    };
    let Some(params) = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
    else {
        return Ok(None);
    };
    if params.codec != CODEC_ID_ALAC {
        return Ok(None);
    }
    let track_id = track.id;
    let declared_frames = track.num_frames;
    let params = params.clone();
    let (probe, state) = open_with(
        format,
        track_id,
        params,
        ContainerKind::Alac,
        vec!["ftyp".into(), "moov".into(), "alac".into()],
        declared_frames,
        true,
        span_ms,
        chunk_frames,
        span_mode,
    )?;
    Ok(Some((probe, state)))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn open_with(
    format: Box<dyn FormatReader>,
    track_id: u32,
    params: AudioCodecParameters,
    container: ContainerKind,
    metadata_blocks: Vec<String>,
    declared_frames: Option<u64>,
    strict_packet_duration: bool,
    span_ms: Option<(u64, u64)>,
    chunk_frames: usize,
    span_mode: FlacSpanMode,
) -> Result<(AudioProbe, AlacState)> {
    if params.codec != CODEC_ID_ALAC {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedCodec,
            "ALAC stream does not use the ALAC codec",
        ));
    }
    let cookie = parse_cookie(params.extra_data.as_deref())?;
    if !SUPPORTED_SAMPLE_RATES.contains(&cookie.sample_rate) {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleRate,
            format!("unsupported ALAC sample rate {}", cookie.sample_rate),
        ));
    }
    if cookie.channels == 0 || cookie.channels > MAX_AUDIO_CHANNELS {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            format!("unsupported ALAC channel count {}", cookie.channels),
        ));
    }
    if !matches!(cookie.bit_depth, 16 | 24 | 32) {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            format!("unsupported ALAC bits per sample {}", cookie.bit_depth),
        ));
    }
    if let Some(reported) = params.sample_rate
        && reported != cookie.sample_rate
    {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            format!(
                "ALAC container sample rate {reported} disagrees with magic cookie {}",
                cookie.sample_rate
            ),
        ));
    }
    if let Some(reported) = params.channels.as_ref().map(|channels| channels.count())
        && reported != usize::from(cookie.channels)
    {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            format!(
                "ALAC container channel count {reported} disagrees with magic cookie {}",
                cookie.channels
            ),
        ));
    }
    let total_frames = declared_frames
        .filter(|&frames| frames > 0)
        .ok_or_else(|| {
            AudioTestError::new(
                ErrorCode::UnsupportedContainer,
                "ALAC stream has no finite declared frame count",
            )
        })?;
    let options = AudioDecoderOptions::default().gapless(false).verify(false);
    let decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &options)
        .map_err(|error| map_codec_error("alac decoder", error))?;

    let span = match span_ms {
        Some((start_ms, end_ms)) => {
            let span = FrameSpan::from_milliseconds(start_ms, end_ms, cookie.sample_rate)?;
            span.validate_against(total_frames)?;
            Some(span)
        }
        None => None,
    };
    if span_mode == FlacSpanMode::SeekSpan && span.is_none() {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            "ALAC SeekSpan mode requires a finite span",
        ));
    }
    let span_start = span.map_or(0, |span| span.start_frame);
    let span_end = span.map_or(total_frames, |span| span.end_frame);
    let source_frames = span_end - span_start;
    let probe = AudioProbe {
        container,
        codec: CodecKind::AlacInteger,
        sample_format: SampleFormat::Integer,
        lossy: false,
        sample_rate: cookie.sample_rate,
        channels: cookie.channels,
        downmixed_from_channels: None,
        bits_per_sample: cookie.bit_depth,
        total_frames,
        span,
        source_frames,
        metadata_blocks,
    };
    let state = AlacState {
        format,
        decoder,
        track_id,
        sample_rate: cookie.sample_rate,
        channels: cookie.channels,
        bits_per_sample: cookie.bit_depth,
        total_frames,
        span_start,
        source_frames,
        span_mode,
        chunk_frames,
        position_frames: 0,
        emitted_frames: 0,
        pending: VecDeque::new(),
        stop_after_pending: false,
        finished: false,
        strict_packet_duration,
    };
    Ok((probe, state))
}

fn parse_cookie(extra_data: Option<&[u8]>) -> Result<AlacCookie> {
    let mut buf = extra_data.ok_or_else(|| {
        AudioTestError::new(ErrorCode::InvalidMetadata, "ALAC track has no magic cookie")
    })?;
    if buf.len() >= 12 && &buf[4..8] == b"frma" {
        buf = &buf[12..];
    }
    if buf.len() >= 12 && &buf[4..8] == b"alac" {
        buf = &buf[12..];
    }
    if buf.len() != 24 && buf.len() != 48 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            format!(
                "ALAC magic cookie is {} bytes (expected 24 or 48)",
                buf.len()
            ),
        ));
    }
    let frame_length = u32::from_be_bytes(buf[0..4].try_into().unwrap());
    let compatible_version = buf[4];
    let bit_depth = u16::from(buf[5]);
    let channels = u16::from(buf[9]);
    let sample_rate = u32::from_be_bytes(buf[20..24].try_into().unwrap());
    if compatible_version > 0 {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedCodec,
            format!("unsupported ALAC compatible version {compatible_version}"),
        ));
    }
    if frame_length == 0 || frame_length > MAX_ALAC_FRAME_LENGTH {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            format!("ALAC frame length {frame_length} is outside 1..={MAX_ALAC_FRAME_LENGTH}"),
        ));
    }
    if sample_rate == 0 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "ALAC magic cookie has a zero sample rate",
        ));
    }
    Ok(AlacCookie {
        bit_depth,
        channels,
        sample_rate,
    })
}

pub(super) fn next_chunk(
    open_file: &mut OpenFile,
    state: &mut AlacState,
) -> Result<Option<AudioChunk>> {
    let _ = open_file;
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
        let packet = match state.format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => return finish(state),
            Err(error) => return Err(map_packet_error("ALAC packet", error)),
        };
        if packet.track_id != state.track_id {
            continue;
        }
        let packet_pts = packet.pts.get();
        if packet_pts < 0 || packet_pts as u64 != state.position_frames {
            return Err(AudioTestError::new(
                ErrorCode::FrameGap,
                format!(
                    "ALAC timestamp gap/overlap: expected {}, got {}",
                    state.position_frames, packet_pts
                ),
            ));
        }
        if packet.trim_start.get() != 0 || packet.trim_end.get() != 0 {
            return Err(AudioTestError::new(
                ErrorCode::SpecMismatch,
                "ALAC packet carries unexpected trim delay/padding",
            ));
        }
        let expected_frames = packet.dur.get();
        if expected_frames == 0 {
            return Err(AudioTestError::new(
                ErrorCode::SpecMismatch,
                "ALAC packet declares zero frames",
            ));
        }
        let audio = state
            .decoder
            .decode(&packet)
            .map_err(|error| map_codec_error("alac decode", error))?;
        let rate = audio.spec().rate();
        let channel_count = audio.spec().channels().count();
        if rate != state.sample_rate || channel_count != usize::from(state.channels) {
            return Err(AudioTestError::new(
                ErrorCode::SpecMismatch,
                format!("ALAC stream spec changed mid-file: rate {rate}, channels {channel_count}"),
            ));
        }
        let frames = audio.frames();
        if frames == 0 {
            return Err(AudioTestError::new(
                ErrorCode::DecodeFailed,
                "ALAC decoder returned an empty packet",
            ));
        }
        if state.strict_packet_duration {
            if frames as u64 != expected_frames {
                return Err(AudioTestError::new(
                    ErrorCode::SpecMismatch,
                    format!("ALAC packet declared {expected_frames} frames but decoded {frames}"),
                ));
            }
        } else if frames as u64 > expected_frames {
            return Err(AudioTestError::new(
                ErrorCode::SpecMismatch,
                format!(
                    "ALAC packet decoded {frames} frames, more than the {expected_frames}-frame packet slot"
                ),
            ));
        }
        let mut planes = Vec::new();
        match &audio {
            GenericAudioBufferRef::S32(_) => {
                audio.copy_to_vecs_planar::<i32>(&mut planes);
            }
            _ => {
                return Err(AudioTestError::new(
                    ErrorCode::UnsupportedSampleFormat,
                    "ALAC decoder did not produce signed 32-bit samples",
                ));
            }
        }
        if planes.len() != usize::from(state.channels)
            || planes.iter().any(|plane| plane.len() != frames)
        {
            return Err(AudioTestError::new(
                ErrorCode::DecodeFailed,
                "ALAC decoder plane shape mismatch",
            ));
        }
        let shift = 32 - u32::from(state.bits_per_sample);
        if shift > 0 {
            for plane in &mut planes {
                for sample in plane.iter_mut() {
                    *sample >>= shift;
                }
            }
        }
        let frame_start = packet_pts as u64;
        let frame_end = frame_start
            .checked_add(frames as u64)
            .ok_or_else(|| AudioTestError::new(ErrorCode::SpecMismatch, "ALAC frame overflow"))?;
        if frame_end > state.total_frames {
            return Err(AudioTestError::new(
                ErrorCode::SpecMismatch,
                format!(
                    "ALAC decoded frame end {frame_end} exceeds declared {}",
                    state.total_frames
                ),
            ));
        }
        state.position_frames = frame_end;
        let span_end = state.span_start + state.source_frames;
        let output_start = frame_start.max(state.span_start);
        let output_end = frame_end.min(span_end);
        if output_start < output_end {
            let local_start = (output_start - frame_start) as usize;
            let local_end = (output_end - frame_start) as usize;
            let mut cursor = local_start;
            while cursor < local_end {
                let take = (local_end - cursor).min(state.chunk_frames);
                let chunk_channels = planes
                    .iter()
                    .map(|plane| plane[cursor..cursor + take].to_vec())
                    .collect();
                state.pending.push_back(AudioChunk::new(chunk_channels)?);
                cursor += take;
            }
            state.emitted_frames = state
                .emitted_frames
                .checked_add(output_end - output_start)
                .ok_or_else(|| {
                    AudioTestError::new(ErrorCode::SpecMismatch, "ALAC frame overflow")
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

fn finish(state: &mut AlacState) -> Result<Option<AudioChunk>> {
    state.finished = true;
    if state.emitted_frames != state.source_frames {
        return Err(AudioTestError::new(
            ErrorCode::FrameGap,
            format!(
                "ALAC stream emitted {} frames, expected {}",
                state.emitted_frames, state.source_frames
            ),
        ));
    }
    if state.span_mode == FlacSpanMode::FullFile && state.position_frames != state.total_frames {
        return Err(AudioTestError::new(
            ErrorCode::FrameGap,
            format!(
                "ALAC stream decoded {} frames, container declares {}",
                state.position_frames, state.total_frames
            ),
        ));
    }
    Ok(None)
}

fn map_codec_error(context: &str, error: SymphoniaError) -> AudioTestError {
    let code = match &error {
        SymphoniaError::Unsupported(_) => ErrorCode::UnsupportedCodec,
        _ => ErrorCode::DecodeFailed,
    };
    AudioTestError::new(code, format!("{context}: {error}"))
}

fn map_packet_error(context: &str, error: SymphoniaError) -> AudioTestError {
    let code = match &error {
        SymphoniaError::IoError(io) if io.kind() == std::io::ErrorKind::UnexpectedEof => {
            ErrorCode::Truncated
        }
        _ => ErrorCode::DecodeFailed,
    };
    AudioTestError::new(code, format!("{context}: {error}"))
}
