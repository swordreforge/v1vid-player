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
}
