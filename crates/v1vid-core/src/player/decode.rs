//! Decoder and container reader for PCM sources.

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

use crate::aac::AacDecoder;
use crate::ape::ApeReader;
use crate::dsd::DsfReader;
use crate::error::{Error, Result};
use crate::loudness::{EbuR128, LoudnessAnalysis};
use crate::resample::StreamResampler;
use crate::wavpack::WavpackReader;

use super::SAMPLE_RATE;

pub(super) struct DecodedAudio {
    pub(super) samples: Vec<f32>,
    pub(super) rate: u32,
    pub(super) channels: usize,
    pub(super) mono: bool,
}

pub(super) enum Reader {
    Symphonia {
        format: Box<dyn FormatReader>,
        decoder: Decoder,
        track_id: u32,
        resampler: Option<StreamResampler>,
    },
    Dsf(Box<DsfReader>, Option<StreamResampler>),
    Wavpack(Box<WavpackReader>, Option<StreamResampler>),
    Ape(Box<ApeReader>, Option<StreamResampler>),
    /// One CUE span of a whole-file album: starts at `start_ms`, ends at
    /// `end_ms`, and reports positions relative to `start_ms`.
    Span {
        inner: Box<Reader>,
        start_ms: u64,
        end_ms: u64,
        remaining_frames: u64,
    },
}

pub(super) enum Decoder {
    Symphonia(Box<dyn AudioDecoder>),
    Aac(Box<AacDecoder>),
    Opus {
        decoder: Box<rusty_opus::OpusDecoder>,
        channels: usize,
    },
}

