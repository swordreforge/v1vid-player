//! Strict read-only FLAC / WAV (RIFF, RF64/BW64/Wave64, integer or IEEE float) /
//! AIFF / AIFF-C / lossless WavPack / Monkey's Audio / DSF / DSDIFF / DSD
//! WavPack (raw DSD and DST) / True Audio (TTA) / lossy MP3, AAC and Opus
//! comparison input for the audio-test layer.
//!
//! This deliberately does not use the playback `decode::Reader` pipeline:
//! output stays at the native sample rate, channel layout (1–8 channels for
//! FLAC/ALAC/WAV/AIFF/WavPack PCM, 1–6 for TTA, mono/stereo for APE and DSD
//! WavPack) and native integer, floating-point or 1-bit DSD sample format,
//! and malformed/truncated streams fail instead of being skipped or resampled.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use serde::{Deserialize, Serialize};
use symphonia::core::audio::GenericAudioBufferRef;
use symphonia::core::codecs::audio::well_known::CODEC_ID_FLAC;
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions, VerificationCheck};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::Timestamp;

use super::error::{AudioTestError, ErrorCode, Result};
use super::identity::OpenFile;

pub const DEFAULT_CHUNK_FRAMES: usize = 16_384;
pub const MAX_CHUNK_FRAMES: usize = 65_536;
const MAX_FLAC_METADATA_BYTES: u64 = 32 * 1024 * 1024;
const MAX_FLAC_METADATA_BLOCKS: usize = 4_096;
/// FLAC frame headers can only express sample rates up to 655350 Hz; the
/// Symphonia FLAC reader enforces the same bound.
const MAX_FLAC_SAMPLE_RATE: u32 = 655_350;
/// ID3v2 tags carry only 28-bit synchsafe sizes; reject malformed headers
/// and never let a prefix read past EOF.
const MAX_ID3V2_SIZE: u64 = 0x0fff_ffff;
const MAX_WAV_CHUNKS: usize = 4_096;
const MAX_WAV_FMT_BYTES: u64 = 4096;
const PCM_SUBFORMAT_GUID: [u8; 16] = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];
const FLOAT_SUBFORMAT_GUID: [u8; 16] = [
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];
const W64_RIFF_GUID: [u8; 16] = [
    0x72, 0x69, 0x66, 0x66, 0x2e, 0x91, 0xcf, 0x11, 0xa5, 0xd6, 0x28, 0xdb, 0x04, 0xc1, 0x00, 0x00,
];
const W64_WAVE_GUID: [u8; 16] = [
    0x77, 0x61, 0x76, 0x65, 0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e, 0xdb, 0x8a,
];
const W64_FMT_GUID: [u8; 16] = [
    0x66, 0x6d, 0x74, 0x20, 0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e, 0xdb, 0x8a,
];
const W64_DATA_GUID: [u8; 16] = [
    0x64, 0x61, 0x74, 0x61, 0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e, 0xdb, 0x8a,
];
const MAX_WAV_DS64_BYTES: u64 = 1024 * 1024;

pub(super) const SUPPORTED_SAMPLE_RATES: &[u32] = &[
    22_050, 24_000, 32_000, 44_100, 48_000, 88_200, 96_000, 176_400, 192_000, 352_800, 384_000,
    705_600, 768_000,
];
/// Maximum channel count for per-channel strict analysis. FLAC/ALAC are
/// limited to 8 by their layouts; WAV/AIFF use the same safe bound so a
/// hostile channel count cannot multiply per-channel buffers without limit.
pub(super) const MAX_AUDIO_CHANNELS: u16 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainerKind {
    Flac,
    Wav,
    #[serde(rename = "rf64")]
    Rf64,
    #[serde(rename = "wave64")]
    Wave64,
    #[serde(rename = "aiff")]
    Aiff,
    #[serde(rename = "alac")]
    Alac,
    #[serde(rename = "caf")]
    Caf,
    #[serde(rename = "wavpack")]
    WavPack,
    #[serde(rename = "ape")]
    Ape,
    #[serde(rename = "tta")]
    Tta,
    #[serde(rename = "shn")]
    Shn,
    #[serde(rename = "mp3")]
    Mp3,
    #[serde(rename = "aac")]
    Aac,
    #[serde(rename = "opus")]
    Opus,
    #[serde(rename = "dsf")]
    Dsf,
    #[serde(rename = "dff")]
    Dff,
}

/// Native sample representation of the input stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SampleFormat {
    #[default]
    Integer,
    Float,
    /// Native one-bit DSD bitstream; not an integer PCM sample format.
    Dsd,
}

/// Verification policy for a CUE span (FLAC and WavPack; WAV always seeks).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FlacSpanMode {
    /// Decode the whole FLAC/WavPack stream and verify its full-stream checks
    /// (FLAC STREAMINFO MD5; WavPack per-block CRCs) before returning the
    /// requested span. This is the safe default.
    #[default]
    FullFile,
    /// Seek near the span start and stop after the span end. Frame/block CRCs
    /// and the exact span frame count are checked, but FLAC STREAMINFO MD5
    /// and corruption outside the span are not verified.
    SeekSpan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecKind {
    FlacInteger,
    AlacInteger,
    PcmInteger,
    PcmFloat,
    WavPackInteger,
    WavPackDsd,
    ApeInteger,
    TtaInteger,
    ShnInteger,
    WavPackFloat,
    Mp3Float,
    AacFloat,
    OpusFloat,
    DsdRaw,
    DsdDst,
}

/// DSD payload coding inside DSF/DSDIFF or DSD WavPack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DsdCompression {
    Raw,
    Dst,
    #[serde(rename = "wavpack")]
    WavPack,
}

/// Read-only DSD metadata carried by [`super::EvidenceReport`]. The strict
/// layer validates the native one-bit stream, but no spectral evidence is
/// inferred for DSD: its calibration/decimation policy is an explicit later
/// step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DsdObservation {
    /// 64, 128, 256, 512 or 1024 (multiples of 44.1 kHz bit clock).
    pub dsd_multiple: u32,
    pub channels: u16,
    pub compression: DsdCompression,
    /// False for the current read-only bitstream stage; DSD reports never
    /// contain `band_limit_cliffs`, mirrors, fixed tones or source-rate
    /// candidates.
    pub spectral_analysis: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameSpan {
    pub start_frame: u64,
    pub end_frame: u64,
}

impl FrameSpan {
    pub fn new(start_frame: u64, end_frame: u64) -> Result<Self> {
        if end_frame <= start_frame {
            return Err(AudioTestError::new(
                ErrorCode::CueSpanInvalid,
                format!("invalid frame span [{start_frame}, {end_frame})"),
            ));
        }
        Ok(Self {
            start_frame,
            end_frame,
        })
    }

    pub fn from_milliseconds(start_ms: u64, end_ms: u64, sample_rate: u32) -> Result<Self> {
        if end_ms <= start_ms {
            return Err(AudioTestError::new(
                ErrorCode::CueSpanInvalid,
                format!("invalid millisecond span [{start_ms}, {end_ms})"),
            ));
        }
        let start_frame = crate::decode::ms_to_frames(start_ms, sample_rate);
        let end_frame = crate::decode::ms_to_frames(end_ms, sample_rate);
        Self::new(start_frame, end_frame)
    }

    pub const fn frames(&self) -> u64 {
        self.end_frame - self.start_frame
    }

