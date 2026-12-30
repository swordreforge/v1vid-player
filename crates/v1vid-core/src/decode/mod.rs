//! Decoder and container reader for PCM sources.
//!
//! This is the lowest layer of the crate: the format readers below turn bytes
//! into interleaved f32, and `Reader` picks one by extension before falling
//! back to Symphonia. Nothing here knows about playback, the output stream or
//! the library.

pub mod aac;
pub mod ape;
#[cfg(windows)]
pub(crate) mod dop;
pub mod dsd;
pub mod dsd_convert;
pub mod dst;
pub(crate) mod mmap;
pub mod shn;
pub mod tta;
pub mod wave;
pub mod wavpack;

use std::path::Path;

use symphonia::core::codecs::audio::well_known::{CODEC_ID_AAC, CODEC_ID_OPUS};
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::packet::Packet;
use symphonia::core::units::Time;

use self::aac::AacDecoder;
use self::ape::ApeReader;
#[cfg(windows)]
use self::dop::DopReader;
use self::dsd::{DffReader, DsfReader};
use self::shn::ShnReader;
use self::tta::TtaReader;
use self::wave::WaveReader;
use self::wavpack::WavpackReader;
use crate::error::{Error, Result};
use crate::resample::StreamResampler;

/// Fixed pipeline rate: the target in `fixed48` mode and the fallback when a
/// source rate cannot be followed.
///
/// It lives here because the decoder is the lowest layer that needs it; the
/// player and its ring buffer are sized from the same value.
pub(crate) const SAMPLE_RATE: u32 = 48_000;

/// Largest Opus packet frame count (120 ms at 48 kHz).
const OPUS_MAX_FRAMES: usize = 5760;

pub(crate) struct DecodedAudio {
    pub(crate) samples: Vec<f32>,
    pub(crate) rate: u32,
    pub(crate) channels: usize,
    pub(crate) mono: bool,
}

/// Converts decoded audio to the output stream's rate and stereo layout.
pub(crate) struct Pipeline {
    target_rate: u32,
    resampler: Option<StreamResampler>,
}

impl Pipeline {
    fn new() -> Self {
        Self {
            target_rate: SAMPLE_RATE,
            resampler: None,
        }
    }

    /// Changes the output rate. Only called before the first block of a track
    /// is decoded (or after a seek, which drops the resampler anyway).
    fn set_target_rate(&mut self, rate: u32) {
        if self.target_rate == rate {
            return;
        }
        self.target_rate = rate;
        self.resampler = None;
    }

    /// Wraps a PCM block from one of the container readers. They differ only in
    /// where the rate comes from; `convert` derives `mono` from `channels`, so
    /// the four call sites do not each need to spell that out.
    fn convert_pcm(&mut self, samples: Vec<f32>, rate: u32, channels: usize) -> DecodedAudio {
        self.convert(DecodedAudio {
            samples,
            rate,
            channels,
            mono: channels == 1,
        })
    }

    fn convert(&mut self, decoded: DecodedAudio) -> DecodedAudio {
        let mono = decoded.channels == 1;
        let stereo = into_stereo(decoded.samples, decoded.channels);

        if decoded.rate == self.target_rate {
            return DecodedAudio {
                samples: stereo,
                rate: self.target_rate,
                channels: 2,
                mono,
            };
        }

        if self.resampler.is_none() {
            self.resampler = Some(StreamResampler::new_to(decoded.rate, self.target_rate));
        }

        let samples = match self.resampler.as_mut() {
            Some(resampler) => resampler.push_owned(stereo),
            None => stereo,
        };

        DecodedAudio {
            samples,
            rate: self.target_rate,
            channels: 2,
            mono,
        }
    }

    fn finish(&mut self) -> Vec<f32> {
        self.resampler
            .take()
            .map(|mut resampler| resampler.finish())
            .unwrap_or_default()
    }

    fn reset(&mut self) {
        self.resampler = None;
    }
}

pub(crate) enum Reader {
    Symphonia {
        format: Box<dyn FormatReader>,
        decoder: Decoder,
        track_id: u32,
        pipeline: Pipeline,
    },
    Dsf(Box<DsfReader>, Pipeline),
    Dff(Box<DffReader>, Pipeline),
    Wavpack(Box<WavpackReader>, Pipeline),
    Wave(Box<WaveReader>, Pipeline),
    Ape(Box<ApeReader>, Pipeline),
    Shn(Box<ShnReader>, Pipeline),
    Tta(Box<TtaReader>, Pipeline),
    /// DoP-packed DSD, Windows only. The samples are 24-bit words scaled to
    /// f32 and must not be resampled or processed.
    #[cfg(windows)]
    Dop(DopReader, Pipeline),
    /// One CUE span of a whole-file album: starts at `start_ms`, ends at
    /// `end_ms`, and reports positions relative to `start_ms`.
    Span {
        inner: Box<Reader>,
        start_ms: u64,
        end_ms: u64,
        /// Position inside the span, in milliseconds.
        offset_ms: u64,
        /// Rate `remaining_frames` is counted in.
        rate: u32,
        remaining_frames: u64,
    },
}

pub(crate) enum Decoder {
    Symphonia(Box<dyn AudioDecoder>),
    Aac(Box<AacDecoder>),
    Opus {
        decoder: OpusDecoderState,
        layout: rusty_opus::multistream::ChannelLayout,
        mapping_family: u8,
        /// Decoder output buffer, sized once because the decoder needs a full
        /// max-frame slice even when a packet is shorter.
        scratch: Vec<f32>,
    },
}

pub(crate) enum OpusDecoderState {
    Standard(Box<rusty_opus::OpusDecoder>),
    Multistream(Box<rusty_opus::multistream::OpusMSDecoder>),
}

impl Reader {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let extension = path.extension().and_then(|value| value.to_str());

