//! Configurable crossfeed: delayed, low-passed opposite channel mixed in.
//! Parameters come from the spatial preset (`Weak` / `Strong` presets or a
//! `Custom` configuration); the delay and low-pass coefficient scale with the
//! connected stream rate.

use std::f32::consts::PI;

/// Delay line length in samples. The maximum custom delay is 2.0 ms, which is
/// 768 samples at the 384 kHz pipeline maximum; keep headroom for index math.
pub(crate) const MAX_DELAY: usize = 1024;

/// Fixed processing stage used by [`SpatialProcessor`]. The caller decides
/// whether the stage is enabled; this type only runs the filter.
pub(crate) struct Crossfeed {
    left_delay: [f32; MAX_DELAY],
    right_delay: [f32; MAX_DELAY],
    position: usize,
    left_lowpass: f32,
    right_lowpass: f32,
    sample_rate: f32,
    delay: usize,
    alpha: f32,
    cross_gain: f32,
    direct_gain: f32,
}

impl Default for Crossfeed {
    fn default() -> Self {
        Self::new()
    }
}

impl Crossfeed {
    pub(crate) fn new() -> Self {
        Self {
            left_delay: [0.0; MAX_DELAY],
            right_delay: [0.0; MAX_DELAY],
            position: 0,
            left_lowpass: 0.0,
            right_lowpass: 0.0,
            sample_rate: 48_000.0,
            delay: 0,
            alpha: lowpass_alpha(700.0, 48_000.0),
            cross_gain: 0.0,
            direct_gain: 1.0,
        }
    }

    /// Hard configuration at `sample_rate`; resets the delay line and low-pass
    /// state. Delay/coefficients are derived from the stream rate, so a rate
    /// reconnect rebuilds them the same way the legacy stage did.
    pub(crate) fn configure(
        &mut self,
        sample_rate: f32,
        cutoff_hz: f32,
        delay_ms: f32,
        cross_gain: f32,
        direct_gain: f32,
    ) {
        let rate = sample_rate.max(1.0);
        self.sample_rate = rate;
        let delay_samples = (delay_ms.max(0.0) * rate / 1_000.0).round();
        self.delay = (delay_samples.max(0.0) as usize).min(MAX_DELAY - 1);
        self.alpha = lowpass_alpha(cutoff_hz, rate);
        self.cross_gain = cross_gain;
        self.direct_gain = direct_gain;
        self.reset();
    }

    /// Updates smooth parameters while preserving state. The delay is not
    /// changed here: delay changes take the structural fade path.
    pub(crate) fn update_parameters(&mut self, cutoff_hz: f32, cross_gain: f32, direct_gain: f32) {
        self.alpha = lowpass_alpha(cutoff_hz, self.sample_rate);
        self.cross_gain = cross_gain;
        self.direct_gain = direct_gain;
    }

    #[inline]
    pub(crate) fn process(&mut self, left: f32, right: f32) -> (f32, f32) {
        // Both terms stay below MAX_DELAY, so one conditional subtract replaces
        // a modulo in the per-sample path.
        let mut delayed_index = self.position + MAX_DELAY - self.delay;
        if delayed_index >= MAX_DELAY {
            delayed_index -= MAX_DELAY;
        }
        let delayed_left = self.left_delay[delayed_index];
        let delayed_right = self.right_delay[delayed_index];

        self.left_lowpass += self.alpha * (delayed_left - self.left_lowpass);
        self.right_lowpass += self.alpha * (delayed_right - self.right_lowpass);

        let output_left = left * self.direct_gain + self.cross_gain * self.right_lowpass;
        let output_right = right * self.direct_gain + self.cross_gain * self.left_lowpass;

        self.left_delay[self.position] = left;
        self.right_delay[self.position] = right;
        self.position += 1;
        if self.position == MAX_DELAY {
            self.position = 0;
        }

        (output_left, output_right)
    }

    pub(crate) fn reset(&mut self) {
        self.left_delay.fill(0.0);
        self.right_delay.fill(0.0);
        self.position = 0;
        self.left_lowpass = 0.0;
        self.right_lowpass = 0.0;
    }

    #[cfg(test)]
    pub(crate) fn delay_samples(&self) -> usize {
        self.delay
    }

    #[cfg(test)]
    pub(crate) fn alpha(&self) -> f32 {
        self.alpha
    }
}

fn lowpass_alpha(cutoff: f32, sample_rate: f32) -> f32 {
    1.0 - (-2.0 * PI * cutoff / sample_rate.max(1.0)).exp()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crossfeeds_low_frequencies_after_delay() {
        let mut crossfeed = Crossfeed::new();
        crossfeed.configure(48_000.0, 700.0, 14_000.0 / 48_000.0, 0.20, 0.9);

        let mut right_energy = 0.0;
        for frame in 0..200 {
            let left = if frame % 2 == 0 { 0.5 } else { -0.5 };
            let (_, right) = crossfeed.process(left, 0.0);
            right_energy += right.abs();
        }

        assert!(right_energy > 0.0);
    }

    #[test]
    fn delay_and_cutoff_scale_with_the_stream_rate() {
        let mut crossfeed = Crossfeed::new();
        crossfeed.configure(96_000.0, 700.0, 14_000.0 / 48_000.0, 0.20, 0.9);
        assert_eq!(crossfeed.delay_samples(), 28);
        assert!((crossfeed.alpha() - lowpass_alpha(700.0, 96_000.0)).abs() < 1e-6);

        crossfeed.configure(384_000.0, 900.0, 18_000.0 / 48_000.0, 0.35, 0.825);
        assert_eq!(crossfeed.delay_samples(), 144);
        assert!(crossfeed.delay_samples() < MAX_DELAY);
        let (left, right) = crossfeed.process(1.0, 0.0);
        assert!(left.is_finite() && right.is_finite());
    }

    #[test]
    fn maximum_custom_delay_fits_at_384khz() {
        let mut crossfeed = Crossfeed::new();
        crossfeed.configure(384_000.0, 3_000.0, 2.0, 0.8, 0.6);
        assert_eq!(crossfeed.delay_samples(), 768);
        assert!(crossfeed.delay_samples() < MAX_DELAY);
    }
}
