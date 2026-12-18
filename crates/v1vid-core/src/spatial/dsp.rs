//! Real-time spatial processing: 2x2 matrix / M-S, static per-channel EQ,
//! width / balance and an IIR bass-mono stage. Crossfeed and FIR convolution
//! arrive in later milestones; this stage is allocation-free in `process`.

use super::crossfeed::Crossfeed;
use crate::eq::{Biquad, FilterKind};
use crate::spatial::{
    ChannelMode, CrossfeedPreset, DEFAULT_SAMPLE_RATE, MAX_SPATIAL_BANDS, MatrixConfig,
    SpatialEqBand, SpatialPreset,
};

/// Bass-mono low-pass Butterworth Q (second order, -3 dB at the cutoff).
const BASS_MONO_Q: f32 = std::f32::consts::FRAC_1_SQRT_2;
const EDIT_RAMP_MS: f32 = 30.0;
const STRUCTURAL_FADE_MS: f32 = 5.0;
const EDIT_CONTROL_INTERVAL: u32 = 32;

#[derive(Debug, Clone, Copy, PartialEq)]
struct BandSpec {
    kind: FilterKind,
    freq: f32,
    gain_db: f32,
    q: f32,
    enabled: bool,
}

impl Default for BandSpec {
    fn default() -> Self {
        Self {
            kind: FilterKind::Peaking,
            freq: 1_000.0,
            gain_db: 0.0,
            q: 1.0,
            enabled: false,
        }
    }
}

