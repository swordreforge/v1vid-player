//! Read-only lossy-codec comparison input (MP3, AAC, Opus).
//!
//! Lossy codecs are decoded only for observational evidence: the decoded
//! sample rate and floating-point output are not claims about the original
//! lossless master, and no checksum/full-file integrity exists. The strict
//! layer still validates container/track shape, decodes through the same
//! low-level codec implementations as playback (without `decode::Reader`'s
//! resampling/mixing/fallback behavior), trims declared packet delay/padding,
//! checks the container-declared frame count, and rejects malformed/truncated
//! streams instead of silently concealing or dropping errors.
//!
//! Lossy `SeekSpan`/quick spans decode sequentially from the beginning to keep
//! codec state exact (discarding the prefix before the span) and stop after
//! the span end; they do not rely on imprecise lossy seek-to-frame.

use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom};

use fdk_aac_rs::decoder::{DecodeFlags, Decoder as FdkDecoder, DecoderError as FdkError};
use rusty_opus::OpusDecoder as RustyOpusDecoder;
use rusty_opus::multistream::{ChannelLayout, OpusMSDecoder};
use symphonia::core::audio::{Channels, Position};
use symphonia::core::codecs::audio::well_known::{CODEC_ID_AAC, CODEC_ID_MP3, CODEC_ID_OPUS};
use symphonia::core::codecs::audio::{AudioCodecParameters, AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::packet::Packet;
use symphonia::core::units::{Duration, Timestamp};

use super::error::{AudioTestError, ErrorCode, Result};
use super::identity::OpenFile;
use super::strict::{
    AudioChunk, AudioProbe, CodecKind, ContainerKind, FlacSpanMode, FrameSpan, SampleFormat,
};

const OPUS_MAX_FRAMES: usize = 5_760;
const AAC_SCRATCH_SAMPLES: usize = 8 * 2_048;
const MAX_LOSSY_PACKET_BYTES: u64 = 16 * 1024 * 1024;
const LOSSY_SAMPLE_RATES: &[u32] = &[
    8_000, 11_025, 12_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 64_000, 88_200, 96_000,
    176_400, 192_000,
];

enum LossyDecoder {
    Symphonia(Box<dyn AudioDecoder>),
    Aac {
        decoder: FdkDecoder,
        pcm: Vec<i16>,
    },
    Opus {
        decoder: OpusDecoderState,
        scratch: Vec<f32>,
        /// Decoded source channel count (1..=8 for supported Opus layouts).
        channels: usize,
    },
}

enum OpusDecoderState {
    Standard(Box<RustyOpusDecoder>),
    Multistream(Box<OpusMSDecoder>),
}

impl OpusDecoderState {
    fn new(layout: &ChannelLayout) -> Result<Self> {
        let channels = layout.nb_channels;
        let identity_mapping = layout
            .mapping
            .iter()
            .enumerate()
            .all(|(index, &mapped)| mapped == index as u8);
        if channels <= 2 && layout.nb_streams == 1 && identity_mapping {
            let decoder = RustyOpusDecoder::new(48_000, channels).map_err(|error| {
                AudioTestError::new(
                    ErrorCode::DecodeFailed,
                    format!("opus decoder init: {error}"),
                )
            })?;
            Ok(Self::Standard(Box::new(decoder)))
        } else {
            let decoder = OpusMSDecoder::with_layout(48_000, layout.clone()).map_err(|error| {
                AudioTestError::new(
                    ErrorCode::DecodeFailed,
                    format!("opus multistream decoder init: {error}"),
                )
            })?;
            Ok(Self::Multistream(Box::new(decoder)))
        }
    }

    fn decode(&mut self, packet: &[u8], frame_size: usize, output: &mut [f32]) -> Result<usize> {
        match self {
            Self::Standard(decoder) => {
                decoder.decode(packet, frame_size, output).map_err(|error| {
                    AudioTestError::new(ErrorCode::DecodeFailed, format!("opus decode: {error}"))
                })
            }
            Self::Multistream(decoder) => {
                decoder.decode(packet, frame_size, output).map_err(|error| {
                    AudioTestError::new(
                        ErrorCode::DecodeFailed,
                        format!("opus multistream decode: {error}"),
                    )
                })
            }
        }
    }
}

#[derive(Clone)]
pub(super) struct OpusHead {
    pub channels: usize,
    pub layout: ChannelLayout,
    pub pre_skip: u32,
}

pub(super) enum CafLossyCodec {
    Mp3,
    Aac { asc: Vec<u8> },
    Opus { head: OpusHead },
}

pub(super) enum CafPacketTable {
    Fixed {
        bytes_per_packet: u64,
        frames_per_packet: u64,
        packets: u64,
    },
    Variable {
        entries: Vec<CafPacketEntry>,
    },
}

pub(super) struct CafPacketEntry {
    pub size: u64,
    pub frames: u64,
}

pub(super) struct CafLossySpec {
    pub codec: CafLossyCodec,
    pub sample_rate: u32,
    pub channels: u16,
    pub data_offset: u64,
    pub data_len: u64,
    pub table: CafPacketTable,
    pub total_raw_frames: u64,
    pub priming: u64,
    pub valid_frames: u64,
    pub blocks: Vec<String>,
}

enum LossySource {
    Format(Box<dyn FormatReader>),
    Caf(CafPacketSource),
}

struct CafPacketSource {
    data_offset: u64,
    data_len: u64,
    table: CafPacketTable,
    next_index: u64,
    byte_offset: u64,
    decoded_cursor: u64,
    total_raw_frames: u64,
    priming: u64,
    valid_frames: u64,
}

impl LossySource {
    fn next_packet(&mut self, open_file: &mut OpenFile) -> Result<Option<Packet>> {
        match self {
            Self::Format(format) => match format.next_packet() {
                Ok(Some(packet)) => Ok(Some(packet)),
                Ok(None) => Ok(None),
                Err(error) => Err(map_packet_error("lossy packet", error)),
            },
            Self::Caf(caf) => caf.next_packet(open_file),
        }
    }
}

impl CafPacketSource {
    fn next_packet(&mut self, open_file: &mut OpenFile) -> Result<Option<Packet>> {
        let (size, raw_frames) = match &self.table {
            CafPacketTable::Fixed {
                bytes_per_packet,
                frames_per_packet,
                packets,
            } => {
                if self.next_index >= *packets {
                    return Ok(None);
                }
                (*bytes_per_packet, *frames_per_packet)
            }
            CafPacketTable::Variable { entries } => {
                let index = usize::try_from(self.next_index).map_err(|_| {
                    AudioTestError::new(ErrorCode::LimitExceeded, "CAF packet index too large")
                })?;
                let Some(entry) = entries.get(index) else {
                    return Ok(None);
                };
                (entry.size, entry.frames)
            }
        };
        let raw_start = self.decoded_cursor;
        let raw_end = raw_start.checked_add(raw_frames).ok_or_else(|| {
            AudioTestError::new(ErrorCode::SpecMismatch, "CAF packet frame overflow")
        })?;
        if raw_end > self.total_raw_frames {
            return Err(AudioTestError::new(
                ErrorCode::SpecMismatch,
                "CAF packet exceeds declared decoded frame count",
            ));
        }
        let valid_end = self.priming.checked_add(self.valid_frames).ok_or_else(|| {
            AudioTestError::new(ErrorCode::SpecMismatch, "CAF frame count overflow")
        })?;
        let trim_start = if raw_start < self.priming {
            (self.priming - raw_start).min(raw_frames)
        } else {
            0
        };
        let trim_end = if raw_end > valid_end {
            (raw_end - valid_end).min(raw_frames)
        } else {
            0
        };
        let trim_sum = trim_start.checked_add(trim_end).ok_or_else(|| {
            AudioTestError::new(ErrorCode::SpecMismatch, "CAF trim length overflow")
        })?;
        if trim_sum > raw_frames {
            return Err(AudioTestError::new(
                ErrorCode::SpecMismatch,
                "CAF packet trim exceeds decoded frame count",
            ));
        }
        if size == 0 || size > MAX_LOSSY_PACKET_BYTES {
            return Err(AudioTestError::new(
                ErrorCode::LimitExceeded,
                format!("CAF lossy packet size {size} is out of range"),
            ));
        }
        let offset = self
            .data_offset
            .checked_add(self.byte_offset)
            .ok_or_else(|| {
                AudioTestError::new(ErrorCode::SpecMismatch, "CAF packet offset overflow")
            })?;
        let next_byte_offset = self.byte_offset.checked_add(size).ok_or_else(|| {
            AudioTestError::new(ErrorCode::SpecMismatch, "CAF packet offset overflow")
        })?;
        if next_byte_offset > self.data_len {
            return Err(AudioTestError::new(
                ErrorCode::Truncated,
                "CAF packet runs past the data chunk",
            ));
        }
        let mut bytes = vec![
            0u8;
            usize::try_from(size).map_err(|_| {
                AudioTestError::new(ErrorCode::LimitExceeded, "CAF packet exceeds memory limit")
            })?
        ];
        open_file.file_mut().seek(SeekFrom::Start(offset))?;
        if let Err(error) = open_file.file_mut().read_exact(&mut bytes) {
            return Err(if error.kind() == std::io::ErrorKind::UnexpectedEof {
                AudioTestError::new(ErrorCode::Truncated, "CAF lossy data truncated")
            } else {
                error.into()
            });
        }
        self.next_index = self.next_index.checked_add(1).ok_or_else(|| {
            AudioTestError::new(ErrorCode::LimitExceeded, "CAF packet index overflow")
        })?;
        self.byte_offset = next_byte_offset;
        self.decoded_cursor = raw_end;
        let mut packet = Packet::new(
            0,
            Timestamp::new(0),
            Duration::new(raw_frames - trim_sum),
            bytes,
        );
        packet.trim_start = Duration::new(trim_start);
        packet.trim_end = Duration::new(trim_end);
        Ok(Some(packet))
    }
}

pub(super) struct LossyState {
    source: LossySource,
    decoder: LossyDecoder,
    track_id: u32,
    sample_rate: u32,
    channels: u16,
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
    strict_packet_frames: bool,
}

struct DecodedPacket {
    sample_rate: u32,
    channels: usize,
    planes: Vec<Vec<f64>>,
}

pub(super) fn open(
    open_file: &mut OpenFile,
    span_ms: Option<(u64, u64)>,
    chunk_frames: usize,
    span_mode: FlacSpanMode,
) -> Result<(AudioProbe, LossyState)> {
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
    let format = symphonia::default::get_probe()
        .probe(
            &hint,
            source,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(map_probe_error)?;
    let track = format.default_track(TrackType::Audio).ok_or_else(|| {
        AudioTestError::new(
            ErrorCode::UnsupportedContainer,
            "lossy input has no audio track",
        )
    })?;
    let track_id = track.id;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .cloned()
        .ok_or_else(|| {
            AudioTestError::new(
                ErrorCode::UnsupportedContainer,
                "lossy track has no audio codec parameters",
            )
        })?;
    let total_frames = track
        .num_frames
        .filter(|&frames| frames > 0)
        .ok_or_else(|| {
            AudioTestError::new(
                ErrorCode::UnsupportedContainer,
                "lossy stream has no finite declared frame count",
            )
        })?;

    let (container, codec_kind, sample_rate, channels, downmixed_from_channels, decoder) =
        match params.codec {
            CODEC_ID_MP3 => {
                let sample_rate = params.sample_rate.ok_or_else(|| {
                    AudioTestError::new(ErrorCode::SpecMismatch, "MP3 sample rate is missing")
                })?;
                let channels = track_channel_count(&params)?;
                let decoder = symphonia::default::get_codecs()
                    .make_audio_decoder(&params, &AudioDecoderOptions::default().gapless(false))
                    .map_err(|error| map_codec_error("mp3 decoder", error))?;
                (
                    ContainerKind::Mp3,
                    CodecKind::Mp3Float,
                    sample_rate,
                    channels,
                    None,
                    LossyDecoder::Symphonia(decoder),
                )
            }
            CODEC_ID_AAC => {
                let sample_rate = params.sample_rate.ok_or_else(|| {
                    AudioTestError::new(ErrorCode::SpecMismatch, "AAC sample rate is missing")
                })?;
                let channels = track_channel_count(&params)?;
                let asc = params.extra_data.as_deref().ok_or_else(|| {
                    AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "AAC track has no AudioSpecificConfig",
                    )
                })?;
                let decoder = FdkDecoder::with_config(asc).map_err(|error| {
                    AudioTestError::new(ErrorCode::DecodeFailed, format!("fdk-aac init: {error:?}"))
                })?;
                (
                    ContainerKind::Aac,
                    CodecKind::AacFloat,
                    sample_rate,
                    channels,
                    None,
                    LossyDecoder::Aac {
                        decoder,
                        pcm: vec![0i16; AAC_SCRATCH_SAMPLES],
                    },
                )
            }
            CODEC_ID_OPUS => {
                let head = parse_opus_head(params.extra_data.as_deref())?;
                let opus_channels = head.channels;
                if let Some(reported) = params.channels.as_ref().map(|channels| channels.count())
                    && reported != opus_channels
                {
                    return Err(AudioTestError::new(
                        ErrorCode::SpecMismatch,
                        "OpusHead channel count disagrees with container track",
                    ));
                }
                if let Some(rate) = params.sample_rate
                    && rate != 48_000
                {
                    return Err(AudioTestError::new(
                        ErrorCode::SpecMismatch,
                        format!("Opus container reports non-48 kHz decoded rate {rate}"),
                    ));
                }
                let decoder = OpusDecoderState::new(&head.layout)?;
                let output_channels = if opus_channels > 2 {
                    2u16
                } else {
                    opus_channels as u16
                };
                let downmixed_from = (opus_channels > 2).then_some(opus_channels as u16);
                (
                    ContainerKind::Opus,
                    CodecKind::OpusFloat,
                    48_000u32,
                    output_channels,
                    downmixed_from,
                    LossyDecoder::Opus {
                        decoder,
                        scratch: vec![0.0f32; OPUS_MAX_FRAMES * opus_channels],
                        channels: opus_channels,
                    },
                )
            }
            other => {
                return Err(AudioTestError::new(
                    ErrorCode::UnsupportedCodec,
                    format!("unsupported lossy codec {other:?}"),
                ));
            }
        };
    if !LOSSY_SAMPLE_RATES.contains(&sample_rate) {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleRate,
            format!("unsupported lossy sample rate {sample_rate}"),
        ));
    }
    if !matches!(channels, 1 | 2) {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            format!("unsupported lossy channel count {channels}"),
        ));
    }
    let span = match span_ms {
        Some((start_ms, end_ms)) => {
            let span = FrameSpan::from_milliseconds(start_ms, end_ms, sample_rate)?;
            span.validate_against(total_frames)?;
            Some(span)
        }
        None => None,
    };
    let span_start = span.map_or(0, |span| span.start_frame);
    let span_end = span.map_or(total_frames, |span| span.end_frame);
    let source_frames = span_end - span_start;
    let probe = AudioProbe {
        container,
        codec: codec_kind,
        sample_format: SampleFormat::Float,
        sample_rate,
        channels,
        downmixed_from_channels,
        bits_per_sample: 32,
        total_frames,
        span,
        source_frames,
        metadata_blocks: vec!["lossy_decode".into()],
        lossy: true,
    };
    let state = LossyState {
        source: LossySource::Format(format),
        decoder,
        track_id,
        sample_rate,
        channels,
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
        strict_packet_frames: false,
    };
    Ok((probe, state))
}