    pub(super) fn validate_against(&self, total_frames: u64) -> Result<()> {
        if self.end_frame > total_frames {
            return Err(AudioTestError::new(
                ErrorCode::CueSpanInvalid,
                format!(
                    "span end {} exceeds total frames {total_frames}",
                    self.end_frame
                ),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioProbe {
    pub container: ContainerKind,
    pub codec: CodecKind,
    pub sample_format: SampleFormat,
    pub lossy: bool,
    pub sample_rate: u32,
    /// Number of output/analyzed channels.
    pub channels: u16,
    /// Set when the source was downmixed to stereo for analysis (for example
    /// multichannel Opus mapping family 1).
    pub downmixed_from_channels: Option<u16>,
    pub bits_per_sample: u16,
    pub total_frames: u64,
    pub span: Option<FrameSpan>,
    pub source_frames: u64,
    pub metadata_blocks: Vec<String>,
}

impl AudioProbe {
    /// Returns the DSD report metadata when this probe is a native DSD
    /// stream (DSF/DSDIFF raw or DST). `total_frames`/`source_frames` count
    /// one-bit samples per channel at `sample_rate`.
    pub fn dsd_observation(&self) -> Option<DsdObservation> {
        if self.sample_format != SampleFormat::Dsd {
            return None;
        }
        let compression = match self.codec {
            CodecKind::DsdRaw => DsdCompression::Raw,
            CodecKind::DsdDst => DsdCompression::Dst,
            CodecKind::WavPackDsd => DsdCompression::WavPack,
            _ => return None,
        };
        let dsd_multiple = (self.sample_rate / 44_100).max(1);
        Some(DsdObservation {
            dsd_multiple,
            channels: self.channels,
            compression,
            spectral_analysis: false,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
enum AudioChunkSamples {
    Integer(Vec<Vec<i32>>),
    Float(Vec<Vec<f64>>),
    /// Packed one-bit DSD planes, MSB-first in each byte, with only the first
    /// `bits` bits valid. The last byte's trailing bits are zero.
    Dsd {
        channels: Vec<Vec<u8>>,
        bits: usize,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioChunk {
    samples: AudioChunkSamples,
}

impl AudioChunk {
    pub fn new(channels: Vec<Vec<i32>>) -> Result<Self> {
        validate_channel_shape(
            channels.len(),
            channels.first().map_or(0, Vec::len),
            |index| channels[index].len(),
        )?;
        Ok(Self {
            samples: AudioChunkSamples::Integer(channels),
        })
    }

    pub fn new_float(channels: Vec<Vec<f64>>) -> Result<Self> {
        validate_channel_shape(
            channels.len(),
            channels.first().map_or(0, Vec::len),
            |index| channels[index].len(),
        )?;
        if channels.iter().flatten().any(|sample| !sample.is_finite()) {
            return Err(AudioTestError::new(
                ErrorCode::DecodeFailed,
                "floating-point sample is NaN or infinite",
            ));
        }
        Ok(Self {
            samples: AudioChunkSamples::Float(channels),
        })
    }

    pub fn new_dsd(channels: Vec<Vec<u8>>, bits: usize) -> Result<Self> {
        if bits == 0 {
            return Err(AudioTestError::new(
                ErrorCode::SpecMismatch,
                "DSD chunk must contain at least one bit",
            ));
        }
        let bytes = bits.div_ceil(8);
        if channels.is_empty() || channels.iter().any(|channel| channel.len() != bytes) {
            return Err(AudioTestError::new(
                ErrorCode::SpecMismatch,
                "DSD chunk channel length mismatch",
            ));
        }
        if let Some(last) = bits.checked_rem(8).filter(|&remainder| remainder != 0) {
            let mask = 0xFFu8 >> last;
            if channels
                .iter()
                .any(|channel| channel[bytes - 1] & mask != 0)
            {
                return Err(AudioTestError::new(
                    ErrorCode::SpecMismatch,
                    "DSD chunk has non-zero padding bits",
                ));
            }
        }
        Ok(Self {
            samples: AudioChunkSamples::Dsd { channels, bits },
        })
    }

    pub fn frames(&self) -> usize {
        match &self.samples {
            AudioChunkSamples::Integer(channels) => channels.first().map_or(0, Vec::len),
            AudioChunkSamples::Float(channels) => channels.first().map_or(0, Vec::len),
            AudioChunkSamples::Dsd { bits, .. } => *bits,
        }
    }

    pub fn channel_count(&self) -> usize {
        match &self.samples {
            AudioChunkSamples::Integer(channels) => channels.len(),
            AudioChunkSamples::Float(channels) => channels.len(),
            AudioChunkSamples::Dsd { channels, .. } => channels.len(),
        }
    }

    pub fn sample_format(&self) -> SampleFormat {
        match &self.samples {
            AudioChunkSamples::Integer(_) => SampleFormat::Integer,
            AudioChunkSamples::Float(_) => SampleFormat::Float,
            AudioChunkSamples::Dsd { .. } => SampleFormat::Dsd,
        }
    }

    pub fn integer_channels(&self) -> Option<&[Vec<i32>]> {
        match &self.samples {
            AudioChunkSamples::Integer(channels) => Some(channels),
            AudioChunkSamples::Float(_) | AudioChunkSamples::Dsd { .. } => None,
        }
    }

    pub fn float_channels(&self) -> Option<&[Vec<f64>]> {
        match &self.samples {
            AudioChunkSamples::Integer(_) | AudioChunkSamples::Dsd { .. } => None,
            AudioChunkSamples::Float(channels) => Some(channels),
        }
    }

    /// Packed per-channel DSD planes, MSB-first, with only `frames()` bits
    /// valid in each channel.
    pub fn dsd_channels(&self) -> Option<&[Vec<u8>]> {
        match &self.samples {
            AudioChunkSamples::Dsd { channels, .. } => Some(channels),
            AudioChunkSamples::Integer(_) | AudioChunkSamples::Float(_) => None,
        }
    }

    pub fn to_normalized_f64(&self, bits_per_sample: u16) -> Result<Vec<Vec<f64>>> {
        match &self.samples {
            AudioChunkSamples::Integer(channels) => {
                let scale =
                    1.0 / (1u64 << u32::from(bits_per_sample.saturating_sub(1).min(63))) as f64;
                Ok(channels
                    .iter()
                    .map(|channel| {
                        channel
                            .iter()
                            .map(|&sample| f64::from(sample) * scale)
                            .collect()
                    })
                    .collect())
            }
            AudioChunkSamples::Float(channels) => Ok(channels.clone()),
            AudioChunkSamples::Dsd { .. } => Err(AudioTestError::new(
                ErrorCode::UnsupportedSampleFormat,
                "DSD bitstream has no PCM sample normalization",
            )),
        }
    }
}

fn validate_channel_shape(
    channel_count: usize,
    frames: usize,
    channel_len: impl Fn(usize) -> usize,
) -> Result<()> {
    if channel_count == 0 {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            "audio chunk has no channels",
        ));
    }
    if (0..channel_count).any(|index| channel_len(index) != frames) {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            "audio chunk channels have different lengths",
        ));
    }
    Ok(())
}

struct WavState {
    data_offset: u64,
    block_align: u64,
    channels: u16,
    bits_per_sample: u16,
    sample_format: SampleFormat,
    chunk_frames: usize,
    next_frame: u64,
    end_frame: u64,
}

struct FlacState {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    expected_ts: u64,
    decoded_frames: u64,
    emitted_frames: u64,
    total_frames: u64,
    span: Option<FrameSpan>,
    span_mode: FlacSpanMode,
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u16,
    chunk_frames: usize,
    pending: VecDeque<AudioChunk>,
    stop_after_pending: bool,
    finished: bool,
}

enum ReaderState {
    Wav(WavState),
    Caf(Box<super::caf::CafState>),
    Aiff(Box<super::aiff::AiffState>),
    Alac(Box<super::alac::AlacState>),
    Flac(Box<FlacState>),
    WavPack(Box<super::wavpack::WavPackState>),
    Ape(Box<super::ape::ApeState>),
    Tta(Box<super::tta::TtaState>),
    Shn(Box<super::shn::ShnState>),
    Lossy(Box<super::lossy::LossyState>),
    Dsd(Box<super::dsd::DsdState>),
}

pub struct StrictReader {
    probe: AudioProbe,
    open_file: OpenFile,
    state: ReaderState,
}

impl std::fmt::Debug for StrictReader {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StrictReader")
            .field("probe", &self.probe)
            .field("open_file", &self.open_file)
            .finish_non_exhaustive()
    }
}

impl StrictReader {
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_file(OpenFile::open_read_only(path)?, None, DEFAULT_CHUNK_FRAMES)
    }

    pub fn open_with_span_ms(path: &Path, span_ms: Option<(u64, u64)>) -> Result<Self> {
        Self::open_file(
            OpenFile::open_read_only(path)?,
            span_ms,
            DEFAULT_CHUNK_FRAMES,
        )
    }

    pub fn open_file(
        open_file: OpenFile,
        span_ms: Option<(u64, u64)>,
        chunk_frames: usize,
    ) -> Result<Self> {
        Self::open_file_with_flac_span_mode(
            open_file,
            span_ms,
            chunk_frames,
            FlacSpanMode::FullFile,
        )
    }

    /// Opens a native FLAC/WAV/WavPack/APE/TTA file with an explicit span
    /// verification policy. WAV spans always seek directly; `flac_span_mode`
    /// affects FLAC, WavPack, APE and TTA.
    pub fn open_file_with_flac_span_mode(
        mut open_file: OpenFile,
        span_ms: Option<(u64, u64)>,
        chunk_frames: usize,
        flac_span_mode: FlacSpanMode,
    ) -> Result<Self> {
        if chunk_frames == 0 || chunk_frames > MAX_CHUNK_FRAMES {
            return Err(AudioTestError::new(
                ErrorCode::LimitExceeded,
                format!("chunk_frames must be in 1..={MAX_CHUNK_FRAMES}"),
            ));
        }
        let file_len = open_file.snapshot().size;
        let mut header = [0u8; 16];
        open_file.file_mut().seek(SeekFrom::Start(0))?;
        let header_len = read_up_to(open_file.file_mut(), &mut header)?;
        open_file.file_mut().seek(SeekFrom::Start(0))?;
        if header_len >= 4 && header[..4] == *b"fLaC" {
            return Self::open_flac(
                open_file,
                span_ms,
                chunk_frames,
                file_len,
                0,
                flac_span_mode,
            );
        }
        if header_len >= 16 && header[..16] == W64_RIFF_GUID {
            return Self::open_w64(open_file, span_ms, chunk_frames, file_len);
        }
        if header_len >= 12
            && (header[..4] == *b"RIFF" || header[..4] == *b"RF64" || header[..4] == *b"BW64")
            && header[8..12] == *b"WAVE"
        {
            return Self::open_wav(open_file, span_ms, chunk_frames, file_len);
        }
        if header_len >= 4 && header[..4] == *b"caff" {
            let (probe, state) =
                super::caf::open(&mut open_file, span_ms, chunk_frames, flac_span_mode)?;
            return Ok(Self {
                probe,
                open_file,
                state: ReaderState::Caf(Box::new(state)),
            });
        }
        if header_len >= 12
            && header[..4] == *b"FORM"
            && (header[8..12] == *b"AIFF" || header[8..12] == *b"AIFC")
        {
            let (probe, state) = super::aiff::open(&mut open_file, span_ms, chunk_frames)?;
            return Ok(Self {
                probe,
                open_file,
                state: ReaderState::Aiff(Box::new(state)),
            });
        }
        if header_len >= 4 && header[..4] == *b"wvpk" {
            let (probe, state) =
                super::wavpack::open(&mut open_file, span_ms, chunk_frames, flac_span_mode)?;
            return Ok(Self {
                probe,
                open_file,
                state: ReaderState::WavPack(Box::new(state)),
            });
        }
        if header_len >= 4 && header[..4] == *b"MAC " {
            let (probe, state) =
                super::ape::open(&mut open_file, span_ms, chunk_frames, flac_span_mode)?;
            return Ok(Self {
                probe,
                open_file,
                state: ReaderState::Ape(Box::new(state)),
            });
        }
        if header_len >= 4 && header[..4] == *b"TTA1" {
            let (probe, state) =
                super::tta::open(&mut open_file, span_ms, chunk_frames, flac_span_mode)?;
            return Ok(Self {
                probe,
                open_file,
                state: ReaderState::Tta(Box::new(state)),
            });
        }
        if open_file
            .path()
            .extension()
            .and_then(|value| value.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("shn"))
            || (header_len >= 4 && header[..4] == *b"ajkg")
        {
            let (probe, state) =
                super::shn::open(&mut open_file, span_ms, chunk_frames, flac_span_mode)?;
            return Ok(Self {
                probe,
                open_file,
                state: ReaderState::Shn(Box::new(state)),
            });
        }
        if header_len >= 4 && header[..4] == *b"DSD " {
            let (probe, state) =
                super::dsd::open(&mut open_file, span_ms, chunk_frames, flac_span_mode)?;
            return Ok(Self {
                probe,
                open_file,
                state: ReaderState::Dsd(Box::new(state)),
            });
        }
        if header_len >= 16 && header[..4] == *b"FRM8" && header[12..16] == *b"DSD " {
            let (probe, state) =
                super::dsd::open(&mut open_file, span_ms, chunk_frames, flac_span_mode)?;
            return Ok(Self {
                probe,
                open_file,
                state: ReaderState::Dsd(Box::new(state)),
            });
        }
        if header_len >= 8
            && &header[4..8] == b"ftyp"
            && let Some((probe, state)) =
                super::alac::open(&mut open_file, span_ms, chunk_frames, flac_span_mode)?
        {
            return Ok(Self {
                probe,
                open_file,
                state: ReaderState::Alac(Box::new(state)),
            });
        }
        // Some taggers prepend an ID3v2 tag to FLAC. Only treat it as a FLAC
        // prefix when the computed tag end lands on the FLAC stream marker;
        // ID3v2-tagged MP3/other files still fall through to the lossy path.
        if header_len >= 3 && header[..3] == *b"ID3" {
            if let Some(flac_offset) = flac_stream_offset(&mut open_file, file_len)? {
                return Self::open_flac(
                    open_file,
                    span_ms,
                    chunk_frames,
                    file_len,
                    flac_offset,
                    flac_span_mode,
                );
            }
            if super::tta::stream_offset(&mut open_file, file_len)?.is_some() {
                let (probe, state) =
                    super::tta::open(&mut open_file, span_ms, chunk_frames, flac_span_mode)?;
                return Ok(Self {
                    probe,
                    open_file,
                    state: ReaderState::Tta(Box::new(state)),
                });
            }
            if let Ok(Some(_)) = crate::decode::shn::stream_offset(open_file.file_mut(), file_len) {
                let (probe, state) =
                    super::shn::open(&mut open_file, span_ms, chunk_frames, flac_span_mode)?;
                return Ok(Self {
                    probe,
                    open_file,
                    state: ReaderState::Shn(Box::new(state)),
                });
            }
        }
        let (probe, state) =
            super::lossy::open(&mut open_file, span_ms, chunk_frames, flac_span_mode).map_err(
                |error| {
                    if error.code() == ErrorCode::UnsupportedContainer {
                        AudioTestError::new(
                            ErrorCode::UnsupportedContainer,
                            "input is not a supported FLAC/ALAC/WAV/RF64/Wave64/AIFF/WavPack/APE/TTA/SHN/DSF/DFF or MP3/AAC/Opus stream",
                        )
                    } else {
                        error
                    }
                },
            )?;
        Ok(Self {
            probe,
            open_file,
            state: ReaderState::Lossy(Box::new(state)),
        })
    }

    fn open_wav(
        mut open_file: OpenFile,
        span_ms: Option<(u64, u64)>,
        chunk_frames: usize,
        file_len: u64,
    ) -> Result<Self> {
        let parsed = parse_wav(&mut open_file, file_len)?;
        Self::open_wav_parsed(open_file, parsed, span_ms, chunk_frames)
    }

    fn open_w64(
        mut open_file: OpenFile,
        span_ms: Option<(u64, u64)>,
        chunk_frames: usize,
        file_len: u64,
    ) -> Result<Self> {
        let parsed = parse_w64(&mut open_file, file_len)?;
        Self::open_wav_parsed(open_file, parsed, span_ms, chunk_frames)
    }

    fn open_wav_parsed(
        open_file: OpenFile,
        parsed: ParsedWav,
        span_ms: Option<(u64, u64)>,
        chunk_frames: usize,
    ) -> Result<Self> {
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
            container: parsed.container,
            codec: match parsed.sample_format {
                SampleFormat::Integer => CodecKind::PcmInteger,
                SampleFormat::Float => CodecKind::PcmFloat,
                SampleFormat::Dsd => unreachable!("WAV never reports DSD"),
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
        let state = WavState {
            data_offset: parsed.data_offset,
            block_align: parsed.block_align,
            channels: parsed.channels,
            bits_per_sample: parsed.bits_per_sample,
            sample_format: parsed.sample_format,
            chunk_frames,
            next_frame: read_start,
            end_frame: read_end,
        };
        Ok(Self {
            probe,
            open_file,
            state: ReaderState::Wav(state),
        })
    }

    fn open_flac(
        mut open_file: OpenFile,
        span_ms: Option<(u64, u64)>,
        chunk_frames: usize,
        file_len: u64,
        flac_offset: u64,
        flac_span_mode: FlacSpanMode,
    ) -> Result<Self> {
        let block_types = scan_flac_metadata(&mut open_file, file_len, flac_offset)?;
        let decoder_file = open_file.file().try_clone()?;
        let media_file = OffsetMediaSource::new(decoder_file, flac_offset, file_len)?;
        let source = MediaSourceStream::new(Box::new(media_file), Default::default());
        let mut hint = Hint::new();
        hint.with_extension("flac");
        let mut format = symphonia::default::get_probe()
            .probe(
                &hint,
                source,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|error| map_symphonia_error("flac probe", error))?;
        if format.tracks().len() != 1 {
            return Err(AudioTestError::new(
                ErrorCode::UnsupportedContainer,
                format!("expected one FLAC track, got {}", format.tracks().len()),
            ));
        }
        let track = format.default_track(TrackType::Audio).ok_or_else(|| {
            AudioTestError::new(ErrorCode::UnsupportedContainer, "no audio track")
        })?;
        let track_id = track.id;
        let start_ts = track.start_ts.get();
        if start_ts < 0 {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                "negative FLAC start timestamp",
            ));
        }
        let total_frames = track
            .num_frames
            .filter(|&frames| frames > 0)
            .ok_or_else(|| {
                AudioTestError::new(
                    ErrorCode::SpecMismatch,
                    "FLAC total sample count is unknown or zero",
                )
            })?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|params| params.audio())
            .cloned()
            .ok_or_else(|| {
                AudioTestError::new(ErrorCode::UnsupportedCodec, "missing FLAC codec params")
            })?;
        if params.codec != CODEC_ID_FLAC {
            return Err(AudioTestError::new(
                ErrorCode::UnsupportedCodec,
                format!("unexpected FLAC track codec {:?}", params.codec),
            ));
        }
        let sample_rate = params.sample_rate.ok_or_else(|| {
            AudioTestError::new(ErrorCode::SpecMismatch, "FLAC sample rate is missing")
        })?;
        if !SUPPORTED_SAMPLE_RATES.contains(&sample_rate) || sample_rate > MAX_FLAC_SAMPLE_RATE {
            return Err(AudioTestError::new(
                ErrorCode::UnsupportedSampleRate,
                format!("unsupported FLAC sample rate {sample_rate}"),
            ));
        }
        let channels = params
            .channels
            .as_ref()
            .map(|channels| channels.count())
            .ok_or_else(|| {
                AudioTestError::new(ErrorCode::SpecMismatch, "FLAC channel layout is missing")
            })?;
        if channels == 0 || channels > usize::from(MAX_AUDIO_CHANNELS) {
            return Err(AudioTestError::new(
                ErrorCode::UnsupportedSampleFormat,
                format!("unsupported FLAC channel count {channels}"),
            ));
        }
        let bits_per_sample = params.bits_per_sample.ok_or_else(|| {
            AudioTestError::new(ErrorCode::SpecMismatch, "FLAC bits per sample is missing")
        })?;
        if !matches!(bits_per_sample, 16 | 24 | 32) {
            return Err(AudioTestError::new(
                ErrorCode::UnsupportedSampleFormat,
                format!("unsupported FLAC bits per sample {bits_per_sample}"),
            ));
        }
        let has_md5 = matches!(
            params.verification_check,
            Some(VerificationCheck::Md5(md5)) if md5 != [0u8; 16]
        );
        if !has_md5 {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                "FLAC stream has no usable STREAMINFO MD5",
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
        if flac_span_mode == FlacSpanMode::SeekSpan && span.is_none() {
            return Err(AudioTestError::new(
                ErrorCode::SpecMismatch,
                "FLAC SeekSpan mode requires a finite span",
            ));
        }
        let source_frames = span.map_or(total_frames, |span| span.frames());
        let mut expected_ts = start_ts as u64;
        if flac_span_mode == FlacSpanMode::SeekSpan {
            let span = span.expect("checked above");
            if span.start_frame > expected_ts {
                let requested = i64::try_from(span.start_frame).map_err(|_| {
                    AudioTestError::new(ErrorCode::CueSpanInvalid, "FLAC span timestamp overflow")
                })?;
                let seeked = format
                    .seek(
                        SeekMode::Accurate,
                        SeekTo::Timestamp {
                            ts: Timestamp::new(requested),
                            track_id,
                        },
                    )
                    .map_err(|error| map_symphonia_error("flac seek", error))?;
                let actual = seeked.actual_ts.get();
                if actual < 0 || actual as u64 > span.start_frame {
                    return Err(AudioTestError::new(
                        ErrorCode::DecodeFailed,
                        format!(
                            "FLAC seek returned invalid timestamp {actual} for span start {}",
                            span.start_frame
                        ),
                    ));
                }
                expected_ts = actual as u64;
            }
        }
        let options = AudioDecoderOptions::default()
            .gapless(false)
            .verify(flac_span_mode == FlacSpanMode::FullFile);
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(&params, &options)
            .map_err(|error| map_symphonia_error("flac decoder", error))?;
        let mut metadata_blocks: Vec<String> = block_types
            .into_iter()
            .map(|kind| flac_block_name(kind).to_string())
            .collect();
        if flac_offset > 0 {
            metadata_blocks.insert(0, "id3v2".into());
        }
        let probe = AudioProbe {
            container: ContainerKind::Flac,
            codec: CodecKind::FlacInteger,
            sample_format: SampleFormat::Integer,
            lossy: false,
            sample_rate,
            channels: channels as u16,
            downmixed_from_channels: None,
            bits_per_sample: bits_per_sample as u16,
            total_frames,
            span,
            source_frames,
            metadata_blocks,
        };
        let state = FlacState {
            format,
            decoder,
            track_id,
            expected_ts,
            decoded_frames: 0,
            emitted_frames: 0,
            total_frames,
            span,
            span_mode: flac_span_mode,
            sample_rate,
            channels: channels as u16,
            bits_per_sample: bits_per_sample as u16,
            chunk_frames,
            pending: VecDeque::new(),
            stop_after_pending: false,
            finished: false,
        };
        Ok(Self {
            probe,
            open_file,
            state: ReaderState::Flac(Box::new(state)),
        })
    }

    pub fn probe(&self) -> &AudioProbe {
        &self.probe
    }

    pub fn file(&self) -> &OpenFile {
        &self.open_file
    }

    pub fn file_mut(&mut self) -> &mut OpenFile {
        &mut self.open_file
    }

    pub fn next_chunk(&mut self) -> Result<Option<AudioChunk>> {
        match &mut self.state {
            ReaderState::Wav(state) => next_wav_chunk(&mut self.open_file, state),
            ReaderState::Caf(state) => super::caf::next_chunk(&mut self.open_file, state),
            ReaderState::Aiff(state) => super::aiff::next_chunk(&mut self.open_file, state),
            ReaderState::Alac(state) => super::alac::next_chunk(&mut self.open_file, state),
            ReaderState::Flac(state) => next_flac_chunk(state),
            ReaderState::WavPack(state) => super::wavpack::next_chunk(&mut self.open_file, state),
            ReaderState::Ape(state) => super::ape::next_chunk(&mut self.open_file, state),
            ReaderState::Tta(state) => super::tta::next_chunk(&mut self.open_file, state),
            ReaderState::Shn(state) => super::shn::next_chunk(&mut self.open_file, state),
            ReaderState::Lossy(state) => super::lossy::next_chunk(&mut self.open_file, state),
            ReaderState::Dsd(state) => super::dsd::next_chunk(&mut self.open_file, state),
        }
    }
}

fn next_wav_chunk(open_file: &mut OpenFile, state: &mut WavState) -> Result<Option<AudioChunk>> {
    if state.next_frame >= state.end_frame {
        return Ok(None);
    }
    let remaining = state.end_frame - state.next_frame;
    let frames = usize::try_from(remaining.min(state.chunk_frames as u64))
        .map_err(|_| AudioTestError::new(ErrorCode::LimitExceeded, "WAV chunk too large"))?;
    let byte_len = u64::try_from(frames)
        .ok()
        .and_then(|frames| frames.checked_mul(state.block_align))
        .ok_or_else(|| AudioTestError::new(ErrorCode::LimitExceeded, "WAV byte length overflow"))?;
    let offset = state
        .data_offset
        .checked_add(
            state
                .next_frame
                .checked_mul(state.block_align)
                .ok_or_else(|| {
                    AudioTestError::new(ErrorCode::SpecMismatch, "WAV frame offset overflow")
                })?,
        )
        .ok_or_else(|| AudioTestError::new(ErrorCode::SpecMismatch, "WAV data offset overflow"))?;
    open_file.file_mut().seek(SeekFrom::Start(offset))?;
    let mut bytes = vec![
        0u8;
        usize::try_from(byte_len).map_err(|_| {
            AudioTestError::new(
                ErrorCode::LimitExceeded,
                "WAV chunk exceeds addressable memory",
            )
        })?
    ];
    if let Err(error) = open_file.file_mut().read_exact(&mut bytes) {
        return Err(if error.kind() == std::io::ErrorKind::UnexpectedEof {
            AudioTestError::new(ErrorCode::Truncated, "WAV data truncated while reading")
        } else {
            error.into()
        });
    }
    let channels = usize::from(state.channels);
    let chunk = match state.sample_format {
        SampleFormat::Integer => {
            let mut planes = vec![Vec::with_capacity(frames); channels];
            match state.bits_per_sample {
                16 => {
                    for frame in bytes.chunks_exact(2 * channels) {
                        for (channel, plane) in planes.iter_mut().enumerate() {
                            let offset = channel * 2;
                            plane.push(i32::from(i16::from_le_bytes([
                                frame[offset],
                                frame[offset + 1],
                            ])));
                        }
                    }
                }
                24 => {
                    for frame in bytes.chunks_exact(3 * channels) {
                        for (channel, plane) in planes.iter_mut().enumerate() {
                            let offset = channel * 3;
                            let raw = u32::from(frame[offset])
                                | (u32::from(frame[offset + 1]) << 8)
                                | (u32::from(frame[offset + 2]) << 16);
                            let value = if raw & 0x80_0000 != 0 {
                                (raw | 0xff00_0000) as i32
                            } else {
                                raw as i32
                            };
                            plane.push(value);
                        }
                    }
                }
                32 => {
                    for frame in bytes.chunks_exact(4 * channels) {
                        for (channel, plane) in planes.iter_mut().enumerate() {
                            let offset = channel * 4;
                            plane.push(i32::from_le_bytes(
                                frame[offset..offset + 4].try_into().unwrap(),
                            ));
                        }
                    }
                }
                _ => unreachable!("validated in WAV parser"),
            }
            AudioChunk::new(planes)?
        }
        SampleFormat::Dsd => Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            "WAV stream unexpectedly reported DSD",
        ))?,
        SampleFormat::Float => {
            let mut planes = vec![Vec::with_capacity(frames); channels];
            match state.bits_per_sample {
                32 => {
                    for frame in bytes.chunks_exact(4 * channels) {
                        for (channel, plane) in planes.iter_mut().enumerate() {
                            let offset = channel * 4;
                            let value =
                                f32::from_le_bytes(frame[offset..offset + 4].try_into().unwrap());
                            plane.push(f64::from(value));
                        }
                    }
                }
                64 => {
                    for frame in bytes.chunks_exact(8 * channels) {
                        for (channel, plane) in planes.iter_mut().enumerate() {
                            let offset = channel * 8;
                            let value =
                                f64::from_le_bytes(frame[offset..offset + 8].try_into().unwrap());
                            plane.push(value);
                        }
                    }
                }
                _ => unreachable!("validated in WAV parser"),
            }
            AudioChunk::new_float(planes)?
        }
    };
    state.next_frame += frames as u64;
    Ok(Some(chunk))
}

fn next_flac_chunk(state: &mut FlacState) -> Result<Option<AudioChunk>> {
    if let Some(chunk) = state.pending.pop_front() {
        return Ok(Some(chunk));
    }
    if state.finished {
        return Ok(None);
    }
    if state.stop_after_pending {
        return finish_flac(state);
    }
    loop {
        let packet = match state.format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => return finish_flac(state),
            Err(error) => return Err(map_symphonia_error("flac packet", error)),
        };
        if packet.track_id != state.track_id {
            continue;
        }
        let packet_ts = packet.pts.get();
        if packet_ts < 0 || packet_ts as u64 != state.expected_ts {
            return Err(AudioTestError::new(
                ErrorCode::FrameGap,
                format!(
                    "FLAC timestamp gap/overlap: expected {}, got {}",
                    state.expected_ts, packet_ts
                ),
            ));
        }
        let audio = state
            .decoder
            .decode(&packet)
            .map_err(|error| map_symphonia_error("flac decode", error))?;
        let rate = audio.spec().rate();
        let channel_count = audio.spec().channels().count();
        if rate != state.sample_rate || channel_count != usize::from(state.channels) {
            return Err(AudioTestError::new(
                ErrorCode::SpecMismatch,
                format!("FLAC stream spec changed mid-file: rate {rate}, channels {channel_count}"),
            ));
        }
        let frames = audio.frames();
        if frames == 0 {
            return Err(AudioTestError::new(
                ErrorCode::DecodeFailed,
                "FLAC decoder returned an empty packet",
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
                    "FLAC decoder did not produce signed 32-bit samples",
                ));
            }
        }
        let shift = 32 - u32::from(state.bits_per_sample);
        if shift > 0 {
            for plane in &mut planes {
                if plane.len() != frames {
                    return Err(AudioTestError::new(
                        ErrorCode::DecodeFailed,
                        "FLAC decoder plane length mismatch",
                    ));
                }
                for sample in plane.iter_mut() {
                    *sample >>= shift;
                }
            }
        }
        let frame_start = packet_ts as u64;
        let frame_end = frame_start
            .checked_add(frames as u64)
            .ok_or_else(|| AudioTestError::new(ErrorCode::SpecMismatch, "FLAC frame overflow"))?;
        state.expected_ts = frame_end;
        state.decoded_frames = state
            .decoded_frames
            .checked_add(frames as u64)
            .ok_or_else(|| AudioTestError::new(ErrorCode::SpecMismatch, "FLAC total overflow"))?;
        if state.decoded_frames > state.total_frames {
            return Err(AudioTestError::new(
                ErrorCode::SpecMismatch,
                format!(
                    "decoded more FLAC frames ({}) than declared ({})",
                    state.decoded_frames, state.total_frames
                ),
            ));
        }
        let output_span = state.span.unwrap_or(FrameSpan {
            start_frame: 0,
            end_frame: state.total_frames,
        });
        let segment_start = frame_start.max(output_span.start_frame);
        let segment_end = frame_end.min(output_span.end_frame);
        if segment_start < segment_end {
            let local_start = (segment_start - frame_start) as usize;
            let local_end = (segment_end - frame_start) as usize;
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
                .checked_add(segment_end - segment_start)
                .ok_or_else(|| {
                    AudioTestError::new(ErrorCode::SpecMismatch, "FLAC frame overflow")
                })?;
            if state.span_mode == FlacSpanMode::SeekSpan
                && state.emitted_frames >= output_span.frames()
            {
                state.stop_after_pending = true;
            }
            if let Some(chunk) = state.pending.pop_front() {
                return Ok(Some(chunk));
            }
            if state.stop_after_pending {
                return finish_flac(state);
            }
        }
    }
}

