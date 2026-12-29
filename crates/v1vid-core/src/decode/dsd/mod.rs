//! DSD container readers (DSF/DSDIFF), raw passthrough sources and the
//! CIC + FIR decimator shared with the opt-in DSD rate converter.
//!
//! The public entry points are the same as before the split: headers and
//! PCM/raw readers from each container module are re-exported here so
//! `crate::decode::dsd::*` paths and the fuzz targets stay unchanged.

mod dff;
mod dsf;
mod filter;
mod readers;

pub use dff::{DffCompression, DffHeader, DstFrame};
pub use dsf::{DsfHeader, DsfRawReader, DsfReader};
pub use readers::{
    DffRawReader, DffReader, DsdLayout, DsdRawSource, open_raw, open_raw_with_layout, read_layout,
};

pub(super) use filter::ChannelFilter;
use readers::interleave;

/// Fixed PCM rate the DSD decimator targets.
pub(super) const OUTPUT_RATE: u32 = 176_400;
/// DSD rates the readers accept: 64, 128, 256, 512 and 1024 x 44.1 kHz.
///
/// The FIR path decimates all of them to 176.4 kHz PCM; native/DoP support is
/// decided later by the backend and the DAC.
pub(super) const DSD_RATES: [u32; 5] = [2_822_400, 5_644_800, 11_289_600, 22_579_200, 45_158_400];
/// Largest per-channel block a DSF header may declare.
///
/// Real files use 4096 bytes (some 8192). The field is a `u32` straight from
/// the file, and the readers allocate one block per channel up front, so a
/// forged 0xFFFF_FFFC would ask for gigabytes per block.
const MAX_DSF_BLOCK_SIZE: usize = 1 << 20;

#[cfg(test)]
mod tests;
