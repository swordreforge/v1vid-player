use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use crate::error::{Error, Result};

const DATA_OFFSET: u64 = 92;
const OUTPUT_RATE: u32 = 176_400;
const MAX_DSD_RATE: u32 = 11_289_600;

#[derive(Debug, Clone)]
pub struct DsfHeader {
    pub channels: usize,
    pub sample_rate: u32,
    pub sample_bits: u64,
    pub block_size: usize,
    pub metadata_offset: u64,
}

impl DsfHeader {
    pub fn read(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let mut header = [0u8; 92];
        file.read_exact(&mut header)
            .map_err(|_| Error::Audio("DSF: short header".into()))?;

        if &header[0..4] != b"DSD " || &header[28..32] != b"fmt " || &header[80..84] != b"data" {
            return Err(Error::Audio("DSF: unsupported container".into()));
        }

        let metadata_offset = u64::from_le_bytes(header[20..28].try_into().unwrap());
        let channels = u32::from_le_bytes(header[52..56].try_into().unwrap()) as usize;
        let sample_rate = u32::from_le_bytes(header[56..60].try_into().unwrap());
        let bits_per_sample = u32::from_le_bytes(header[60..64].try_into().unwrap());
        let sample_bits = u64::from_le_bytes(header[64..72].try_into().unwrap());
        let block_size = u32::from_le_bytes(header[72..76].try_into().unwrap()) as usize;

        if !(1..=2).contains(&channels) {
            return Err(Error::Audio(format!(
                "DSF: unsupported channel count {channels}"
            )));
        }

        if bits_per_sample != 1 {
            return Err(Error::Audio(format!(
                "DSF: unsupported bits per sample {bits_per_sample}"
            )));
        }

        if block_size == 0 || sample_bits == 0 {
            return Err(Error::Audio("DSF: empty stream".into()));
        }

        if !matches!(sample_rate, 2_822_400 | 5_644_800 | MAX_DSD_RATE) {
            return Err(Error::Audio(format!(
                "DSF: unsupported DSD rate {sample_rate}"
            )));
        }

        Ok(Self {
            channels,
            sample_rate,
            sample_bits,
            block_size,
            metadata_offset,
        })
    }

    pub fn duration_ms(&self) -> u64 {
        self.sample_bits.saturating_mul(1000) / self.sample_rate as u64
    }
}

pub struct DsfReader {
    file: BufReader<File>,
    channels: usize,
    sample_rate: u32,
    sample_bits: u64,
    block_size: usize,
    bits_read: u64,
    filters: Vec<ChannelFilter>,
}

pub struct DsfRawReader {
    file: BufReader<File>,
    channels: usize,
    sample_rate: u32,
    sample_bits: u64,
    block_size: usize,
    bits_read: u64,
}

impl DsfRawReader {
    pub fn open(path: &Path) -> Result<Self> {
        let header = DsfHeader::read(path)?;
        if !header.block_size.is_multiple_of(4) {
            return Err(Error::Audio(
                "DSF: block size is not a multiple of 4".into(),
            ));
        }

        let mut file = BufReader::new(File::open(path)?);
        file.seek(SeekFrom::Start(DATA_OFFSET))?;

        Ok(Self {
            file,
            channels: header.channels,
            sample_rate: header.sample_rate,
            sample_bits: header.sample_bits,
            block_size: header.block_size,
            bits_read: 0,
        })
    }

    pub fn duration_ms(&self) -> u64 {
        self.sample_bits.saturating_mul(1000) / self.sample_rate as u64
    }

    pub fn dsd_bytes_per_second(&self) -> u32 {
        self.sample_rate / 8
    }

    pub fn frame_rate(&self) -> u32 {
        self.sample_rate / 32
    }