        if wave::is_special_wave(path, extension) {
            return Ok(Self::Wave(
                Box::new(WaveReader::open(path)?),
                Pipeline::new(),
            ));
        }

        if let Some(extension) = extension {
            if extension.eq_ignore_ascii_case("dsf") {
                return Ok(Self::Dsf(Box::new(DsfReader::open(path)?), Pipeline::new()));
            }
            if extension.eq_ignore_ascii_case("dff") {
                return Ok(Self::Dff(Box::new(DffReader::open(path)?), Pipeline::new()));
            }
            if extension.eq_ignore_ascii_case("wv") {
                return Ok(Self::Wavpack(
                    Box::new(WavpackReader::open(path)?),
                    Pipeline::new(),
                ));
            }
            if extension.eq_ignore_ascii_case("ape") {
                return Ok(Self::Ape(Box::new(ApeReader::open(path)?), Pipeline::new()));
            }
            if extension.eq_ignore_ascii_case("shn") {
                return Ok(Self::Shn(Box::new(ShnReader::open(path)?), Pipeline::new()));
            }
            if extension.eq_ignore_ascii_case("tta") {
                return Ok(Self::Tta(Box::new(TtaReader::open(path)?), Pipeline::new()));
            }
        }

        let file = std::fs::File::open(path)?;
        let source = MediaSourceStream::new(Box::new(file), Default::default());

        let mut hint = Hint::new();
        if let Some(extension) = extension {
            hint.with_extension(extension);
        }

        let format = symphonia::default::get_probe()
            .probe(
                &hint,
                source,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|error| Error::Audio(format!("probe: {error}")))?;

        let track = format
            .default_track(TrackType::Audio)
            .ok_or_else(|| Error::Audio("no audio track".into()))?;

        let audio_params = track
            .codec_params
            .as_ref()
            .and_then(|params| params.audio())
            .ok_or_else(|| Error::Audio("no audio codec parameters".into()))?;

        let decoder = if audio_params.codec == CODEC_ID_AAC {
            let asc = audio_params
                .extra_data
                .as_deref()
                .ok_or_else(|| Error::Audio("AAC track has no AudioSpecificConfig".into()))?;
            let rate = audio_params.sample_rate.unwrap_or(SAMPLE_RATE);
            let channels = audio_params
                .channels
                .as_ref()
                .map(|channels| channels.count())
                .unwrap_or(2)
                .max(1);

            Decoder::Aac(Box::new(AacDecoder::new(asc, rate, channels)?))
        } else if audio_params.codec == CODEC_ID_OPUS {
            let reported_channels = audio_params
                .channels
                .as_ref()
                .map(|channels| channels.count())
                .unwrap_or(2)
                .max(1);
            let (layout, mapping_family) =
                opus_layout(audio_params.extra_data.as_deref(), reported_channels)?;
            let channels = layout.nb_channels;
            let decoder = OpusDecoderState::new(&layout)?;

            Decoder::Opus {
                decoder,
                layout,
                mapping_family,
                scratch: vec![0.0f32; OPUS_MAX_FRAMES * channels],
            }
        } else {
            Decoder::Symphonia(
                symphonia::default::get_codecs()
                    .make_audio_decoder(audio_params, &AudioDecoderOptions::default())
                    .map_err(|error| Error::Audio(format!("decoder: {error}")))?,
            )
        };

        let track_id = track.id;

