use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use symphonia::core::audio::Position;

use crate::decode::dsd::OUTPUT_RATE;
use crate::decode::dsd::dff::{DffCompression, DffHeader, DstFrame};
use crate::decode::dsd::dsf::{DsfHeader, DsfRawReader};
use crate::decode::dsd::filter::ChannelFilter;
use crate::decode::dst::{DSD_SILENCE, DstDecoder, frame_bytes_per_channel};
use crate::decode::ms_to_frames;
use crate::error::{Error, Result};

/// Streams a DSDIFF file to 176.4 kHz PCM, the same path as [`DsfReader`](crate::decode::dsd::DsfReader).
pub struct DffReader {
    file: BufReader<File>,
    source_channels: usize,
    channels: usize,
    sample_rate: u32,
    data_offset: u64,
    bytes_per_channel: u64,
    bytes_read: u64,
    filters: Vec<ChannelFilter>,
    dst: Option<DstPcmState>,
    /// Ordered speaker layout for multichannel files that downmix to stereo.
    layout: Option<Vec<Position>>,
    /// Reused raw chunk, deinterleave buffer and per-channel filter outputs.
    raw: Vec<u8>,
    channel_bytes: Vec<u8>,
    channel_pcm: Vec<Vec<f32>>,
}

/// DST playback state for the PCM path.
struct DstPcmState {
    decoder: DstDecoder,
    frames: Vec<DstFrame>,
    per_channel: usize,
    next_frame: usize,
    /// Decoded bytes to drop at the start of the next frame (seek offset).
    skip: usize,
    /// Reused compressed-frame and decoded-frame buffers.
    input: Vec<u8>,
    decoded: Vec<u8>,
}

/// Bytes per channel handed to the filters at a time.
const DFF_CHUNK_BYTES: u64 = 4096;

impl DffReader {
    pub fn open(path: &Path) -> Result<Self> {
        let header = DffHeader::read(path)?;
        let mut file = BufReader::new(File::open(path)?);
        let layout = header.channel_layout.clone();
        let output_channels = if layout.is_some() { 2 } else { header.channels };
        let filters: Vec<ChannelFilter> = (0..header.channels)
            .map(|_| ChannelFilter::new(header.sample_rate))
            .collect();

        let dst = if header.compression == DffCompression::Dst {
            let per_channel = frame_bytes_per_channel(header.sample_rate)
                .ok_or_else(|| Error::Audio("DSDIFF: unsupported DST frame size".into()))?;
            Some(DstPcmState {
                decoder: DstDecoder::new(header.channels)
                    .ok_or_else(|| Error::Audio("DSDIFF: unsupported DST channel count".into()))?,
                frames: header.dst_frames,
                per_channel,
                next_frame: 0,
                skip: 0,
                input: Vec::new(),
                decoded: Vec::new(),
            })
        } else {
            file.seek(SeekFrom::Start(header.data_offset))?;
            None
        };

        Ok(Self {
            file,
            source_channels: header.channels,
            channels: output_channels,
            sample_rate: header.sample_rate,
            data_offset: header.data_offset,
            bytes_per_channel: header.bytes_per_channel,
            bytes_read: 0,
            filters,
            dst,
            layout,
            raw: Vec::new(),
            channel_bytes: Vec::new(),
            channel_pcm: vec![Vec::new(); header.channels],
        })
    }