fn finish_flac(state: &mut FlacState) -> Result<Option<AudioChunk>> {
    state.finished = true;
    let output_span = state.span.unwrap_or(FrameSpan {
        start_frame: 0,
        end_frame: state.total_frames,
    });
    if state.emitted_frames != output_span.frames() {
        return Err(AudioTestError::new(
            ErrorCode::FrameGap,
            format!(
                "FLAC emitted {} frames, expected {}",
                state.emitted_frames,
                output_span.frames()
            ),
        ));
    }
    if state.span_mode == FlacSpanMode::FullFile {
        if state.decoded_frames != state.total_frames {
            return Err(AudioTestError::new(
                ErrorCode::FrameGap,
                format!(
                    "FLAC decoded {} frames, declared {}",
                    state.decoded_frames, state.total_frames
                ),
            ));
        }
        let finalized = state.decoder.finalize();
        if finalized.verify_ok != Some(true) {
            return Err(AudioTestError::new(
                ErrorCode::BadChecksum,
                "FLAC STREAMINFO MD5 verification failed",
            ));
        }
    }
    Ok(None)
}

fn read_up_to(file: &mut File, buffer: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0usize;
    while filled < buffer.len() {
        let read = file.read(&mut buffer[filled..])?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    Ok(filled)
}

fn flac_stream_offset(open_file: &mut OpenFile, file_len: u64) -> Result<Option<u64>> {
    open_file.file_mut().seek(SeekFrom::Start(0))?;
    let mut header = [0u8; 10];
    let header_len = read_up_to(open_file.file_mut(), &mut header)?;
    if header_len < 10 || header[..3] != *b"ID3" {
        return Ok(None);
    }
    let major = header[3];
    let flags = header[5];
    if !matches!(major, 2..=4) || header[6..10].iter().any(|byte| byte & 0x80 != 0) {
        return Ok(None);
    }
    let size = u64::from(
        (u32::from(header[6]) << 21)
            | (u32::from(header[7]) << 14)
            | (u32::from(header[8]) << 7)
            | u32::from(header[9]),
    );
    if size > MAX_ID3V2_SIZE {
        return Ok(None);
    }
    let footer = if major == 4 && flags & 0x10 != 0 {
        10u64
    } else {
        0
    };
    let Some(offset) = 10u64
        .checked_add(size)
        .and_then(|value| value.checked_add(footer))
    else {
        return Ok(None);
    };
    if offset.checked_add(4).is_none_or(|end| end > file_len) {
        return Ok(None);
    }
    open_file.file_mut().seek(SeekFrom::Start(offset))?;
    let mut magic = [0u8; 4];
    open_file
        .file_mut()
        .read_exact(&mut magic)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::UnexpectedEof {
                AudioTestError::new(ErrorCode::Truncated, "truncated FLAC stream marker")
            } else {
                error.into()
            }
        })?;
    if magic != *b"fLaC" {
        return Ok(None);
    }
    Ok(Some(offset))
}

