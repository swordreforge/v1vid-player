//! Precomputed static magnitude response of a preset.

use crate::eq::{Biquad, EqBand, EqPreset, MAX_MODEL_BANDS};

/// trigonometric calls while zooming or dragging.
pub struct EqResponse {
    filters: [Biquad; MAX_MODEL_BANDS],
    count: usize,
    sample_rate: f32,
}

impl EqResponse {
    /// Designs every enabled band once. Disabled bands become identity.
    pub fn new(preset: &EqPreset, sample_rate: f32) -> Self {
        let sample_rate = sample_rate.max(1.0);
        let mut filters = [Biquad::identity(); MAX_MODEL_BANDS];
        let count = preset.bands.len().min(MAX_MODEL_BANDS);
        for (index, band) in preset.bands.iter().take(count).enumerate() {
            filters[index] = if band.enabled {
                Biquad::design(band.kind, sample_rate, band.freq, band.gain_db, band.q)
            } else {
                Biquad::identity()
            };
        }
        Self {
            filters,
            count,
            sample_rate,
        }
    }

    /// One band's response, for the editor's selected-band curve.
    pub fn band(band: &EqBand, sample_rate: f32) -> Self {
        let sample_rate = sample_rate.max(1.0);
        let mut filters = [Biquad::identity(); MAX_MODEL_BANDS];
        if band.enabled {
            filters[0] = Biquad::design(band.kind, sample_rate, band.freq, band.gain_db, band.q);
        }
        Self {
            filters,
            count: 1,
            sample_rate,
        }
    }

    /// Magnitude of the precomputed chain at `freq`, in dB.
    pub fn response_db(&self, freq: f32) -> f32 {
        self.filters[..self.count]
            .iter()
            .map(|filter| filter.magnitude_db(freq, self.sample_rate))
            .sum()
    }
}
