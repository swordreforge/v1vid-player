//! Volume-dependent equal-loudness compensation.
//!
//! A plain volume control only scales the signal. The ear does not hear that
//! as a neutral change: at lower levels the ISO 226 equal-loudness contours
//! flatten, so bass and treble have to be lifted relative to the midrange to
//! preserve the spectral balance heard at a higher level.
//!
//! This module applies a two-shelf approximation of that contour difference.
//! The curve comes from ISO 226:2003 (Table 1), normalized at 1 kHz. Between
//! 80 and 60 phon the difference is very close to linear in level (it changes
//! by under 0.5 dB over the full 20-40 dB attenuation range), so the shelf
//! gains scale with attenuation instead of recomputing the contour:
//!
//! - 20 Hz: 10.52 dB at 60 phon -> `LOW_SLOPE` dB per dB of attenuation
//! - 12.5 kHz: 3.22 dB at 60 phon -> `HIGH_SLOPE` dB per dB of attenuation
//!
//! A low shelf at 130 Hz (Q 0.4) and a high shelf at 10 kHz (Q 0.7) fit the
//! target within about 0.4 dB RMS from 20 Hz to 12.5 kHz. The ISO curve's small
//! dip around 2-4 kHz is not modelled, and above 12.5 kHz the standard stops;
//! the high shelf simply stays flat there.
//!
//! The filters run *before* the software volume, so the final volume scaling
//! and the soft limiter still see the real output level. No preamp is needed:
//! a +12 dB bass lift at volume 0.1 becomes 0.4x the original signal after the
//! volume multiply.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use serde::{Deserialize, Serialize};

use crate::eq::{Biquad, FilterKind};

/// Attenuation at which the compensation stops growing. Below roughly 3% of
/// full scale the output is normally already very quiet, and an ever-growing
/// bass lift would only make the limiter work harder.
const MAX_ATTENUATION_DB: f32 = 30.0;
/// Safety cap for the low shelf. The full ISO difference would ask for more
/// at extreme attenuation; 12 dB is already a large, clearly audible lift.
const MAX_BASS_DB: f32 = 12.0;
/// Safety cap for the high shelf, which otherwise stays near 5 dB.
const MAX_TREBLE_DB: f32 = 4.0;

const LOW_SHELF_HZ: f32 = 130.0;
const LOW_SHELF_Q: f32 = 0.4;
const HIGH_SHELF_HZ: f32 = 10_000.0;
const HIGH_SHELF_Q: f32 = 0.7;

/// ISO 226:2003 contour difference per dB of attenuation at 20 Hz.
const LOW_SLOPE: f32 = 0.526;
/// ISO 226:2003 contour difference per dB of attenuation at 12.5 kHz.
const HIGH_SLOPE: f32 = 0.161;

/// Gain smoothing time. The volume slider can jump; 40 ms is slow enough to
/// hide coefficient changes but fast enough to track a drag.
const SMOOTHING_MS: f32 = 40.0;
/// Frames between gain updates. At 48 kHz this is 0.67 ms, so the 40 ms ramp
/// has about 60 coefficient updates.
const CONTROL_FRAMES: u32 = 32;
/// Rebuild coefficients only after this much gain movement.
const GAIN_EPSILON_DB: f32 = 0.01;
/// Below this gain the shelves are effectively identity and the processor can
/// go back to a plain passthrough.
const ACTIVE_EPSILON_DB: f32 = 0.005;

/// Persistent settings for equal-loudness compensation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EqualLoudnessConfig {
    pub enabled: bool,
    /// Scales the ISO 226 difference. `1.0` is the full contour; `0.0` is off.
    pub amount: f32,
}

impl Default for EqualLoudnessConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            amount: 1.0,
        }
    }
}

impl EqualLoudnessConfig {
    /// Clamps values that may come from a CLI or an older config file.
    pub fn sanitized(self) -> Self {
        Self {
            enabled: self.enabled,
            amount: if self.amount.is_finite() {
                self.amount.clamp(0.0, 1.0)
            } else {
                1.0
            },
        }
    }
}

