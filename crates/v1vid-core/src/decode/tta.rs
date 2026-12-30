//! True Audio (`.tta`) reader, built on `oxideav-tta`.
//!
//! `oxideav-tta` decodes one independently decodable frame at a time from a
//! complete byte buffer. The reader keeps the file mapped and calls its
//! frame-primitive directly, so memory stays bounded by the file mapping (not
//! an extra decoded copy) and a seek lands on the containing frame. TTA1 is
//! integer PCM 16–24-bit; format 2 (password-protected) and format 3 (float)
//! are rejected, and multichannel playback is rejected because the TTA1
//! header carries no speaker layout (the audio-test layer still analyses all
//! channels per-channel).

use std::path::Path;

use oxideav_tta::{Decoder, FrameDescriptor, StreamHeader, decode_frame};

use crate::decode::mmap::MappedFile;
use crate::decode::ms_to_frames;
use crate::error::{Error, Result};

pub struct TtaReader {
    map: MappedFile,
    header: StreamHeader,
    frames: Vec<FrameDescriptor>,
    seekable: bool,
    /// Next frame to decode.
    frame_position: usize,
    /// Samples to drop at the start of the next decoded frame (after a seek).
    skip_samples: u64,
    channels: usize,
    bit_depth: u8,
}

impl TtaReader {
    pub fn open(path: &Path) -> Result<Self> {
        let map = MappedFile::open(path)?;
        let bytes = map.bytes()?;
        let decoder = Decoder::new(bytes).map_err(|error| Error::Audio(format!("tta: {error}")))?;
        let header = decoder.header;
        let frames = decoder.frames.clone();
        let seekable = decoder.seek_table_crc_ok;
        drop(decoder);

        if !matches!(header.channels, 1 | 2) {
            return Err(Error::Audio(format!(
                "tta: multichannel playback is not supported ({} channels)",
                header.channels
            )));
        }
        if !(16..=24).contains(&header.bits_per_sample) {
            return Err(Error::Audio(format!(
                "tta: unsupported bits per sample {}",
                header.bits_per_sample
            )));
        }
        if header.sample_rate == 0 || header.regular_frame_samples() == 0 {
            return Err(Error::Audio("tta: invalid sample rate".into()));
        }
        for (index, frame) in frames.iter().enumerate() {
            let start = usize::try_from(frame.file_offset)
                .map_err(|_| Error::Audio(format!("tta: frame {index} offset is invalid")))?;
            let end = usize::try_from(frame.disk_size)
                .ok()
                .and_then(|len| start.checked_add(len))
                .ok_or_else(|| Error::Audio(format!("tta: frame {index} range overflows")))?;
            if frame.disk_size < 4
                || frame.sample_count == 0
                || end > bytes.len()
                || frame.is_last != (index + 1 == frames.len())
            {
                return Err(Error::Audio(format!(
                    "tta: frame {index} is outside the file or malformed"
                )));
            }
        }
        Ok(Self {
            map,
            channels: usize::from(header.channels),
            bit_depth: header.bits_per_sample as u8,
            header,
            frames,
            seekable,
            frame_position: 0,
            skip_samples: 0,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.header.sample_rate
    }

    pub fn bit_depth(&self) -> u8 {
        self.bit_depth
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn duration_ms(&self) -> u64 {
        u64::from(self.header.total_samples).saturating_mul(1_000)
            / u64::from(self.header.sample_rate.max(1))
    }

    pub fn seek(&mut self, position_ms: u64) -> Result<()> {
        let total = u64::from(self.header.total_samples);
        let target = ms_to_frames(position_ms, self.header.sample_rate).min(total);
        if target >= total {
            self.frame_position = self.frames.len();
            self.skip_samples = 0;
            return Ok(());
        }
        if target == 0 {
            self.frame_position = 0;
            self.skip_samples = 0;
            return Ok(());
        }
        if !self.seekable {
            return Err(Error::Audio(
                "tta: seek table CRC is invalid; this stream is linear-only".into(),
            ));
        }
        let regular = u64::from(self.header.regular_frame_samples());
        if regular == 0 {
            return Err(Error::Audio("tta: invalid frame geometry".into()));
        }
        let frame_index = usize::try_from(target / regular)
            .map_err(|_| Error::Audio("tta: seek frame index overflow".into()))?;
        if frame_index >= self.frames.len() {
            return Err(Error::Audio("tta: seek is outside the frame table".into()));
        }
        self.frame_position = frame_index;
        self.skip_samples = target % regular;
        Ok(())
    }

    pub fn next_pcm(&mut self) -> Result<Option<Vec<f32>>> {
        let Some(frame) = self.frames.get(self.frame_position).copied() else {
            return Ok(None);
        };
        self.frame_position += 1;

        let bytes = self.map.bytes()?;
        let start = frame.file_offset as usize;
        let end = start
            .checked_add(frame.disk_size as usize)
            .filter(|end| *end <= bytes.len())
            .ok_or_else(|| {
                Error::Audio(format!(
                    "tta: frame {} is truncated",
                    self.frame_position - 1
                ))
            })?;
        let decoded = decode_frame(&self.header, &frame, &bytes[start..end])
            .map_err(|error| Error::Audio(format!("tta: frame decode: {error}")))?;
        let expected = frame.sample_count as usize * self.channels;
        if decoded.len() != expected {
            return Err(Error::Audio(format!(
                "tta: frame decoded {} samples, expected {expected}",
                decoded.len()
            )));
        }

        let scale = (1u64 << (u32::from(self.bit_depth) - 1)) as f32;
        let mut samples = Vec::with_capacity(decoded.len());
        for chunk in decoded.chunks_exact(self.channels) {
            for &sample in chunk {
                samples.push(sample as f32 / scale);
            }
        }
        if self.skip_samples > 0 {
            let frames = samples.len() / self.channels;
            let dropped = (self.skip_samples as usize).min(frames);
            samples.drain(..dropped * self.channels);
            self.skip_samples -= dropped as u64;
        }
        Ok(Some(samples))
    }
}

/// IEEE 802.3 CRC-32 used by TTA1 headers, seek tables and frame trailers.
pub(crate) fn crc32_ieee(data: &[u8]) -> u32 {
    const fn table() -> [u32; 256] {
        let mut table = [0u32; 256];
        let mut index = 0usize;
        while index < 256 {
            let mut value = index as u32;
            let mut bit = 0;
            while bit < 8 {
                value = if value & 1 != 0 {
                    0xedb8_8320 ^ (value >> 1)
                } else {
                    value >> 1
                };
                bit += 1;
            }
            table[index] = value;
            index += 1;
        }
        table
    }
    const CRC_TABLE: [u32; 256] = table();
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc = CRC_TABLE[((crc ^ u32::from(byte)) & 0xff) as usize] ^ (crc >> 8);
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expected_plane(frames: usize, channels: usize, bits: u32) -> Vec<i32> {
        let mut state = 0x1234_5678u32;
        let mut out = Vec::with_capacity(frames * channels);
        for _ in 0..frames {
            for _ in 0..channels {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let value = match bits {
                    16 => (state >> 16) as i32 - 0x8000,
                    24 => (state >> 8) as i32 - 0x80_0000,
                    _ => unreachable!(),
                };
                out.push(value);
            }
        }
        out
    }

    #[test]
    fn decodes_frames_seeks_and_rejects_multichannel() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audio_test");
        let mut reader = TtaReader::open(&root.join("tta_22k_16b_stereo.tta")).unwrap();
        assert_eq!(reader.sample_rate(), 22_050);
        assert_eq!(reader.bit_depth(), 16);
        assert_eq!(reader.channels(), 2);
        assert_eq!(reader.duration_ms(), 1_200);
        let expected = expected_plane(26_460, 2, 16);
        let scale = 32_768.0f32;
        let first = reader.next_pcm().unwrap().unwrap();
        assert_eq!(first.len(), 23_040 * 2);
        for (index, &sample) in expected[..first.len()].iter().enumerate() {
            let decoded = first[index];
            assert_eq!(decoded, sample as f32 / scale, "sample {index}");
        }

        reader.seek(1_100).unwrap();
        let tail = reader.next_pcm().unwrap().unwrap();
        let start = 1_100 * 22_050 / 1_000;
        assert_eq!(tail.len(), (26_460 - start) * 2);
        for (index, &sample) in expected[start * 2..].iter().enumerate() {
            assert_eq!(tail[index], sample as f32 / scale, "tail sample {index}");
        }
        assert!(reader.next_pcm().unwrap().is_none());

        let mut routed = crate::decode::Reader::open(&root.join("tta_22k_16b_stereo.tta")).unwrap();
        routed.set_target_rate(22_050);
        assert_eq!(routed.rate(), 22_050);
        assert_eq!(routed.output_bits(), 16);
        let block = routed.next_audio().unwrap().expect("routed TTA block");
        assert_eq!(block.channels, 2);
        assert!(!block.mono);
        assert_eq!(block.samples.len(), 23_040 * 2);
        assert_eq!(block.samples[0], expected[0] as f32 / scale);
        routed.seek(1_100).unwrap();
        let after = routed.next_audio().unwrap().expect("routed TTA tail");
        let routed_start = 1_100 * 22_050 / 1_000;
        assert_eq!(after.samples.len(), (26_460 - routed_start) * 2);
        assert_eq!(after.samples[0], expected[routed_start * 2] as f32 / scale);
        assert!(routed.next_audio().unwrap().is_none());

        let mut mono = TtaReader::open(&root.join("tta_48k_24b_mono.tta")).unwrap();
        assert_eq!(mono.bit_depth(), 24);
        assert_eq!(mono.channels(), 1);
        let samples = mono.next_pcm().unwrap().unwrap();
        let expected_24 = expected_plane(24_000, 1, 24);
        assert_eq!(samples.len(), 24_000);
        assert_eq!(samples[0], expected_24[0] as f32 / 8_388_608.0);
        assert_eq!(samples[1], expected_24[1] as f32 / 8_388_608.0);

        let error = match TtaReader::open(&root.join("tta_51_48k_16b.tta")) {
            Ok(_) => panic!("multichannel TTA playback must be rejected"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("multichannel"), "unexpected error: {error}");
    }

    #[test]
    fn rejects_format2_and_refuses_seek_with_bad_seek_crc() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audio_test");
        let base = std::fs::read(root.join("tta_22k_16b_stereo.tta")).unwrap();
        let directory =
            std::env::temp_dir().join(format!("v1vid-tta-decode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();

        let mut format2 = base.clone();
        format2[4..6].copy_from_slice(&2u16.to_le_bytes());
        let crc = crc32_ieee(&format2[..18]);
        format2[18..22].copy_from_slice(&crc.to_le_bytes());
        let format2_path = directory.join("format2.tta");
        std::fs::write(&format2_path, &format2).unwrap();
        let error = match TtaReader::open(&format2_path) {
            Ok(_) => panic!("format 2 TTA playback must be rejected"),
            Err(error) => error.to_string(),
        };
        assert!(
            error.contains("password") || error.contains("format=2"),
            "unexpected error: {error}"
        );

        let total = u32::from_le_bytes(base[14..18].try_into().unwrap());
        let rate = u32::from_le_bytes(base[10..14].try_into().unwrap());
        let regular = (u64::from(rate) * 256 / 245) as u32;
        let frame_count = total / regular + u32::from(total % regular != 0);
        let mut bad_seek_crc = base.clone();
        let seek_crc = 22 + frame_count as usize * 4;
        bad_seek_crc[seek_crc] ^= 0xff;
        let bad_seek_path = directory.join("bad-seek-crc.tta");
        std::fs::write(&bad_seek_path, &bad_seek_crc).unwrap();
        let mut reader = TtaReader::open(&bad_seek_path).expect("linear decode stays available");
        assert!(!reader.seekable);
        let first = reader.next_pcm().unwrap().expect("first frame");
        assert_eq!(first.len(), 23_040 * 2);
        let error = reader.seek(500).unwrap_err().to_string();
        assert!(error.contains("seek table"), "unexpected error: {error}");
        assert!(reader.seek(1_200).is_ok());

        let _ = std::fs::remove_dir_all(&directory);
    }
}