pub(super) fn open_caf(
    spec: CafLossySpec,
    span_ms: Option<(u64, u64)>,
    chunk_frames: usize,
    span_mode: FlacSpanMode,
) -> Result<(AudioProbe, LossyState)> {
    let CafLossySpec {
        codec,
        sample_rate: declared_rate,
        channels: declared_channels,
        data_offset,
        data_len,
        table,
        total_raw_frames,
        priming,
        valid_frames,
        blocks,
    } = spec;
    let (codec_kind, decoder, sample_rate, channels, downmixed_from_channels) = match codec {
        CafLossyCodec::Mp3 => {
            if !matches!(declared_channels, 1 | 2) {
                return Err(AudioTestError::new(
                    ErrorCode::UnsupportedSampleFormat,
                    format!("unsupported CAF MP3 channel count {declared_channels}"),
                ));
            }
            let mut params = AudioCodecParameters::new();
            params
                .for_codec(CODEC_ID_MP3)
                .with_sample_rate(declared_rate)
                .with_channels(lossy_channels(declared_channels)?);
            let decoder = symphonia::default::get_codecs()
                .make_audio_decoder(&params, &AudioDecoderOptions::default().gapless(false))
                .map_err(|error| map_codec_error("mp3 decoder", error))?;
            (
                CodecKind::Mp3Float,
                LossyDecoder::Symphonia(decoder),
                declared_rate,
                declared_channels,
                None,
            )
        }
        CafLossyCodec::Aac { asc } => {
            if !matches!(declared_channels, 1 | 2) {
                return Err(AudioTestError::new(
                    ErrorCode::UnsupportedSampleFormat,
                    format!("unsupported CAF AAC channel count {declared_channels}"),
                ));
            }
            let decoder = FdkDecoder::with_config(&asc).map_err(|error| {
                AudioTestError::new(ErrorCode::DecodeFailed, format!("fdk-aac init: {error:?}"))
            })?;
            (
                CodecKind::AacFloat,
                LossyDecoder::Aac {
                    decoder,
                    pcm: vec![0i16; AAC_SCRATCH_SAMPLES],
                },
                declared_rate,
                declared_channels,
                None,
            )
        }
        CafLossyCodec::Opus { head } => {
            if declared_channels as usize != head.channels {
                return Err(AudioTestError::new(
                    ErrorCode::SpecMismatch,
                    format!(
                        "CAF Opus channel count {declared_channels} disagrees with OpusHead {}",
                        head.channels
                    ),
                ));
            }
            if declared_rate != 48_000 {
                return Err(AudioTestError::new(
                    ErrorCode::UnsupportedSampleRate,
                    format!("CAF Opus sample rate {declared_rate} is not 48000 Hz"),
                ));
            }
            let decoder = OpusDecoderState::new(&head.layout)?;
            let output_channels = if head.channels > 2 {
                2u16
            } else {
                head.channels as u16
            };
            let downmixed_from = (head.channels > 2).then_some(head.channels as u16);
            (
                CodecKind::OpusFloat,
                LossyDecoder::Opus {
                    decoder,
                    scratch: vec![0.0f32; OPUS_MAX_FRAMES * head.channels],
                    channels: head.channels,
                },
                48_000u32,
                output_channels,
                downmixed_from,
            )
        }
    };
    if !LOSSY_SAMPLE_RATES.contains(&sample_rate) {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleRate,
            format!("unsupported lossy sample rate {sample_rate}"),
        ));
    }
    if !matches!(channels, 1 | 2) {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            format!("unsupported lossy channel count {channels}"),
        ));
    }
    let span = match span_ms {
        Some((start_ms, end_ms)) => {
            let span = FrameSpan::from_milliseconds(start_ms, end_ms, sample_rate)?;
            span.validate_against(valid_frames)?;
            Some(span)
        }
        None => None,
    };
    let span_start = span.map_or(0, |span| span.start_frame);
    let span_end = span.map_or(valid_frames, |span| span.end_frame);
    let source_frames = span_end - span_start;
    let probe = AudioProbe {
        container: ContainerKind::Caf,
        codec: codec_kind,
        sample_format: SampleFormat::Float,
        sample_rate,
        channels,
        downmixed_from_channels,
        bits_per_sample: 32,
        total_frames: valid_frames,
        span,
        source_frames,
        metadata_blocks: blocks,
        lossy: true,
    };
    let state = LossyState {
        source: LossySource::Caf(CafPacketSource {
            data_offset,
            data_len,
            table,
            next_index: 0,
            byte_offset: 0,
            decoded_cursor: 0,
            total_raw_frames,
            priming,
            valid_frames,
        }),
        decoder,
        track_id: 0,
        sample_rate,
        channels,
        total_frames: valid_frames,
        span_start,
        source_frames,
        span_mode,
        chunk_frames,
        position_frames: 0,
        emitted_frames: 0,
        pending: VecDeque::new(),
        stop_after_pending: false,
        finished: false,
        strict_packet_frames: true,
    };
    Ok((probe, state))
}