struct OffsetMediaSource {
    file: File,
    offset: u64,
    len: u64,
}

impl OffsetMediaSource {
    fn new(mut file: File, offset: u64, file_len: u64) -> Result<Self> {
        let Some(len) = file_len.checked_sub(offset) else {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                "FLAC prefix offset exceeds file length",
            ));
        };
        file.seek(SeekFrom::Start(offset))?;
        Ok(Self { file, offset, len })
    }
}

impl Read for OffsetMediaSource {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.file.read(buffer)
    }
}

impl Seek for OffsetMediaSource {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let current = self.file.stream_position()?.saturating_sub(self.offset) as i128;
        let target = match position {
            SeekFrom::Start(value) => i128::from(value),
            SeekFrom::Current(delta) => current + i128::from(delta),
            SeekFrom::End(delta) => i128::from(self.len) + i128::from(delta),
        };
        if target < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before start of FLAC stream",
            ));
        }
        let target = u64::try_from(target)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "seek overflow"))?;
        let absolute = self
            .offset
            .checked_add(target)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek overflow"))?;
        let actual = self.file.seek(SeekFrom::Start(absolute))?;
        Ok(actual.saturating_sub(self.offset))
    }
}

impl MediaSource for OffsetMediaSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.len)
    }
}

fn scan_flac_metadata(
    open_file: &mut OpenFile,
    file_len: u64,
    flac_offset: u64,
) -> Result<Vec<u8>> {
    open_file.file_mut().seek(SeekFrom::Start(flac_offset))?;
    let mut magic = [0u8; 4];
    open_file
        .file_mut()
        .read_exact(&mut magic)
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::UnexpectedEof {
                AudioTestError::new(ErrorCode::Truncated, "truncated FLAC magic")
            } else {
                error.into()
            }
        })?;
    if magic != *b"fLaC" {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedContainer,
            "missing FLAC stream marker",
        ));
    }
    let flac_start = flac_offset
        .checked_add(4)
        .ok_or_else(|| AudioTestError::new(ErrorCode::InvalidMetadata, "FLAC offset overflow"))?;
    let flac_end_limit = flac_offset
        .checked_add(MAX_FLAC_METADATA_BYTES)
        .and_then(|value| value.checked_add(4))
        .ok_or_else(|| {
            AudioTestError::new(ErrorCode::LimitExceeded, "FLAC metadata size overflow")
        })?;
    let mut position = flac_start;
    let mut blocks = Vec::new();
    let mut last = false;
    while !last {
        if blocks.len() >= MAX_FLAC_METADATA_BLOCKS {
            return Err(AudioTestError::new(
                ErrorCode::LimitExceeded,
                "too many FLAC metadata blocks",
            ));
        }
        if position.checked_add(4).is_none_or(|end| end > file_len) {
            return Err(AudioTestError::new(
                ErrorCode::Truncated,
                "truncated FLAC metadata header",
            ));
        }
        open_file.file_mut().seek(SeekFrom::Start(position))?;
        let mut header = [0u8; 4];
        open_file.file_mut().read_exact(&mut header)?;
        last = header[0] & 0x80 != 0;
        let kind = header[0] & 0x7f;
        let length = u64::from(header[1]) << 16 | u64::from(header[2]) << 8 | u64::from(header[3]);
        if kind == 127 {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                "invalid FLAC metadata block type 127",
            ));
        }
        if blocks.is_empty() && kind != 0 {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                "FLAC STREAMINFO must be the first metadata block",
            ));
        }
        if !blocks.is_empty() && kind == 0 {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                "FLAC has multiple STREAMINFO blocks",
            ));
        }
        if kind == 0 && length != 34 {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                format!("FLAC STREAMINFO has invalid length {length}"),
            ));
        }
        let block_data_start = position.checked_add(4).ok_or_else(|| {
            AudioTestError::new(ErrorCode::InvalidMetadata, "FLAC offset overflow")
        })?;
        position = block_data_start.checked_add(length).ok_or_else(|| {
            AudioTestError::new(ErrorCode::InvalidMetadata, "FLAC metadata size overflow")
        })?;
        if position > file_len {
            return Err(AudioTestError::new(
                ErrorCode::Truncated,
                "FLAC metadata block runs past EOF",
            ));
        }
        if position > flac_end_limit {
            return Err(AudioTestError::new(
                ErrorCode::LimitExceeded,
                "FLAC metadata exceeds prototype size bound",
            ));
        }
        if kind == 0 {
            let mut streaminfo = [0u8; 34];
            open_file
                .file_mut()
                .seek(SeekFrom::Start(block_data_start))?;
            open_file.file_mut().read_exact(&mut streaminfo)?;
            validate_flac_streaminfo(&streaminfo)?;
        }
        blocks.push(kind);
    }
    Ok(blocks)
}