    pub fn seek(&mut self, position_ms: u64) -> Result<()> {
        let bits = (position_ms as u128 * self.sample_rate as u128 / 1000) as u64;
        let bits = bits.min(self.sample_bits);
        let block_bits = (self.block_size * 8) as u64;
        let block_index = bits / block_bits;
        let offset = DATA_OFFSET + block_index * (self.channels * self.block_size) as u64;

        self.file.seek(SeekFrom::Start(offset))?;
        self.bits_read = block_index * block_bits;
        Ok(())
    }

    pub fn next_block(&mut self) -> Result<Option<Vec<u8>>> {
        if self.bits_read >= self.sample_bits {
            return Ok(None);
        }

        let block_bytes = self.channels * self.block_size;
        let mut block = vec![0u8; block_bytes];

        match self.file.read_exact(&mut block) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        }

        let mut output = Vec::with_capacity(block_bytes);
        for group in (0..self.block_size).step_by(4) {
            for channel in 0..self.channels {
                let start = channel * self.block_size + group;
                for index in 0..4 {
                    output.push(block[start + index].reverse_bits());
                }
            }
        }

        self.bits_read += (self.block_size * 8) as u64;
        Ok(Some(output))
    }
}

impl DsfReader {
    pub fn open(path: &Path) -> Result<Self> {
        let header = DsfHeader::read(path)?;
        let mut file = BufReader::new(File::open(path)?);
        file.seek(SeekFrom::Start(DATA_OFFSET))?;

        let filters = (0..header.channels)
            .map(|_| ChannelFilter::new(header.sample_rate))
            .collect();

        Ok(Self {
            file,
            channels: header.channels,
            sample_rate: header.sample_rate,
            sample_bits: header.sample_bits,
            block_size: header.block_size,
            bits_read: 0,
            filters,
        })
    }

    pub fn output_rate(&self) -> u32 {
        OUTPUT_RATE
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn duration_ms(&self) -> u64 {
        self.sample_bits.saturating_mul(1000) / self.sample_rate as u64
    }

    pub fn seek(&mut self, position_ms: u64) -> Result<()> {
        let bits = (position_ms as u128 * self.sample_rate as u128 / 1000) as u64;
        let bits = bits.min(self.sample_bits);
        let block_bits = (self.block_size * 8) as u64;
        let block_index = bits / block_bits;
        let offset = DATA_OFFSET + block_index * (self.channels * self.block_size) as u64;

        self.file.seek(SeekFrom::Start(offset))?;
        self.bits_read = block_index * block_bits;

        for filter in &mut self.filters {
            filter.reset();
        }

        Ok(())
    }

    pub fn next_pcm(&mut self) -> Result<Option<Vec<f32>>> {
        if self.bits_read >= self.sample_bits {
            return Ok(None);
        }

        let block_bytes = self.channels * self.block_size;
        let mut block = vec![0u8; block_bytes];

        match self.file.read_exact(&mut block) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        }

        let block_bits = (self.block_size * 8) as u64;
        let valid_bits = (self.sample_bits - self.bits_read).min(block_bits) as usize;

        let mut channels: Vec<Vec<f32>> = Vec::with_capacity(self.channels);
        for (channel, filter) in self.filters.iter_mut().enumerate() {
            let start = channel * self.block_size;
            let bytes = &block[start..start + self.block_size];
            channels.push(filter.process(bytes, valid_bits));
        }

        self.bits_read += valid_bits as u64;

        let frames = channels.iter().map(Vec::len).min().unwrap_or(0);
        let mut samples = Vec::with_capacity(frames * self.channels);

        for frame in 0..frames {
            for channel in &channels {
                samples.push(channel[frame]);
            }
        }

        Ok(Some(samples))
    }
}

/// DSDIFF (`.dff`) container, uncompressed DSD only.
///
/// Unlike DSF, the sound data is MSB-first and byte-interleaved (one byte per
/// channel in turn), and every chunk size is a 64-bit big-endian field.
#[derive(Debug, Clone)]
pub struct DffHeader {
    pub channels: usize,
    pub sample_rate: u32,
    /// Absolute offset of the first sound-data byte.
    pub data_offset: u64,
    /// Sound-data bytes per channel.
    pub bytes_per_channel: u64,
    /// Absolute offset of an embedded ID3v2 tag (`ID3 ` chunk), if present.
    pub id3_offset: Option<u64>,
}