    pub fn output_rate(&self) -> u32 {
        OUTPUT_RATE
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn source_channels(&self) -> usize {
        self.source_channels
    }

    pub fn duration_ms(&self) -> u64 {
        (self.bytes_per_channel * 8).saturating_mul(1000) / self.sample_rate as u64
    }

    pub fn seek(&mut self, position_ms: u64) -> Result<()> {
        let bits = ms_to_frames(position_ms, self.sample_rate);
        let bytes = (bits / 8).min(self.bytes_per_channel);

        if let Some(dst) = &mut self.dst {
            let per_channel = dst.per_channel as u64;
            dst.next_frame = (bytes / per_channel) as usize;
            dst.skip = (bytes % per_channel) as usize;
            dst.next_frame = dst.next_frame.min(dst.frames.len());
        } else {
            self.file.seek(SeekFrom::Start(
                self.data_offset + bytes * self.source_channels as u64,
            ))?;
        }
        self.bytes_read = bytes;

        for filter in &mut self.filters {
            filter.reset();
        }

        Ok(())
    }

    pub fn next_pcm(&mut self) -> Result<Option<Vec<f32>>> {
        if self.bytes_read >= self.bytes_per_channel {
            return Ok(None);
        }

        if self.dst.is_some() {
            return self.next_dst_pcm();
        }

        let channels = self.source_channels;
        let take = (self.bytes_per_channel - self.bytes_read).min(DFF_CHUNK_BYTES) as usize;
        self.raw.resize(take * channels, 0);
        self.file.read_exact(&mut self.raw)?;

        {
            let Self {
                filters,
                raw,
                channel_bytes,
                channel_pcm,
                ..
            } = self;
            for (channel, filter) in filters.iter_mut().enumerate() {
                // The filter reads each byte LSB-first, DSDIFF stores MSB-first.
                channel_bytes.clear();
                channel_bytes.reserve(take);
                channel_bytes.extend(
                    raw[channel..]
                        .iter()
                        .step_by(channels)
                        .map(|byte| byte.reverse_bits()),
                );
                filter.process_into(channel_bytes, take * 8, &mut channel_pcm[channel]);
            }
        }

        self.bytes_read += take as u64;
        let samples = interleave(&self.channel_pcm, channels);
        if let Some(layout) = &self.layout {
            let stereo = crate::downmix::downmix_positions_to_stereo(&samples, layout)
                .map_err(|message| Error::Audio(format!("DSDIFF: {message}")))?;
            Ok(Some(stereo))
        } else {
            Ok(Some(samples))
        }
    }

    fn next_dst_pcm(&mut self) -> Result<Option<Vec<f32>>> {
        let channels = self.source_channels;
        let Self {
            file,
            filters,
            dst,
            layout,
            channel_bytes,
            channel_pcm,
            bytes_read,
            ..
        } = self;
        let Some(dst) = dst.as_mut() else {
            return Ok(None);
        };
        let Some(frame) = dst.frames.get(dst.next_frame).copied() else {
            return Ok(None);
        };

        let frame_len = frame.length as usize;
        dst.input.resize(frame_len, 0);
        file.seek(SeekFrom::Start(frame.offset))?;
        file.read_exact(&mut dst.input[..frame_len])?;

        let per_channel = dst.per_channel;
        let decoded_len = channels * per_channel;
        dst.decoded.resize(decoded_len, 0);
        if !dst.decoder.decode_frame(
            &dst.input[..frame_len],
            &mut dst.decoded[..decoded_len],
            per_channel,
        ) {
            dst.decoded.fill(DSD_SILENCE);
        }
        let skip = dst.skip.min(per_channel);
        dst.skip = 0;
        dst.next_frame += 1;

        let valid = per_channel - skip;
        for (channel, filter) in filters.iter_mut().enumerate() {
            // Decoded DST frames are byte-interleaved, MSB first; the filter
            // wants LSB first.
            channel_bytes.clear();
            channel_bytes.reserve(valid);
            for index in skip..per_channel {
                channel_bytes.push(dst.decoded[index * channels + channel].reverse_bits());
            }
            filter.process_into(channel_bytes, valid * 8, &mut channel_pcm[channel]);
        }

        *bytes_read += valid as u64;
        let samples = interleave(&channel_pcm[..], channels);
        match layout {
            Some(positions) => {
                let stereo = crate::downmix::downmix_positions_to_stereo(&samples, positions)
                    .map_err(|message| Error::Audio(format!("DSDIFF: {message}")))?;
                Ok(Some(stereo))
            }
            None => Ok(Some(samples)),
        }
    }
}

/// Interleaves per-channel sample vectors into one buffer.
pub(super) fn interleave(channels: &[Vec<f32>], count: usize) -> Vec<f32> {
    let frames = channels.iter().map(Vec::len).min().unwrap_or(0);
    let mut samples = Vec::with_capacity(frames * count);
    for frame in 0..frames {
        for channel in channels {
            samples.push(channel[frame]);
        }
    }
    samples
}

/// What the native passthrough path needs from a DSD file, whatever container
/// it came from.
#[derive(Debug, Clone, Copy)]
pub struct DsdLayout {
    pub channels: usize,
    pub sample_rate: u32,
}

/// A stream of `DSD_U32_BE` blocks: MSB-first, four bytes per channel in turn,
/// ready for a passthrough stream.
pub trait DsdRawSource: Send {
    fn next_block(&mut self) -> Result<Option<Vec<u8>>>;
    fn seek(&mut self, position_ms: u64) -> Result<()>;
}

impl DsdRawSource for DsfRawReader {
    fn next_block(&mut self) -> Result<Option<Vec<u8>>> {
        DsfRawReader::next_block(self)
    }