        Ok(Self::Symphonia {
            format,
            decoder,
            track_id,
            pipeline: Pipeline::new(),
        })
    }

    /// Opens `path`, optionally restricted to `[start_ms, end_ms)` inside it.
    ///
    /// A CUE virtual track is the same file with a different window, so the
    /// wrapper seeks once at open and counts down the frames still owed.
    /// Everything downstream (crossfade, tail hold, end of file) then sees an
    /// ordinary stream that simply ends early.
    pub(crate) fn open_span(path: &Path, span: Option<(u64, u64)>) -> Result<Self> {
        let inner = Self::open(path)?;
        let Some((start_ms, end_ms)) = span.filter(|(start, end)| end > start) else {
            return Ok(inner);
        };

        let mut reader = Self::Span {
            inner: Box::new(inner),
            start_ms,
            end_ms,
            offset_ms: 0,
            rate: SAMPLE_RATE,
            remaining_frames: frames_for_ms(end_ms - start_ms, SAMPLE_RATE),
        };

        if start_ms > 0 {
            reader.seek(0)?;
        }

        Ok(reader)
    }

    /// Whether this reader produces DoP words rather than ordinary PCM.
    #[cfg(windows)]
    pub(crate) fn is_dop(&self) -> bool {
        matches!(self, Self::Dop(..))
    }

    #[cfg(not(windows))]
    pub(crate) fn is_dop(&self) -> bool {
        false
    }

    /// Opens a DSD file for DoP output.
    ///
    /// Only whole files qualify: the raw reader starts at the first block, so a
    /// CUE span has to stay on the FIR-to-PCM path where its start and end are
    /// honoured.
    #[cfg(windows)]
    pub(crate) fn open_dop(path: &Path) -> Result<Self> {
        let reader = DopReader::open(path)?;
        let mut pipeline = Pipeline::new();
        pipeline.set_target_rate(reader.pcm_rate());
        Ok(Self::Dop(reader, pipeline))
    }

    /// Rate of the audio inside this reader, before conversion.
    ///
    /// This is the container's declared rate: it decides the output stream
    /// rate, and the pipeline treats a differing per-block rate (AAC with SBR,
    /// for example) as something to resample.
    pub(crate) fn rate(&self) -> u32 {
        match self {
            Self::Symphonia { format, .. } => format
                .default_track(TrackType::Audio)
                .and_then(|track| track.codec_params.as_ref())
                .and_then(|params| params.audio())
                .and_then(|audio| audio.sample_rate)
                .unwrap_or(SAMPLE_RATE),
            Self::Dsf(reader, _) => reader.output_rate(),
            Self::Dff(reader, _) => reader.output_rate(),
            Self::Wavpack(reader, _) => reader.sample_rate(),
            Self::Wave(reader, _) => reader.sample_rate(),
            Self::Ape(reader, _) => reader.sample_rate(),
            Self::Shn(reader, _) => reader.sample_rate(),
            Self::Tta(reader, _) => reader.sample_rate(),
            #[cfg(windows)]
            Self::Dop(reader, _) => reader.pcm_rate(),
            Self::Span { inner, .. } => inner.rate(),
        }
    }

    /// Significant bits of the PCM this reader produces. The Windows
    /// exclusive path uses it to pick the container width; the ring itself is
    /// always f32.
    pub(crate) fn output_bits(&self) -> u32 {
        match self {
            Self::Symphonia { format, .. } => {
                let audio = format
                    .default_track(TrackType::Audio)
                    .and_then(|track| track.codec_params.as_ref())
                    .and_then(|params| params.audio());
                audio
                    .and_then(|audio| audio.bits_per_sample.or(audio.bits_per_coded_sample))
                    .unwrap_or(16)
            }
            // DSD reaches this path only through the FIR-to-PCM conversion;
            // raw DSD is a separate PipeWire path. 24 bits describes the
            // converted signal well enough and is the safe exclusive width.
            Self::Dsf(..) | Self::Dff(..) => 24,
            Self::Wavpack(reader, _) => u32::from(reader.bit_depth()),
            Self::Wave(reader, _) => u32::from(reader.bit_depth()),
            Self::Ape(reader, _) => u32::from(reader.bit_depth()),
            Self::Shn(reader, _) => u32::from(reader.bit_depth()),
            Self::Tta(reader, _) => u32::from(reader.bit_depth()),
            #[cfg(windows)]
            Self::Dop(..) => 24,
            Self::Span { inner, .. } => inner.output_bits(),
        }
    }

    /// Sets the rate this reader converts to. Safe to call before the first
    /// block; later calls drop the resampler (only used right after opening or
    /// seeking).
    pub(crate) fn set_target_rate(&mut self, rate: u32) {
        match self {
            Self::Symphonia { pipeline, .. }
            | Self::Dsf(_, pipeline)
            | Self::Dff(_, pipeline)
            | Self::Wavpack(_, pipeline)
            | Self::Wave(_, pipeline)
            | Self::Ape(_, pipeline)
            | Self::Shn(_, pipeline)
            | Self::Tta(_, pipeline) => pipeline.set_target_rate(rate),
            // DoP words must not be resampled; the caller only ever asks for
            // the rate the packer already produces.
            #[cfg(windows)]
            Self::Dop(reader, pipeline) => {
                if rate == reader.pcm_rate() {
                    pipeline.set_target_rate(rate);
                }
            }
            Self::Span {
                inner,
                start_ms,
                end_ms,
                offset_ms,
                rate: span_rate,
                remaining_frames,
            } => {
                inner.set_target_rate(rate);
                *span_rate = rate;
                *remaining_frames =
                    frames_for_ms(end_ms.saturating_sub(*start_ms + *offset_ms), rate);
            }
        }
    }

    pub(crate) fn next_audio(&mut self) -> Result<Option<DecodedAudio>> {
        match self {
            Self::Symphonia {
                format,
                decoder,
                track_id,
                pipeline,
            } => loop {
                let packet = match format.next_packet() {
                    Ok(Some(packet)) => packet,
                    Ok(None) => return Ok(None),
                    Err(error) if is_clean_end(&error) => return Ok(None),
                    Err(error) => return Err(Error::Audio(format!("packet: {error}"))),
                };

                if packet.track_id != *track_id {
                    continue;
                }

                if let Some(decoded) = decoder.decode(&packet)? {
                    return Ok(Some(pipeline.convert(decoded)));
                }
            },
            Self::Dsf(reader, pipeline) => {
                let rate = reader.output_rate();
                let channels = reader.channels();

                Ok(reader
                    .next_pcm()?
                    .map(|samples| pipeline.convert_pcm(samples, rate, channels)))
            }
            Self::Dff(reader, pipeline) => {
                let rate = reader.output_rate();
                let channels = reader.channels();

                Ok(reader
                    .next_pcm()?
                    .map(|samples| pipeline.convert_pcm(samples, rate, channels)))
            }
            Self::Wavpack(reader, pipeline) => {
                let rate = reader.sample_rate();
                let channels = reader.channels();

                Ok(reader
                    .next_pcm()?
                    .map(|samples| pipeline.convert_pcm(samples, rate, channels)))
            }
            Self::Wave(reader, pipeline) => {
                let rate = reader.sample_rate();
                let channels = reader.channels();

                Ok(reader
                    .next_pcm()?
                    .map(|samples| pipeline.convert_pcm(samples, rate, channels)))
            }
            Self::Ape(reader, pipeline) => {
                let rate = reader.sample_rate();
                let channels = reader.channels();

                Ok(reader
                    .next_pcm()?
                    .map(|samples| pipeline.convert_pcm(samples, rate, channels)))
            }
            Self::Shn(reader, pipeline) => {
                let rate = reader.sample_rate();
                let channels = reader.channels();

                Ok(reader
                    .next_pcm()?
                    .map(|samples| pipeline.convert_pcm(samples, rate, channels)))
            }
            Self::Tta(reader, pipeline) => {
                let rate = reader.sample_rate();
                let channels = reader.channels();

                Ok(reader
                    .next_pcm()?
                    .map(|samples| pipeline.convert_pcm(samples, rate, channels)))
            }
            #[cfg(windows)]
            Self::Dop(reader, pipeline) => {
                let rate = reader.pcm_rate();
                let channels = reader.channels();

                Ok(reader
                    .next_pcm()?
                    .map(|samples| pipeline.convert_pcm(samples, rate, channels)))
            }
            Self::Span {
                inner,
                remaining_frames,
                ..
            } => {
                if *remaining_frames == 0 {
                    return Ok(None);
                }

                let Some(mut decoded) = inner.next_audio()? else {
                    *remaining_frames = 0;
                    return Ok(None);
                };

                let channels = decoded.channels.max(1);
                let frames = decoded.samples.len() / channels;

                if frames as u64 > *remaining_frames {
                    decoded
                        .samples
                        .truncate(*remaining_frames as usize * channels);
                    *remaining_frames = 0;
                } else {
                    *remaining_frames -= frames as u64;
                }

                Ok(Some(decoded))
            }
        }
    }

    pub(crate) fn finish_audio(&mut self) -> Vec<f32> {
        match self {
            Self::Symphonia { pipeline, .. }
            | Self::Dsf(_, pipeline)
            | Self::Dff(_, pipeline)
            | Self::Wavpack(_, pipeline)
            | Self::Wave(_, pipeline)
            | Self::Ape(_, pipeline)
            | Self::Shn(_, pipeline)
            | Self::Tta(_, pipeline) => pipeline.finish(),
            #[cfg(windows)]
            Self::Dop(_, pipeline) => pipeline.finish(),
            Self::Span {
                inner,
                remaining_frames,
                ..
            } => {
                if *remaining_frames == 0 {
                    Vec::new()
                } else {
                    inner.finish_audio()
                }
            }
        }
    }

    pub(crate) fn seek(&mut self, position_ms: u64) -> Result<()> {
        match self {
            Self::Symphonia {
                format,
                decoder,
                track_id,
                pipeline,
            } => {
                format
                    .seek(
                        SeekMode::Accurate,
                        SeekTo::Time {
                            time: Time::from_millis(position_ms as i64),
                            track_id: Some(*track_id),
                        },
                    )
                    .map_err(|error| Error::Audio(format!("seek: {error}")))?;

                pipeline.reset();
                decoder.reset()
            }
            Self::Dsf(reader, pipeline) => {
                reader.seek(position_ms)?;
                pipeline.reset();
                Ok(())
            }
            Self::Dff(reader, pipeline) => {
                reader.seek(position_ms)?;
                pipeline.reset();
                Ok(())
            }
            Self::Wavpack(reader, pipeline) => {
                reader.seek(position_ms)?;
                pipeline.reset();
                Ok(())
            }
            Self::Wave(reader, pipeline) => {
                reader.seek(position_ms)?;
                pipeline.reset();
                Ok(())
            }
            Self::Ape(reader, pipeline) => {
                reader.seek(position_ms)?;
                pipeline.reset();
                Ok(())
            }
            Self::Shn(reader, pipeline) => {
                reader.seek(position_ms)?;
                pipeline.reset();
                Ok(())
            }
            Self::Tta(reader, pipeline) => {
                reader.seek(position_ms)?;
                pipeline.reset();
                Ok(())
            }
            #[cfg(windows)]
            Self::Dop(reader, pipeline) => {
                reader.seek(position_ms)?;
                pipeline.reset();
                Ok(())
            }
            Self::Span {
                inner,
                start_ms,
                end_ms,
                offset_ms,
                rate,
                remaining_frames,
            } => {
                let length = end_ms.saturating_sub(*start_ms);
                let offset = position_ms.min(length);
                inner.seek(start_ms.saturating_add(offset))?;
                *offset_ms = offset;
                *remaining_frames = frames_for_ms(length - offset, *rate);
                Ok(())
            }
        }
    }
}

