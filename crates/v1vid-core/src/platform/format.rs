//! WASAPI format negotiation.
//!
//! Kept free of COM so the decisions can be unit-tested on any host. The
//! Windows backend turns these values into `WAVEFORMATEXTENSIBLE`.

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

/// Exclusive-mode candidates for a DoP stream. Both 24-bit layouts are
/// offered because drivers disagree about packed versus 32-bit containers.
pub fn dop_candidates(dsd_rate: u32) -> Option<Vec<PcmFormat>> {
    let rate = dop_rate(dsd_rate)?;
    Some(vec![
        PcmFormat::new(rate, 2, SampleEncoding::I24In32),
        PcmFormat::new(rate, 2, SampleEncoding::I24Packed),
    ])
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
}