fn validate_flac_streaminfo(payload: &[u8]) -> Result<()> {
    if payload.len() != 34 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "FLAC STREAMINFO payload is not 34 bytes",
        ));
    }
    let word = u32::from_be_bytes(payload[10..14].try_into().unwrap());
    let sample_rate = word >> 12;
    if !SUPPORTED_SAMPLE_RATES.contains(&sample_rate) || sample_rate > MAX_FLAC_SAMPLE_RATE {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleRate,
            format!("unsupported FLAC sample rate {sample_rate}"),
        ));
    }
    let channels = ((word >> 9) & 0x7) + 1;
    if channels == 0 || channels > u32::from(MAX_AUDIO_CHANNELS) {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            format!("unsupported FLAC channel count {channels}"),
        ));
    }
    let bits_per_sample = ((word >> 4) & 0x1f) + 1;
    if !matches!(bits_per_sample, 16 | 24 | 32) {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            format!("unsupported FLAC bits per sample {bits_per_sample}"),
        ));
    }
    let total_frames = (u64::from(word & 0xf) << 32)
        | u64::from(u32::from_be_bytes(payload[14..18].try_into().unwrap()));
    if total_frames == 0 {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            "FLAC STREAMINFO has no declared total sample count",
        ));
    }
    if payload[18..34].iter().all(|&byte| byte == 0) {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "FLAC STREAMINFO has no usable MD5",
        ));
    }
    Ok(())
}

