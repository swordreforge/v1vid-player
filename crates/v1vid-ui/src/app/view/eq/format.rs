//! Frequency/gain formatting and the 1-2-5 grid the curve and page share.

use v1vid_core::spectrum::BANDS_PER_OCTAVE;

use crate::app::eq::MIN_FREQ;
use crate::app::view::eq::SPECTRUM_FLOOR_DB;

pub(super) fn format_freq(freq: f32) -> String {
    if freq >= 1_000.0 {
        format!("{:.1} kHz", freq / 1_000.0)
    } else {
        format!("{freq:.0} Hz")
    }
}

pub(super) fn format_axis_freq(freq: f32) -> String {
    if freq >= 1_000.0 {
        let value = freq / 1_000.0;
        if value.fract().abs() < 0.01 {
            format!("{value:.0}k")
        } else {
            format!("{value:.1}k")
        }
    } else if (freq - freq.round()).abs() < 0.05 {
        format!("{freq:.0}")
    } else {
        format!("{freq:.1}")
    }
}

pub(super) fn format_range(view: (f32, f32)) -> String {
    let octaves = (view.1 / view.0).log2();
    format!(
        "{} – {} · {octaves:.1} oct",
        format_freq(view.0),
        format_freq(view.1)
    )
}

/// Linear interpolation of a 1/24-octave band array at `freq`, in log
/// frequency. The plot samples a few hundred pixels, while there are only 240
/// bands, so a narrow zoom needs this to stay smooth.
pub(super) fn spectrum_db_at(bands: &[f32], freq: f32) -> f32 {
    if bands.is_empty() {
        return SPECTRUM_FLOOR_DB;
    }
    let last = (bands.len() - 1) as f32;
    let position = ((freq / MIN_FREQ).log2() * BANDS_PER_OCTAVE).clamp(0.0, last);
    let lower = position.floor() as usize;
    let upper = (lower + 1).min(bands.len() - 1);
    let fraction = position - lower as f32;
    bands[lower] * (1.0 - fraction) + bands[upper] * fraction
}

pub(super) fn grid_frequencies(view: (f32, f32)) -> Vec<f32> {
    let mut frequencies = Vec::new();
    let mut decade = 1.0f32;
    while decade <= 100_000.0 {
        for multiple in [1.0f32, 2.0, 5.0] {
            let frequency = decade * multiple;
            if frequency >= view.0 && frequency <= view.1 {
                frequencies.push(frequency);
            }
        }
        decade *= 10.0;
    }
    frequencies
}
