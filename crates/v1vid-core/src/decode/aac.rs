use fdk_aac_rs::decoder::{DecodeFlags, Decoder, DecoderError};

use crate::error::{Error, Result};

pub struct Decoded {
    pub samples: Vec<f32>,
    pub rate: u32,
    pub channels: usize,
}

pub struct AacDecoder {
    decoder: Decoder,
    asc: Box<[u8]>,
    pcm: Vec<i16>,
    sample_rate: u32,
    channels: usize,
}

impl AacDecoder {
    pub fn new(asc: &[u8], sample_rate: u32, channels: usize) -> Result<Self> {
        let decoder = Decoder::with_config(asc)
            .map_err(|error| Error::Audio(format!("fdk-aac init: {error:?}")))?;

        Ok(Self {
            decoder,
            asc: asc.into(),
            pcm: vec![0i16; 8 * 2048],
            sample_rate,
            channels: channels.max(1),
        })
    }

    pub fn decode(
        &mut self,
        data: &[u8],
        trim_start: usize,
        trim_end: usize,
    ) -> Result<Option<Decoded>> {
        if self.decoder.fill(data).is_err() {
            return Ok(None);
        }

        match self
            .decoder
            .decode_frame(&mut self.pcm, DecodeFlags::empty())
        {
            Ok(frame) => {
                let info = self.decoder.stream_info();
                let rate = info.sample_rate().max(1) as u32;
                let channels = info.num_channels().max(1) as usize;

                if rate > 0 {
                    self.sample_rate = rate;
                }
                if channels > 0 {
                    self.channels = channels;
                }

                let start = trim_start
                    .saturating_mul(channels)
                    .min(frame.samples().len());
                let end = frame
                    .samples()
                    .len()
                    .saturating_sub(trim_end.saturating_mul(channels));

                if start >= end {
                    return Ok(None);
                }

                let samples = self.pcm[start..end]
                    .iter()
                    .map(|sample| *sample as f32 / 32768.0)
                    .collect();

                Ok(Some(Decoded {
                    samples,
                    rate: self.sample_rate,
                    channels: self.channels,
                }))
            }
            Err(DecoderError::NotEnoughBits) => Ok(None),
            Err(_) => Ok(None),
        }
    }

    pub fn reset(&mut self) -> Result<()> {
        self.decoder = Decoder::with_config(&self.asc)
            .map_err(|error| Error::Audio(format!("fdk-aac reset: {error:?}")))?;
        Ok(())
    }
}
