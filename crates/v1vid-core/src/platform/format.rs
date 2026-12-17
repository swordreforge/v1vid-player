//! WASAPI format negotiation.
//!
//! Kept free of COM so the decisions can be unit-tested on any host. The
//! Windows backend turns these values into `WAVEFORMATEXTENSIBLE`; the DoP
//! packer lives here for the same host-independent testing.

/// How samples are stored in the WASAPI buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleEncoding {
    /// Shared mode: the engine converts this to the mix format.
    F32,
    /// 16-bit little-endian PCM.
    I16,
    /// 24-bit packed, three bytes per sample.
    I24Packed,
    /// 24 valid bits in a 32-bit container.
    I24In32,
    /// 32-bit little-endian PCM.
    I32,
}

/// GUID family the extensible format declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubFormat {
    Pcm,
    IeeeFloat,
}

/// A PCM stream format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcmFormat {
    pub rate: u32,
    pub channels: u16,
    pub encoding: SampleEncoding,
}

impl PcmFormat {
    pub const fn new(rate: u32, channels: u16, encoding: SampleEncoding) -> Self {
        Self {
            rate,
            channels,
            encoding,
        }
    }

    /// Bytes each sample occupies, including the unused low bits of an
    /// `I24In32` container.
    pub const fn container_bytes(self) -> u16 {
        match self.encoding {
            SampleEncoding::F32 | SampleEncoding::I24In32 | SampleEncoding::I32 => 4,
            SampleEncoding::I16 => 2,
            SampleEncoding::I24Packed => 3,
        }
    }

    /// Container width in bits, which is what `WAVEFORMATEX` reports.
    pub const fn container_bits(self) -> u16 {
        self.container_bytes() * 8
    }

    /// Significant bits, which is what the extensible `Samples` field reports.
    pub const fn valid_bits(self) -> u16 {
        match self.encoding {
            SampleEncoding::F32 | SampleEncoding::I32 => 32,
            SampleEncoding::I16 => 16,
            SampleEncoding::I24Packed | SampleEncoding::I24In32 => 24,
        }
    }

    pub const fn block_align(self) -> u16 {
        self.container_bytes() * self.channels
    }

    pub const fn avg_bytes_per_sec(self) -> u32 {
        self.rate * self.block_align() as u32
    }

    /// `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT` for f32, PCM otherwise. Mixing the
    /// two would make the endpoint reject the shared-mode format.
    pub const fn sub_format(self) -> SubFormat {
        match self.encoding {
            SampleEncoding::F32 => SubFormat::IeeeFloat,
            _ => SubFormat::Pcm,
        }
    }
}

/// The input format for shared mode. `AUTOCONVERTPCM` lets the engine turn
/// this into whatever the endpoint mix format is.
pub const SHARED_RATE: u32 = 48_000;

pub const fn shared_format() -> PcmFormat {
    PcmFormat::new(SHARED_RATE, 2, SampleEncoding::F32)
}

/// Exclusive-mode candidates for `follow`.
///
/// The DSP chain already produced f32, so float is the lossless choice and
/// comes first. Integer containers are only there because some drivers reject
/// float in exclusive mode; the quantiser is then the only conversion.
pub fn follow_candidates(rate: u32) -> Vec<PcmFormat> {
    [
        SampleEncoding::F32,
        SampleEncoding::I24In32,
        SampleEncoding::I24Packed,
        SampleEncoding::I32,
        SampleEncoding::I16,
    ]
    .into_iter()
    .map(|encoding| PcmFormat::new(rate, 2, encoding))
    .collect()
}

/// Exclusive-mode candidates, most faithful to the source first.
///
/// A source wider than 24 bits only has the 32-bit integer form; trying to
/// pass it through `f32` would lose low bits. 16- and 24-bit sources can be
/// widened without changing the integer values.
pub fn exclusive_candidates(rate: u32, source_bits: u16) -> Vec<PcmFormat> {
    let encodings: &[SampleEncoding] = if source_bits <= 16 {
        &[
            SampleEncoding::I16,
            SampleEncoding::I24In32,
            SampleEncoding::I32,
        ]
    } else if source_bits <= 24 {
        &[
            SampleEncoding::I24In32,
            SampleEncoding::I24Packed,
            SampleEncoding::I32,
        ]
    } else {
        &[SampleEncoding::I32]
    };

    encodings
        .iter()
        .map(|encoding| PcmFormat::new(rate, 2, *encoding))
        .collect()
}