impl Decoder {
    fn decode(&mut self, packet: &Packet) -> Result<Option<DecodedAudio>> {
        match self {
            Self::Symphonia(decoder) => {
                let audio = match decoder.decode(packet) {
                    Ok(audio) => audio,
                    Err(SymphoniaError::DecodeError(_)) | Err(SymphoniaError::IoError(_)) => {
                        return Ok(None);
                    }
                    Err(SymphoniaError::ResetRequired) => {
                        decoder.reset();
                        return Ok(None);
                    }
                    Err(error) => return Err(Error::Audio(error.to_string())),
                };

                let spec = audio.spec();
                let rate = spec.rate();
                let layout = spec.channels().clone();
                let channels = layout.count();
                let mut samples = vec![0.0f32; audio.samples_interleaved()];
                audio.copy_to_slice_interleaved(&mut samples);
                if channels > 2 {
                    let stereo = crate::downmix::downmix_positioned_to_stereo(&samples, &layout)
                        .map_err(|message| {
                            Error::Audio(format!("multichannel downmix: {message}"))
                        })?;
                    return Ok(Some(DecodedAudio {
                        samples: stereo,
                        rate,
                        channels: 2,
                        mono: false,
                    }));
                }

                Ok(Some(DecodedAudio {
                    samples,
                    rate,
                    channels,
                    mono: channels == 1,
                }))
            }
            Self::Aac(decoder) => {
                let Some(decoded) = decoder.decode(
                    packet.data.as_ref(),
                    packet.trim_start.get() as usize,
                    packet.trim_end.get() as usize,
                )?
                else {
                    return Ok(None);
                };

                Ok(Some(DecodedAudio {
                    samples: decoded.samples,
                    rate: decoded.rate,
                    channels: decoded.channels,
                    mono: decoded.channels == 1,
                }))
            }
            Self::Opus {
                decoder,
                layout,
                mapping_family,
                scratch,
            } => {
                let channels = layout.nb_channels;
                let frames = decoder.decode(packet.data.as_ref(), OPUS_MAX_FRAMES, scratch)?;

                let start = (packet.trim_start.get() as usize).min(frames);
                let end = (packet.trim_end.get() as usize).min(frames.saturating_sub(start));
                let valid = frames - start - end;
                let begin = start * channels;
                let end = begin + valid * channels;
                let samples = &scratch[begin..end];

                let (samples, output_channels) = if channels > 2 {
                    let stereo = if *mapping_family == 1 {
                        downmix_vorbis_surround(samples, channels)
                    } else {
                        // Arbitrary family 255 mappings carry no channel-order
                        // convention; take the first two mapped channels.
                        into_stereo(samples.to_vec(), channels)
                    };
                    (stereo, 2)
                } else {
                    (samples.to_vec(), channels)
                };

                Ok(Some(DecodedAudio {
                    samples,
                    rate: SAMPLE_RATE,
                    channels: output_channels,
                    mono: channels == 1,
                }))
            }
        }
    }

