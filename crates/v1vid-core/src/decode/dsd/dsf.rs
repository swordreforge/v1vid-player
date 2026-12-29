use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use symphonia::core::audio::Position;

use crate::decode::dsd::filter::ChannelFilter;
use crate::decode::dsd::{
    DSD_RATES, MAX_DSF_BLOCK_SIZE, OUTPUT_RATE, dsf_channel_positions, interleave,
};
use crate::decode::ms_to_frames;
use crate::error::{Error, Result};

const DATA_OFFSET: u64 = 92;

#[derive(Debug, Clone)]
pub struct DsfHeader {
    pub channels: usize,
    pub sample_rate: u32,
    pub sample_bits: u64,
    pub block_size: usize,
    pub metadata_offset: u64,
    pub(super) channel_type: u32,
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
        let channel_type = u32::from_le_bytes(header[48..52].try_into().unwrap());
        let channels = u32::from_le_bytes(header[52..56].try_into().unwrap()) as usize;
        let sample_rate = u32::from_le_bytes(header[56..60].try_into().unwrap());
        let bits_per_sample = u32::from_le_bytes(header[60..64].try_into().unwrap());
        let sample_bits = u64::from_le_bytes(header[64..72].try_into().unwrap());
        let block_size = u32::from_le_bytes(header[72..76].try_into().unwrap()) as usize;

        let layout = dsf_channel_positions(channel_type)
            .ok_or_else(|| Error::Audio(format!("DSF: unsupported channel type {channel_type}")))?;
        if channels != layout.len() {
            return Err(Error::Audio(format!(
                "DSF: channel type {channel_type} expects {} channels, file has {channels}",
                layout.len()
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

        if !block_size.is_multiple_of(4) {
            return Err(Error::Audio(
                "DSF: block size is not a multiple of 4".into(),
            ));
        }

        if block_size > MAX_DSF_BLOCK_SIZE {
            return Err(Error::Audio(format!(
                "DSF: block size {block_size} exceeds the supported maximum"
            )));
        }

        if !DSD_RATES.contains(&sample_rate) {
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
            channel_type,
        })
    }

    pub fn duration_ms(&self) -> u64 {
        self.sample_bits.saturating_mul(1000) / self.sample_rate as u64
    }
}

pub struct DsfReader {
    file: BufReader<File>,
    source_channels: usize,
    channels: usize,
    sample_rate: u32,
    sample_bits: u64,
    block_size: usize,
    bits_read: u64,
    filters: Vec<ChannelFilter>,
    /// Ordered speaker layout for multichannel files that downmix to stereo.
    layout: Option<Vec<Position>>,
    /// Reused input and per-channel filter outputs, one block at a time.
    block: Vec<u8>,
    channel_pcm: Vec<Vec<f32>>,
}

pub struct DsfRawReader {
    file: BufReader<File>,
    channels: usize,
    sample_rate: u32,
    sample_bits: u64,
    block_size: usize,
    bits_read: u64,
    /// Reused input block; only the output handed to the caller is allocated.
    block: Vec<u8>,
}

impl DsfRawReader {
    pub fn open(path: &Path) -> Result<Self> {
        let header = DsfHeader::read(path)?;
        Self::from_header(path, header)
    }

    pub(super) fn from_header(path: &Path, header: DsfHeader) -> Result<Self> {
        let mut file = BufReader::new(File::open(path)?);
        file.seek(SeekFrom::Start(DATA_OFFSET))?;

        Ok(Self {
            file,
            channels: header.channels,
            sample_rate: header.sample_rate,
            sample_bits: header.sample_bits,
            block_size: header.block_size,
            bits_read: 0,
            block: Vec::new(),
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
        let bits = ms_to_frames(position_ms, self.sample_rate).min(self.sample_bits);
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
        self.block.resize(block_bytes, 0);

        match self.file.read_exact(&mut self.block) {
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
                    output.push(self.block[start + index].reverse_bits());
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

        let layout = if header.channels > 2 {
            Some(
                dsf_channel_positions(header.channel_type)
                    .ok_or_else(|| {
                        Error::Audio(format!(
                            "DSF: unsupported channel type {}",
                            header.channel_type
                        ))
                    })?
                    .to_vec(),
            )
        } else {
            None
        };
        let output_channels = if layout.is_some() { 2 } else { header.channels };
        let filters = (0..header.channels)
            .map(|_| ChannelFilter::new(header.sample_rate))
            .collect();

        Ok(Self {
            file,
            source_channels: header.channels,
            channels: output_channels,
            sample_rate: header.sample_rate,
            sample_bits: header.sample_bits,
            block_size: header.block_size,
            bits_read: 0,
            filters,
            layout,
            block: vec![0u8; header.channels * header.block_size],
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
        self.sample_bits.saturating_mul(1000) / self.sample_rate as u64
    }

    pub fn seek(&mut self, position_ms: u64) -> Result<()> {
        let bits = ms_to_frames(position_ms, self.sample_rate).min(self.sample_bits);
        let block_bits = (self.block_size * 8) as u64;
        let block_index = bits / block_bits;
        let offset = DATA_OFFSET + block_index * (self.source_channels * self.block_size) as u64;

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

        match self.file.read_exact(&mut self.block) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        }

        let block_bits = (self.block_size * 8) as u64;
        let valid_bits = (self.sample_bits - self.bits_read).min(block_bits) as usize;
        self.bits_read += valid_bits as u64;

        {
            let Self {
                filters,
                block,
                channel_pcm,
                block_size,
                ..
            } = self;
            for (channel, filter) in filters.iter_mut().enumerate() {
                let start = channel * *block_size;
                let bytes = &block[start..start + *block_size];
                filter.process_into(bytes, valid_bits, &mut channel_pcm[channel]);
            }
        }

        let samples = interleave(&self.channel_pcm, self.source_channels);
        if let Some(layout) = &self.layout {
            let stereo = crate::downmix::downmix_positions_to_stereo(&samples, layout)
                .map_err(|message| Error::Audio(format!("DSF: {message}")))?;
            Ok(Some(stereo))
        } else {
            Ok(Some(samples))
        }
    }
}
