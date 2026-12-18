//! Real-time spatial processor. M4.0 is the allocation-free skeleton: the
//! stage exists in the output chain and is bypassed bit-exactly until the
//! matrix, channel EQ and convolution stages land in later milestones.

use crate::spatial::{DEFAULT_SAMPLE_RATE, SpatialPreset};

pub struct SpatialProcessor {
    sample_rate: f32,
}

impl Default for SpatialProcessor {
    fn default() -> Self {
        Self {
            sample_rate: DEFAULT_SAMPLE_RATE,
        }
    }
}

impl SpatialProcessor {
    /// Hard rebuild at a (possibly new) stream rate. Ordinary edits go through
    /// [`Self::queue_preset`] so later stages can preserve filter state.
    pub fn set_preset(&mut self, _preset: &SpatialPreset, sample_rate: f32) {
        self.sample_rate = sample_rate.max(1.0);
    }

    /// Same-rate update placeholder. M4.1 replaces this with parameter glides;
    /// for now it only keeps the processor's rate consistent.
    pub(crate) fn queue_preset(&mut self, preset: &SpatialPreset, sample_rate: f32) {
        let sample_rate = sample_rate.max(1.0);
        if (sample_rate - self.sample_rate).abs() > 0.5 {
            self.set_preset(preset, sample_rate);
        }
    }

    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// Fixed processing latency in frames. Zero until FIR convolution exists.
    pub fn latency_frames(&self) -> u32 {
        0
    }

    /// Pass-through in M4.0. Later milestones insert the spatial matrix,
    /// per-channel EQ, crossfeed and FIR convolution before this returns.
    #[inline]
    pub fn process(&mut self, left: f32, right: f32) -> (f32, f32) {
        (left, right)
    }

    pub fn reset(&mut self) {}
}