    fn seek(&mut self, position_ms: u64) -> Result<()> {
        DsfRawReader::seek(self, position_ms)
    }
}

impl DsdRawSource for DffRawReader {
    fn next_block(&mut self) -> Result<Option<Vec<u8>>> {
        DffRawReader::next_block(self)
    }

    fn seek(&mut self, position_ms: u64) -> Result<()> {
        DffRawReader::seek(self, position_ms)
    }
}

fn is_dff(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("dff"))
}

fn is_wv(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("wv"))
}

pub fn read_layout(path: &Path) -> Result<DsdLayout> {
    if is_wv(path) {
        let info = crate::decode::wavpack::probe_dsd(path)
            .ok_or_else(|| Error::Audio("WavPack: not a DSD stream".into()))?;
        return Ok(DsdLayout {
            channels: info.channels,
            sample_rate: info.sample_rate,
        });
    }
    if is_dff(path) {
        let header = DffHeader::read(path)?;
        return Ok(DsdLayout {
            channels: header.channels,
            sample_rate: header.sample_rate,
        });
    }

    let header = DsfHeader::read(path)?;
    Ok(DsdLayout {
        channels: header.channels,
        sample_rate: header.sample_rate,
    })
}

/// Opens a raw DSD source and reports its layout from the same header parse.
///
/// Walking a DSDIFF file's chunks builds the DST frame table, so callers that
/// need both the layout and the source should ask once instead of parsing the
/// header twice.
pub fn open_raw_with_layout(path: &Path) -> Result<(Box<dyn DsdRawSource>, DsdLayout)> {
    if is_wv(path) {
        return crate::decode::wavpack::open_dsd_raw(path);
    }
    if is_dff(path) {
        let header = DffHeader::read(path)?;
        if header.channels > 2 {
            return Err(Error::Audio(
                "DSDIFF: multichannel DSD passthrough is not supported; using PCM downmix".into(),
            ));
        }
        let layout = DsdLayout {
            channels: header.channels,
            sample_rate: header.sample_rate,
        };
        let reader = DffRawReader::from_header(path, header)?;
        Ok((Box::new(reader), layout))
    } else {
        let header = DsfHeader::read(path)?;
        if header.channels > 2 {
            return Err(Error::Audio(
                "DSF: multichannel DSD passthrough is not supported; using PCM downmix".into(),
            ));
        }
        let layout = DsdLayout {
            channels: header.channels,
            sample_rate: header.sample_rate,
        };
        let reader = DsfRawReader::from_header(path, header)?;
        Ok((Box::new(reader), layout))
    }
}

pub fn open_raw(path: &Path) -> Result<Box<dyn DsdRawSource>> {
    Ok(open_raw_with_layout(path)?.0)
}

/// Raw DSDIFF reader for passthrough. The file is already MSB-first, so the
/// only work is regrouping the byte-interleaved stream into four-byte runs per
/// channel, which is what `DSD_U32_BE` expects.
pub struct DffRawReader {
    file: BufReader<File>,
    channels: usize,
    sample_rate: u32,
    data_offset: u64,
    bytes_per_channel: u64,
    bytes_read: u64,
    dst: Option<DstRawState>,
    /// Reused raw chunk; only the regrouped block handed out is allocated.
    raw: Vec<u8>,
}

/// DST state for native passthrough.
struct DstRawState {
    decoder: DstDecoder,
    frames: Vec<DstFrame>,
    per_channel: usize,
    next_frame: usize,
    /// Decoded bytes to drop at the start of the next frame (seek offset,
    /// always a multiple of four).
    skip: usize,
    /// Reused compressed-frame and decoded-frame buffers.
    input: Vec<u8>,
    decoded: Vec<u8>,
}

impl DffRawReader {
    pub fn open(path: &Path) -> Result<Self> {
        let header = DffHeader::read(path)?;
        Self::from_header(path, header)
    }

