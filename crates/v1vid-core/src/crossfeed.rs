use std::f32::consts::PI;

use crate::model::CrossfeedMode;

const MAX_DELAY: usize = 64;
const SAMPLE_RATE: f32 = 48_000.0;

#[derive(Debug, Clone, Copy)]
struct Settings {
    delay: usize,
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
            alpha: lowpass_alpha(settings_for(CrossfeedMode::Off).cutoff),
            direct_gain: 1.0,
        }
    }

    pub fn set_mode(&mut self, mode: CrossfeedMode) {
        if mode == self.mode {
            return;
        }

        self.mode = mode;
        self.settings = settings_for(mode);
        // The per-sample index calculation relies on this bound.
        self.settings.delay = self.settings.delay.min(MAX_DELAY - 1);
        self.alpha = lowpass_alpha(self.settings.cutoff);
        self.direct_gain = 1.0 - self.settings.cross_gain * 0.5;
        self.reset();
    }

    pub fn process(&mut self, left: f32, right: f32) -> (f32, f32) {
        if self.mode == CrossfeedMode::Off {
            return (left, right);
        }

        // Both terms stay below MAX_DELAY, so one conditional subtract replaces
        // a modulo in the per-sample path.
        let mut delayed_index = self.position + MAX_DELAY - self.settings.delay;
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
            delay: 0,
            cross_gain: 0.0,
            cutoff: 700.0,
        },
        CrossfeedMode::Weak => Settings {
            delay: 14,
            cross_gain: 0.20,
            cutoff: 700.0,
        },
        CrossfeedMode::Strong => Settings {
            delay: 18,
            cross_gain: 0.35,
            cutoff: 900.0,
        },
    }
}

fn lowpass_alpha(cutoff: f32) -> f32 {
    1.0 - (-2.0 * PI * cutoff / SAMPLE_RATE).exp()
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
    fn strong_has_more_crossfeed_than_weak() {
        assert!(
            settings_for(CrossfeedMode::Strong).cross_gain
                > settings_for(CrossfeedMode::Weak).cross_gain
        );
    }
}