impl DffHeader {
    pub fn read(path: &Path) -> Result<Self> {
        let mut file = BufReader::new(File::open(path)?);
        let file_len = file.get_ref().metadata()?.len();

        let mut form = [0u8; 16];
        file.read_exact(&mut form)
            .map_err(|_| Error::Audio("DSDIFF: short header".into()))?;
        if &form[0..4] != b"FRM8" || &form[12..16] != b"DSD " {
            return Err(Error::Audio("DSDIFF: unsupported container".into()));
        }

        let form_end = (12 + u64::from_be_bytes(form[4..12].try_into().unwrap())).min(file_len);

        let mut props: Option<(u32, usize)> = None;
        let mut data: Option<(u64, u64)> = None;
        let mut id3_offset = None;

        let mut position = 16u64;
        while position + 12 <= form_end {
            let (id, size) = read_chunk_header(&mut file, position)?;
            let body = position + 12;
            if body + size > form_end {
                return Err(Error::Audio("DSDIFF: chunk runs past the file".into()));
            }

            match &id {
                b"PROP" => props = Some(read_props(&mut file, body, size)?),
                b"DSD " => data = Some((body, size)),
                b"ID3 " => id3_offset = Some(body),
                _ => {}
            }

            position = body + size + (size & 1);
        }

        let (sample_rate, channels) =
            props.ok_or_else(|| Error::Audio("DSDIFF: no PROP chunk".into()))?;
        let (data_offset, data_len) =
            data.ok_or_else(|| Error::Audio("DSDIFF: no sound data".into()))?;

        if !(1..=2).contains(&channels) {
            return Err(Error::Audio(format!(
                "DSDIFF: unsupported channel count {channels}"
            )));
        }

        if !matches!(sample_rate, 2_822_400 | 5_644_800 | MAX_DSD_RATE) {
            return Err(Error::Audio(format!(
                "DSDIFF: unsupported DSD rate {sample_rate}"
            )));
        }

        if data_len == 0 || data_len % channels as u64 != 0 {
            return Err(Error::Audio(
                "DSDIFF: empty or misaligned sound data".into(),
            ));
        }

        Ok(Self {
            channels,
            sample_rate,
            data_offset,
            bytes_per_channel: data_len / channels as u64,
            id3_offset,
        })
    }

    pub fn duration_ms(&self) -> u64 {
        (self.bytes_per_channel * 8).saturating_mul(1000) / self.sample_rate as u64
    }
}

fn read_chunk_header(file: &mut BufReader<File>, position: u64) -> Result<([u8; 4], u64)> {
    file.seek(SeekFrom::Start(position))?;
    let mut chunk = [0u8; 12];
    file.read_exact(&mut chunk)
        .map_err(|_| Error::Audio("DSDIFF: truncated chunk header".into()))?;
    let id = [chunk[0], chunk[1], chunk[2], chunk[3]];
    let size = u64::from_be_bytes(chunk[4..12].try_into().unwrap());
    Ok((id, size))
}