/// DoP packs 16 DSD bits into one 24-bit PCM sample, so the PCM rate is the
/// DSD rate divided by 16. DoP 1.0 tops out at 352.8 kHz; DSD256 and above are
/// not represented here.
pub const fn dop_rate(dsd_rate: u32) -> Option<u32> {
    match dsd_rate {
        2_822_400 => Some(176_400),
        5_644_800 => Some(352_800),
        _ => None,
    }
}

/// Exclusive-mode candidates for a DoP stream derived from the DSD rate.
pub fn dop_candidates(dsd_rate: u32) -> Option<Vec<PcmFormat>> {
    Some(dop_pcm_candidates(dop_rate(dsd_rate)?))
}

/// Exclusive-mode candidates for a DoP stream at its PCM rate. DoP 1.0 uses
/// 24-bit containers; f32 and 32-bit integer would put the marker in the wrong
/// byte.
pub fn dop_pcm_candidates(rate: u32) -> Vec<PcmFormat> {
    vec![
        PcmFormat::new(rate, 2, SampleEncoding::I24In32),
        PcmFormat::new(rate, 2, SampleEncoding::I24Packed),
    ]
}

/// The two PCM rates DoP 1.0 uses.
pub const fn is_dop_rate(rate: u32) -> bool {
    matches!(rate, 176_400 | 352_800)
}

/// Packs native DSD into DoP 1.0 PCM words.
///
/// Each 24-bit sample is `[marker][16 DSD bits]`, with the marker alternating
/// between `0x05` and `0xFA`. The packer keeps the marker phase across blocks;
/// a seek resets it. Samples are returned as f32 words scaled by 2^-23 so the
/// existing f32 ring and `write_stereo_frame` reproduce them bit-for-bit.
pub struct DopPacker {
    marker: u8,
}

impl DopPacker {
    pub const fn new() -> Self {
        Self { marker: 0x05 }
    }

    /// Restarts the marker sequence after a seek.
    pub fn reset(&mut self) {
        self.marker = 0x05;
    }

    /// Packs one `DSD_U32_BE` block: four bytes per channel in turn, MSB-first.
    /// Partial groups at the end (which the DSD readers never produce) are
    /// ignored.
    pub fn pack(&mut self, raw: &[u8], channels: usize, out: &mut Vec<f32>) {
        if channels == 0 {
            return;
        }

        for group in raw.chunks_exact(channels * 4) {
            for half in 0..2 {
                let marker = self.marker;

                for channel in 0..channels {
                    let start = channel * 4 + half * 2;
                    let word = i32::from(marker as i8) << 16
                        | i32::from(group[start]) << 8
                        | i32::from(group[start + 1]);
                    out.push(word as f32 * (1.0 / 8_388_608.0));
                }

                self.marker = if self.marker == 0x05 { 0xFA } else { 0x05 };
            }
        }
    }
}

impl Default for DopPacker {
    fn default() -> Self {
        Self::new()
    }
}

