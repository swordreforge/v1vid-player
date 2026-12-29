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
//! - PC APE files are mono or stereo here; multichannel files are rejected
//!   explicitly instead of silently keeping only the first two channels.

use std::path::Path;

use oxideav_ape::decoder::ApeDecoder;
use oxideav_ape::file_header::FileInfo;

use crate::decode::mmap::MappedFile;
use crate::decode::ms_to_frames;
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

        validate_header(&info)?;

        if info.seek_table.len() > info.total_frames as usize {
            info.seek_table.truncate(info.total_frames as usize);
        }

        // Fail here rather than on the first frame: `from_parsed` is the
        // same validation every later frame decode performs.
        ApeDecoder::from_parsed(bytes, info.clone())
            .map_err(|error| Error::Audio(format!("ape: {error}")))?;

        if !matches!(info.channels, 1 | 2) {
            return Err(Error::Audio(format!(
                "ape: multichannel playback is not supported ({} channels)",
                info.channels
            )));
        }
        let channels = usize::from(info.channels);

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

    pub fn bit_depth(&self) -> u8 {
        self.bit_depth
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn duration_ms(&self) -> u64 {
        self.total_samples().saturating_mul(1000) / self.info.sample_rate.max(1) as u64
    }

    pub fn seek(&mut self, position_ms: u64) -> Result<()> {
        let target = ms_to_frames(position_ms, self.info.sample_rate).min(self.total_samples());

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

/// Reject headers the decoder itself accepts but cannot use safely.
///
/// `oxideav-ape` derives `audio_data_end()` as an unchecked `u64` sum of a
/// header-declared length and the parsed offset. A file is free to declare a
/// length that overflows it, which panics in a debug build (and, with
/// `overflow-checks = false`, wraps to a small value that the range check then
/// rejects). The declared length is also unrelated to the bytes actually in
/// the file, so a small file can claim gigabytes of frame data. Checking it
/// here means a malformed header is refused at open, before any frame decode.
fn validate_header(info: &FileInfo) -> Result<()> {
    if info.sample_rate == 0 {
        return Err(Error::Audio("ape: sample rate is zero".into()));
    }

    if info.channels == 0 {
        return Err(Error::Audio("ape: channel count is zero".into()));
    }

    if info.total_frames == 0 {
        return Err(Error::Audio("ape: header declares no frames".into()));
    }

    let declared_end = (info.audio_data_offset as u64)
        .checked_add(info.audio_data_len)
        .ok_or_else(|| Error::Audio("ape: frame data length overflows the offset".into()))?;

    if declared_end > info.data_len() as u64 {
        return Err(Error::Audio(format!(
            "ape: header declares {declared_end} bytes of frame data, file holds {}",
            info.data_len()
        )));
    }

    // `frame_byte_range` indexes `seek_table[i]`, and the last seek entry is
    // read as the next frame's start, so the table must cover every frame.
    if info.seek_table.len() < info.total_frames as usize {
        return Err(Error::Audio(
            "ape: seek table shorter than the frame count".into(),
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Found by the `ape` libFuzzer target: an 89-byte header whose declared
    /// frame-data length overflows `audio_data_end()`. Before `validate_header`
    /// this reached `oxideav-ape`'s unchecked `u64` add and panicked with
    /// "attempt to add with overflow" on the first frame decode.
    const OVERFLOWING_LENGTH: &[u8] = &[
        0x62, 0x4d, 0x41, 0x43, 0x20, 0x96, 0x0f, 0x00, 0x00, 0x34, 0x00, 0x00, 0x00, 0x18, 0x00,
        0x00, 0x00, 0x07, 0x00, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0x07, 0x00, 0x00, 0x00, 0xa5, 0x25, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5,
        0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 0xd0, 0x07, 0x00, 0x00, 0x00, 0x41, 0x43,
        0x20, 0x1e, 0x96, 0x0f, 0x00, 0x00, 0x38, 0x00, 0x00, 0x00, 0x18, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x1e, 0x96, 0x0f, 0x00, 0x00, 0x38, 0x04, 0x00, 0x00, 0x18, 0x00, 0x41,
    ];

    fn temp_file(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let directory =
            std::env::temp_dir().join(format!("v1vid-ape-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("clip.ape");
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn a_frame_length_that_overflows_the_offset_is_refused() {
        let path = temp_file("overflow", OVERFLOWING_LENGTH);
        let error = match ApeReader::open(&path) {
            Ok(_) => panic!("the overflowing header must be refused at open"),
            Err(error) => error.to_string(),
        };

        // Either guard is acceptable: what matters is that open fails instead
        // of reaching the frame decoder.
        assert!(
            error.contains("sample rate is zero")
                || error.contains("frame data length overflows")
                || error.contains("declares"),
            "unexpected error: {error}"
        );

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// A declared length larger than the file must not be trusted either: it
    /// would let a small file claim gigabytes of frame payload.
    #[test]
    fn a_frame_length_past_the_end_of_the_file_is_refused() {
        let seed =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/ape/synth-new-era.ape");
        let full = std::fs::read(&seed).unwrap();

        // Keep the header (the walk stops once it leaves the buffer, so a
        // truncation inside the frame payload is what reaches the length
        // check) but drop most of the payload the header claims.
        let bytes = &full[..full.len() * 3 / 4];

        let path = temp_file("past-end", bytes);
        assert!(ApeReader::open(&path).is_err());

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn multichannel_ape_is_rejected() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/audio_test/stereo_48k_16b.ape");
        let mut bytes = std::fs::read(&fixture).unwrap();
        bytes[52 + 18..52 + 20].copy_from_slice(&6u16.to_le_bytes());
        let path = temp_file("multichannel", &bytes);
        let error = match ApeReader::open(&path) {
            Ok(_) => panic!("multichannel APE must be rejected"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("multichannel"), "unexpected error: {error}");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// The tracked seed must keep opening, so the guard is not over-eager.
    #[test]
    fn the_tracked_seed_still_opens() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/ape/synth-new-era.ape");
        let reader = ApeReader::open(&path).unwrap();
        assert!(reader.sample_rate() > 0);
        assert!(reader.duration_ms() > 0);
    }
}
