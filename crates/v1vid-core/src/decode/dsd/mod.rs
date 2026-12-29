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

use symphonia::core::audio::Position;

/// Maximum channel count accepted for raw DSDIFF (aligned with the other
/// strict multichannel bounds); DST is limited to six by the decoder.
pub(super) const MAX_DFF_CHANNELS: usize = 8;
pub(super) const MAX_DFF_DST_CHANNELS: usize = 6;

/// Channel order defined by a Sony DSF `channel type` value.
pub(crate) fn dsf_channel_positions(channel_type: u32) -> Option<&'static [Position]> {
    Some(match channel_type {
        1 => &[Position::FRONT_CENTER],
        2 => &[Position::FRONT_LEFT, Position::FRONT_RIGHT],
        3 => &[
            Position::FRONT_LEFT,
            Position::FRONT_RIGHT,
            Position::FRONT_CENTER,
        ],
        4 => &[
            Position::FRONT_LEFT,
            Position::FRONT_RIGHT,
            Position::REAR_LEFT,
            Position::REAR_RIGHT,
        ],
        5 => &[
            Position::FRONT_LEFT,
            Position::FRONT_RIGHT,
            Position::FRONT_CENTER,
            Position::LFE1,
        ],
        6 => &[
            Position::FRONT_LEFT,
            Position::FRONT_RIGHT,
            Position::FRONT_CENTER,
            Position::REAR_LEFT,
            Position::REAR_RIGHT,
        ],
        7 => &[
            Position::FRONT_LEFT,
            Position::FRONT_RIGHT,
            Position::FRONT_CENTER,
            Position::LFE1,
            Position::REAR_LEFT,
            Position::REAR_RIGHT,
        ],
        _ => return None,
    })
}

/// Maps a DSDIFF 1.5 predefined channel identifier to a speaker position.
/// Context-specific `C000`..`C999` identifiers have no speaker meaning.
pub(crate) fn dff_named_position(id: [u8; 4]) -> Option<Position> {
    match &id {
        b"SLFT" | b"MLFT" => Some(Position::FRONT_LEFT),
        b"SRGT" | b"MRGT" => Some(Position::FRONT_RIGHT),
        b"C   " => Some(Position::FRONT_CENTER),
        b"LFE " => Some(Position::LFE1),
        b"LS  " => Some(Position::REAR_LEFT),
        b"RS  " => Some(Position::REAR_RIGHT),
        _ => None,
    }
}

/// Whether a DSDIFF channel identifier is one of the context-specific
/// `C000`..`C999` names defined by the format.
pub(crate) fn dff_is_context_id(id: [u8; 4]) -> bool {
    id[0] == b'C' && id[1..].iter().all(u8::is_ascii_digit)
}

/// Validates and orders the channel layout for multichannel DSDIFF PCM
/// playback; mono/stereo need no downmix and return an empty layout.
pub(super) fn dff_channel_layout(
    ids: &[[u8; 4]],
) -> std::result::Result<Vec<Position>, &'static str> {
    if ids.len() <= 2 {
        return Ok(Vec::new());
    }
    let mut positions = Vec::with_capacity(ids.len());
    for id in ids {
        let Some(position) = dff_named_position(*id) else {
            return Err("multichannel DSDIFF uses an unrecognized or context-specific channel ID");
        };
        if positions.contains(&position) {
            return Err("multichannel DSDIFF repeats a speaker position");
        }
        positions.push(position);
    }
    if !positions.contains(&Position::FRONT_LEFT) || !positions.contains(&Position::FRONT_RIGHT) {
        return Err("multichannel DSDIFF layout has no front left/right pair");
    }
    Ok(positions)
}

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