/// Atomics shared with the audio callback. No lock and no allocation in the
/// realtime path.
#[derive(Debug)]
pub struct EqualLoudnessControl {
    enabled: AtomicBool,
    amount: AtomicU32,
}

impl EqualLoudnessControl {
    pub fn new(config: EqualLoudnessConfig) -> Self {
        let config = config.sanitized();
        Self {
            enabled: AtomicBool::new(config.enabled),
            amount: AtomicU32::new(config.amount.to_bits()),
        }
    }

    pub fn set(&self, config: EqualLoudnessConfig) {
        let config = config.sanitized();
        self.enabled.store(config.enabled, Ordering::Relaxed);
        self.amount
            .store(config.amount.to_bits(), Ordering::Relaxed);
    }

    /// Called once per output callback with the rate and software volume the
    /// callback is about to use.
    pub fn apply(&self, processor: &mut EqualLoudness, sample_rate: f32, volume: f32) {
        processor.configure(
            self.enabled.load(Ordering::Relaxed),
            f32::from_bits(self.amount.load(Ordering::Relaxed)),
            sample_rate,
            volume,
        );
    }
}

/// The two shelves designed once for one config and volume.
///
/// The editor samples a few hundred points per redraw; designing per point
/// costs two `powf`/`tan` heavy designs at every sample. Build this once and
/// call [`LoudnessResponse::response_db`] per point instead.
pub struct LoudnessResponse {
    low: Biquad,
    high: Biquad,
    rate: f32,
    flat: bool,
}

impl LoudnessResponse {
    pub fn new(config: EqualLoudnessConfig, volume: f32, sample_rate: f32) -> Self {
        let config = config.sanitized();
        let (low, high) = EqualLoudness::targets(config.enabled, config.amount, volume);
        let rate = if sample_rate.is_finite() {
            sample_rate.clamp(1_000.0, 768_000.0)
        } else {
            48_000.0
        };
        let flat = low.abs() < 1e-4 && high.abs() < 1e-4;
        let (low_filter, high_filter) = if flat {
            (Biquad::identity(), Biquad::identity())
        } else {
            (
                Biquad::design(FilterKind::LowShelf, rate, LOW_SHELF_HZ, low, LOW_SHELF_Q),
                Biquad::design(
                    FilterKind::HighShelf,
                    rate,
                    HIGH_SHELF_HZ,
                    high,
                    HIGH_SHELF_Q,
                ),
            )
        };
        Self {
            low: low_filter,
            high: high_filter,
            rate,
            flat,
        }
    }

    /// Both shelf gains are zero, so the compensation is identity.
    pub fn is_flat(&self) -> bool {
        self.flat
    }

    /// Magnitude at `freq`, in dB.
    pub fn response_db(&self, freq: f32) -> f32 {
        if self.flat {
            return 0.0;
        }
        self.low.magnitude_db(freq, self.rate) + self.high.magnitude_db(freq, self.rate)
    }
}

/// Realtime two-shelf loudness compensator. Fixed topology, variable gains.
pub struct EqualLoudness {
    low: [Biquad; 2],
    high: [Biquad; 2],
    sample_rate: f32,
    target_low_db: f32,
    target_high_db: f32,
    applied_low_db: f32,
    applied_high_db: f32,
    designed_low_db: f32,
    designed_high_db: f32,
    frames: u32,
    active: bool,
    smoothing_alpha: f32,
}

impl Default for EqualLoudness {
    fn default() -> Self {
        Self {
            low: [Biquad::design(
                FilterKind::LowShelf,
                48_000.0,
                LOW_SHELF_HZ,
                0.0,
                LOW_SHELF_Q,
            ); 2],
            high: [Biquad::design(
                FilterKind::HighShelf,
                48_000.0,
                HIGH_SHELF_HZ,
                0.0,
                HIGH_SHELF_Q,
            ); 2],
            sample_rate: 0.0,
            target_low_db: 0.0,
            target_high_db: 0.0,
            applied_low_db: 0.0,
            applied_high_db: 0.0,
            designed_low_db: 0.0,
            designed_high_db: 0.0,
            frames: 0,
            active: false,
            smoothing_alpha: 0.0,
        }
    }
}