fn lossy_channels(channels: u16) -> Result<Channels> {
    match channels {
        1 => Ok(Channels::Positioned(Position::FRONT_LEFT)),
        2 => Ok(Channels::Positioned(
            Position::FRONT_LEFT | Position::FRONT_RIGHT,
        )),
        _ => Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            format!("unsupported lossy channel count {channels}"),
        )),
    }
}

fn track_channel_count(
    params: &symphonia::core::codecs::audio::AudioCodecParameters,
) -> Result<u16> {
    let channels = params
        .channels
        .as_ref()
        .map(|channels| channels.count())
        .ok_or_else(|| {
            AudioTestError::new(ErrorCode::SpecMismatch, "lossy track has no channel layout")
        })?;
    if !matches!(channels, 1 | 2) {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            format!("unsupported lossy channel count {channels}"),
        ));
    }
    Ok(channels as u16)
}

pub(super) fn parse_opus_head(extra_data: Option<&[u8]>) -> Result<OpusHead> {
    let head = extra_data
        .filter(|data| data.starts_with(b"OpusHead"))
        .ok_or_else(|| {
            AudioTestError::new(
                ErrorCode::InvalidMetadata,
                "Opus stream has no OpusHead identification header",
            )
        })?;
    if head.len() < 19 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "OpusHead is shorter than 19 bytes",
        ));
    }
    let version = head[8];
    if version & 0xF0 != 0 {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedCodec,
            format!("unsupported OpusHead version {version}"),
        ));
    }
    let channels = usize::from(head[9]);
    let mapping_family = head[18];
    if channels == 0
        || (mapping_family == 0 && !matches!(channels, 1 | 2))
        || (mapping_family == 1 && !(1..=8).contains(&channels))
        || !matches!(mapping_family, 0 | 1)
    {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            format!("unsupported Opus mapping family {mapping_family} / {channels} channels"),
        ));
    }
    let layout = ChannelLayout::from_opus_head(head).map_err(|error| {
        AudioTestError::new(
            ErrorCode::InvalidMetadata,
            format!("invalid OpusHead channel layout: {error}"),
        )
    })?;
    if layout.nb_channels != channels {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "OpusHead channel layout count mismatch",
        ));
    }
    let pre_skip = u32::from(u16::from_le_bytes([head[10], head[11]]));
    Ok(OpusHead {
        channels,
        layout,
        pre_skip,
    })
}

