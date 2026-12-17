use std::f32::consts::PI;

use crate::model::CrossfeedMode;

/// Delay line length in samples. The longest setting is 18 samples at the
/// 48 kHz reference, which scales to 144 samples at the 384 kHz maximum stream
/// rate; the extra room keeps the index arithmetic away from the bound.
const MAX_DELAY: usize = 160;
/// The delay settings below are defined at this rate. Playback can run at
/// 44.1-384 kHz in `follow`, so both the delay line length and the low-pass
/// coefficient have to scale with the stream rate.
const REFERENCE_RATE: f32 = 48_000.0;

#[derive(Debug, Clone, Copy)]
struct Settings {
    delay_at_reference: usize,
    cross_gain: f32,
    cutoff: f32,
}

pub struct Crossfeed {
    mode: CrossfeedMode,
    left_delay: [f32; MAX_DELAY],
    right_delay: [f32; MAX_DELAY],
    position: usize,
    left_lowpass: f32,
    right_lowpass: f32,
    settings: Settings,
    sample_rate: f32,
    delay: usize,
    alpha: f32,
    direct_gain: f32,
}

impl Default for Crossfeed {
    fn default() -> Self {
        Self::new()
    }
}

impl Crossfeed {
    pub fn new() -> Self {
        Self {
            mode: CrossfeedMode::Off,
            left_delay: [0.0; MAX_DELAY],
            right_delay: [0.0; MAX_DELAY],
            position: 0,
            left_lowpass: 0.0,
            right_lowpass: 0.0,
            settings: settings_for(CrossfeedMode::Off),
            sample_rate: REFERENCE_RATE,
            delay: 0,
            alpha: lowpass_alpha(700.0, REFERENCE_RATE),
            direct_gain: 1.0,
        }
    }

    pub fn set_mode(&mut self, mode: CrossfeedMode) {
        if mode == self.mode {
            return;
        }

        self.mode = mode;
        self.settings = settings_for(mode);
        self.apply_rate();
        self.reset();
    }

    /// Re-scales the delay and low-pass coefficient after a rate reconnect.
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let sample_rate = sample_rate.max(1.0);
        if (sample_rate - self.sample_rate).abs() <= 0.5 {
            return;
        }

        self.sample_rate = sample_rate;
        self.apply_rate();
        self.reset();
    }

    fn apply_rate(&mut self) {
        // The per-sample index calculation relies on this bound.
        let scaled =
            (self.settings.delay_at_reference as f32 * self.sample_rate / REFERENCE_RATE).round();
        self.delay = (scaled.max(0.0) as usize).min(MAX_DELAY - 1);
        self.alpha = lowpass_alpha(self.settings.cutoff, self.sample_rate);
        self.direct_gain = 1.0 - self.settings.cross_gain * 0.5;
    }

    pub fn process(&mut self, left: f32, right: f32) -> (f32, f32) {
        if self.mode == CrossfeedMode::Off {
            return (left, right);
        }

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

        let output_left = left * self.direct_gain + self.settings.cross_gain * self.right_lowpass;
        let output_right = right * self.direct_gain + self.settings.cross_gain * self.left_lowpass;

        self.left_delay[self.position] = left;
        self.right_delay[self.position] = right;
        self.position += 1;
        if self.position == MAX_DELAY {
            self.position = 0;
        }

        (output_left, output_right)
    }

    pub fn reset(&mut self) {
        self.left_delay.fill(0.0);
        self.right_delay.fill(0.0);
        self.position = 0;
        self.left_lowpass = 0.0;
        self.right_lowpass = 0.0;
    }
}

fn settings_for(mode: CrossfeedMode) -> Settings {
    match mode {
        CrossfeedMode::Off => Settings {
            delay_at_reference: 0,
            cross_gain: 0.0,
            cutoff: 700.0,
        },
        CrossfeedMode::Weak => Settings {
            delay_at_reference: 14,
            cross_gain: 0.20,
            cutoff: 700.0,
        },
        CrossfeedMode::Strong => Settings {
            delay_at_reference: 18,
            cross_gain: 0.35,
            cutoff: 900.0,
        },
    }
}

fn lowpass_alpha(cutoff: f32, sample_rate: f32) -> f32 {
    1.0 - (-2.0 * PI * cutoff / sample_rate.max(1.0)).exp()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_is_identity() {
        let mut crossfeed = Crossfeed::new();
        assert_eq!(crossfeed.process(0.25, -0.5), (0.25, -0.5));
    }

    #[test]
    fn crossfeeds_low_frequencies_after_delay() {
        let mut crossfeed = Crossfeed::new();
        crossfeed.set_mode(CrossfeedMode::Weak);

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
        crossfeed.set_mode(CrossfeedMode::Weak);
        crossfeed.set_sample_rate(96_000.0);
        assert_eq!(crossfeed.delay, 28);
        assert!((crossfeed.alpha - lowpass_alpha(700.0, 96_000.0)).abs() < 1e-6);

        crossfeed.set_mode(CrossfeedMode::Strong);
        crossfeed.set_sample_rate(384_000.0);
        assert_eq!(crossfeed.delay, 144);
        assert!(crossfeed.delay < MAX_DELAY);
        let (left, right) = crossfeed.process(1.0, 0.0);
        assert!(left.is_finite() && right.is_finite());
    }

    #[test]
    fn strong_has_more_crossfeed_than_weak() {
        assert!(
            settings_for(CrossfeedMode::Strong).cross_gain
                > settings_for(CrossfeedMode::Weak).cross_gain
        );
    }
}