/// Reads the `PROP` chunk and returns `(sample_rate, channels)`.
///
/// Only the `SND ` property set is accepted, with an uncompressed (`DSD `)
/// `CMPR`. DST-compressed DSDIFF needs a DST decoder this player does not have,
/// so it is refused rather than played as noise.
fn read_props(file: &mut BufReader<File>, body: u64, size: u64) -> Result<(u32, usize)> {
    if size < 4 {
        return Err(Error::Audio("DSDIFF: short PROP chunk".into()));
    }

    file.seek(SeekFrom::Start(body))?;
    let mut kind = [0u8; 4];
    file.read_exact(&mut kind)?;
    if &kind != b"SND " {
        return Err(Error::Audio(
            "DSDIFF: PROP is not a sound property set".into(),
        ));
    }

    let end = body + size;
    let mut position = body + 4;
    let mut sample_rate = None;
    let mut channels = None;

    while position + 12 <= end {
        let (id, length) = read_chunk_header(file, position)?;
        let inner = position + 12;
        if inner + length > end {
            return Err(Error::Audio("DSDIFF: PROP sub-chunk runs past PROP".into()));
        }

        match &id {
            b"FS  " if length >= 4 => {
                let mut value = [0u8; 4];
                file.seek(SeekFrom::Start(inner))?;
                file.read_exact(&mut value)?;
                sample_rate = Some(u32::from_be_bytes(value));
            }
            b"CHNL" if length >= 2 => {
                let mut value = [0u8; 2];
                file.seek(SeekFrom::Start(inner))?;
                file.read_exact(&mut value)?;
                channels = Some(u16::from_be_bytes(value) as usize);
            }
            b"CMPR" if length >= 4 => {
                let mut value = [0u8; 4];
                file.seek(SeekFrom::Start(inner))?;
                file.read_exact(&mut value)?;
                if &value != b"DSD " {
                    return Err(Error::Audio(
                        "DSDIFF: DST-compressed DSD is not supported".into(),
                    ));
                }
            }
            _ => {}
        }

        position = inner + length + (length & 1);
    }

    match (sample_rate, channels) {
        (Some(rate), Some(count)) => Ok((rate, count)),
        _ => Err(Error::Audio("DSDIFF: PROP lacks FS or CHNL".into())),
    }
}

/// Streams a DSDIFF file to 176.4 kHz PCM, the same path as [`DsfReader`].
pub struct DffReader {
    file: BufReader<File>,
    channels: usize,
    sample_rate: u32,
    data_offset: u64,
    bytes_per_channel: u64,
    bytes_read: u64,
    filters: Vec<ChannelFilter>,
}

/// Bytes per channel handed to the filters at a time.
const DFF_CHUNK_BYTES: u64 = 4096;

impl DffReader {
    pub fn open(path: &Path) -> Result<Self> {
        let header = DffHeader::read(path)?;
        let mut file = BufReader::new(File::open(path)?);
        file.seek(SeekFrom::Start(header.data_offset))?;

        let filters = (0..header.channels)
            .map(|_| ChannelFilter::new(header.sample_rate))
            .collect();

        Ok(Self {
            file,
            channels: header.channels,
            sample_rate: header.sample_rate,
            data_offset: header.data_offset,
            bytes_per_channel: header.bytes_per_channel,
            bytes_read: 0,
            filters,
        })
    }

