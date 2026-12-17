//! DoP reader: raw DSD packed into 24-bit PCM words for backends without a
//! native DSD endpoint.
//!
//! The words travel through the normal f32 ring. `DopPacker` scales them by
//! 2^-23, which `write_stereo_frame` reproduces exactly in a 24-bit container,
//! so the only conversion is the packing itself.

use std::path::Path;

use crate::error::{Error, Result};
use crate::platform::format::{DopPacker, dop_rate};

use crate::decode::dsd::{DsdRawSource, open_raw_with_layout};

pub(crate) struct DopReader {
    source: Box<dyn DsdRawSource>,
    channels: usize,
    pcm_rate: u32,
    packer: DopPacker,
}

impl DopReader {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let (source, layout) = open_raw_with_layout(path)?;
        let pcm_rate = dop_rate(layout.sample_rate).ok_or_else(|| {
            Error::Audio(format!(
                "DoP: DSD{} is not supported ({} Hz)",
                layout.sample_rate / 44_100,
                layout.sample_rate
            ))
        })?;

        Ok(Self {
            source,
            channels: layout.channels.max(1),
            pcm_rate,
            packer: DopPacker::new(),
        })
    }

    pub(crate) fn pcm_rate(&self) -> u32 {
        self.pcm_rate
    }

    pub(crate) fn channels(&self) -> usize {
        self.channels
    }

    pub(crate) fn next_pcm(&mut self) -> Result<Option<Vec<f32>>> {
        let Some(block) = self.source.next_block()? else {
            return Ok(None);
        };

        let mut samples = Vec::with_capacity(block.len() / 2);
        self.packer.pack(&block, self.channels, &mut samples);
        Ok(Some(samples))
    }

    pub(crate) fn seek(&mut self, position_ms: u64) -> Result<()> {
        self.source.seek(position_ms)?;
        self.packer.reset();
        Ok(())
    }
}