impl EqualLoudness {
    /// Target shelf gains for a volume step. Split out so the mapping is easy
    /// to test without running the filters.
    fn targets(enabled: bool, amount: f32, volume: f32) -> (f32, f32) {
        if !enabled || amount <= 0.0 {
            return (0.0, 0.0);
        }

        let volume = if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let attenuation = if volume <= 0.0 {
            MAX_ATTENUATION_DB
        } else {
            (-20.0 * volume.log10()).clamp(0.0, MAX_ATTENUATION_DB)
        };
        let amount = amount.clamp(0.0, 1.0);
        let low = (attenuation * LOW_SLOPE * amount).min(MAX_BASS_DB);
        let high = (attenuation * HIGH_SLOPE * amount).min(MAX_TREBLE_DB);
        (low.max(0.0), high.max(0.0))
    }

    /// Magnitude of the two shelves at `freq` for the given settings, in dB.
    /// The editor draws this as the compensation the player is applying;
    /// `enabled = false` or unity volume returns 0.
    ///
    /// Convenience for one-off queries. A curve should build
    /// [`LoudnessResponse`] once and sample it, instead of redesigning both
    /// shelves at every point.
    pub fn response_db(
        config: EqualLoudnessConfig,
        volume: f32,
        freq: f32,
        sample_rate: f32,
    ) -> f32 {
        LoudnessResponse::new(config, volume, sample_rate).response_db(freq)
    }

    /// Updates the target from the current settings. Safe to call every
    /// callback: coefficient work only happens when the smoothed gain moves.
    pub fn configure(&mut self, enabled: bool, amount: f32, sample_rate: f32, volume: f32) {
        let (low, high) = Self::targets(enabled, amount, volume);
        self.target_low_db = low;
        self.target_high_db = high;

        let rate = if sample_rate.is_finite() {
            sample_rate.clamp(1_000.0, 768_000.0)
        } else {
            48_000.0
        };

        if (rate - self.sample_rate).abs() > 0.5 {
            // A rate change reconnects the stream; start the new filters at
            // the current target instead of ramping from the old rate.
            self.sample_rate = rate;
            let dt = CONTROL_FRAMES as f32 / rate.max(1.0);
            self.smoothing_alpha = 1.0 - (-dt / (SMOOTHING_MS / 1000.0)).exp();
            self.applied_low_db = self.target_low_db;
            self.applied_high_db = self.target_high_db;
            self.retune();
            self.reset();
        }

        if low > ACTIVE_EPSILON_DB || high > ACTIVE_EPSILON_DB {
            self.active = true;
        }
    }

    /// True while the shelves are at a non-zero gain or still fading out.
    pub fn active(&self) -> bool {
        self.active
    }

    pub fn process(&mut self, left: f32, right: f32) -> (f32, f32) {
        if !self.active {
            return (left, right);
        }

        self.frames += 1;
        if self.frames >= CONTROL_FRAMES {
            self.frames = 0;
            self.update_gains();
            if !self.active {
                return (left, right);
            }
        }

        let left = self.high[0].process(self.low[0].process(left));
        let right = self.high[1].process(self.low[1].process(right));
        (left, right)
    }

    fn update_gains(&mut self) {
        let alpha = self.smoothing_alpha;
        self.applied_low_db += (self.target_low_db - self.applied_low_db) * alpha;
        self.applied_high_db += (self.target_high_db - self.applied_high_db) * alpha;

        if self.target_low_db == 0.0
            && self.target_high_db == 0.0
            && self.applied_low_db.abs() < ACTIVE_EPSILON_DB
            && self.applied_high_db.abs() < ACTIVE_EPSILON_DB
        {
            self.applied_low_db = 0.0;
            self.applied_high_db = 0.0;
            self.active = false;
            self.reset();
            return;
        }

        if (self.applied_low_db - self.designed_low_db).abs() >= GAIN_EPSILON_DB
            || (self.applied_high_db - self.designed_high_db).abs() >= GAIN_EPSILON_DB
        {
            self.retune();
        }
    }