fn flac_block_name(kind: u8) -> &'static str {
    match kind {
        0 => "streaminfo",
        1 => "padding",
        2 => "application",
        3 => "seektable",
        4 => "vorbis_comment",
        5 => "cuesheet",
        6 => "picture",
        _ => "reserved",
    }
}

struct ParsedWav {
    container: ContainerKind,
    sample_format: SampleFormat,
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u16,
    block_align: u64,
    data_offset: u64,
    total_frames: u64,
    chunks: Vec<String>,
}

fn read_exact_at(
    open_file: &mut OpenFile,
    offset: u64,
    buffer: &mut [u8],
    what: &str,
) -> Result<()> {
    open_file.file_mut().seek(SeekFrom::Start(offset))?;
    open_file.file_mut().read_exact(buffer).map_err(|error| {
        if error.kind() == std::io::ErrorKind::UnexpectedEof {
            AudioTestError::new(ErrorCode::Truncated, format!("{what} is truncated"))
        } else {
            error.into()
        }
    })
}

fn parse_w64(open_file: &mut OpenFile, file_len: u64) -> Result<ParsedWav> {
    if file_len < 40 {
        return Err(AudioTestError::new(
            ErrorCode::Truncated,
            "Wave64 header is shorter than 40 bytes",
        ));
    }
    let mut header = [0u8; 40];
    read_exact_at(open_file, 0, &mut header, "Wave64 header")?;
    if header[..16] != W64_RIFF_GUID || header[24..40] != W64_WAVE_GUID {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedContainer,
            "not a Wave64 RIFF/WAVE container",
        ));
    }
    let declared_size = u64::from_le_bytes(header[16..24].try_into().unwrap());
    let riff_end = if declared_size == 0 {
        file_len
    } else {
        declared_size
    };
    if riff_end < 40 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "Wave64 file size is shorter than its header",
        ));
    }
    if riff_end > file_len {
        return Err(AudioTestError::new(
            ErrorCode::Truncated,
            format!("Wave64 header declares {riff_end} bytes but file has {file_len}"),
        ));
    }
    if riff_end < file_len {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            format!(
                "Wave64 has {} unexpected trailing bytes",
                file_len - riff_end
            ),
        ));
    }
    let mut chunks = Vec::new();
    let mut fmt = None;
    let mut data = None;
    let mut position = 40u64;
    while position < riff_end {
        if chunks.len() >= MAX_WAV_CHUNKS {
            return Err(AudioTestError::new(
                ErrorCode::LimitExceeded,
                "too many Wave64 chunks",
            ));
        }
        if position.checked_add(24).is_none_or(|end| end > riff_end) {
            return Err(AudioTestError::new(
                ErrorCode::Truncated,
                "truncated Wave64 chunk header",
            ));
        }
        let mut chunk_header = [0u8; 24];
        read_exact_at(
            open_file,
            position,
            &mut chunk_header,
            "Wave64 chunk header",
        )?;
        let guid: [u8; 16] = chunk_header[..16].try_into().unwrap();
        let chunk_size = u64::from_le_bytes(chunk_header[16..24].try_into().unwrap());
        if chunk_size < 24 {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                format!("invalid Wave64 chunk size {chunk_size}"),
            ));
        }
        let payload_len = chunk_size - 24;
        let data_start = position + 24;
        let chunk_end = position.checked_add(chunk_size).ok_or_else(|| {
            AudioTestError::new(ErrorCode::LimitExceeded, "Wave64 chunk size overflow")
        })?;
        let data_end = data_start.checked_add(payload_len).ok_or_else(|| {
            AudioTestError::new(ErrorCode::LimitExceeded, "Wave64 chunk size overflow")
        })?;
        if data_end > riff_end {
            return Err(AudioTestError::new(
                ErrorCode::Truncated,
                "Wave64 chunk runs past container end",
            ));
        }
        if guid == W64_FMT_GUID {
            if fmt.is_some() {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "duplicate Wave64 fmt chunk",
                ));
            }
            if payload_len < 16 {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    format!("invalid Wave64 fmt chunk length {payload_len}"),
                ));
            }
            if payload_len > MAX_WAV_FMT_BYTES {
                return Err(AudioTestError::new(
                    ErrorCode::LimitExceeded,
                    "Wave64 fmt chunk exceeds the strict limit",
                ));
            }
            let mut bytes = vec![0u8; payload_len as usize];
            read_exact_at(open_file, data_start, &mut bytes, "Wave64 fmt chunk")?;
            fmt = Some(parse_wav_fmt(&bytes)?);
            chunks.push("fmt".into());
        } else if guid == W64_DATA_GUID {
            if data.is_some() {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "multiple Wave64 data chunks are not supported",
                ));
            }
            data = Some((data_start, payload_len));
            chunks.push("data".into());
        } else {
            let name = if guid[..4].iter().all(u8::is_ascii_graphic) {
                let name = String::from_utf8_lossy(&guid[..4]).trim().to_string();
                if name.is_empty() {
                    "unknown".into()
                } else {
                    name
                }
            } else {
                "unknown".into()
            };
            chunks.push(name);
        }
        let aligned = chunk_end
            .checked_add(7)
            .map(|value| value & !7)
            .ok_or_else(|| {
                AudioTestError::new(ErrorCode::LimitExceeded, "Wave64 padding overflow")
            })?;
        position = if aligned <= riff_end {
            aligned
        } else {
            chunk_end
        };
    }
    let fmt = fmt.ok_or_else(|| {
        AudioTestError::new(ErrorCode::InvalidMetadata, "Wave64 has no fmt chunk")
    })?;
    let (data_offset, data_size) = data.ok_or_else(|| {
        AudioTestError::new(ErrorCode::InvalidMetadata, "Wave64 has no data chunk")
    })?;
    if data_size == 0 || data_size % fmt.block_align != 0 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            format!(
                "Wave64 data size {data_size} is empty or not aligned to block align {}",
                fmt.block_align
            ),
        ));
    }
    let total_frames = data_size / fmt.block_align;
    Ok(ParsedWav {
        container: ContainerKind::Wave64,
        sample_format: fmt.sample_format,
        sample_rate: fmt.sample_rate,
        channels: fmt.channels,
        bits_per_sample: fmt.bits_per_sample,
        block_align: fmt.block_align,
        data_offset,
        total_frames,
        chunks,
    })
}

