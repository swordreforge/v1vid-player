//! Precomputed static magnitude response of a preset.

use crate::eq::{Biquad, DynamicMode, EqBand, EqPreset, FilterKind, MAX_MODEL_BANDS};

/// Precomputed static response of a preset.
///
/// Coefficients depend only on the band parameters, not on the evaluation
/// frequency. The editor draws a few hundred points per redraw, so designing
/// each band once and only evaluating the magnitude avoids thousands of
/// trigonometric calls while zooming or dragging.
pub struct EqResponse {
    filters: [Biquad; MAX_MODEL_BANDS],
    count: usize,
    sample_rate: f32,
}

impl EqResponse {
    /// Designs every enabled band once; disabled bands are left out of the
    /// chain so evaluating the curve does not run trig for identity filters.
    pub fn new(preset: &EqPreset, sample_rate: f32) -> Self {
        let sample_rate = sample_rate.max(1.0);
        let mut filters = [Biquad::identity(); MAX_MODEL_BANDS];
        let mut count = 0;
        for band in &preset.bands {
            if count >= MAX_MODEL_BANDS {
                break;
            }
            if band.enabled {
                filters[count] =
                    Biquad::design(band.kind, sample_rate, band.freq, band.gain_db, band.q);
                count += 1;
            }
        }
        Self {
            filters,
            count,
            sample_rate,
        }
    }

    /// Adds the worst-case peaking bell of each enabled dynamic boost band on
    /// top of the static response, as `auto_preamp` needs for headroom.
    pub(crate) fn with_dynamic_boost(preset: &EqPreset, sample_rate: f32) -> Self {
        let mut response = Self::new(preset, sample_rate);
        for band in &preset.bands {
            if response.count >= MAX_MODEL_BANDS {
                break;
            }
            if !band.enabled {
                continue;
            }
            if let Some(dynamic) = &band.dynamic
                && dynamic.mode == DynamicMode::Boost
                && dynamic.range_db > 0.0
            {
                response.filters[response.count] = Biquad::design(
                    FilterKind::Peaking,
                    response.sample_rate,
                    band.freq,
                    dynamic.range_db,
                    band.q,
                );
                response.count += 1;
            }
        }
        response
    }

    /// One band's response, for the editor's selected-band curve.
    pub fn band(band: &EqBand, sample_rate: f32) -> Self {
        let sample_rate = sample_rate.max(1.0);
        let mut filters = [Biquad::identity(); MAX_MODEL_BANDS];
        let count = if band.enabled {
            filters[0] = Biquad::design(band.kind, sample_rate, band.freq, band.gain_db, band.q);
            1
        } else {
            0
        };
        Self {
            filters,
            count,
            sample_rate,
        }
    }

    /// Magnitude of the precomputed chain at `freq`, in dB.
    pub fn response_db(&self, freq: f32) -> f32 {
        if self.count == 0 {
            return 0.0;
        }
        let w = 2.0 * std::f32::consts::PI * freq / self.sample_rate.max(1.0);
        let (sin1, cos1) = w.sin_cos();
        self.filters[..self.count]
            .iter()
            .map(|filter| filter.magnitude_db_at(sin1, cos1))
            .sum()
    }
}