    fn reset(&mut self) -> Result<()> {
        match self {
            Self::Symphonia(decoder) => {
                decoder.reset();
                Ok(())
            }
            Self::Aac(decoder) => decoder.reset(),
            Self::Opus {
                decoder, layout, ..
            } => {
                *decoder = OpusDecoderState::new(layout)?;
                Ok(())
            }
        }
    }
}

impl OpusDecoderState {
    fn new(layout: &rusty_opus::multistream::ChannelLayout) -> Result<Self> {
        let channels = layout.nb_channels;
        let identity_mapping = layout
            .mapping
            .iter()
            .enumerate()
            .all(|(index, &mapped)| mapped == index as u8);
        if channels <= 2 && layout.nb_streams == 1 && identity_mapping {
            let decoder = rusty_opus::OpusDecoder::new(SAMPLE_RATE as i32, channels)
                .map_err(|error| Error::Audio(format!("opus decoder: {error}")))?;
            Ok(Self::Standard(Box::new(decoder)))
        } else {
            let decoder = rusty_opus::multistream::OpusMSDecoder::with_layout(
                SAMPLE_RATE as i32,
                layout.clone(),
            )
            .map_err(|error| Error::Audio(format!("opus decoder: {error}")))?;
            Ok(Self::Multistream(Box::new(decoder)))
        }
    }

    fn decode(&mut self, packet: &[u8], frame_size: usize, output: &mut [f32]) -> Result<usize> {
        let result = match self {
            Self::Standard(decoder) => decoder.decode(packet, frame_size, output),
            Self::Multistream(decoder) => decoder.decode(packet, frame_size, output),
        };
        result.map_err(|error| Error::Audio(format!("opus: {error}")))
    }
}

/// Reads the channel layout from an OpusHead identification packet and keeps
/// its mapping family for the stereo downmix.
///
/// Symphonia's Ogg demuxer stores the whole OpusHead packet in `extra_data`.
/// Containers that do not pass one still get the standard family 0 layout for
/// mono/stereo, or the standard family 1 layout for surround channel counts.
fn opus_layout(
    extra_data: Option<&[u8]>,
    reported_channels: usize,
) -> Result<(rusty_opus::multistream::ChannelLayout, u8)> {
    if let Some(head) = extra_data.filter(|data| data.starts_with(b"OpusHead")) {
        let mapping_family = head.get(18).copied().unwrap_or(0);
        let layout = rusty_opus::multistream::ChannelLayout::from_opus_head(head)
            .map_err(|error| Error::Audio(format!("opus head: {error}")))?;
        return Ok((layout, mapping_family));
    }

    let channels = reported_channels.max(1);
    let family = if channels <= 2 { 0 } else { 1 };
    let layout = rusty_opus::multistream::ChannelLayout::surround(channels, family)
        .map_err(|error| Error::Audio(format!("opus layout: {error}")))?;
    Ok((layout, family as u8))
}

/// Folds a standard Vorbis/Opus surround channel order (`FL, FC, FR, ...`)
/// down to interleaved stereo, matching ffmpeg's default `-ac 2` coefficients
/// (front 1.0, centre and rear `1/sqrt(2)`, LFE dropped).
pub(crate) fn downmix_vorbis_surround(samples: &[f32], channels: usize) -> Vec<f32> {
    const SURROUND: f32 = std::f32::consts::FRAC_1_SQRT_2;
    let frames = samples.len() / channels;
    let mut out = Vec::with_capacity(frames * 2);
    for frame in samples.chunks_exact(channels) {
        let (left, right) = match channels {
            // FL, FC, FR
            3 => (
                frame[0] + SURROUND * frame[1],
                frame[2] + SURROUND * frame[1],
            ),
            // FL, FR, BL, BR
            4 => (
                frame[0] + SURROUND * frame[2],
                frame[1] + SURROUND * frame[3],
            ),
            // FL, FC, FR, BL, BR
            5 => (
                frame[0] + SURROUND * frame[1] + SURROUND * frame[3],
                frame[2] + SURROUND * frame[1] + SURROUND * frame[4],
            ),
            // FL, FC, FR, BL, BR, LFE
            6 => (
                frame[0] + SURROUND * frame[1] + SURROUND * frame[3],
                frame[2] + SURROUND * frame[1] + SURROUND * frame[4],
            ),
            // FL, FC, FR, SL, SR, BC, LFE
            7 => (
                frame[0] + SURROUND * frame[1] + SURROUND * frame[3] + SURROUND * frame[5],
                frame[2] + SURROUND * frame[1] + SURROUND * frame[4] + SURROUND * frame[5],
            ),
            // FL, FC, FR, SL, SR, BL, BR, LFE
            8 => (
                frame[0] + SURROUND * frame[1] + SURROUND * frame[3] + SURROUND * frame[5],
                frame[2] + SURROUND * frame[1] + SURROUND * frame[4] + SURROUND * frame[6],
            ),
            _ => (frame[0], frame[1]),
        };
        out.push(left);
        out.push(right);
    }
    out
}