impl BandSpec {
    fn from_band(band: &SpatialEqBand) -> Self {
        Self {
            kind: band.kind,
            freq: band.freq,
            gain_db: band.gain_db,
            q: band.q,
            enabled: band.enabled,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ChannelSpec {
    bands: [BandSpec; MAX_SPATIAL_BANDS],
    count: usize,
}

impl Default for ChannelSpec {
    fn default() -> Self {
        Self {
            bands: [BandSpec::default(); MAX_SPATIAL_BANDS],
            count: 0,
        }
    }
}

impl ChannelSpec {
    fn from_bands(bands: &[SpatialEqBand]) -> Self {
        let mut spec = Self::default();
        let count = bands.len().min(MAX_SPATIAL_BANDS);
        for (slot, band) in spec.bands.iter_mut().zip(bands.iter()).take(count) {
            *slot = BandSpec::from_band(band);
        }
        spec.count = count;
        spec
    }

    /// Layout changes need a fade-out / swap / fade-in; numeric changes glide.
    fn layout_differs(&self, other: &Self) -> bool {
        if self.count != other.count {
            return true;
        }
        self.bands[..self.count]
            .iter()
            .zip(&other.bands[..other.count])
            .any(|(old, new)| old.kind != new.kind || old.enabled != new.enabled)
    }

    fn params_differ(&self, other: &Self) -> bool {
        if self.count != other.count {
            return true;
        }
        self.bands[..self.count]
            .iter()
            .zip(&other.bands[..other.count])
            .any(|(old, new)| old.freq != new.freq || old.gain_db != new.gain_db || old.q != new.q)
    }
}

/// Fixed-size copy of the DSP-relevant fields. No `Vec` or `String` so the
/// audio callback can copy it without allocating.
#[derive(Debug, Clone, Copy, PartialEq)]
struct SpatialSpec {
    channel_mode: ChannelMode,
    matrix: MatrixConfig,
    left: ChannelSpec,
    right: ChannelSpec,
    mid: ChannelSpec,
    side: ChannelSpec,
    width: f32,
    balance: f32,
    bass_enabled: bool,
    bass_freq: f32,
    crossfeed_on: bool,
    crossfeed_cutoff_hz: f32,
    crossfeed_delay_ms: f32,
    crossfeed_cross_gain: f32,
    crossfeed_direct_gain: f32,
}

impl SpatialSpec {
    fn from_preset(preset: &SpatialPreset) -> Self {
        let crossfeed = preset.crossfeed.effective();
        Self {
            channel_mode: preset.channel_mode,
            matrix: preset.matrix,
            left: ChannelSpec::from_bands(&preset.left_eq),
            right: ChannelSpec::from_bands(&preset.right_eq),
            mid: ChannelSpec::from_bands(&preset.mid_eq),
            side: ChannelSpec::from_bands(&preset.side_eq),
            width: preset.width,
            balance: preset.balance,
            bass_enabled: preset.bass_mono.enabled,
            bass_freq: preset.bass_mono.freq_hz,
            crossfeed_on: preset.crossfeed.preset != CrossfeedPreset::Off,
            crossfeed_cutoff_hz: crossfeed.cutoff_hz,
            crossfeed_delay_ms: crossfeed.delay_ms,
            crossfeed_cross_gain: crossfeed.cross_gain,
            crossfeed_direct_gain: crossfeed.direct_gain_comp,
        }
    }

    fn is_structural_change(&self, next: &Self) -> bool {
        self.channel_mode != next.channel_mode
            || self.bass_enabled != next.bass_enabled
            || self.crossfeed_on != next.crossfeed_on
            || self.crossfeed_delay_ms != next.crossfeed_delay_ms
            || self.left.layout_differs(&next.left)
            || self.right.layout_differs(&next.right)
            || self.mid.layout_differs(&next.mid)
            || self.side.layout_differs(&next.side)
    }

    fn needs_ramp(&self, next: &Self) -> bool {
        self.channel_mode != next.channel_mode
            || self.matrix != next.matrix
            || self.width != next.width
            || self.balance != next.balance
            || self.bass_enabled != next.bass_enabled
            || self.bass_freq != next.bass_freq
            || self.crossfeed_cutoff_hz != next.crossfeed_cutoff_hz
            || self.crossfeed_delay_ms != next.crossfeed_delay_ms
            || self.crossfeed_cross_gain != next.crossfeed_cross_gain
            || self.crossfeed_direct_gain != next.crossfeed_direct_gain
            || self.left.params_differ(&next.left)
            || self.right.params_differ(&next.right)
            || self.mid.params_differ(&next.mid)
            || self.side.params_differ(&next.side)
    }
}

/// Whether a band needs a real filter in the chain. Gain-less types (LP/HP/
/// BP/notch/all-pass) always run; peaking/shelves at 0 dB are identity.
fn static_stage_active(band: &BandSpec) -> bool {
    band.enabled && !(band.kind.uses_gain() && band.gain_db == 0.0)
}

struct EqBank {
    filters: [Biquad; MAX_SPATIAL_BANDS],
    active: [bool; MAX_SPATIAL_BANDS],
    count: usize,
}

impl Default for EqBank {
    fn default() -> Self {
        Self {
            filters: [Biquad::identity(); MAX_SPATIAL_BANDS],
            active: [false; MAX_SPATIAL_BANDS],
            count: 0,
        }
    }
}

impl EqBank {
    fn design(&mut self, spec: &ChannelSpec, sample_rate: f32) {
        self.count = spec.count;
        for index in 0..MAX_SPATIAL_BANDS {
            if index < spec.count {
                let band = spec.bands[index];
                let active = static_stage_active(&band);
                self.active[index] = active;
                if active {
                    self.filters[index] =
                        Biquad::design(band.kind, sample_rate, band.freq, band.gain_db, band.q);
                } else {
                    self.filters[index] = Biquad::identity();
                }
            } else {
                self.active[index] = false;
                self.filters[index] = Biquad::identity();
            }
        }
    }

    #[inline]
    fn process(&mut self, mut sample: f32) -> f32 {
        for index in 0..self.count {
            if self.active[index] {
                sample = self.filters[index].process(sample);
            }
        }
        sample
    }

    fn reset(&mut self) {
        for filter in &mut self.filters {
            filter.reset();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Steady,
    Ramp,
    FadeOut,
    FadeIn,
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Frequency and Q glide in the log domain so a sweep sounds even; gain glides
/// linearly in dB.
fn lerp_log(a: f32, b: f32, t: f32) -> f32 {
    if a <= 0.0 || b <= 0.0 {
        return lerp(a, b, t);
    }
    (a.ln() + (b.ln() - a.ln()) * t).exp()
}

pub struct SpatialProcessor {
    left_eq: EqBank,
    right_eq: EqBank,
    mid_eq: EqBank,
    side_eq: EqBank,
    bass_lp: Biquad,
    crossfeed: Crossfeed,
    applied: SpatialSpec,
    ramp_start: SpatialSpec,
    target: SpatialSpec,
    sample_rate: f32,
    stage: Stage,
    fade: f32,
    fade_remaining: u32,
    fade_total: u32,
    ramp_remaining: u32,
    ramp_total: u32,
    tick: u32,
}

impl Default for SpatialProcessor {
    fn default() -> Self {
        let spec = SpatialSpec::from_preset(&SpatialPreset::default());
        Self {
            left_eq: EqBank::default(),
            right_eq: EqBank::default(),
            mid_eq: EqBank::default(),
            side_eq: EqBank::default(),
            bass_lp: Biquad::identity(),
            crossfeed: Crossfeed::new(),
            applied: spec,
            ramp_start: spec,
            target: spec,
            sample_rate: DEFAULT_SAMPLE_RATE,
            stage: Stage::Steady,
            fade: 1.0,
            fade_remaining: 0,
            fade_total: 0,
            ramp_remaining: 0,
            ramp_total: 0,
            tick: 0,
        }
    }
}

impl SpatialProcessor {
    /// Designs the filters at `sample_rate` and starts from zero state. Used
    /// at startup, on a rate change, and when M4.0 callers want a hard rebuild.
    pub fn set_preset(&mut self, preset: &SpatialPreset, sample_rate: f32) {
        self.sample_rate = sample_rate.max(1.0);
        self.target = SpatialSpec::from_preset(preset);
        self.apply_target_structurally();
        self.stage = Stage::Steady;
        self.fade = 1.0;
        self.fade_remaining = 0;
        self.ramp_remaining = 0;
        self.tick = 0;
    }

    /// Applies an edit without resetting filter state. Numeric changes glide;
    /// channel mode, bass-mono enable, or band layout changes fade out, swap
    /// state and fade in. A rate change still takes the hard rebuild path.
    pub(crate) fn queue_preset(&mut self, preset: &SpatialPreset, sample_rate: f32) {
        let sample_rate = sample_rate.max(1.0);
        if (sample_rate - self.sample_rate).abs() > 0.5 {
            self.set_preset(preset, sample_rate);
            return;
        }

        let spec = SpatialSpec::from_preset(preset);
        let structural = self.applied.is_structural_change(&spec);
        self.target = spec;

        if structural {
            if self.stage != Stage::FadeOut {
                self.start_fade_out();
            }
            return;
        }

        match self.stage {
            Stage::FadeOut | Stage::FadeIn => {}
            Stage::Steady | Stage::Ramp => self.start_ramp(),
        }
    }

    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// Fixed processing latency in frames. Zero until FIR convolution exists.
    pub fn latency_frames(&self) -> u32 {
        0
    }

    #[inline]
    pub fn process(&mut self, left: f32, right: f32) -> (f32, f32) {
        self.advance();

        let (mut left, mut right) = match self.applied.channel_mode {
            ChannelMode::Stereo => (self.left_eq.process(left), self.right_eq.process(right)),
            ChannelMode::MidSide => {
                let mut mid = (left + right) * 0.5;
                let mut side = (left - right) * 0.5;
                mid = self.mid_eq.process(mid);
                side = self.side_eq.process(side);
                (mid + side, mid - side)
            }
            ChannelMode::Matrix => {
                let matrix = self.applied.matrix;
                (
                    matrix.ll * left + matrix.lr * right,
                    matrix.rl * left + matrix.rr * right,
                )
            }
        };

        if self.applied.width != 1.0 || self.applied.balance != 0.0 || self.applied.bass_enabled {
            let mid = (left + right) * 0.5;
            let mut side = (left - right) * 0.5;
            side *= self.applied.width;
            if self.applied.bass_enabled {
                let low = self.bass_lp.process(side);
                side -= low;
            }
            left = mid + side;
            right = mid - side;
            if self.applied.balance > 0.0 {
                left *= 1.0 - self.applied.balance;
            } else if self.applied.balance < 0.0 {
                right *= 1.0 + self.applied.balance;
            }
        }

        if self.applied.crossfeed_on {
            let (next_left, next_right) = self.crossfeed.process(left, right);
            left = next_left;
            right = next_right;
        }

        (left * self.fade, right * self.fade)
    }

    pub fn reset(&mut self) {
        // A flush can land mid-fade; apply the pending target first, mirroring
        // `EqProcessor::reset`.
        if self.stage != Stage::Steady || self.applied.needs_ramp(&self.target) {
            self.apply_target_structurally();
        }

        self.left_eq.reset();
        self.right_eq.reset();
        self.mid_eq.reset();
        self.side_eq.reset();
        self.bass_lp.reset();
        self.crossfeed.reset();

        self.stage = Stage::Steady;
        self.fade = 1.0;
        self.fade_remaining = 0;
        self.ramp_remaining = 0;
        self.tick = 0;
    }

    fn apply_target_structurally(&mut self) {
        self.applied = self.target;
        let rate = self.sample_rate;
        self.left_eq.design(&self.applied.left, rate);
        self.right_eq.design(&self.applied.right, rate);
        self.mid_eq.design(&self.applied.mid, rate);
        self.side_eq.design(&self.applied.side, rate);
        if self.applied.bass_enabled {
            self.bass_lp = Biquad::design(
                FilterKind::LowPass,
                rate,
                self.applied.bass_freq,
                0.0,
                BASS_MONO_Q,
            );
        } else {
            self.bass_lp = Biquad::identity();
        }
        self.crossfeed.configure(
            rate,
            self.applied.crossfeed_cutoff_hz,
            self.applied.crossfeed_delay_ms,
            self.applied.crossfeed_cross_gain,
            self.applied.crossfeed_direct_gain,
        );
        self.ramp_start = self.applied;
    }

    fn start_ramp(&mut self) {
        if !self.applied.needs_ramp(&self.target) {
            self.stage = Stage::Steady;
            return;
        }
        self.ramp_start = self.applied;
        self.ramp_total = (self.sample_rate * EDIT_RAMP_MS * 0.001).round().max(1.0) as u32;
        self.ramp_remaining = self.ramp_total;
        self.tick = 0;
        self.stage = Stage::Ramp;
    }

    fn start_fade_out(&mut self) {
        let base = (self.sample_rate * STRUCTURAL_FADE_MS * 0.001)
            .round()
            .max(1.0) as u32;
        let total = ((self.fade.max(0.0) * base as f32).round() as u32).max(1);
        self.fade_total = total;
        self.fade_remaining = total;
        self.stage = Stage::FadeOut;
    }

    fn start_fade_in(&mut self) {
        let base = (self.sample_rate * STRUCTURAL_FADE_MS * 0.001)
            .round()
            .max(1.0) as u32;
        self.fade_total = base;
        self.fade_remaining = base;
        self.fade = 0.0;
        self.stage = Stage::FadeIn;
    }

    fn finish_ramp(&mut self) {
        self.applied = self.target;
        self.stage = Stage::Steady;
        self.fade = 1.0;
    }

    fn apply_ramp_step(&mut self) {
        self.ramp_remaining = self.ramp_remaining.saturating_sub(EDIT_CONTROL_INTERVAL);
        let t = 1.0 - self.ramp_remaining as f32 / self.ramp_total.max(1) as f32;
        let start = self.ramp_start;
        let target = self.target;
        let rate = self.sample_rate;

        let mut applied = self.applied;
        applied.matrix = MatrixConfig {
            ll: lerp(start.matrix.ll, target.matrix.ll, t),
            lr: lerp(start.matrix.lr, target.matrix.lr, t),
            rl: lerp(start.matrix.rl, target.matrix.rl, t),
            rr: lerp(start.matrix.rr, target.matrix.rr, t),
        };
        applied.width = lerp(start.width, target.width, t);
        applied.balance = lerp(start.balance, target.balance, t);
        applied.bass_freq = if start.bass_freq == target.bass_freq {
            start.bass_freq
        } else {
            lerp_log(start.bass_freq, target.bass_freq, t)
        };
        if applied.bass_enabled && start.bass_freq != target.bass_freq {
            let coefficients = Biquad::coefficients(
                FilterKind::LowPass,
                rate,
                applied.bass_freq,
                0.0,
                BASS_MONO_Q,
            );
            self.bass_lp.set_coefficients(coefficients);
        }
        applied.crossfeed_cutoff_hz =
            lerp(start.crossfeed_cutoff_hz, target.crossfeed_cutoff_hz, t);
        applied.crossfeed_cross_gain =
            lerp(start.crossfeed_cross_gain, target.crossfeed_cross_gain, t);
        applied.crossfeed_direct_gain =
            lerp(start.crossfeed_direct_gain, target.crossfeed_direct_gain, t);
        if applied.crossfeed_on
            && (start.crossfeed_cutoff_hz != target.crossfeed_cutoff_hz
                || start.crossfeed_cross_gain != target.crossfeed_cross_gain
                || start.crossfeed_direct_gain != target.crossfeed_direct_gain)
        {
            self.crossfeed.update_parameters(
                applied.crossfeed_cutoff_hz,
                applied.crossfeed_cross_gain,
                applied.crossfeed_direct_gain,
            );
        }

        Self::ramp_channel_bank(
            &mut self.left_eq,
            &start.left,
            &target.left,
            &mut applied.left,
            t,
            rate,
        );
        Self::ramp_channel_bank(
            &mut self.right_eq,
            &start.right,
            &target.right,
            &mut applied.right,
            t,
            rate,
        );
        Self::ramp_channel_bank(
            &mut self.mid_eq,
            &start.mid,
            &target.mid,
            &mut applied.mid,
            t,
            rate,
        );
        Self::ramp_channel_bank(
            &mut self.side_eq,
            &start.side,
            &target.side,
            &mut applied.side,
            t,
            rate,
        );
        self.applied = applied;
    }

    fn ramp_channel_bank(
        bank: &mut EqBank,
        start: &ChannelSpec,
        target: &ChannelSpec,
        applied: &mut ChannelSpec,
        t: f32,
        sample_rate: f32,
    ) {
        // Counts and layouts are equal here: structural changes take the fade
        // path, so only numeric parameters glide.
        let count = target.count.min(MAX_SPATIAL_BANDS);
        applied.count = count;
        for index in 0..count {
            let a = start.bands[index];
            let b = target.bands[index];
            let band = BandSpec {
                kind: b.kind,
                enabled: b.enabled,
                freq: if a.freq == b.freq {
                    a.freq
                } else {
                    lerp_log(a.freq, b.freq, t)
                },
                gain_db: lerp(a.gain_db, b.gain_db, t),
                q: if a.q == b.q {
                    a.q
                } else {
                    lerp_log(a.q, b.q, t)
                },
            };
            applied.bands[index] = band;
            let moving = a.freq != b.freq || a.gain_db != b.gain_db || a.q != b.q;
            let active = static_stage_active(&band);
            bank.active[index] = active;
            if active {
                if moving {
                    let coefficients = Biquad::coefficients(
                        band.kind,
                        sample_rate,
                        band.freq,
                        band.gain_db,
                        band.q,
                    );
                    bank.filters[index].set_coefficients(coefficients);
                }
            } else if moving {
                bank.filters[index] = Biquad::identity();
            }
        }
        bank.count = count;
    }

    fn advance(&mut self) {
        match self.stage {
            Stage::Steady => {}
            Stage::FadeOut => {
                self.fade_remaining = self.fade_remaining.saturating_sub(1);
                self.fade = self.fade_remaining as f32 / self.fade_total.max(1) as f32;
                if self.fade_remaining == 0 {
                    self.apply_target_structurally();
                    self.fade = 0.0;
                    self.start_fade_in();
                }
            }
            Stage::FadeIn => {
                self.fade_remaining = self.fade_remaining.saturating_sub(1);
                self.fade = 1.0 - self.fade_remaining as f32 / self.fade_total.max(1) as f32;
                if self.fade_remaining == 0 {
                    self.fade = 1.0;
                    self.stage = Stage::Steady;
                    if self.applied.needs_ramp(&self.target) {
                        self.start_ramp();
                    }
                }
            }
            Stage::Ramp => {
                if self.tick == 0 {
                    self.apply_ramp_step();
                    if self.ramp_remaining == 0 {
                        self.finish_ramp();
                        return;
                    }
                }
                self.tick = (self.tick + 1) % EDIT_CONTROL_INTERVAL;
            }
        }
    }
}
