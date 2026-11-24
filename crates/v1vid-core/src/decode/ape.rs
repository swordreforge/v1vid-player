//! Monkey's Audio (`.ape`) reader, built on `oxideav-ape`.
//!
//! The crate decodes a whole file from a `&[u8]`, so the reader maps the
//! file and re-binds a decoder per frame. An APE frame holds up to
//! 294,912 samples (about seven seconds at 44.1 kHz), so a seek lands on
//! the frame boundary and the remainder is dropped from the next decoded
//! frame, which keeps `seek` sample-accurate at the cost of one frame
//! decode.
//!
//! Two things about the format need handling here:
//! - Some encoders (the v3.99 files in this library among them) write a
//!   seek table with far more entries than there are frames. The decoder
//!   copies the table verbatim and later rejects the surplus entries as
//!   "outside frame payload", so the table is clamped to `total_frames`.
//! - PC APE files are mono or stereo in practice; a hypothetical
//!   multichannel file keeps its first two channels, matching `to_stereo`.

use std::path::Path;

use oxideav_ape::decoder::ApeDecoder;
use oxideav_ape::file_header::FileInfo;

use super::mmap::MappedFile;
use crate::error::{Error, Result};

pub struct ApeReader {
    map: MappedFile,
    info: FileInfo,
    /// Next frame to decode.
    frame_position: u32,
    /// Samples to drop at the start of the next decoded frame (after a seek).
    skip_samples: u64,
    channels: usize,
    bit_depth: u8,
}

impl ApeReader {
    pub fn open(path: &Path) -> Result<Self> {
        let map = MappedFile::open(path)?;
        let bytes = map.bytes()?;
        let mut info =
            FileInfo::parse(bytes).map_err(|error| Error::Audio(format!("ape: {error}")))?;


        if info.seek_table.len() > info.total_frames as usize {
            info.seek_table.truncate(info.total_frames as usize);
        }

        // Fail here rather than on the first frame: `from_parsed` is the
        // same validation every later frame decode performs.
        ApeDecoder::from_parsed(bytes, info.clone())
            .map_err(|error| Error::Audio(format!("ape: {error}")))?;

        let channels = usize::from(info.channels).clamp(1, 2);

        Ok(Self {
            map,
            bit_depth: info.bits_per_sample.min(32) as u8,
            channels,
            info,
            frame_position: 0,
            skip_samples: 0,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.info.sample_rate
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn duration_ms(&self) -> u64 {
        self.total_samples().saturating_mul(1000) / self.info.sample_rate.max(1) as u64
    }

    pub fn seek(&mut self, position_ms: u64) -> Result<()> {
        let target = (position_ms as u128 * self.info.sample_rate as u128 / 1000) as u64;
        let target = target.min(self.total_samples());

        if target >= self.total_samples() {
            self.frame_position = self.info.total_frames;
            self.skip_samples = 0;
            return Ok(());
        }

        let frame_samples = u64::from(self.info.blocks_per_frame).max(1);
        self.frame_position = (target / frame_samples) as u32;
        self.skip_samples = target % frame_samples;
        Ok(())
    }

    pub fn next_pcm(&mut self) -> Result<Option<Vec<f32>>> {
        if self.frame_position >= self.info.total_frames {
            return Ok(None);
        }

        let decoder = ApeDecoder::from_parsed(self.map.bytes()?, self.info.clone())
            .map_err(|error| Error::Audio(format!("ape: {error}")))?;
        let frame = self.frame_position;
        self.frame_position += 1;

        let planes = decoder
            .decode_frame_pcm(frame)
            .map_err(|error| Error::Audio(format!("ape: {error}")))?;

        let scale = (1u64 << self.bit_depth.saturating_sub(1).min(31)) as f32;
        let planes = &planes[..planes.len().min(self.channels)];
        let frames = planes.iter().map(Vec::len).min().unwrap_or(0);

        let mut samples = Vec::with_capacity(frames * planes.len());
        for index in 0..frames {
            for plane in planes {
                samples.push(plane[index] as f32 / scale);
            }
        }

        if self.skip_samples > 0 {
            let dropped = (self.skip_samples as usize).min(frames);
            samples.drain(..dropped * planes.len());
            self.skip_samples -= dropped as u64;
        }

        Ok(Some(samples))
    }

    fn total_samples(&self) -> u64 {
        self.info.total_blocks()
    }
}