fn parse_wav(open_file: &mut OpenFile, file_len: u64) -> Result<ParsedWav> {
    let mut header = [0u8; 12];
    open_file.file_mut().seek(SeekFrom::Start(0))?;
    open_file.file_mut().read_exact(&mut header)?;
    let is_rf64 = &header[..4] == b"RF64" || &header[..4] == b"BW64";
    if !(is_rf64 || &header[..4] == b"RIFF") || &header[8..12] != b"WAVE" {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedContainer,
            "missing RIFF/RF64/WAVE header",
        ));
    }
    let header_size = u64::from(u32::from_le_bytes(header[4..8].try_into().unwrap()));
    let mut chunks = Vec::new();
    let (riff_end, ds64) = if is_rf64 {
        if header_size != u64::from(u32::MAX) {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                "RF64/BW64 header size must be 0xFFFFFFFF (ds64 carries the real size)",
            ));
        }
        if file_len < 12 + 8 + 28 {
            return Err(AudioTestError::new(
                ErrorCode::Truncated,
                "truncated RF64 ds64 chunk",
            ));
        }
        open_file.file_mut().seek(SeekFrom::Start(12))?;
        let mut ds_header = [0u8; 8];
        open_file.file_mut().read_exact(&mut ds_header)?;
        if &ds_header[..4] != b"ds64" {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                "RF64/BW64 must start with a ds64 chunk",
            ));
        }
        let ds_size = u64::from(u32::from_le_bytes(ds_header[4..8].try_into().unwrap()));
        if ds_size < 28 {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                "RF64 ds64 chunk is shorter than 28 bytes",
            ));
        }
        if ds_size > MAX_WAV_DS64_BYTES {
            return Err(AudioTestError::new(
                ErrorCode::LimitExceeded,
                "RF64 ds64 chunk exceeds the strict limit",
            ));
        }
        let mut ds_bytes = [0u8; 28];
        open_file.file_mut().read_exact(&mut ds_bytes)?;
        let riff_size = u64::from_le_bytes(ds_bytes[0..8].try_into().unwrap());
        let data_size = u64::from_le_bytes(ds_bytes[8..16].try_into().unwrap());
        let sample_count = u64::from_le_bytes(ds_bytes[16..24].try_into().unwrap());
        let table_length = u64::from(u32::from_le_bytes(ds_bytes[24..28].try_into().unwrap()));
        let table_bytes = table_length.checked_mul(12).ok_or_else(|| {
            AudioTestError::new(ErrorCode::InvalidMetadata, "RF64 ds64 table size overflow")
        })?;
        if 28u64
            .checked_add(table_bytes)
            .is_none_or(|min| min > ds_size)
        {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                "RF64 ds64 table does not fit its chunk",
            ));
        }
        let riff_end = 8u64
            .checked_add(riff_size)
            .ok_or_else(|| AudioTestError::new(ErrorCode::InvalidMetadata, "RF64 size overflow"))?;
        if riff_end > file_len {
            return Err(AudioTestError::new(
                ErrorCode::Truncated,
                "RF64 ds64 RIFF size exceeds file length",
            ));
        }
        if riff_end < 12 + 8 + ds_size {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                "RF64 ds64 chunk runs past the declared RIFF size",
            ));
        }
        chunks.push("ds64".into());
        let data_end = 12u64 + 8 + ds_size;
        let padded = data_end + (ds_size & 1);
        let position = if padded <= riff_end { padded } else { data_end };
        (riff_end, Some((data_size, sample_count, position)))
    } else {
        let riff_end = 8u64
            .checked_add(header_size)
            .ok_or_else(|| AudioTestError::new(ErrorCode::InvalidMetadata, "RIFF size overflow"))?;
        if riff_end > file_len {
            return Err(AudioTestError::new(
                ErrorCode::Truncated,
                "RIFF size exceeds file length",
            ));
        }
        (riff_end, None)
    };
    if riff_end < 12 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            "RIFF size too small for WAVE header",
        ));
    }
    let mut position = ds64.map_or(12, |(_, _, position)| position);
    let ds64_data_size = ds64.map(|(data_size, _, _)| data_size);
    let ds64_sample_count = ds64.map(|(_, sample_count, _)| sample_count);
    let mut fmt = None;
    let mut data = None;
    while position < riff_end {
        if chunks.len() >= MAX_WAV_CHUNKS {
            return Err(AudioTestError::new(
                ErrorCode::LimitExceeded,
                "too many WAV chunks",
            ));
        }
        if position.checked_add(8).is_none_or(|end| end > riff_end) {
            return Err(AudioTestError::new(
                ErrorCode::Truncated,
                "truncated WAV chunk header",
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
        let size = u64::from(u32::from_le_bytes(chunk_header[4..8].try_into().unwrap()));
        let data_start = position + 8;
        let data_placeholder = is_rf64 && &id == b"data" && size == u64::from(u32::MAX);
        let chunk_data_size = if data_placeholder {
            let Some(ds64_data_size) = ds64_data_size else {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "WAV data chunk uses the RF64 size placeholder without ds64",
                ));
            };
            ds64_data_size
        } else {
            size
        };
        let data_end = data_start.checked_add(chunk_data_size).ok_or_else(|| {
            AudioTestError::new(ErrorCode::InvalidMetadata, "WAV chunk size overflow")
        })?;
        if data_end > riff_end {
            return Err(AudioTestError::new(
                ErrorCode::Truncated,
                "WAV chunk runs past RIFF end",
            ));
        }
        match &id {
            b"fmt " => {
                if fmt.is_some() {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "duplicate WAV fmt chunk",
                    ));
                }
                if !(16..=MAX_WAV_FMT_BYTES).contains(&size) {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        format!("invalid WAV fmt chunk length {size}"),
                    ));
                }
                let mut bytes = vec![0u8; size as usize];
                open_file.file_mut().seek(SeekFrom::Start(data_start))?;
                open_file.file_mut().read_exact(&mut bytes)?;
                fmt = Some(parse_wav_fmt(&bytes)?);
                chunks.push("fmt".into());
            }
            b"data" => {
                if data.is_some() {
                    return Err(AudioTestError::new(
                        ErrorCode::InvalidMetadata,
                        "multiple WAV data chunks are not supported",
                    ));
                }
                if !data_placeholder
                    && let Some(ds64_data_size) = ds64_data_size
                    && ds64_data_size != size
                {
                    return Err(AudioTestError::new(
                        ErrorCode::SpecMismatch,
                        "RF64 data chunk size disagrees with ds64 data size",
                    ));
                }
                data = Some((data_start, chunk_data_size));
                chunks.push("data".into());
            }
            b"ds64" => {
                return Err(AudioTestError::new(
                    ErrorCode::InvalidMetadata,
                    "duplicate or misplaced WAV ds64 chunk",
                ));
            }
            _ => {
                let name = String::from_utf8_lossy(&id).trim().to_string();
                chunks.push(if name.is_empty() {
                    "unknown".into()
                } else {
                    name
                });
            }
        }
        let padded = data_end + (chunk_data_size & 1);
        position = if padded <= riff_end { padded } else { data_end };
    }

    let fmt =
        fmt.ok_or_else(|| AudioTestError::new(ErrorCode::InvalidMetadata, "WAV has no fmt chunk"))?;
    let (data_offset, data_size) = data
        .ok_or_else(|| AudioTestError::new(ErrorCode::InvalidMetadata, "WAV has no data chunk"))?;
    if data_size == 0 || data_size % fmt.block_align != 0 {
        return Err(AudioTestError::new(
            ErrorCode::InvalidMetadata,
            format!(
                "WAV data size {data_size} is empty or not aligned to block align {}",
                fmt.block_align
            ),
        ));
    }
    let total_frames = data_size / fmt.block_align;
    if let Some(sample_count) = ds64_sample_count
        && sample_count != total_frames
    {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            format!(
                "RF64 ds64 sample count {sample_count} does not match data frames {total_frames}"
            ),
        ));
    }
    Ok(ParsedWav {
        container: if is_rf64 {
            ContainerKind::Rf64
        } else {
            ContainerKind::Wav
        },
        sample_format: fmt.sample_format,
        sample_rate: fmt.sample_rate,
        channels: fmt.channels,
        bits_per_sample: fmt.bits_per_sample,
        block_align: fmt.block_align,
        data_offset,
        total_frames,
        chunks,
    })
}