    fn retune(&mut self) {
        let low = Biquad::coefficients(
            FilterKind::LowShelf,
            self.sample_rate,
            LOW_SHELF_HZ,
            self.applied_low_db,
            LOW_SHELF_Q,
        );
        let high = Biquad::coefficients(
            FilterKind::HighShelf,
            self.sample_rate,
            HIGH_SHELF_HZ,
            self.applied_high_db,
            HIGH_SHELF_Q,
        );
        for channel in 0..2 {
            self.low[channel].set_coefficients(low);
            self.high[channel].set_coefficients(high);
        }
        self.designed_low_db = self.applied_low_db;
        self.designed_high_db = self.applied_high_db;
    }

    pub fn reset(&mut self) {
        for filter in &mut self.low {
            filter.reset();
        }
        for filter in &mut self.high {
            filter.reset();
        }
        self.frames = 0;
    }
}

// ISO 226:2003, Table 1. The table and contour evaluator live outside the
// audio callback; the editor uses the normalized 60-vs-80 phon difference as a
// reference line, and the tests use the table to check the shelf slopes.
const ISO_FREQ: [f32; 29] = [
    20.0, 25.0, 31.5, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0,
    500.0, 630.0, 800.0, 1_000.0, 1_250.0, 1_600.0, 2_000.0, 2_500.0, 3_150.0, 4_000.0, 5_000.0,
    6_300.0, 8_000.0, 10_000.0, 12_500.0,
];
const ISO_ALPHA: [f32; 29] = [
    0.532, 0.506, 0.480, 0.455, 0.432, 0.409, 0.387, 0.367, 0.349, 0.330, 0.315, 0.301, 0.288,
    0.276, 0.267, 0.259, 0.253, 0.250, 0.246, 0.244, 0.243, 0.243, 0.243, 0.242, 0.242, 0.245,
    0.254, 0.271, 0.301,
];
const ISO_LU: [f32; 29] = [
    -31.6, -27.2, -23.0, -19.1, -15.9, -13.0, -10.3, -8.1, -6.2, -4.5, -3.1, -2.0, -1.1, -0.4, 0.0,
    0.3, 0.5, 0.0, -2.7, -4.1, -1.0, 1.7, 2.5, 1.2, -2.1, -7.1, -11.2, -10.7, -3.1,
];
const ISO_TF: [f32; 29] = [
    78.5, 68.7, 59.5, 51.1, 44.0, 37.5, 31.5, 26.5, 22.1, 17.9, 14.4, 11.4, 8.6, 6.2, 4.4, 3.0,
    2.2, 2.4, 3.5, 1.7, -1.3, -4.2, -6.0, -5.4, -1.5, 6.0, 12.6, 13.9, 12.3,
];

fn iso_spl(index: usize, phon: f32) -> f32 {
    let alpha = ISO_ALPHA[index];
    let lu = ISO_LU[index];
    let tf = ISO_TF[index];
    let a = 4.47e-3 * (10f32.powf(0.025 * phon) - 1.15)
        + (0.4 * 10f32.powf((tf + lu) / 10.0 - 9.0)).powf(alpha);
    (10.0 / alpha) * a.log10() - lu + 94.0
}