    pub fn output_rate(&self) -> u32 {
        OUTPUT_RATE
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn duration_ms(&self) -> u64 {
        (self.bytes_per_channel * 8).saturating_mul(1000) / self.sample_rate as u64
    }

    pub fn seek(&mut self, position_ms: u64) -> Result<()> {
        let bits = (position_ms as u128 * self.sample_rate as u128 / 1000) as u64;
        let bytes = (bits / 8).min(self.bytes_per_channel);

        self.file.seek(SeekFrom::Start(
            self.data_offset + bytes * self.channels as u64,
        ))?;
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

        let take = (self.bytes_per_channel - self.bytes_read).min(DFF_CHUNK_BYTES) as usize;
        let mut raw = vec![0u8; take * self.channels];
        self.file.read_exact(&mut raw)?;

        let mut channels: Vec<Vec<f32>> = Vec::with_capacity(self.channels);
        for (channel, filter) in self.filters.iter_mut().enumerate() {
            // The filter reads each byte LSB-first, DSDIFF stores MSB-first.
            let bytes: Vec<u8> = raw
                .iter()
                .skip(channel)
                .step_by(self.channels)
                .map(|byte| byte.reverse_bits())
                .collect();
            channels.push(filter.process(&bytes, take * 8));
        }

        self.bytes_read += take as u64;

        let frames = channels.iter().map(Vec::len).min().unwrap_or(0);
        let mut samples = Vec::with_capacity(frames * self.channels);
        for frame in 0..frames {
            for channel in &channels {
                samples.push(channel[frame]);
            }
        }

        Ok(Some(samples))
    }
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

pub fn read_layout(path: &Path) -> Result<DsdLayout> {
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

pub fn open_raw(path: &Path) -> Result<Box<dyn DsdRawSource>> {
    if is_dff(path) {
        Ok(Box::new(DffRawReader::open(path)?))
    } else {
        Ok(Box::new(DsfRawReader::open(path)?))
    }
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
}

impl DffRawReader {
    pub fn open(path: &Path) -> Result<Self> {
        let header = DffHeader::read(path)?;
        if !header.bytes_per_channel.is_multiple_of(4) {
            return Err(Error::Audio(
                "DSDIFF: sound data is not a multiple of 4 bytes".into(),
            ));
        }

        let mut file = BufReader::new(File::open(path)?);
        file.seek(SeekFrom::Start(header.data_offset))?;

        Ok(Self {
            file,
            channels: header.channels,
            sample_rate: header.sample_rate,
            data_offset: header.data_offset,
            bytes_per_channel: header.bytes_per_channel,
            bytes_read: 0,
        })
    }

    pub fn seek(&mut self, position_ms: u64) -> Result<()> {
        let bits = (position_ms as u128 * self.sample_rate as u128 / 1000) as u64;
        // Land on a four-byte group so no channel's run is split.
        let bytes = ((bits / 8) / 4 * 4).min(self.bytes_per_channel);

        self.file.seek(SeekFrom::Start(
            self.data_offset + bytes * self.channels as u64,
        ))?;
        self.bytes_read = bytes;
        Ok(())
    }

    pub fn next_block(&mut self) -> Result<Option<Vec<u8>>> {
        if self.bytes_read >= self.bytes_per_channel {
            return Ok(None);
        }

        let take = (self.bytes_per_channel - self.bytes_read).min(DFF_CHUNK_BYTES) as usize;
        let mut raw = vec![0u8; take * self.channels];
        self.file.read_exact(&mut raw)?;

        let mut output = Vec::with_capacity(take * self.channels);
        for group in (0..take).step_by(4) {
            for channel in 0..self.channels {
                for index in 0..4 {
                    output.push(raw[(group + index) * self.channels + channel]);
                }
            }
        }

        self.bytes_read += take as u64;
        Ok(Some(output))
    }
}

struct ChannelFilter {
    stages: Vec<Stage>,
}

impl ChannelFilter {
    fn new(sample_rate: u32) -> Self {
        let ratio = sample_rate / OUTPUT_RATE;
        let factors = if ratio.is_multiple_of(8) {
            vec![8, ratio as usize / 8]
        } else {
            vec![ratio as usize]
        };

        let mut rate = sample_rate as f32;
        let mut stages = Vec::with_capacity(factors.len());

        for (index, factor) in factors.iter().enumerate() {
            let next_rate = rate / *factor as f32;
            let cutoff = if index + 1 == factors.len() {
                20_000.0
            } else {
                0.45 * next_rate / 2.0
            };
            let taps = if index == 0 { 191 } else { 127 };
            stages.push(Stage::new(design_lowpass(cutoff, rate, taps), *factor));
            rate = next_rate;
        }

        Self { stages }
    }

    fn reset(&mut self) {
        for stage in &mut self.stages {
            stage.reset();
        }
    }

    fn process(&mut self, bytes: &[u8], valid_bits: usize) -> Vec<f32> {
        let valid_bits = valid_bits.min(bytes.len() * 8);
        let decimation: usize = self.stages.iter().map(|stage| stage.factor).product();
        let mut output = Vec::with_capacity(valid_bits / decimation.max(1));

        for bit in 0..valid_bits {
            let byte = bytes[bit / 8];
            let value = if (byte >> (bit % 8)) & 1 == 1 {
                1.0
            } else {
                -1.0
            };

            let mut current = Some(value);
            for stage in &mut self.stages {
                let Some(input) = current.take() else {
                    break;
                };
                current = stage.push(input);
            }

            if let Some(value) = current {
                output.push(value);
            }
        }

        output
    }
}

struct Stage {
    taps: Vec<f32>,
    history: VecDeque<f32>,
    factor: usize,
    phase: usize,
}

impl Stage {
    fn new(taps: Vec<f32>, factor: usize) -> Self {
        Self {
            history: VecDeque::from(vec![0.0; taps.len()]),
            taps,
            factor,
            phase: 0,
        }
    }

    fn reset(&mut self) {
        self.history.clear();
        self.history
            .extend(std::iter::repeat_n(0.0, self.taps.len()));
        self.phase = 0;
    }

    fn push(&mut self, value: f32) -> Option<f32> {
        self.history.push_front(value);
        self.history.pop_back();

        if self.phase == 0 {
            let output = self
                .taps
                .iter()
                .zip(self.history.iter())
                .map(|(tap, sample)| tap * sample)
                .sum();
            self.phase = 1;
            Some(output)
        } else {
            self.phase += 1;
            if self.phase >= self.factor {
                self.phase = 0;
            }
            None
        }
    }
}

fn design_lowpass(cutoff: f32, sample_rate: f32, taps: usize) -> Vec<f32> {
    let middle = (taps - 1) as f32 / 2.0;
    let fc = (cutoff / sample_rate).clamp(0.0, 0.5);
    let beta = 8.6;
    let denominator = bessel_i0(beta);
    let mut coefficients = Vec::with_capacity(taps);
    let mut sum = 0.0;

    for index in 0..taps {
        let x = index as f32 - middle;
        let argument = 2.0 * std::f32::consts::PI * fc * x;
        let sinc = if x.abs() < 1e-6 {
            1.0
        } else {
            argument.sin() / argument
        };

        let ratio = 2.0 * index as f32 / (taps - 1) as f32 - 1.0;
        let window = bessel_i0(beta * (1.0 - ratio * ratio).max(0.0).sqrt()) / denominator;
        let value = 2.0 * fc * sinc * window;

        coefficients.push(value);
        sum += value;
    }

    if sum.abs() > f32::EPSILON {
        for value in &mut coefficients {
            *value /= sum;
        }
    }

    coefficients
}

fn bessel_i0(value: f32) -> f32 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let squared = value * value / 4.0;

    for order in 1..24 {
        term *= squared / (order * order) as f32;
        sum += term;
        if term.abs() < 1e-9 {
            break;
        }
    }

    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lowpass_has_unit_dc_gain() {
        for taps in [127, 191] {
            let coefficients = design_lowpass(20_000.0, 1_411_200.0, taps);
            let sum: f32 = coefficients.iter().sum();
            assert!((sum - 1.0).abs() < 1e-3);
        }
    }

    #[test]
    fn decimates_dsd_to_176400() {
        for (rate, ratio) in [(2_822_400u32, 16usize), (5_644_800, 32), (11_289_600, 64)] {
            let mut filter = ChannelFilter::new(rate);
            let output = filter.process(&[0xAA; 4096], 4096 * 8);
            let expected = 4096 * 8 / ratio;
            assert!(
                output.len().abs_diff(expected) <= 2,
                "rate {rate}: got {}, expected {expected}",
                output.len()
            );
        }
    }

    #[test]
    fn raw_reader_bit_reverses_and_interleaves() {
        let directory = std::env::temp_dir().join(format!("v1vid-dsf-raw-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("test.dsf");

        let mut header = vec![0u8; 92];
        header[0..4].copy_from_slice(b"DSD ");
        header[4..12].copy_from_slice(&28u64.to_le_bytes());
        header[12..20].copy_from_slice(&112u64.to_le_bytes());
        header[28..32].copy_from_slice(b"fmt ");
        header[32..40].copy_from_slice(&52u64.to_le_bytes());
        header[40..44].copy_from_slice(&1u32.to_le_bytes());
        header[52..56].copy_from_slice(&2u32.to_le_bytes());
        header[56..60].copy_from_slice(&2_822_400u32.to_le_bytes());
        header[60..64].copy_from_slice(&1u32.to_le_bytes());
        header[64..72].copy_from_slice(&32u64.to_le_bytes());
        header[72..76].copy_from_slice(&4u32.to_le_bytes());
        header[80..84].copy_from_slice(b"data");
        header[84..92].copy_from_slice(&20u64.to_le_bytes());

        let data = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];
        std::fs::write(&path, [header, data.to_vec()].concat()).unwrap();

        let mut reader = DsfRawReader::open(&path).unwrap();
        let block = reader.next_block().unwrap().unwrap();
        assert_eq!(block, vec![0x80, 0x40, 0xC0, 0x20, 0xA0, 0x60, 0xE0, 0x10]);
        assert!(reader.next_block().unwrap().is_none());

        let _ = std::fs::remove_dir_all(&directory);
    }

    /// Deterministic MSB-first DSD bits for `channels` channels.
    fn dsd_bits(channels: usize, bytes: usize) -> Vec<Vec<u8>> {
        let mut state = 0x1234_5678u32;
        (0..channels)
            .map(|_| {
                (0..bytes)
                    .map(|_| {
                        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        (state >> 24) as u8
                    })
                    .collect()
            })
            .collect()
    }

    /// DSDIFF bytes: MSB-first, byte-interleaved sound data, with the mandatory
    /// `FVER` and a spec-shaped `CMPR` (id, count byte, name).
    fn dff_bytes(bits: &[Vec<u8>], rate: u32, compression: &[u8; 4]) -> Vec<u8> {
        let channels = bits.len();
        let bytes = bits[0].len();

        let mut sound = Vec::with_capacity(bytes * channels);
        for index in 0..bytes {
            for channel in bits {
                sound.push(channel[index]);
            }
        }

        fn chunk(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
            let mut out = id.to_vec();
            out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
            out.extend_from_slice(payload);
            if payload.len() % 2 == 1 {
                out.push(0);
            }
            out
        }

        let mut channel_ids = (channels as u16).to_be_bytes().to_vec();
        for _ in 0..channels {
            channel_ids.extend_from_slice(b"SLFT");
        }

        let name = b"not compressed";
        let mut compression_payload = compression.to_vec();
        compression_payload.push(name.len() as u8);
        compression_payload.extend_from_slice(name);

        let mut prop = b"SND ".to_vec();
        prop.extend(chunk(b"FS  ", &rate.to_be_bytes()));
        prop.extend(chunk(b"CHNL", &channel_ids));
        prop.extend(chunk(b"CMPR", &compression_payload));

        let mut body = chunk(b"FVER", &0x0105_0000u32.to_be_bytes());
        body.extend(chunk(b"PROP", &prop));
        body.extend(chunk(b"DSD ", &sound));

        let mut file = b"FRM8".to_vec();
        file.extend_from_slice(&(body.len() as u64 + 4).to_be_bytes());
        file.extend_from_slice(b"DSD ");
        file.extend_from_slice(&body);
        file
    }

    /// The same bits as a DSF file: LSB-first, 4096-byte blocks per channel.
    fn dsf_bytes(bits: &[Vec<u8>], rate: u32) -> Vec<u8> {
        let channels = bits.len();
        let block = 4096usize;
        let bytes = bits[0].len();
        let sample_bits = (bytes * 8) as u64;

        let mut header = vec![0u8; 92];
        header[0..4].copy_from_slice(b"DSD ");
        header[4..12].copy_from_slice(&28u64.to_le_bytes());
        header[12..20].copy_from_slice(&92u64.to_le_bytes());
        header[28..32].copy_from_slice(b"fmt ");
        header[32..40].copy_from_slice(&52u64.to_le_bytes());
        header[40..44].copy_from_slice(&1u32.to_le_bytes());
        header[52..56].copy_from_slice(&(channels as u32).to_le_bytes());
        header[56..60].copy_from_slice(&rate.to_le_bytes());
        header[60..64].copy_from_slice(&1u32.to_le_bytes());
        header[64..72].copy_from_slice(&sample_bits.to_le_bytes());
        header[72..76].copy_from_slice(&(block as u32).to_le_bytes());
        header[80..84].copy_from_slice(b"data");
        header[84..92].copy_from_slice(&(12 + (bytes * channels) as u64).to_le_bytes());

        let mut file = header;
        for start in (0..bytes).step_by(block) {
            for channel in bits {
                file.extend(
                    channel[start..start + block]
                        .iter()
                        .map(|b| b.reverse_bits()),
                );
            }
        }
        file
    }

    /// One directory per test so cleanup in one test cannot remove another's files.
    fn write_temp(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let stem = name.trim_end_matches(".dff").trim_end_matches(".dsf");
        let directory =
            std::env::temp_dir().join(format!("v1vid-dsd-{}-{stem}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn dsdiff_raw_stream_matches_dsf_raw_stream() {
        let rate = 11_289_600;
        let bits = dsd_bits(2, 8192);

        let dff = write_temp("raw.dff", &dff_bytes(&bits, rate, b"DSD "));
        let dsf = write_temp("raw.dsf", &dsf_bytes(&bits, rate));

        let mut from_dff = DffRawReader::open(&dff).unwrap();
        let mut from_dsf = DsfRawReader::open(&dsf).unwrap();

        let mut dff_stream = Vec::new();
        while let Some(block) = from_dff.next_block().unwrap() {
            dff_stream.extend(block);
        }
        let mut dsf_stream = Vec::new();
        while let Some(block) = from_dsf.next_block().unwrap() {
            dsf_stream.extend(block);
        }

        assert_eq!(dff_stream.len(), 8192 * 2);
        assert_eq!(dff_stream, dsf_stream);

        let _ = std::fs::remove_dir_all(dff.parent().unwrap());
    }

    #[test]
    fn dsdiff_decodes_to_the_same_pcm_as_dsf() {
        let rate = 2_822_400;
        let bits = dsd_bits(2, 8192);

        let dff = write_temp("same.dff", &dff_bytes(&bits, rate, b"DSD "));
        let dsf = write_temp("same.dsf", &dsf_bytes(&bits, rate));

        let mut from_dff = DffReader::open(&dff).unwrap();
        let mut from_dsf = DsfReader::open(&dsf).unwrap();
        assert_eq!(from_dff.duration_ms(), from_dsf.duration_ms());

        let mut dff_pcm = Vec::new();
        while let Some(samples) = from_dff.next_pcm().unwrap() {
            dff_pcm.extend(samples);
        }
        let mut dsf_pcm = Vec::new();
        while let Some(samples) = from_dsf.next_pcm().unwrap() {
            dsf_pcm.extend(samples);
        }

        assert!(!dff_pcm.is_empty());
        assert_eq!(dff_pcm, dsf_pcm);

        let _ = std::fs::remove_dir_all(dff.parent().unwrap());
    }

    #[test]
    fn dsdiff_reads_the_header_and_refuses_dst() {
        let rate = 2_822_400;
        let bits = dsd_bits(2, 4096);

        let plain = write_temp("plain.dff", &dff_bytes(&bits, rate, b"DSD "));
        let header = DffHeader::read(&plain).unwrap();
        assert_eq!(header.channels, 2);
        assert_eq!(header.sample_rate, rate);
        assert_eq!(header.bytes_per_channel, 4096);
        assert_eq!(header.duration_ms(), 4096 * 8 * 1000 / rate as u64);

        let compressed = write_temp("dst.dff", &dff_bytes(&bits, rate, b"DST "));
        let error = DffHeader::read(&compressed).unwrap_err();
        assert!(error.to_string().contains("DST"), "{error}");

        let _ = std::fs::remove_dir_all(plain.parent().unwrap());
    }
}