struct WavFmt {
    sample_format: SampleFormat,
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u16,
    block_align: u64,
}

fn parse_wav_fmt(bytes: &[u8]) -> Result<WavFmt> {
    let format_tag = u16::from_le_bytes([bytes[0], bytes[1]]);
    let channels = u16::from_le_bytes([bytes[2], bytes[3]]);
    let sample_rate = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    let byte_rate = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
    let block_align = u16::from_le_bytes([bytes[12], bytes[13]]);
    let bits_per_sample = u16::from_le_bytes([bytes[14], bytes[15]]);
    let sample_format = if format_tag == 0xFFFE {
        if bytes.len() < 40 {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                "truncated WAVE_FORMAT_EXTENSIBLE fmt chunk",
            ));
        }
        let cb_size = u16::from_le_bytes([bytes[16], bytes[17]]);
        if cb_size < 22 || 18 + usize::from(cb_size) > bytes.len() {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                "WAVE_FORMAT_EXTENSIBLE cbSize is invalid or truncated",
            ));
        }
        let valid_bits = u16::from_le_bytes([bytes[18], bytes[19]]);
        let subformat = u16::from_le_bytes([bytes[24], bytes[25]]);
        let (sample_format, guid) = match subformat {
            1 => (SampleFormat::Integer, &PCM_SUBFORMAT_GUID),
            3 => (SampleFormat::Float, &FLOAT_SUBFORMAT_GUID),
            _ => {
                return Err(AudioTestError::new(
                    ErrorCode::UnsupportedCodec,
                    format!("unsupported WAVE_FORMAT_EXTENSIBLE subformat {subformat}"),
                ));
            }
        };
        if bytes[24..40] != *guid {
            return Err(AudioTestError::new(
                ErrorCode::InvalidMetadata,
                "malformed WAVE_FORMAT_EXTENSIBLE subformat GUID",
            ));
        }
        if valid_bits != bits_per_sample {
            return Err(AudioTestError::new(
                ErrorCode::UnsupportedSampleFormat,
                format!("truncated WAV valid bits {valid_bits} in {bits_per_sample}-bit container"),
            ));
        }
        sample_format
    } else if format_tag == 3 {
        SampleFormat::Float
    } else if format_tag == 1 {
        SampleFormat::Integer
    } else {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedCodec,
            format!("unsupported WAV format tag {format_tag}"),
        ));
    };

    if channels == 0 || channels > MAX_AUDIO_CHANNELS {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            format!("unsupported WAV channel count {channels}"),
        ));
    }
    let supported_bits = match sample_format {
        SampleFormat::Integer => matches!(bits_per_sample, 16 | 24 | 32),
        SampleFormat::Float => matches!(bits_per_sample, 32 | 64),
        SampleFormat::Dsd => false,
    };
    if !supported_bits {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            format!("unsupported WAV bits per sample {bits_per_sample}"),
        ));
    }
    if block_align == 0 || (bits_per_sample / 8) * channels != block_align {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            format!("WAV block align {block_align} does not match format"),
        ));
    }
    if byte_rate != sample_rate.saturating_mul(u32::from(block_align)) {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            format!("WAV byte rate {byte_rate} does not match format"),
        ));
    }
    if !SUPPORTED_SAMPLE_RATES.contains(&sample_rate) {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleRate,
            format!("unsupported WAV sample rate {sample_rate}"),
        ));
    }
    Ok(WavFmt {
        sample_format,
        sample_rate,
        channels,
        bits_per_sample,
        block_align: u64::from(block_align),
    })
}

/// Decodes one bounded block of interleaved PCM/float bytes into per-channel
/// planes. Shared by strict WAV and CAF readers.
pub(super) fn decode_pcm_bytes(
    bytes: &[u8],
    channels: usize,
    bits_per_sample: u16,
    sample_format: SampleFormat,
    big_endian: bool,
) -> Result<AudioChunk> {
    let frames = bytes.len() / (usize::from(bits_per_sample / 8) * channels);
    match sample_format {
        SampleFormat::Integer => {
            let mut planes = vec![Vec::with_capacity(frames); channels];
            match bits_per_sample {
                16 => {
                    for frame in bytes.chunks_exact(2 * channels) {
                        for (channel, plane) in planes.iter_mut().enumerate() {
                            let offset = channel * 2;
                            let raw = [frame[offset], frame[offset + 1]];
                            let value = if big_endian {
                                i16::from_be_bytes(raw)
                            } else {
                                i16::from_le_bytes(raw)
                            };
                            plane.push(i32::from(value));
                        }
                    }
                }
                24 => {
                    for frame in bytes.chunks_exact(3 * channels) {
                        for (channel, plane) in planes.iter_mut().enumerate() {
                            let offset = channel * 3;
                            let raw = if big_endian {
                                u32::from(frame[offset]) << 16
                                    | u32::from(frame[offset + 1]) << 8
                                    | u32::from(frame[offset + 2])
                            } else {
                                u32::from(frame[offset])
                                    | u32::from(frame[offset + 1]) << 8
                                    | u32::from(frame[offset + 2]) << 16
                            };
                            let value = if raw & 0x80_0000 != 0 {
                                (raw | 0xff00_0000) as i32
                            } else {
                                raw as i32
                            };
                            plane.push(value);
                        }
                    }
                }
                32 => {
                    for frame in bytes.chunks_exact(4 * channels) {
                        for (channel, plane) in planes.iter_mut().enumerate() {
                            let offset = channel * 4;
                            let raw = frame[offset..offset + 4].try_into().unwrap();
                            let value = if big_endian {
                                i32::from_be_bytes(raw)
                            } else {
                                i32::from_le_bytes(raw)
                            };
                            plane.push(value);
                        }
                    }
                }
                _ => {
                    return Err(AudioTestError::new(
                        ErrorCode::UnsupportedSampleFormat,
                        format!("unsupported PCM bits per sample {bits_per_sample}"),
                    ));
                }
            }
            AudioChunk::new(planes)
        }
        SampleFormat::Float => {
            let mut planes = vec![Vec::with_capacity(frames); channels];
            match bits_per_sample {
                32 => {
                    for frame in bytes.chunks_exact(4 * channels) {
                        for (channel, plane) in planes.iter_mut().enumerate() {
                            let offset = channel * 4;
                            let raw = frame[offset..offset + 4].try_into().unwrap();
                            let value = if big_endian {
                                f32::from_be_bytes(raw)
                            } else {
                                f32::from_le_bytes(raw)
                            };
                            plane.push(f64::from(value));
                        }
                    }
                }
                64 => {
                    for frame in bytes.chunks_exact(8 * channels) {
                        for (channel, plane) in planes.iter_mut().enumerate() {
                            let offset = channel * 8;
                            let raw = frame[offset..offset + 8].try_into().unwrap();
                            let value = if big_endian {
                                f64::from_be_bytes(raw)
                            } else {
                                f64::from_le_bytes(raw)
                            };
                            plane.push(value);
                        }
                    }
                }
                _ => {
                    return Err(AudioTestError::new(
                        ErrorCode::UnsupportedSampleFormat,
                        format!("unsupported float bits per sample {bits_per_sample}"),
                    ));
                }
            }
            AudioChunk::new_float(planes)
        }
        SampleFormat::Dsd => Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            "PCM stream unexpectedly reported DSD",
        )),
    }
}

fn map_symphonia_error(context: &str, error: SymphoniaError) -> AudioTestError {
    match error {
        SymphoniaError::IoError(io) if io.kind() == std::io::ErrorKind::UnexpectedEof => {
            AudioTestError::new(ErrorCode::Truncated, format!("{context}: {io}"))
        }
        SymphoniaError::IoError(io) => {
            AudioTestError::new(ErrorCode::Io, format!("{context}: {io}"))
        }
        SymphoniaError::Unsupported(message) => {
            AudioTestError::new(ErrorCode::UnsupportedCodec, format!("{context}: {message}"))
        }
        other => AudioTestError::new(ErrorCode::DecodeFailed, format!("{context}: {other}")),
    }
}