/// Contour relative to 1 kHz, which by definition has SPL == phon.
fn iso_relative(index: usize, phon: f32) -> f32 {
    iso_spl(index, phon) - phon
}
/// ISO 226:2003 contour difference between 60 and 80 phon, normalized at
/// 1 kHz. This is the shape the loudness compensation targets: about +10.5 dB
/// at 20 Hz, 0 dB at 1 kHz and +3.2 dB at 12.5 kHz. It is a reference shape,
/// not an EQ target; frequencies outside the table clamp to its endpoints.
pub fn iso_contour_difference_db(freq: f32) -> f32 {
    let freq = if freq.is_finite() {
        freq.clamp(ISO_FREQ[0], ISO_FREQ[ISO_FREQ.len() - 1])
    } else {
        1_000.0
    };

    let mut index = 0;
    while index + 1 < ISO_FREQ.len() && ISO_FREQ[index + 1] < freq {
        index += 1;
    }
    if index + 1 >= ISO_FREQ.len() {
        return iso_relative(index, 60.0) - iso_relative(index, 80.0);
    }

    let low_freq = ISO_FREQ[index];
    let high_freq = ISO_FREQ[index + 1];
    let low = iso_relative(index, 60.0) - iso_relative(index, 80.0);
    let high = iso_relative(index + 1, 60.0) - iso_relative(index + 1, 80.0);
    let t = ((freq / low_freq).ln() / (high_freq / low_freq).ln()).clamp(0.0, 1.0);
    low + (high - low) * t
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    #[test]
    fn precomputed_response_matches_per_point_designs() {
        let config = EqualLoudnessConfig {
            enabled: true,
            amount: 1.0,
        };
        for volume in [0.15f32, 0.4, 0.8] {
            let curve = LoudnessResponse::new(config, volume, 48_000.0);
            assert!(!curve.is_flat());
            for freq in [20.0, 63.0, 130.0, 1_000.0, 8_000.0, 18_000.0] {
                let point = EqualLoudness::response_db(config, volume, freq, 48_000.0);
                assert!((curve.response_db(freq) - point).abs() < 1e-4, "{freq} Hz");
            }
        }

        // Unity volume and a disabled amount are identity, with no design work.
        let unity = LoudnessResponse::new(config, 1.0, 48_000.0);
        assert!(unity.is_flat());
        assert_eq!(unity.response_db(1_000.0), 0.0);
        let off = LoudnessResponse::new(
            EqualLoudnessConfig {
                enabled: false,
                amount: 1.0,
            },
            0.2,
            48_000.0,
        );
        assert!(off.is_flat());
    }

    fn measured_gain_db(freq: f32, volume: f32, rate: f32) -> f32 {
        let mut processor = EqualLoudness::default();
        processor.configure(true, 1.0, rate, volume);

        let frames = (rate * 0.6) as usize;
        let settle = frames / 3;
        let mut input_energy = 0.0f64;
        let mut output_energy = 0.0f64;

        for frame in 0..frames {
            let sample = 0.1 * (2.0 * PI * freq * frame as f32 / rate).sin();
            let (left, _) = processor.process(sample, sample);
            if frame >= settle {
                input_energy += (sample as f64).powi(2);
                output_energy += (left as f64).powi(2);
            }
        }

        10.0 * (output_energy / input_energy.max(1e-30)).log10() as f32
    }

    #[test]
    fn iso_curve_normalizes_at_one_khz() {
        let index = ISO_FREQ
            .iter()
            .position(|&freq| freq == 1_000.0)
            .expect("1 kHz in the ISO table");
        for phon in [20.0, 40.0, 60.0, 80.0] {
            assert!(
                (iso_spl(index, phon) - phon).abs() < 0.02,
                "1 kHz at {phon} phon"
            );
        }
    }

    #[test]
    fn iso_contour_difference_matches_the_reference_shape() {
        assert!(iso_contour_difference_db(1_000.0).abs() < 0.01);
        let low = iso_contour_difference_db(20.0);
        let high = iso_contour_difference_db(12_500.0);
        assert!((low - 10.52).abs() < 0.05, "20 Hz {low}");
        assert!((high - 3.22).abs() < 0.05, "12.5 kHz {high}");
        assert!((iso_contour_difference_db(5.0) - low).abs() < 0.01);
        assert!((iso_contour_difference_db(30_000.0) - high).abs() < 0.01);
        assert!(iso_contour_difference_db(25.0) < low);
    }

    #[test]
    fn compensation_response_matches_the_shelves() {
        let config = EqualLoudnessConfig {
            enabled: true,
            amount: 1.0,
        };
        assert!(EqualLoudness::response_db(config, 1.0, 1_000.0, 48_000.0).abs() < 1e-4);

        let low = EqualLoudness::response_db(config, 0.4, 20.0, 48_000.0);
        let mid = EqualLoudness::response_db(config, 0.4, 1_000.0, 48_000.0);
        let high = EqualLoudness::response_db(config, 0.4, 12_000.0, 48_000.0);
        assert!((low - 3.99).abs() < 0.5, "20 Hz {low}");
        assert!(mid.abs() < 0.5, "1 kHz {mid}");
        assert!((high - 0.69).abs() < 0.5, "12 kHz {high}");

        let off = EqualLoudnessConfig {
            enabled: false,
            ..config
        };
        assert_eq!(EqualLoudness::response_db(off, 0.1, 20.0, 48_000.0), 0.0);
    }

    #[test]
    fn slopes_match_the_iso_contour() {
        let low_index = ISO_FREQ.iter().position(|&freq| freq == 20.0).unwrap();
        let high_index = ISO_FREQ.iter().position(|&freq| freq == 12_500.0).unwrap();
        let low = (iso_relative(low_index, 60.0) - iso_relative(low_index, 80.0)) / 20.0;
        let high = (iso_relative(high_index, 60.0) - iso_relative(high_index, 80.0)) / 20.0;
        assert!(
            (low - LOW_SLOPE).abs() < 0.01,
            "20 Hz slope {low} vs {LOW_SLOPE}"
        );
        assert!(
            (high - HIGH_SLOPE).abs() < 0.01,
            "12.5 kHz slope {high} vs {HIGH_SLOPE}"
        );
    }

    #[test]
    fn linear_slopes_track_the_iso_curve_at_other_levels() {
        let low_index = ISO_FREQ.iter().position(|&freq| freq == 20.0).unwrap();
        let high_index = ISO_FREQ.iter().position(|&freq| freq == 12_500.0).unwrap();
        for phon in [50.0, 55.0, 65.0, 70.0] {
            let attenuation = 80.0 - phon;
            let expected_low =
                (iso_relative(low_index, phon) - iso_relative(low_index, 80.0)).min(MAX_BASS_DB);
            let expected_high = (iso_relative(high_index, phon) - iso_relative(high_index, 80.0))
                .min(MAX_TREBLE_DB);
            let (low, high) = EqualLoudness::targets(true, 1.0, 10f32.powf(-attenuation / 20.0));
            assert!(
                (low - expected_low).abs() < 0.6,
                "{phon} phon low: {low} vs {expected_low}"
            );
            assert!(
                (high - expected_high).abs() < 0.6,
                "{phon} phon high: {high} vs {expected_high}"
            );
        }
    }

    #[test]
    fn full_volume_is_bit_exact() {
        let mut processor = EqualLoudness::default();
        processor.configure(true, 1.0, 48_000.0, 1.0);
        assert!(!processor.active);

        for sample in [-0.7f32, -0.1, 0.0, 0.25, 0.9] {
            assert_eq!(processor.process(sample, sample), (sample, sample));
        }
    }

    #[test]
    fn disabling_returns_to_passthrough() {
        let mut processor = EqualLoudness::default();
        processor.configure(false, 1.0, 48_000.0, 0.1);
        assert!(!processor.active);

        for sample in [-0.7f32, -0.1, 0.0, 0.25, 0.9] {
            assert_eq!(processor.process(sample, sample), (sample, sample));
        }
    }

    #[test]
    fn low_volume_lifts_bass_and_treble_but_not_the_midrange() {
        let bass = measured_gain_db(40.0, 0.1, 48_000.0);
        let mid = measured_gain_db(1_000.0, 0.1, 48_000.0);
        let treble = measured_gain_db(12_000.0, 0.1, 48_000.0);

        assert!((8.0..=10.5).contains(&bass), "40 Hz gain {bass} dB");
        assert!(mid.abs() < 1.0, "1 kHz gain {mid} dB");
        assert!((1.5..=3.5).contains(&treble), "12 kHz gain {treble} dB");
    }

    #[test]
    fn amount_scales_the_curve() {
        let (full_low, full_high) = EqualLoudness::targets(true, 1.0, 0.1);
        let (half_low, half_high) = EqualLoudness::targets(true, 0.5, 0.1);
        assert!((half_low - full_low / 2.0).abs() < 0.01);
        assert!((half_high - full_high / 2.0).abs() < 0.01);
        assert_eq!(EqualLoudness::targets(true, 0.0, 0.1), (0.0, 0.0));
        assert_eq!(EqualLoudness::targets(false, 1.0, 0.1), (0.0, 0.0));
    }

    #[test]
    fn extreme_attenuation_is_capped() {
        let (low, high) = EqualLoudness::targets(true, 1.0, 0.0);
        assert_eq!(low, MAX_BASS_DB);
        assert_eq!(high, MAX_TREBLE_DB);

        let (low, high) = EqualLoudness::targets(true, 1.0, 0.0001);
        assert!(low <= MAX_BASS_DB);
        assert!(high <= MAX_TREBLE_DB);
    }

    #[test]
    fn gains_smooth_towards_the_target() {
        let mut processor = EqualLoudness::default();
        // Prime the rate while off, then enable: that is the path a user
        // takes when toggling the switch at runtime and it must ramp.
        processor.configure(false, 1.0, 48_000.0, 0.1);
        processor.configure(true, 1.0, 48_000.0, 0.1);
        let (target_low, _) = EqualLoudness::targets(true, 1.0, 0.1);

        for _ in 0..48 {
            processor.process(0.0, 0.0);
        }
        assert!(processor.applied_low_db > 0.0);
        assert!(
            processor.applied_low_db < target_low * 0.2,
            "1 ms moved {} dB of {target_low}",
            processor.applied_low_db
        );

        for _ in 0..(48_000 / 4) {
            processor.process(0.0, 0.0);
        }
        assert!(
            (processor.applied_low_db - target_low).abs() < 0.1,
            "applied {} dB, target {target_low}",
            processor.applied_low_db
        );
    }

    #[test]
    fn turning_off_fades_out_then_bypasses() {
        let mut processor = EqualLoudness::default();
        processor.configure(true, 1.0, 48_000.0, 0.1);
        for _ in 0..24_000 {
            processor.process(0.0, 0.0);
        }
        assert!(processor.active);

        processor.configure(false, 1.0, 48_000.0, 0.1);
        for _ in 0..48_000 {
            processor.process(0.0, 0.0);
        }
        assert!(!processor.active);
        assert_eq!(processor.process(0.25, -0.25), (0.25, -0.25));
    }

    #[test]
    fn gain_is_consistent_across_sample_rates() {
        let gains: Vec<f32> = [44_100.0, 48_000.0, 96_000.0, 192_000.0]
            .into_iter()
            .map(|rate| measured_gain_db(100.0, 0.1, rate))
            .collect();

        let min = gains.iter().copied().fold(f32::INFINITY, f32::min);
        let max = gains.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        assert!(
            max - min < 1.0,
            "100 Hz gain spread {:.2} dB at {:?}",
            max - min,
            gains
        );
    }

    #[test]
    fn config_sanitizes_amount() {
        let config = EqualLoudnessConfig {
            enabled: true,
            amount: 1.7,
        }
        .sanitized();
        assert!(config.enabled);
        assert_eq!(config.amount, 1.0);

        let config = EqualLoudnessConfig {
            enabled: false,
            amount: f32::NAN,
        }
        .sanitized();
        assert_eq!(config.amount, 1.0);
    }

    #[test]
    fn extreme_inputs_stay_finite() {
        let mut processor = EqualLoudness::default();
        processor.configure(true, 1.0, f32::NAN, f32::NAN);
        for sample in [-1.0f32, 0.0, 1.0, 1e6] {
            let (left, right) = processor.process(sample, sample);
            assert!(left.is_finite(), "left from {sample}");
            assert!(right.is_finite(), "right from {sample}");
        }

        // Non-finite samples are not a real stream input; they may poison the
        // filter state, but the processor must not panic.
        let _ = processor.process(f32::NAN, f32::NAN);
        let _ = processor.process(f32::INFINITY, f32::INFINITY);
    }

    /// Manual measurement on a real file. Run with:
    ///
    /// ```text
    /// V1VID_LOUDNESS_SAMPLE=/path/track.flac \
    /// V1VID_LOUDNESS_VOLUME=0.4 \
    /// cargo test --release -p v1vid-core loudness_compensation_on_file \
    ///     -- --ignored --nocapture
    /// ```
    ///
    /// It reports broadband and octave-band changes, so a "can I hear it at
    /// volume 0.4?" question has numbers instead of a guess.
    #[test]
    #[ignore = "manual file measurement; set V1VID_LOUDNESS_SAMPLE"]
    fn loudness_compensation_on_file() {
        let Ok(path) = std::env::var("V1VID_LOUDNESS_SAMPLE") else {
            return;
        };
        let volume = std::env::var("V1VID_LOUDNESS_VOLUME")
            .ok()
            .and_then(|value| value.parse::<f32>().ok())
            .unwrap_or(0.4);
        let seconds = std::env::var("V1VID_LOUDNESS_SECONDS")
            .ok()
            .and_then(|value| value.parse::<f32>().ok())
            .unwrap_or(60.0);

        let rate = 48_000.0;
        let mut reader =
            crate::decode::Reader::open(std::path::Path::new(&path)).expect("open sample");
        reader.set_target_rate(rate as u32);

        let limit = (seconds * rate) as usize * 2;
        let mut dry = Vec::with_capacity(limit);
        while dry.len() < limit {
            let Some(block) = reader.next_audio().expect("decode sample") else {
                break;
            };
            let take = (limit - dry.len()).min(block.samples.len());
            dry.extend_from_slice(&block.samples[..take]);
        }

        let mut processor = EqualLoudness::default();
        processor.configure(true, 1.0, rate, volume);
        let (low_target, high_target) = EqualLoudness::targets(true, 1.0, volume);
        let attenuation = -20.0 * volume.max(1e-6).log10();

        let mut wet = Vec::with_capacity(dry.len());
        let (dry_frames, _) = dry.as_chunks::<2>();
        for frame in dry_frames {
            let (left, right) = processor.process(frame[0], frame[1]);
            wet.push(left);
            wet.push(right);
        }

        let (wet_frames, _) = wet.as_chunks::<2>();
        let mut dry_energy = 0.0f64;
        let mut wet_energy = 0.0f64;
        for (d, w) in dry_frames.iter().zip(wet_frames) {
            let dry_mono = (d[0] + d[1]) * 0.5;
            let wet_mono = (w[0] + w[1]) * 0.5;
            dry_energy += (dry_mono as f64).powi(2);
            wet_energy += (wet_mono as f64).powi(2);
        }

        println!(
            "file: {path}\nvolume: {volume:.3}  attenuation: {attenuation:.2} dB  \
             low shelf target: {low_target:.2} dB  high shelf target: {high_target:.2} dB\n\
             broadband gain: {:.2} dB",
            10.0 * (wet_energy / dry_energy.max(1e-30)).log10()
        );
        println!("band Hz  dry dBFS  wet dBFS  delta dB");

        for center in [
            31.5f32, 63.0, 125.0, 250.0, 500.0, 1_000.0, 2_000.0, 4_000.0, 8_000.0, 12_000.0,
        ] {
            let filter = Biquad::design(FilterKind::BandPass, rate, center, 0.0, 1.4);
            let mut dry_filter = filter;
            let mut wet_filter = filter;
            let mut dry_band = 0.0f64;
            let mut wet_band = 0.0f64;
            let mut frames = 0usize;

            for (d, w) in dry_frames.iter().zip(wet_frames) {
                let dry_mono = (d[0] + d[1]) * 0.5;
                let wet_mono = (w[0] + w[1]) * 0.5;
                let dry_out = dry_filter.process(dry_mono);
                let wet_out = wet_filter.process(wet_mono);
                dry_band += (dry_out as f64).powi(2);
                wet_band += (wet_out as f64).powi(2);
                frames += 1;
            }

            let dry_db = 10.0 * (dry_band / frames.max(1) as f64).max(1e-30).log10();
            let wet_db = 10.0 * (wet_band / frames.max(1) as f64).max(1e-30).log10();
            println!(
                "{center:7.1}  {dry_db:8.2}  {wet_db:8.2}  {:8.2}",
                wet_db - dry_db
            );
        }
    }
}
