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

        let samples = self
            .resampler
            .as_mut()
            .map(|resampler| resampler.push(&stereo))
            .unwrap_or(stereo);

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
    Ape(Box<ApeReader>, Pipeline),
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
        decoder: Box<rusty_opus::OpusDecoder>,
        channels: usize,
        /// Decoder output buffer, sized once because `OpusDecoder::decode`
        /// needs a full max-frame slice even when a packet is shorter.
        scratch: Vec<f32>,
    },
}

impl Reader {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let extension = path.extension().and_then(|value| value.to_str());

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
            let channels = audio_params
                .channels
                .as_ref()
                .map(|channels| channels.count())
                .unwrap_or(2)
                .max(1);

            Decoder::Opus {
                decoder: Box::new(new_opus_decoder(channels)?),
                channels,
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
            Self::Ape(reader, _) => reader.sample_rate(),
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
            Self::Ape(reader, _) => u32::from(reader.bit_depth()),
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
            | Self::Ape(_, pipeline) => pipeline.set_target_rate(rate),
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
            Self::Ape(reader, pipeline) => {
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
            | Self::Ape(_, pipeline) => pipeline.finish(),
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
            Self::Ape(reader, pipeline) => {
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
                let channels = spec.channels().count();
                let mut samples = vec![0.0f32; audio.samples_interleaved()];
                audio.copy_to_slice_interleaved(&mut samples);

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
                channels,
                scratch,
            } => {
                let frames = decoder
                    .decode(packet.data.as_ref(), OPUS_MAX_FRAMES, scratch)
                    .map_err(|error| Error::Audio(format!("opus: {error}")))?;

                let start = (packet.trim_start.get() as usize).min(frames);
                let end = (packet.trim_end.get() as usize).min(frames.saturating_sub(start));
                let valid = frames - start - end;
                let begin = start * *channels;
                let end = begin + valid * *channels;

                Ok(Some(DecodedAudio {
                    samples: scratch[begin..end].to_vec(),
                    rate: SAMPLE_RATE,
                    channels: *channels,
                    mono: *channels == 1,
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
                decoder, channels, ..
            } => {
                **decoder = new_opus_decoder(*channels)?;
                Ok(())
            }
        }
    }
}

fn new_opus_decoder(channels: usize) -> Result<rusty_opus::OpusDecoder> {
    rusty_opus::OpusDecoder::new(SAMPLE_RATE as i32, channels)
        .map_err(|error| Error::Audio(format!("opus decoder: {error}")))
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