pub(super) fn opus_head_for_channels(channels: u16) -> Result<OpusHead> {
    let channels = usize::from(channels);
    let family = if channels <= 2 { 0 } else { 1 };
    let layout = ChannelLayout::surround(channels, family).map_err(|error| {
        AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            format!("unsupported Opus channel layout {channels}: {error}"),
        )
    })?;
    Ok(OpusHead {
        channels,
        layout,
        pre_skip: 0,
    })
}

pub(super) fn next_chunk(
    open_file: &mut OpenFile,
    state: &mut LossyState,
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
        let Some(packet) = state.source.next_packet(open_file)? else {
            return finish(state);
        };
        if packet.track_id != state.track_id {
            continue;
        }
        let Some(decoded) = decode_packet(&mut state.decoder, &packet)? else {
            continue;
        };
        if decoded.sample_rate != state.sample_rate
            || decoded.channels != usize::from(state.channels)
        {
            return Err(AudioTestError::new(
                ErrorCode::SpecMismatch,
                format!(
                    "lossy stream spec changed mid-file: rate {} channels {} (expected {} / {})",
                    decoded.sample_rate, decoded.channels, state.sample_rate, state.channels
                ),
            ));
        }
        let raw_frames = decoded.planes.first().map_or(0, Vec::len);
        if raw_frames == 0 || decoded.planes.iter().any(|plane| plane.len() != raw_frames) {
            return Err(AudioTestError::new(
                ErrorCode::DecodeFailed,
                "lossy decoder returned mismatched or empty channel planes",
            ));
        }
        if state.strict_packet_frames {
            let declared = usize::try_from(packet.block_dur().get()).unwrap_or(usize::MAX);
            if raw_frames != declared {
                return Err(AudioTestError::new(
                    ErrorCode::SpecMismatch,
                    format!(
                        "lossy packet decoded {raw_frames} frames, packet table declares {declared}"
                    ),
                ));
            }
        }
        let trim_start = usize::try_from(packet.trim_start.get()).unwrap_or(usize::MAX);
        let trim_end = usize::try_from(packet.trim_end.get()).unwrap_or(usize::MAX);
        if state.strict_packet_frames
            && trim_start
                .checked_add(trim_end)
                .is_none_or(|trimmed| trimmed > raw_frames)
        {
            return Err(AudioTestError::new(
                ErrorCode::SpecMismatch,
                "lossy packet trim exceeds decoded frames",
            ));
        }
        let start = trim_start.min(raw_frames);
        let end = raw_frames.saturating_sub(trim_end).min(raw_frames);
        if start >= end {
            continue;
        }
        let frames = end - start;
        let packet_start = state.position_frames;
        let packet_end = packet_start
            .checked_add(frames as u64)
            .ok_or_else(|| AudioTestError::new(ErrorCode::SpecMismatch, "lossy frame overflow"))?;
        if packet_end > state.total_frames {
            return Err(AudioTestError::new(
                ErrorCode::SpecMismatch,
                format!(
                    "lossy decoder produced more frames than declared ({} > {})",
                    packet_end, state.total_frames
                ),
            ));
        }
        state.position_frames = packet_end;
        let span_end = state.span_start + state.source_frames;
        let output_start = packet_start.max(state.span_start);
        let output_end = packet_end.min(span_end);
        if output_start < output_end {
            let local_start = (output_start - packet_start) as usize;
            let local_end = (output_end - packet_start) as usize;
            let channels = usize::from(state.channels);
            let mut cursor = local_start;
            while cursor < local_end {
                let take = (local_end - cursor).min(state.chunk_frames);
                let chunk_channels = (0..channels)
                    .map(|channel| {
                        decoded.planes[channel][start + cursor..start + cursor + take].to_vec()
                    })
                    .collect();
                state
                    .pending
                    .push_back(AudioChunk::new_float(chunk_channels)?);
                cursor += take;
            }
            state.emitted_frames = state
                .emitted_frames
                .checked_add(output_end - output_start)
                .ok_or_else(|| {
                    AudioTestError::new(ErrorCode::SpecMismatch, "lossy frame overflow")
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

fn decode_packet(decoder: &mut LossyDecoder, packet: &Packet) -> Result<Option<DecodedPacket>> {
    match decoder {
        LossyDecoder::Symphonia(decoder) => {
            let audio = decoder.decode(packet).map_err(|error| match error {
                SymphoniaError::DecodeError(_) | SymphoniaError::IoError(_) => {
                    AudioTestError::new(ErrorCode::DecodeFailed, format!("mp3 decode: {error}"))
                }
                SymphoniaError::ResetRequired => {
                    AudioTestError::new(ErrorCode::DecodeFailed, "mp3 decoder requested reset")
                }
                other => {
                    AudioTestError::new(ErrorCode::DecodeFailed, format!("mp3 decode: {other}"))
                }
            })?;
            let spec = audio.spec();
            let sample_rate = spec.rate();
            let channels = spec.channels().count();
            let frames = audio.frames();
            if frames == 0 {
                return Ok(None);
            }
            let mut planes = Vec::with_capacity(channels);
            audio.copy_to_vecs_planar::<f64>(&mut planes);
            if planes.len() != channels || planes.iter().any(|plane| plane.len() != frames) {
                return Err(AudioTestError::new(
                    ErrorCode::DecodeFailed,
                    "mp3 decoder returned mismatched channel planes",
                ));
            }
            Ok(Some(DecodedPacket {
                sample_rate,
                channels,
                planes,
            }))
        }
        LossyDecoder::Aac { decoder, pcm } => {
            let consumed = decoder.fill(packet.data.as_ref()).map_err(|error| {
                AudioTestError::new(ErrorCode::DecodeFailed, format!("AAC fill: {error:?}"))
            })?;
            if consumed != packet.data.len() {
                return Err(AudioTestError::new(
                    ErrorCode::DecodeFailed,
                    format!(
                        "AAC packet was not fully consumed ({} of {} bytes)",
                        consumed,
                        packet.data.len()
                    ),
                ));
            }
            let frame = match decoder.decode_frame(pcm, DecodeFlags::empty()) {
                Ok(frame) => frame,
                Err(FdkError::NotEnoughBits) => {
                    return Err(AudioTestError::new(
                        ErrorCode::DecodeFailed,
                        "AAC packet did not contain a complete frame",
                    ));
                }
                Err(error) => {
                    return Err(AudioTestError::new(
                        ErrorCode::DecodeFailed,
                        format!("AAC decode: {error:?}"),
                    ));
                }
            };
            if let Some(error) = frame.error() {
                return Err(AudioTestError::new(
                    ErrorCode::DecodeFailed,
                    format!("AAC concealed decode error: {error:?}"),
                ));
            }
            let info = decoder.stream_info();
            let sample_rate = info.sample_rate().max(0) as u32;
            let channels = info.num_channels().max(0) as usize;
            let samples = frame.samples();
            if channels == 0 || samples.len() % channels != 0 {
                return Err(AudioTestError::new(
                    ErrorCode::DecodeFailed,
                    "AAC decoder returned an invalid sample count",
                ));
            }
            let frames = samples.len() / channels;
            let mut planes = vec![Vec::with_capacity(frames); channels];
            for frame in samples.chunks_exact(channels) {
                for (channel, &sample) in frame.iter().enumerate() {
                    planes[channel].push(f64::from(sample) / 32_768.0);
                }
            }
            Ok(Some(DecodedPacket {
                sample_rate,
                channels,
                planes,
            }))
        }
        LossyDecoder::Opus {
            decoder,
            scratch,
            channels,
        } => {
            let frames = decoder.decode(packet.data.as_ref(), OPUS_MAX_FRAMES, scratch)?;
            if frames == 0 {
                return Ok(None);
            }
            let output_frames = frames;
            if *channels > 2 {
                let interleaved = crate::decode::downmix_vorbis_surround(
                    &scratch[..frames * *channels],
                    *channels,
                );
                let mut left = Vec::with_capacity(output_frames);
                let mut right = Vec::with_capacity(output_frames);
                for [left_sample, right_sample] in interleaved.as_chunks::<2>().0 {
                    left.push(f64::from(*left_sample));
                    right.push(f64::from(*right_sample));
                }
                return Ok(Some(DecodedPacket {
                    sample_rate: 48_000,
                    channels: 2,
                    planes: vec![left, right],
                }));
            }
            let mut planes = vec![Vec::with_capacity(output_frames); *channels];
            for frame in scratch[..frames * *channels].chunks_exact(*channels) {
                for (channel, &sample) in frame.iter().enumerate() {
                    planes[channel].push(f64::from(sample));
                }
            }
            Ok(Some(DecodedPacket {
                sample_rate: 48_000,
                channels: *channels,
                planes,
            }))
        }
    }
}

fn finish(state: &mut LossyState) -> Result<Option<AudioChunk>> {
    state.finished = true;
    if state.emitted_frames != state.source_frames {
        return Err(AudioTestError::new(
            ErrorCode::FrameGap,
            format!(
                "lossy stream emitted {} frames, expected {}",
                state.emitted_frames, state.source_frames
            ),
        ));
    }
    if state.span_mode == FlacSpanMode::FullFile && state.position_frames != state.total_frames {
        return Err(AudioTestError::new(
            ErrorCode::FrameGap,
            format!(
                "lossy stream decoded {} frames, container declares {}",
                state.position_frames, state.total_frames
            ),
        ));
    }
    Ok(None)
}

fn map_probe_error(error: SymphoniaError) -> AudioTestError {
    match error {
        SymphoniaError::IoError(io) if io.kind() == std::io::ErrorKind::UnexpectedEof => {
            AudioTestError::new(
                ErrorCode::UnsupportedContainer,
                format!("unrecognized or truncated audio container: {io}"),
            )
        }
        SymphoniaError::IoError(io) => AudioTestError::new(ErrorCode::Io, io.to_string()),
        other => AudioTestError::new(
            ErrorCode::UnsupportedContainer,
            format!("unrecognized or unsupported audio container: {other}"),
        ),
    }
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