/// Clamps one f32 sample to [-1, 1] and scales it to `bits` signed integer
/// range. Rust's float-to-integer cast saturates, so full scale on the
/// positive end lands on the largest representable integer.
#[inline]
fn quantize(sample: f32, bits: u32) -> i32 {
    let sample = if sample.is_finite() {
        sample.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let scale = (1i64 << (bits - 1)) as f32;
    let max = ((1i64 << (bits - 1)) - 1) as f32;
    (sample * scale).round().clamp(-scale, max) as i32
}

/// Writes one interleaved stereo frame into `out`.
///
/// `out` must be at least [`PcmFormat::block_align`] bytes long. Integer
/// samples are left-aligned in their container, as `WAVEFORMATEXTENSIBLE`
/// requires: a 24-in-32 sample keeps its low byte zero.
#[inline]
pub fn write_stereo_frame(format: PcmFormat, out: &mut [u8], left: f32, right: f32) {
    debug_assert!(out.len() >= format.block_align() as usize);

    match format.encoding {
        SampleEncoding::F32 => {
            out[0..4].copy_from_slice(&left.to_le_bytes());
            out[4..8].copy_from_slice(&right.to_le_bytes());
        }
        SampleEncoding::I16 => {
            out[0..2].copy_from_slice(&(quantize(left, 16) as i16).to_le_bytes());
            out[2..4].copy_from_slice(&(quantize(right, 16) as i16).to_le_bytes());
        }
        SampleEncoding::I24Packed => {
            out[0..3].copy_from_slice(&(quantize(left, 24) as u32).to_le_bytes()[0..3]);
            out[3..6].copy_from_slice(&(quantize(right, 24) as u32).to_le_bytes()[0..3]);
        }
        SampleEncoding::I24In32 => {
            let left = (quantize(left, 24) as u32) << 8;
            let right = (quantize(right, 24) as u32) << 8;
            out[0..4].copy_from_slice(&left.to_le_bytes());
            out[4..8].copy_from_slice(&right.to_le_bytes());
        }
        SampleEncoding::I32 => {
            out[0..4].copy_from_slice(&quantize(left, 32).to_le_bytes());
            out[4..8].copy_from_slice(&quantize(right, 32).to_le_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_mode_is_48k_f32_stereo() {
        assert_eq!(
            shared_format(),
            PcmFormat::new(48_000, 2, SampleEncoding::F32)
        );
        assert_eq!(shared_format().block_align(), 8);
        assert_eq!(shared_format().avg_bytes_per_sec(), 384_000);
    }

    #[test]
    fn container_and_valid_bits_differ_for_24_in_32() {
        let format = PcmFormat::new(48_000, 2, SampleEncoding::I24In32);
        assert_eq!(format.container_bits(), 32);
        assert_eq!(format.valid_bits(), 24);
        assert_eq!(format.block_align(), 8);
        assert_eq!(format.avg_bytes_per_sec(), 384_000);
    }

    #[test]
    fn only_f32_uses_the_float_subtype() {
        assert_eq!(shared_format().sub_format(), SubFormat::IeeeFloat);
        assert_eq!(
            PcmFormat::new(48_000, 2, SampleEncoding::I24In32).sub_format(),
            SubFormat::Pcm
        );
    }

    #[test]
    fn packed_24_uses_three_bytes_per_sample() {
        let format = PcmFormat::new(44_100, 2, SampleEncoding::I24Packed);
        assert_eq!(format.container_bits(), 24);
        assert_eq!(format.block_align(), 6);
        assert_eq!(format.avg_bytes_per_sec(), 264_600);
    }

    #[test]
    fn exclusive_candidates_start_at_the_source_width() {
        assert_eq!(
            exclusive_candidates(44_100, 16)[0].encoding,
            SampleEncoding::I16
        );
        assert_eq!(
            exclusive_candidates(44_100, 24)[0].encoding,
            SampleEncoding::I24In32
        );
        assert_eq!(
            exclusive_candidates(44_100, 32)[0].encoding,
            SampleEncoding::I32
        );
        assert_eq!(exclusive_candidates(44_100, 32).len(), 1);
    }

    #[test]
    fn exclusive_candidates_keep_the_rate() {
        let candidates = exclusive_candidates(96_000, 24);
        assert!(candidates.iter().all(|format| format.rate == 96_000));
        assert!(candidates.iter().all(|format| format.valid_bits() >= 24));
    }

    #[test]
    fn dop_rates_cover_dsd64_and_dsd128() {
        assert_eq!(dop_rate(2_822_400), Some(176_400));
        assert_eq!(dop_rate(5_644_800), Some(352_800));
        assert_eq!(dop_rate(11_289_600), None);
        assert!(dop_candidates(2_822_400).is_some());
        assert!(dop_candidates(11_289_600).is_none());
    }

    #[test]
    fn dop_offers_both_24_bit_layouts() {
        let candidates = dop_candidates(2_822_400).unwrap();
        assert_eq!(candidates[0].valid_bits(), 24);
        assert_eq!(candidates[0].rate, 176_400);
        assert_eq!(candidates.len(), 2);
        assert_ne!(candidates[0].encoding, candidates[1].encoding);
    }

    #[test]
    fn follow_prefers_float_and_keeps_the_rate() {
        let candidates = follow_candidates(96_000);
        assert_eq!(candidates[0].encoding, SampleEncoding::F32);
        assert!(candidates.iter().all(|format| format.rate == 96_000));
        assert_eq!(candidates.len(), 5);
    }

    #[test]
    fn f32_frames_are_little_endian() {
        let mut out = [0u8; 8];
        let format = PcmFormat::new(48_000, 2, SampleEncoding::F32);
        write_stereo_frame(format, &mut out, 0.5, -0.5);
        assert_eq!(out, [0x00, 0x00, 0x00, 0x3f, 0x00, 0x00, 0x00, 0xbf]);
    }

    #[test]
    fn i16_frames_saturate_to_the_integer_range() {
        let mut out = [0u8; 4];
        let format = PcmFormat::new(48_000, 2, SampleEncoding::I16);
        write_stereo_frame(format, &mut out, 1.0, -1.0);
        assert_eq!(out, [0xff, 0x7f, 0x00, 0x80]);

        write_stereo_frame(format, &mut out, 0.5, 0.0);
        assert_eq!(out, [0x00, 0x40, 0x00, 0x00]);
    }

    #[test]
    fn packed_24_frames_use_three_bytes() {
        let mut out = [0u8; 6];
        let format = PcmFormat::new(48_000, 2, SampleEncoding::I24Packed);
        write_stereo_frame(format, &mut out, 1.0, -1.0);
        assert_eq!(out, [0xff, 0xff, 0x7f, 0x00, 0x00, 0x80]);
    }

    #[test]
    fn twenty_four_in_32_is_left_aligned() {
        let mut out = [0u8; 8];
        let format = PcmFormat::new(48_000, 2, SampleEncoding::I24In32);
        write_stereo_frame(format, &mut out, 0.5, -1.0);
        assert_eq!(out, [0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00, 0x80]);
    }

    #[test]
    fn i32_full_scale_uses_the_largest_integer() {
        let mut out = [0u8; 8];
        let format = PcmFormat::new(48_000, 2, SampleEncoding::I32);
        write_stereo_frame(format, &mut out, 1.0, -1.0);
        assert_eq!(out, [0xff, 0xff, 0xff, 0x7f, 0x00, 0x00, 0x00, 0x80]);
    }

    #[test]
    fn non_finite_samples_become_silence() {
        let mut out = [0u8; 4];
        let format = PcmFormat::new(48_000, 2, SampleEncoding::I16);
        write_stereo_frame(format, &mut out, f32::NAN, f32::INFINITY);
        assert_eq!(out, [0x00, 0x00, 0x00, 0x00]);
    }

    #[test]
    fn dop_packer_alternates_markers_and_keeps_the_bytes() {
        let mut packer = DopPacker::new();
        let mut samples = Vec::new();
        let raw = [
            0x12, 0x34, 0x56, 0x78, // left: two samples
            0x9a, 0xbc, 0xde, 0xf0, // right: two samples
        ];

        packer.pack(&raw, 2, &mut samples);
        assert_eq!(samples.len(), 4);

        let word = |sample: f32| ((sample * 8_388_608.0).round() as i32) as u32 & 0x00ff_ffff;
        assert_eq!(word(samples[0]), 0x05_12_34);
        assert_eq!(word(samples[1]), 0x05_9a_bc);
        assert_eq!(word(samples[2]), 0xfa_56_78);
        assert_eq!(word(samples[3]), 0xfa_de_f0);

        // The marker phase continues across blocks.
        let mut next = Vec::new();
        packer.pack(&raw, 2, &mut next);
        assert_eq!(word(next[0]) >> 16, 0x05);
        assert_eq!(word(next[2]) >> 16, 0xfa);
    }

    #[test]
    fn dop_words_survive_the_packed_24_bit_writer() {
        let mut packer = DopPacker::new();
        let mut samples = Vec::new();
        let raw = [
            0x12, 0x34, 0x56, 0x78, // left
            0x9a, 0xbc, 0xde, 0xf0, // right
        ];
        packer.pack(&raw, 2, &mut samples);

        let format = PcmFormat::new(176_400, 2, SampleEncoding::I24Packed);
        let mut bytes = [0u8; 6];
        write_stereo_frame(format, &mut bytes, samples[0], samples[1]);
        assert_eq!(bytes, [0x34, 0x12, 0x05, 0xbc, 0x9a, 0x05]);

        write_stereo_frame(format, &mut bytes, samples[2], samples[3]);
        assert_eq!(bytes, [0x78, 0x56, 0xfa, 0xf0, 0xde, 0xfa]);
    }

    #[test]
    fn dop_candidates_are_24_bit_at_the_dop_rate() {
        for (dsd, pcm) in [(2_822_400, 176_400), (5_644_800, 352_800)] {
            let candidates = dop_candidates(dsd).unwrap();
            assert_eq!(candidates.len(), 2);
            assert!(
                candidates
                    .iter()
                    .all(|format| format.rate == pcm && format.valid_bits() == 24)
            );
        }
    }
}