impl Reader {
    pub(super) fn open(path: &Path) -> Result<Self> {
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .map(|value| value.to_ascii_lowercase());

        match extension.as_deref() {
            Some("dsf") => return Ok(Self::Dsf(Box::new(DsfReader::open(path)?), None)),
            Some("wv") => return Ok(Self::Wavpack(Box::new(WavpackReader::open(path)?), None)),
            Some("ape") => return Ok(Self::Ape(Box::new(ApeReader::open(path)?), None)),
            _ => {}
        }

        let file = std::fs::File::open(path)?;
        let source = MediaSourceStream::new(Box::new(file), Default::default());

        let mut hint = Hint::new();
        if let Some(extension) = path.extension().and_then(|value| value.to_str()) {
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
            resampler: None,
        })
    }

    /// Opens `path`, optionally restricted to `[start_ms, end_ms)` inside it.
    ///
    /// A CUE virtual track is the same file with a different window, so the
    /// wrapper seeks once at open and counts down the frames still owed.
    /// Everything downstream (crossfade, tail hold, end of file) then sees an
    /// ordinary stream that simply ends early.
    pub(super) fn open_span(path: &Path, span: Option<(u64, u64)>) -> Result<Self> {
        let inner = Self::open(path)?;
        let Some((start_ms, end_ms)) = span.filter(|(start, end)| end > start) else {
            return Ok(inner);
        };

        let mut reader = Self::Span {
            inner: Box::new(inner),
            start_ms,
            end_ms,
            remaining_frames: frames_for_ms(end_ms - start_ms),
        };

        if start_ms > 0 {
            reader.seek(0)?;
        }

        Ok(reader)
    }

    pub(super) fn next_audio(&mut self) -> Result<Option<DecodedAudio>> {
        match self {
            Self::Symphonia {
                format,
                decoder,
                track_id,
                resampler,
            } => loop {
                let Some(packet) = format
                    .next_packet()
                    .map_err(|error| Error::Audio(format!("packet: {error}")))?
                else {
                    return Ok(None);
                };

                if packet.track_id != *track_id {
                    continue;
                }

                if let Some(decoded) = decoder.decode(&packet)? {
                    return Ok(Some(resample_decoded(decoded, resampler)));
                }
            },
            Self::Dsf(reader, resampler) => {
                let rate = reader.output_rate();
                let channels = reader.channels();

                Ok(reader.next_pcm()?.map(|samples| {
                    resample_decoded(
                        DecodedAudio {
                            samples,
                            rate,
                            channels,
                            mono: channels == 1,
                        },
                        resampler,
                    )
                }))
            }
            Self::Wavpack(reader, resampler) => {
                let rate = reader.sample_rate();
                let channels = reader.channels();

                Ok(reader.next_pcm()?.map(|samples| {
                    resample_decoded(
                        DecodedAudio {
                            samples,
                            rate,
                            channels,
                            mono: channels == 1,
                        },
                        resampler,
                    )
                }))
            }
            Self::Ape(reader, resampler) => {
                let rate = reader.sample_rate();
                let channels = reader.channels();

                Ok(reader.next_pcm()?.map(|samples| {
                    resample_decoded(
                        DecodedAudio {
                            samples,
                            rate,
                            channels,
                            mono: channels == 1,
                        },
                        resampler,
                    )
                }))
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

    pub(super) fn finish_audio(&mut self) -> Vec<f32> {
        match self {
            Self::Symphonia { resampler, .. }
            | Self::Dsf(_, resampler)
            | Self::Wavpack(_, resampler)
            | Self::Ape(_, resampler) => resampler
                .take()
                .map(|mut resampler| resampler.finish())
                .unwrap_or_default(),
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

    pub(super) fn seek(&mut self, position_ms: u64) -> Result<()> {
        match self {
            Self::Symphonia {
                format,
                decoder,
                track_id,
                resampler,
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

                *resampler = None;
                decoder.reset()
            }
            Self::Dsf(reader, resampler) => {
                reader.seek(position_ms)?;
                *resampler = None;
                Ok(())
            }
            Self::Wavpack(reader, resampler) => {
                reader.seek(position_ms)?;
                *resampler = None;
                Ok(())
            }
            Self::Ape(reader, resampler) => {
                reader.seek(position_ms)?;
                *resampler = None;
                Ok(())
            }
            Self::Span {
                inner,
                start_ms,
                end_ms,
                remaining_frames,
            } => {
                let length = end_ms.saturating_sub(*start_ms);
                let offset = position_ms.min(length);
                inner.seek(start_ms.saturating_add(offset))?;
                *remaining_frames = frames_for_ms(length - offset);
                Ok(())
            }
        }
    }
}

pub fn analyze_loudness(path: &Path) -> Result<(f32, f32)> {
    analyze_loudness_blocks(path).map(|analysis| (analysis.lufs, analysis.peak))
}

pub fn analyze_loudness_blocks(path: &Path) -> Result<LoudnessAnalysis> {
    let mut reader = Reader::open(path)?;
    let mut analyzer = EbuR128::new();
    let mut mono = false;

    while let Some(decoded) = reader.next_audio()? {
        mono = decoded.mono;
        if mono {
            analyzer.add_mono_interleaved(&decoded.samples);
        } else {
            analyzer.add_interleaved(&decoded.samples);
        }
    }

    let tail = reader.finish_audio();
    if !tail.is_empty() {
        if mono {
            analyzer.add_mono_interleaved(&tail);
        } else {
            analyzer.add_interleaved(&tail);
        }
    }

    analyzer
        .finish_with_blocks()
        .ok_or_else(|| Error::Audio("track too short for EBU R128".into()))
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
            Self::Opus { decoder, channels } => {
                const MAX_FRAMES: usize = 5760;
                let mut samples = vec![0.0f32; MAX_FRAMES * *channels];

                let frames = decoder
                    .decode(packet.data.as_ref(), MAX_FRAMES, &mut samples)
                    .map_err(|error| Error::Audio(format!("opus: {error}")))?;

                let start = (packet.trim_start.get() as usize).min(frames);
                let end = (packet.trim_end.get() as usize).min(frames.saturating_sub(start));
                let valid = frames - start - end;
                let begin = start * *channels;
                let end = begin + valid * *channels;

                Ok(Some(DecodedAudio {
                    samples: samples[begin..end].to_vec(),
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
            Self::Opus { decoder, channels } => {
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

/// Output frames for a millisecond duration at the fixed pipeline rate.
fn frames_for_ms(ms: u64) -> u64 {
    ms.saturating_mul(SAMPLE_RATE as u64) / 1000
}

fn resample_decoded(
    decoded: DecodedAudio,
    resampler: &mut Option<StreamResampler>,
) -> DecodedAudio {
    let mono = decoded.channels == 1;
    let stereo = to_stereo(&decoded.samples, decoded.channels);

    if decoded.rate == SAMPLE_RATE {
        return DecodedAudio {
            samples: stereo,
            rate: SAMPLE_RATE,
            channels: 2,
            mono,
        };
    }

    if resampler.is_none() {
        *resampler = Some(StreamResampler::new(decoded.rate));
    }

    let samples = resampler
        .as_mut()
        .map(|resampler| resampler.push(&stereo))
        .unwrap_or(stereo);

    DecodedAudio {
        samples,
        rate: SAMPLE_RATE,
        channels: 2,
        mono,
    }
}

fn to_stereo(samples: &[f32], channels: usize) -> Vec<f32> {
    match channels {
        0 => Vec::new(),
        1 => samples
            .iter()
            .flat_map(|&sample| [sample, sample])
            .collect(),
        2 => samples.to_vec(),
        count => samples
            .chunks_exact(count)
            .flat_map(|frame| [frame[0], frame[1]])
            .collect(),
    }
}