    fn from_header(path: &Path, header: DffHeader) -> Result<Self> {
        if !header.bytes_per_channel.is_multiple_of(4) {
            return Err(Error::Audio(
                "DSDIFF: sound data is not a multiple of 4 bytes".into(),
            ));
        }

        let mut file = BufReader::new(File::open(path)?);
        let dst = if header.compression == DffCompression::Dst {
            let per_channel = frame_bytes_per_channel(header.sample_rate)
                .ok_or_else(|| Error::Audio("DSDIFF: unsupported DST frame size".into()))?;
            if !per_channel.is_multiple_of(4) {
                return Err(Error::Audio(
                    "DSDIFF: DST frame is not a multiple of 4 bytes".into(),
                ));
            }
            Some(DstRawState {
                decoder: DstDecoder::new(header.channels)
                    .ok_or_else(|| Error::Audio("DSDIFF: unsupported DST channel count".into()))?,
                frames: header.dst_frames,
                per_channel,
                next_frame: 0,
                skip: 0,
                input: Vec::new(),
                decoded: Vec::new(),
            })
        } else {
            file.seek(SeekFrom::Start(header.data_offset))?;
            None
        };

        Ok(Self {
            file,
            channels: header.channels,
            sample_rate: header.sample_rate,
            data_offset: header.data_offset,
            bytes_per_channel: header.bytes_per_channel,
            bytes_read: 0,
            dst,
            raw: Vec::new(),
        })
    }

    pub fn seek(&mut self, position_ms: u64) -> Result<()> {
        let bits = ms_to_frames(position_ms, self.sample_rate);
        // Land on a four-byte group so no channel's run is split.
        let bytes = ((bits / 8) / 4 * 4).min(self.bytes_per_channel);

        if let Some(dst) = &mut self.dst {
            let per_channel = dst.per_channel as u64;
            dst.next_frame = ((bytes / per_channel) as usize).min(dst.frames.len());
            dst.skip = (bytes % per_channel) as usize;
        } else {
            self.file.seek(SeekFrom::Start(
                self.data_offset + bytes * self.channels as u64,
            ))?;
        }
        self.bytes_read = bytes;
        Ok(())
    }

    pub fn next_block(&mut self) -> Result<Option<Vec<u8>>> {
        if self.bytes_read >= self.bytes_per_channel {
            return Ok(None);
        }

        if self.dst.is_some() {
            return self.next_dst_block();
        }

        let take = (self.bytes_per_channel - self.bytes_read).min(DFF_CHUNK_BYTES) as usize;
        self.raw.resize(take * self.channels, 0);
        self.file.read_exact(&mut self.raw)?;

        let output = regroup(&self.raw, take, self.channels);
        self.bytes_read += take as u64;
        Ok(Some(output))
    }

    fn next_dst_block(&mut self) -> Result<Option<Vec<u8>>> {
        let channels = self.channels;
        let Self {
            file,
            dst,
            bytes_read,
            ..
        } = self;
        let Some(dst) = dst.as_mut() else {
            return Ok(None);
        };
        let Some(frame) = dst.frames.get(dst.next_frame).copied() else {
            return Ok(None);
        };

        let frame_len = frame.length as usize;
        dst.input.resize(frame_len, 0);
        file.seek(SeekFrom::Start(frame.offset))?;
        file.read_exact(&mut dst.input[..frame_len])?;

        let per_channel = dst.per_channel;
        let decoded_len = channels * per_channel;
        dst.decoded.resize(decoded_len, 0);
        if !dst.decoder.decode_frame(
            &dst.input[..frame_len],
            &mut dst.decoded[..decoded_len],
            per_channel,
        ) {
            dst.decoded.fill(DSD_SILENCE);
        }
        let skip = dst.skip.min(per_channel);
        dst.skip = 0;
        dst.next_frame += 1;

        let take = per_channel - skip;
        let data = &dst.decoded[skip * channels..];
        *bytes_read += take as u64;
        Ok(Some(regroup(data, take, channels)))
    }
}

/// Regroups byte-interleaved DSD into four-byte runs per channel.
fn regroup(raw: &[u8], take: usize, channels: usize) -> Vec<u8> {
    let mut output = Vec::with_capacity(take * channels);
    for group in (0..take).step_by(4) {
        for channel in 0..channels {
            for index in 0..4 {
                output.push(raw[(group + index) * channels + channel]);
            }
        }
    }
    output
}