/// Milliseconds converted to frames at `rate`, saturating instead of
/// truncating when the product does not fit in `u64`.
pub(crate) fn ms_to_frames(ms: u64, rate: u32) -> u64 {
    let frames = u128::from(ms) * u128::from(rate) / 1000;
    u64::try_from(frames).unwrap_or(u64::MAX)
}

/// Output frames for a millisecond duration at `rate`.
fn frames_for_ms(ms: u64, rate: u32) -> u64 {
    ms_to_frames(ms, rate)
}

/// `UnexpectedEof` from a Symphonia format reader is a truncated final
/// packet, not a broken file: some FLAC streams declare slightly more frames
/// in STREAMINFO than they contain, and Symphonia then warns and returns
/// `IoError(UnexpectedEof)` instead of `None`. Everything present has already
/// been decoded, so playback should end normally. Other IO errors (EIO, EACCES)
/// still fail the track.
fn is_clean_end(error: &SymphoniaError) -> bool {
    matches!(
        error,
        SymphoniaError::IoError(io) if io.kind() == std::io::ErrorKind::UnexpectedEof
    )
}

/// Folds decoded PCM to stereo, taking ownership so an already-stereo block
/// moves without a copy and the other layouts allocate their exact length.
fn into_stereo(samples: Vec<f32>, channels: usize) -> Vec<f32> {
    match channels {
        0 => Vec::new(),
        1 => {
            let mut out = Vec::with_capacity(samples.len() * 2);
            for sample in samples {
                out.push(sample);
                out.push(sample);
            }
            out
        }
        2 => samples,
        count => {
            let frames = samples.len() / count;
            let mut out = Vec::with_capacity(frames * 2);
            for frame in samples.chunks_exact(count) {
                out.push(frame[0]);
                out.push(frame[1]);
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_wav(path: &Path, rate: u32, bits: u16) {
        let channels = 2u16;
        let frames = 8u32;
        let block_align = channels * bits / 8;
        let data_len = frames * u32::from(block_align);
        let mut out = Vec::new();

        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * u32::from(block_align)).to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        out.resize(out.len() + data_len as usize, 0);

        std::fs::write(path, out).unwrap();
    }

    #[test]
    fn output_bits_follow_the_container_width() {
        for bits in [16, 24] {
            let path = std::env::temp_dir().join(format!(
                "v1vid-source-bits-{}-{bits}.wav",
                std::process::id()
            ));
            write_wav(&path, 44_100, bits);

            let reader = Reader::open(&path).unwrap();
            assert_eq!(reader.output_bits(), u32::from(bits), "bits {bits}");
            assert_eq!(reader.rate(), 44_100);

            let _ = std::fs::remove_file(&path);
        }
    }

    #[test]
    fn stereo_pcm_keeps_its_buffer_through_conversion() {
        let mut pipeline = Pipeline::new();
        let samples = vec![0.25, -0.5, 0.75, -1.0];
        let ptr = samples.as_ptr();
        let decoded = DecodedAudio {
            samples,
            rate: SAMPLE_RATE,
            channels: 2,
            mono: false,
        };

        let converted = pipeline.convert(decoded);
        assert_eq!(converted.channels, 2);
        assert_eq!(converted.rate, SAMPLE_RATE);
        assert_eq!(converted.samples, vec![0.25, -0.5, 0.75, -1.0]);
        assert_eq!(converted.samples.as_ptr(), ptr, "stereo block was copied");
    }

    #[test]
    fn stereo_fold_supports_mono_and_multichannel_layouts() {
        assert_eq!(into_stereo(vec![0.5, -0.5], 1), vec![0.5, 0.5, -0.5, -0.5]);
        assert_eq!(
            into_stereo(vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0], 3),
            vec![1.0, 2.0, 4.0, 5.0]
        );
        assert!(into_stereo(vec![1.0, 2.0], 0).is_empty());
    }

    fn opus_fixture(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name)
    }

    #[test]
    fn positioned_multichannel_files_downmix_by_speaker() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audio_test");
        let scale = 8_388_608.0f32;
        let surround = std::f32::consts::FRAC_1_SQRT_2;
        let expected_left =
            (1_000_000.0 / scale) + surround * (3_000_000.0 / scale + 5_000_000.0 / scale);
        let expected_right =
            (-2_000_000.0 / scale) + surround * (3_000_000.0 / scale + -6_000_000.0 / scale);
        for name in [
            "flac_51_48k_24b.flac",
            "wav_51_48k_24b.wav",
            "alac_51_48k_24b.m4a",
            "wavpack_51_48k_24b.wv",
        ] {
            let mut reader = Reader::open(&root.join(name)).unwrap();
            let block = reader.next_audio().unwrap().expect("audio block");
            assert_eq!(block.rate, 48_000, "{name}");
            assert_eq!(block.channels, 2, "{name}");
            assert!(!block.mono, "{name}");
            assert!(
                (block.samples[0] - expected_left).abs() < 1e-5,
                "{name}: left {} expected {expected_left}",
                block.samples[0]
            );
            assert!(
                (block.samples[1] - expected_right).abs() < 1e-5,
                "{name}: right {} expected {expected_right}",
                block.samples[1]
            );
        }

        // AIFF >3 channels has no standard speaker layout (Symphonia reports
        // Discrete); playback must reject it rather than silently take FL/FR.
        let aiff_path = root.join("aiff_51_48k_24b.aiff");
        let result = match Reader::open(&aiff_path) {
            Ok(mut reader) => reader.next_audio(),
            Err(error) => Err(error),
        };
        assert!(result.is_err(), "discrete multichannel AIFF must fail");
    }

    fn wav_fixture_chunks() -> (Vec<u8>, Vec<u8>) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audio_test");
        let wav = std::fs::read(root.join("wav_51_48k_24b.wav")).unwrap();
        let mut position = 12usize;
        let mut fmt = None;
        let mut data = None;
        while position + 8 <= wav.len() {
            let id = &wav[position..position + 4];
            let size = u32::from_le_bytes(wav[position + 4..position + 8].try_into().unwrap());
            let start = position + 8;
            let end = start + size as usize;
            if id == b"fmt " {
                fmt = Some(wav[start..end].to_vec());
            } else if id == b"data" {
                data = Some(wav[start..end].to_vec());
            }
            position = end + (size as usize & 1);
        }
        (fmt.expect("fmt chunk"), data.expect("data chunk"))
    }

    fn build_rf64(fmt: &[u8], data: &[u8], magic: &[u8; 4]) -> Vec<u8> {
        let mut body = Vec::new();
        let frames = data.len() as u64 / 18;
        let mut chunks = Vec::new();
        chunks.extend_from_slice(b"ds64");
        chunks.extend_from_slice(&28u32.to_le_bytes());
        let ds64_offset = chunks.len();
        chunks.extend_from_slice(&[0u8; 28]);
        chunks.extend_from_slice(b"fmt ");
        chunks.extend_from_slice(&(fmt.len() as u32).to_le_bytes());
        chunks.extend_from_slice(fmt);
        chunks.extend_from_slice(b"data");
        chunks.extend_from_slice(&u32::MAX.to_le_bytes());
        chunks.extend_from_slice(data);
        if data.len() & 1 != 0 {
            chunks.push(0);
        }
        let riff_size = 4u64 + chunks.len() as u64;
        chunks[ds64_offset..ds64_offset + 8].copy_from_slice(&riff_size.to_le_bytes());
        chunks[ds64_offset + 8..ds64_offset + 16]
            .copy_from_slice(&(data.len() as u64).to_le_bytes());
        chunks[ds64_offset + 16..ds64_offset + 24].copy_from_slice(&frames.to_le_bytes());
        body.extend_from_slice(magic);
        body.extend_from_slice(&u32::MAX.to_le_bytes());
        body.extend_from_slice(b"WAVE");
        body.extend_from_slice(&chunks);
        body
    }

    fn build_w64(fmt: &[u8], data: &[u8]) -> Vec<u8> {
        const RIFF: [u8; 16] = [
            0x72, 0x69, 0x66, 0x66, 0x2e, 0x91, 0xcf, 0x11, 0xa5, 0xd6, 0x28, 0xdb, 0x04, 0xc1,
            0x00, 0x00,
        ];
        const WAVE: [u8; 16] = [
            0x77, 0x61, 0x76, 0x65, 0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e,
            0xdb, 0x8a,
        ];
        const FMT: [u8; 16] = [
            0x66, 0x6d, 0x74, 0x20, 0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e,
            0xdb, 0x8a,
        ];
        const DATA: [u8; 16] = [
            0x64, 0x61, 0x74, 0x61, 0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e,
            0xdb, 0x8a,
        ];
        let mut out = Vec::new();
        out.extend_from_slice(&RIFF);
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&WAVE);
        out.extend_from_slice(&FMT);
        out.extend_from_slice(&(24u64 + fmt.len() as u64).to_le_bytes());
        out.extend_from_slice(fmt);
        out.extend_from_slice(&DATA);
        out.extend_from_slice(&(24u64 + data.len() as u64).to_le_bytes());
        out.extend_from_slice(data);
        while out.len() % 8 != 0 {
            out.push(0);
        }
        let total = out.len() as u64;
        out[16..24].copy_from_slice(&total.to_le_bytes());
        out
    }

    #[test]
    fn rf64_bw64_w64_and_caf_playback_match_wav() {
        let (fmt, data) = wav_fixture_chunks();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audio_test");
        let directory = std::env::temp_dir().join(format!("v1vid-wave-p1-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let scale = 8_388_608.0f32;
        let surround = std::f32::consts::FRAC_1_SQRT_2;
        let expected_left =
            (1_000_000.0 / scale) + surround * (3_000_000.0 / scale + 5_000_000.0 / scale);
        let expected_right =
            (-2_000_000.0 / scale) + surround * (3_000_000.0 / scale + -6_000_000.0 / scale);

        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("test.rf64", build_rf64(&fmt, &data, b"RF64")),
            ("test.bw64", build_rf64(&fmt, &data, b"BW64")),
            ("test.w64", build_w64(&fmt, &data)),
            (
                "caf_lpcm_51_48k_24b.caf",
                std::fs::read(root.join("caf_lpcm_51_48k_24b.caf")).unwrap(),
            ),
        ];
        for (name, bytes) in cases {
            let path = directory.join(name);
            std::fs::write(&path, &bytes).unwrap();
            let mut reader = Reader::open(&path).unwrap();
            assert_eq!(reader.rate(), 48_000, "{name}");
            assert_eq!(reader.output_bits(), 24, "{name}");
            let block = reader.next_audio().unwrap().expect("audio block");
            assert_eq!(block.rate, 48_000, "{name}");
            assert_eq!(block.channels, 2, "{name}");
            assert!(!block.mono, "{name}");
            assert!(
                (block.samples[0] - expected_left).abs() < 1e-5,
                "{name}: left {} expected {expected_left}",
                block.samples[0]
            );
            assert!(
                (block.samples[1] - expected_right).abs() < 1e-5,
                "{name}: right {} expected {expected_right}",
                block.samples[1]
            );
            reader.seek(50).unwrap();
            let after_seek = reader.next_audio().unwrap().expect("after seek");
            assert_eq!(after_seek.channels, 2, "{name}");
            assert!(after_seek.samples.iter().all(|sample| sample.is_finite()));
        }

        // CAF ALAC playback through Symphonia decodes to stereo f32 and lowers
        // its declared rate to 96 kHz.
        let caf_alac = root.join("caf_alac_96k_24b_stereo.caf");
        let mut reader = Reader::open(&caf_alac).unwrap();
        assert_eq!(reader.rate(), 96_000);
        let block = reader.next_audio().unwrap().expect("CAF ALAC block");
        assert_eq!(block.channels, 2);
        assert!(block.samples.iter().all(|sample| sample.is_finite()));
        assert!(block.samples.iter().any(|sample| *sample != 0.0));

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn thirty_two_bit_and_float_wavpack_playback_shapes() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audio_test");
        for name in ["pcm32_48k_2ch.flac", "pcm32_48k_2ch.wv"] {
            let mut reader = Reader::open(&root.join(name)).unwrap();
            assert_eq!(reader.rate(), 48_000, "{name}");
            assert_eq!(reader.output_bits(), 32, "{name}");
            let block = reader.next_audio().unwrap().expect("audio block");
            assert_eq!(block.rate, 48_000, "{name}");
            assert_eq!(block.channels, 2, "{name}");
            assert!(
                block.samples.iter().all(|sample| sample.is_finite()),
                "{name}"
            );
            let expected = -1_000_000_000f32 / 2_147_483_648f32;
            assert!(
                (block.samples[0] - expected).abs() < 1e-6,
                "{name}: first sample {} expected {expected}",
                block.samples[0]
            );
        }

        let mut float_reader = Reader::open(&root.join("float32_48k_2ch.wv")).unwrap();
        assert_eq!(float_reader.rate(), 48_000);
        let block = float_reader
            .next_audio()
            .unwrap()
            .expect("float audio block");
        assert_eq!(block.channels, 2);
        assert!(block.samples.iter().all(|sample| sample.is_finite()));
        assert!((block.samples[0] - (-0.78125)).abs() < 1e-6);
        assert!((block.samples[1] - (-0.75)).abs() < 1e-6);
    }

    #[test]
    fn quad_opus_multistream_decodes_resamples_and_seeks() {
        let mut reader = Reader::open(&opus_fixture("opus_quad.opus")).unwrap();
        assert_eq!(reader.rate(), 48_000);
        reader.set_target_rate(16_000);

        let block = reader.next_audio().unwrap().expect("quad audio");
        assert_eq!(block.rate, 16_000);
        assert_eq!(block.channels, 2);
        assert!(block.samples.iter().any(|sample| *sample != 0.0));

        reader.seek(100).unwrap();
        let block = reader.next_audio().unwrap().expect("after seek");
        assert_eq!(block.rate, 16_000);
        assert_eq!(block.channels, 2);
        assert!(block.samples.iter().any(|sample| *sample != 0.0));
    }

    #[test]
    fn surround_opus_decodes_to_stereo_and_seeks() {
        let mut reader = Reader::open(&opus_fixture("opus_5_1.opus")).unwrap();
        let block = reader.next_audio().unwrap().expect("surround audio");
        assert_eq!(block.channels, 2);
        assert!(block.samples.iter().any(|sample| *sample != 0.0));

        reader.seek(100).unwrap();
        let block = reader.next_audio().unwrap().expect("after seek");
        assert_eq!(block.channels, 2);
        assert!(block.samples.iter().any(|sample| *sample != 0.0));
    }

    #[test]
    fn vorbis_surround_downmix_uses_vorbis_channel_order() {
        const SURROUND: f32 = std::f32::consts::FRAC_1_SQRT_2;

        // 5.1 order: FL, FC, FR, BL, BR, LFE. Centre goes to both sides.
        let centre = downmix_vorbis_surround(&[0.0, 1.0, 0.0, 0.0, 0.0, 0.0], 6);
        assert!((centre[0] - SURROUND).abs() < 1e-6);
        assert!((centre[1] - SURROUND).abs() < 1e-6);

        let front_and_rear_left = downmix_vorbis_surround(&[1.0, 0.0, 0.0, 1.0, 0.0, 0.0], 6);
        assert!((front_and_rear_left[0] - (1.0 + SURROUND)).abs() < 1e-6);
        assert!(front_and_rear_left[1].abs() < 1e-6);

        // LFE is dropped.
        assert_eq!(
            downmix_vorbis_surround(&[0.0, 0.0, 0.0, 0.0, 0.0, 1.0], 6),
            vec![0.0, 0.0]
        );

        // Quad order: FL, FR, BL, BR.
        let rear_left = downmix_vorbis_surround(&[0.0, 0.0, 1.0, 0.0], 4);
        assert!((rear_left[0] - SURROUND).abs() < 1e-6);
        assert!(rear_left[1].abs() < 1e-6);

        // Missing OpusHead falls back to the standard family-1 layout.
        let (layout, family) = opus_layout(None, 4).unwrap();
        assert_eq!(family, 1);
        assert_eq!(layout.nb_channels, 4);
        assert_eq!(layout.nb_streams, 2);
        assert_eq!(layout.mapping, vec![0, 1, 2, 3]);
    }

    #[test]
    fn millisecond_to_frame_conversion_saturates() {
        assert_eq!(ms_to_frames(50, 1000), 50);
        assert_eq!(ms_to_frames(1, 44_100), 44);
        assert_eq!(ms_to_frames(u64::MAX, 48_000), u64::MAX);
    }

    #[test]
    fn uppercase_extension_dispatches_to_the_container_reader() {
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/wavpack/tone.wv");
        let directory =
            std::env::temp_dir().join(format!("v1vid-upper-ext-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("tone.WV");
        std::fs::copy(source, &path).unwrap();

        let reader = Reader::open(&path).unwrap();
        assert_eq!(reader.rate(), 48_000);

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn unexpected_eof_is_a_clean_end() {
        let eof = SymphoniaError::IoError(std::io::Error::from(std::io::ErrorKind::UnexpectedEof));
        assert!(is_clean_end(&eof));

        let denied =
            SymphoniaError::IoError(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        assert!(!is_clean_end(&denied));
    }
}
