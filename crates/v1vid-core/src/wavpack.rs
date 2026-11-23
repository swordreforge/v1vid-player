//! WavPack (`.wv`) reader, built on the block layer of `oxideav-wavpack`.
//!
//! Whole-file entry points are unusable here (a single-file album in this
//! library is 1.9 GB), so the reader does what a WavPack decoder is meant
//! to do: walk the self-describing 32-byte block headers once to build a
//! sample-accurate index, then parse and decode one block at a time.
//! Decoding is bit-exact against the reference decoder.
//!
//! Scope choices:
//! - A hybrid stream without its `.wvc` correction file decodes to the
//!   lossy base stream; the correction file is never read.
//! - DSD payloads (sub-block `0x0e`) have no decoder here and are
//!   rejected instead of being played as noise.
//! - Multichannel sets keep only the first member, i.e. the front
//!   left/right pair — the same >2-channel truncation `to_stereo` applies
//!   to every other codec.

use std::path::Path;

use oxideav_wavpack::{SetEntry, StreamIndex, SubBlockId, parse_block, parse_block_header};

use crate::error::{Error, Result};
use crate::mmap::MappedFile;

const MAGIC: [u8; 4] = *b"wvpk";
const HEADER_LEN: usize = 32;
/// WavPack 5 carries DSD bitstreams under this metadata sub-block.
const DSD_SUB_BLOCK: u8 = 0x0e;

pub struct WavpackReader {
    map: MappedFile,
    index: StreamIndex,
    /// Next member set to decode from.
    set_position: usize,
    /// Frames to drop at the start of the next decoded set (after a seek).
    skip_frames: u64,
    sample_rate: u32,
    channels: usize,
    bit_depth: u8,
    float: bool,
}

impl WavpackReader {
    pub fn open(path: &Path) -> Result<Self> {
        let map = MappedFile::open(path)?;
        let bytes = map.bytes()?;
        let audio_end = audio_region_end(bytes)?;

        let index = StreamIndex::scan(&bytes[..audio_end])
            .map_err(|error| Error::Audio(format!("wavpack: {error}")))?;

        let first = index
            .sets()
            .first()
            .ok_or_else(|| Error::Audio("wavpack: no audio blocks".into()))?;
        let entry = &index.entries()[first.member_entries()[0]];
        let (block, _) = parse_block(&bytes[entry.byte_range()])
            .map_err(|error| Error::Audio(format!("wavpack: {error}")))?;

        if block
            .sub_blocks()
            .iter()
            .any(|sub| sub.id == SubBlockId::Unknown(DSD_SUB_BLOCK))
        {
            return Err(Error::Audio(
                "wavpack: DSD streams are not supported".into(),
            ));
        }

        let sample_rate = block
            .sample_rate()
            .map_err(|error| Error::Audio(format!("wavpack: {error}")))?
            .ok_or_else(|| Error::Audio("wavpack: unknown sample rate".into()))?;
        let channels = entry.member_channels();
        let bit_depth = block.flags().effective_bit_depth();
        let float = block.is_float();

        Ok(Self {
            map,
            index,
            set_position: 0,
            skip_frames: 0,
            sample_rate,
            channels,
            bit_depth,
            float,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn duration_ms(&self) -> u64 {
        self.total_frames().saturating_mul(1000) / self.sample_rate.max(1) as u64
    }

    pub fn seek(&mut self, position_ms: u64) -> Result<()> {
        let target = (position_ms as u128 * self.sample_rate as u128 / 1000) as u64;
        let target = target.min(self.total_frames());
        let sets = self.index.sets();

        match sets.iter().position(|set| set.contains_frame(target)) {
            Some(position) => {
                self.skip_frames = target - set_start(&sets[position]);
                self.set_position = position;
            }
            None => {
                // Past the end of the audio (or in a gap between sets):
                // resume at the first set that starts after the target.
                self.set_position = sets
                    .iter()
                    .position(|set| set_start(set) > target)
                    .unwrap_or(sets.len());
                self.skip_frames = 0;
            }
        }

        Ok(())
    }

    pub fn next_pcm(&mut self) -> Result<Option<Vec<f32>>> {
        loop {
            let Some(range) = self
                .index
                .sets()
                .get(self.set_position)
                .map(|set| self.index.entries()[set.member_entries()[0]].byte_range())
            else {
                return Ok(None);
            };

            let mut samples = {
                let bytes = self.map.bytes()?;
                let (block, _) = parse_block(&bytes[range])
                    .map_err(|error| Error::Audio(format!("wavpack: {error}")))?;
                decode_block(&block, self.bit_depth, self.float)?
            };
            self.set_position += 1;

            if self.skip_frames > 0 {
                let frames = samples.len() / self.channels.max(1);
                let dropped = (self.skip_frames as usize).min(frames);
                samples.drain(..dropped * self.channels.max(1));
                self.skip_frames -= dropped as u64;
            }

            if !samples.is_empty() {
                return Ok(Some(samples));
            }
        }
    }

    fn total_frames(&self) -> u64 {
        self.index
            .sets()
            .last()
            .map(SetEntry::end_frame)
            .unwrap_or(0)
    }
}

fn set_start(set: &SetEntry) -> u64 {
    u64::from(set.first_frame)
}

fn decode_block(
    block: &oxideav_wavpack::WavPackBlock<'_>,
    bit_depth: u8,
    float: bool,
) -> Result<Vec<f32>> {
    if float {
        return block
            .decode_samples_f32()
            .map_err(|error| Error::Audio(format!("wavpack: {error}")));
    }

    let samples = block
        .decode_samples()
        .map_err(|error| Error::Audio(format!("wavpack: {error}")))?;
    // `decode_samples` already applied the block's left shift, so the
    // values fill the declared bit depth exactly.
    let scale = (1u64 << bit_depth.saturating_sub(1).min(31)) as f32;

    Ok(samples
        .iter()
        .map(|&sample| sample as f32 / scale)
        .collect())
}

/// Byte offset just past the last `wvpk` block.
///
/// `StreamIndex::scan` insists on covering its whole buffer, so a trailing
/// APEv2 tag has to be cut off first; the walk itself only reads the fixed
/// header of each block and jumps over the payload, which keeps the cost
/// down to one short read per block.
fn audio_region_end(map: &[u8]) -> Result<usize> {
    let mut offset = 0usize;

    while offset + HEADER_LEN <= map.len() {
        if map[offset..offset + MAGIC.len()] != MAGIC {
            break;
        }

        let (header, _) = parse_block_header(&map[offset..])
            .map_err(|error| Error::Audio(format!("wavpack: {error}")))?;
        let length = 8 + header.ck_size as usize;

        if offset + length > map.len() {
            return Err(Error::Audio("wavpack: truncated block".into()));
        }

        offset += length;
    }

    if offset == 0 {
        return Err(Error::Audio("wavpack: no blocks found".into()));
    }

    Ok(offset)
}
