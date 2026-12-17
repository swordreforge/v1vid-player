//! Real-time EQ processing: the dynamic band pair and the allocation-free
//! processor the audio callback runs.

use std::f32::consts::PI;

use crate::eq::{
    Biquad, DEFAULT_SAMPLE_RATE, DynamicMode, DynamicParams, EqBand, EqPreset, FilterKind,
    MAX_MODEL_BANDS,
};

const DYNAMIC_KNEE_DB: f32 = 6.0;

/// Gain and level maths run at roughly this rate. At 192 kHz the control
/// interval is four samples, so `log10`/`exp2` stay around 48 k per second per
/// band instead of 192 k; the linear bell gain is interpolated in between.
const DYNAMIC_CONTROL_RATE: f32 = 48_000.0;

fn control_interval(sample_rate: f32) -> u32 {
    (sample_rate.max(1.0) / DYNAMIC_CONTROL_RATE)
        .round()
        .clamp(1.0, 16.0) as u32
}

/// One-pole coefficient for a time constant of `tau_ms`, over `samples`
/// samples at `sample_rate`. `y += (x - y) * coefficient`.
fn one_pole_coefficient(tau_ms: f32, samples: f32, sample_rate: f32) -> f32 {
    let tau_seconds = (tau_ms * 0.001).max(1e-9);
    let step = samples / (tau_seconds * sample_rate.max(1.0));
    (1.0 - (-step).exp()).clamp(0.0, 1.0)
}

/// Magnitude of the soft-knee gain for a detector that is `over_db` past the
/// threshold in the direction that produces gain. Cut passes
/// `level - threshold`, boost passes `threshold - level`; the curve itself is
/// direction-agnostic, so both modes share it.
pub(crate) fn dynamic_curve_db(over_db: f32, slope: f32, range_db: f32) -> f32 {
    let half_knee = DYNAMIC_KNEE_DB * 0.5;
    let shaped = if over_db <= -half_knee {
        0.0
    } else if over_db >= half_knee {
        slope * over_db
    } else {
        // Quadratic blend: value and slope are continuous at ±half_knee.
        slope * (over_db + half_knee).powi(2) / (2.0 * DYNAMIC_KNEE_DB)
    };
    shaped.clamp(0.0, range_db)
}

/// Topology-preserving state-variable filter (Zavalishin's TPT form).
///
/// Only the band-pass output is used. `k = 1/Q`, so `k * band` has unity peak
/// gain at the centre frequency regardless of Q. That is what lets the
/// dynamic bell use `y = x + (A - 1) * k * v1`: the gain can change every
/// sample while the coefficients stay fixed, and the centre gain is exactly
/// `A` without a coefficient redesign.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Svf {
    ic1: f32,
    ic2: f32,
    g: f32,
    k: f32,
    a1: f32,
    a2: f32,
}

impl Svf {
    fn set(&mut self, sample_rate: f32, freq: f32, q: f32) {
        let rate = sample_rate.max(1.0);
        let freq = freq.clamp(10.0, (rate * 0.49).max(10.0));
        let q = q.clamp(0.1, 10.0);
        let g = (PI * freq / rate).tan();
        let k = 1.0 / q;
        self.g = g;
        self.k = k;
        self.a1 = 1.0 / (1.0 + g * (g + k));
        self.a2 = g * self.a1;
    }

    #[inline]
    fn band(&mut self, input: f32) -> f32 {
        let v3 = input - self.ic2;
        let v1 = self.a1 * self.ic1 + self.a2 * v3;
        let v2 = self.ic2 + self.g * v1;
        self.ic1 = 2.0 * v1 - self.ic1;
        self.ic2 = 2.0 * v2 - self.ic2;
        v1
    }

    fn reset(&mut self) {
        self.ic1 = 0.0;
        self.ic2 = 0.0;
    }
}

/// One dynamic band: two detector filters (L/R), two bell filters (L/R) and
/// the shared envelope/gain state.
///
/// The detector runs on the pre-EQ input, so band order and the static curve
/// do not change what triggers the band. Each channel is filtered before the
/// link, then the louder side drives the gain for both: a hard-left crash
/// cymbal ducks the right channel by the same amount instead of shifting the
/// image.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DynamicBand {
    active: bool,
    mode: DynamicMode,
    threshold_db: f32,
    /// `1 - 1/ratio`; the share of the over-threshold dB that becomes gain.
    slope: f32,
    range_db: f32,
    /// `1 / detect_q`, normalising the band-pass peak to unity at `f0`.
    detect_scale: f32,
    attack_coef: f32,
    release_coef: f32,
    env_coef: f32,
    control: u32,
    tick: u32,
    /// Peak squared magnitude since the last control tick.
    peak_power: f32,
    /// Smoothed band power, linear.
    envelope: f32,
    /// Smoothed gain in dB, shared by both channels.
    pub(crate) gain_db: f32,
    /// Linear bell gain currently applied, and its per-sample ramp.
    bell_gain: f32,
    bell_step: f32,
    detect_left: Svf,
    detect_right: Svf,
    bell_left: Svf,
    bell_right: Svf,
}

impl Default for DynamicBand {
    fn default() -> Self {
        Self {
            active: false,
            mode: DynamicMode::Cut,
            threshold_db: -24.0,
            slope: 0.0,
            range_db: 0.0,
            detect_scale: 1.0,
            attack_coef: 0.0,
            release_coef: 0.0,
            env_coef: 0.0,
            control: 1,
            tick: 0,
            peak_power: 0.0,
            envelope: 0.0,
            gain_db: 0.0,
            bell_gain: 1.0,
            bell_step: 0.0,
            detect_left: Svf::default(),
            detect_right: Svf::default(),
            bell_left: Svf::default(),
            bell_right: Svf::default(),
        }
    }
}

impl DynamicBand {
    pub(crate) fn configure(&mut self, band: &EqBand, sample_rate: f32) {
        if !band.enabled {
            self.disable();
            return;
        }
        let Some(params) = band.dynamic else {
            self.disable();
            return;
        };

        let rate = sample_rate.max(1.0);
        let ratio = params.ratio.clamp(1.0, 20.0);
        let detect_q = params.detect_q.unwrap_or(band.q.min(1.0)).clamp(0.5, 4.0);

        self.active = true;
        self.mode = params.mode;
        self.threshold_db = params.threshold_db.clamp(-60.0, 0.0);
        self.slope = 1.0 - 1.0 / ratio;
        self.range_db = params.range_db.clamp(0.0, 24.0);
        self.detect_scale = 1.0 / detect_q;
        self.control = control_interval(rate);
        self.attack_coef = one_pole_coefficient(params.attack_ms, self.control as f32, rate);
        self.release_coef = one_pole_coefficient(params.release_ms, self.control as f32, rate);
        // A 1 ms detector on a 40 Hz band sees only part of one cycle. Widen
        // the smoothing to one period of the band, capped at 30 ms, so low
        // bands do not pump at twice their centre frequency.
        let env_tau_ms = (1_000.0 / band.freq.max(1.0)).clamp(1.0, 30.0);
        self.env_coef = one_pole_coefficient(env_tau_ms, self.control as f32, rate);

        self.detect_left.set(rate, band.freq, detect_q);
        self.detect_right.set(rate, band.freq, detect_q);
        self.bell_left.set(rate, band.freq, band.q);
        self.bell_right.set(rate, band.freq, band.q);
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active
    }

    fn disable(&mut self) {
        self.active = false;
        self.reset();
    }

    fn reset(&mut self) {
        self.tick = 0;
        self.peak_power = 0.0;
        self.envelope = 0.0;
        self.gain_db = 0.0;
        self.bell_gain = 1.0;
        self.bell_step = 0.0;
        self.detect_left.reset();
        self.detect_right.reset();
        self.bell_left.reset();
        self.bell_right.reset();
    }

    pub(crate) fn target_gain_db(&self, level_db: f32) -> f32 {
        match self.mode {
            DynamicMode::Cut => {
                -dynamic_curve_db(level_db - self.threshold_db, self.slope, self.range_db)
            }
            DynamicMode::Boost => {
                dynamic_curve_db(self.threshold_db - level_db, self.slope, self.range_db)
            }
        }
    }

    /// `dry_*` is the pre-EQ input used only for detection; `left`/`right`
    /// are the signal after this band's static biquad.
    #[inline]
    pub(crate) fn process(
        &mut self,
        dry_left: f32,
        dry_right: f32,
        left: f32,
        right: f32,
    ) -> (f32, f32) {
        let detect_left = self.detect_scale * self.detect_left.band(dry_left);
        let detect_right = self.detect_scale * self.detect_right.band(dry_right);
        let power = detect_left.abs().max(detect_right.abs()).powi(2);
        if power > self.peak_power {
            self.peak_power = power;
        }

        if self.tick == 0 {
            let peak = self.peak_power;
            self.peak_power = 0.0;
            self.envelope += (peak - self.envelope) * self.env_coef;
            if !self.envelope.is_finite() || self.envelope < 1e-15 {
                self.envelope = 0.0;
            }

            let level_db = 10.0 * self.envelope.max(1e-15).log10();
            let target_db = self.target_gain_db(level_db);
            let attacking = match self.mode {
                DynamicMode::Cut => target_db < self.gain_db,
                DynamicMode::Boost => target_db > self.gain_db,
            };
            let coefficient = if attacking {
                self.attack_coef
            } else {
                self.release_coef
            };
            self.gain_db += (target_db - self.gain_db) * coefficient;
            if !self.gain_db.is_finite() {
                self.gain_db = 0.0;
            }
            self.gain_db = self.gain_db.clamp(-self.range_db, self.range_db);

            // 20 dB is a factor of 10; exp2 is cheaper than powf here.
            let target_bell = (self.gain_db * (1.0 / 6.020_600_2)).exp2();
            self.bell_step = (target_bell - self.bell_gain) / self.control as f32;
        }

        self.bell_gain += self.bell_step;
        self.tick += 1;
        if self.tick >= self.control {
            self.tick = 0;
        }

        let band_left = self.bell_left.band(left);
        let band_right = self.bell_right.band(right);
        let delta_left = (self.bell_gain - 1.0) * self.bell_left.k;
        let delta_right = (self.bell_gain - 1.0) * self.bell_right.k;

        (
            left + delta_left * band_left,
            right + delta_right * band_right,
        )
    }
}

/// One band's parameters, copied out of the preset so the audio callback
/// never holds the mutex guard while it interpolates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct BandSpec {
    kind: FilterKind,
    freq: f32,
    gain_db: f32,
    q: f32,
    enabled: bool,
    dynamic: Option<DynamicParams>,
}

impl Default for BandSpec {
    fn default() -> Self {
        Self {
            kind: FilterKind::Peaking,
            freq: 1_000.0,
            gain_db: 0.0,
            q: 1.0,
            enabled: false,
            dynamic: None,
        }
    }
}

impl BandSpec {
    fn to_band(self) -> EqBand {
        EqBand {
            kind: self.kind,
            freq: self.freq,
            gain_db: self.gain_db,
            q: self.q,
            enabled: self.enabled,
            dynamic: self.dynamic,
        }
    }
}

fn specs_from_preset(preset: &EqPreset) -> ([BandSpec; MAX_MODEL_BANDS], usize, f32) {
    let mut specs = [BandSpec::default(); MAX_MODEL_BANDS];
    let count = preset.bands.len().min(MAX_MODEL_BANDS);
    for (slot, band) in specs.iter_mut().zip(preset.bands.iter().take(count)) {
        *slot = BandSpec {
            kind: band.kind,
            freq: band.freq,
            gain_db: band.gain_db,
            q: band.q,
            enabled: band.enabled,
            dynamic: band.dynamic,
        };
    }
    (specs, count, preset.preamp_db)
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

/// Whether this enabled band needs its static biquad stage. A peaking or
/// shelving band at 0 dB is mathematically identity, and the flat preset has
/// sixteen of them, so they should not run through a biquad in the callback.
fn static_stage_active(spec: &BandSpec) -> bool {
    spec.enabled && !(spec.kind.uses_gain() && spec.gain_db == 0.0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Steady,
    Ramp,
    FadeOut,
    FadeIn,
}

/// Numeric edits glide for 30 ms; structural changes (a band appears, changes
/// type, or is enabled/disabled) fade out for 5 ms, swap state, then fade in.
const EDIT_RAMP_MS: f32 = 30.0;
const STRUCTURAL_FADE_MS: f32 = 5.0;
/// Coefficient updates every 32 samples. At 48 kHz that is 0.67 ms, so a
/// 30 ms glide has about 45 steps; at 192 kHz it has 180.
const EDIT_CONTROL_INTERVAL: u32 = 32;

pub struct EqProcessor {
    left: [Biquad; MAX_MODEL_BANDS],
    right: [Biquad; MAX_MODEL_BANDS],
    dynamic: [DynamicBand; MAX_MODEL_BANDS],
    preamp: f32,
    sample_rate: f32,
    /// Parameters currently written into the biquads.
    applied: [BandSpec; MAX_MODEL_BANDS],
    /// Parameters at the start of the current numeric glide.
    ramp_start: [BandSpec; MAX_MODEL_BANDS],
    /// Parameters the current transition is heading for.
    target: [BandSpec; MAX_MODEL_BANDS],
    applied_count: usize,
    target_count: usize,
    /// Bands that actually have a static or dynamic stage, in chain order.
    chain: [u8; MAX_MODEL_BANDS],
    chain_len: usize,
    static_active: [bool; MAX_MODEL_BANDS],
    applied_preamp_db: f32,
    ramp_start_preamp_db: f32,
    target_preamp_db: f32,
    stage: Stage,
    /// Output fade applied after the cascade. Structural changes take the
    /// chain to zero before replacing filter state.
    fade: f32,
    fade_remaining: u32,
    fade_total: u32,
    ramp_remaining: u32,
    ramp_total: u32,
    tick: u32,
}

impl Default for EqProcessor {
    fn default() -> Self {
        let spec = BandSpec::default();
        Self {
            left: [Biquad::identity(); MAX_MODEL_BANDS],
            right: [Biquad::identity(); MAX_MODEL_BANDS],
            dynamic: [DynamicBand::default(); MAX_MODEL_BANDS],
            preamp: 1.0,
            sample_rate: DEFAULT_SAMPLE_RATE,
            applied: [spec; MAX_MODEL_BANDS],
            ramp_start: [spec; MAX_MODEL_BANDS],
            target: [spec; MAX_MODEL_BANDS],
            applied_count: 0,
            target_count: 0,
            chain: [0; MAX_MODEL_BANDS],
            chain_len: 0,
            static_active: [false; MAX_MODEL_BANDS],
            applied_preamp_db: 0.0,
            ramp_start_preamp_db: 0.0,
            target_preamp_db: 0.0,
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

impl EqProcessor {
    /// Designs the biquads at `sample_rate` and starts from zero state. Used at
    /// startup and after a sample-rate change; ordinary edits go through
    /// [`Self::queue_preset`] so filter state survives.
    pub fn set_preset(&mut self, preset: &EqPreset, sample_rate: f32) {
        self.sample_rate = sample_rate.max(1.0);
        let (specs, count, preamp_db) = specs_from_preset(preset);
        self.target = specs;
        self.target_count = count;
        self.target_preamp_db = preamp_db;
        self.apply_target_structurally();
        self.stage = Stage::Steady;
        self.fade = 1.0;
        self.fade_remaining = 0;
        self.ramp_remaining = 0;
        self.tick = 0;
    }

    /// Applies an edit without resetting filter state. Numeric changes glide;
    /// band count, type, enable and dynamic on/off changes fade out, replace
    /// the chain, then fade in. A rate change still takes the hard path,
    /// because every coefficient has to be redesigned anyway.
    pub(crate) fn queue_preset(&mut self, preset: &EqPreset, sample_rate: f32) {
        let sample_rate = sample_rate.max(1.0);
        if (sample_rate - self.sample_rate).abs() > 0.5 {
            self.set_preset(preset, sample_rate);
            return;
        }

        let (specs, count, preamp_db) = specs_from_preset(preset);
        let structural = count != self.applied_count
            || self.applied[..self.applied_count]
                .iter()
                .zip(&specs[..count])
                .any(|(old, new)| {
                    old.kind != new.kind
                        || old.enabled != new.enabled
                        || old.dynamic.is_some() != new.dynamic.is_some()
                });

        self.target = specs;
        self.target_count = count;
        self.target_preamp_db = preamp_db;

        if structural {
            if self.stage != Stage::FadeOut {
                self.start_fade_out();
            }
            return;
        }

        match self.stage {
            // The pending target is replaced; the fade still has to finish
            // before the new layout can be applied.
            Stage::FadeOut => {}
            // A numeric target that arrived during fade-in is picked up by
            // `advance` when the fade reaches one.
            Stage::FadeIn => {}
            Stage::Steady | Stage::Ramp => self.start_ramp(),
        }
    }

    /// The sample rate the current coefficients were designed for.
    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    pub fn process(&mut self, left: f32, right: f32) -> (f32, f32) {
        self.advance();

        // Dynamic bands all detect on the same pre-EQ input, exactly as the
        // plan requires, so the order of the static chain cannot retrigger or
        // hide a band.
        let dry_left = left;
        let dry_right = right;
        let mut left = left * self.preamp;
        let mut right = right * self.preamp;

        for position in 0..self.chain_len {
            let index = self.chain[position] as usize;

            if self.static_active[index] {
                left = self.left[index].process(left);
                right = self.right[index].process(right);
            }

            if self.dynamic[index].is_active() {
                let (next_left, next_right) =
                    self.dynamic[index].process(dry_left, dry_right, left, right);
                left = next_left;
                right = next_right;
            }
        }

        (left * self.fade, right * self.fade)
    }

    pub fn reset(&mut self) {
        // A flush can land in the middle of a fade. Apply the pending target
        // first, otherwise the new preset would be lost: the version check in
        // `EqControl::apply` has already marked it as seen.
        if self.stage != Stage::Steady || self.needs_ramp() {
            self.apply_target_structurally();
        }

        for filter in &mut self.left {
            filter.reset();
        }
        for filter in &mut self.right {
            filter.reset();
        }
        for band in &mut self.dynamic {
            band.reset();
        }

        self.stage = Stage::Steady;
        self.fade = 1.0;
        self.fade_remaining = 0;
        self.ramp_remaining = 0;
        self.tick = 0;
    }

    fn start_ramp(&mut self) {
        if !self.needs_ramp() {
            self.stage = Stage::Steady;
            return;
        }
        self.ramp_start = self.applied;
        self.ramp_start_preamp_db = self.applied_preamp_db;
        self.ramp_total = (self.sample_rate * EDIT_RAMP_MS * 0.001).round().max(1.0) as u32;
        self.ramp_remaining = self.ramp_total;
        self.tick = 0;
        self.stage = Stage::Ramp;
    }

    fn needs_ramp(&self) -> bool {
        if self.applied_count != self.target_count
            || (self.applied_preamp_db - self.target_preamp_db).abs() > 1e-4
        {
            return true;
        }
        self.applied[..self.applied_count]
            .iter()
            .zip(&self.target[..self.target_count])
            .any(|(applied, target)| {
                applied.freq != target.freq
                    || applied.gain_db != target.gain_db
                    || applied.q != target.q
                    || applied.dynamic != target.dynamic
            })
    }

    fn apply_ramp_step(&mut self) {
        self.ramp_remaining = self.ramp_remaining.saturating_sub(EDIT_CONTROL_INTERVAL);
        let t = 1.0 - self.ramp_remaining as f32 / self.ramp_total.max(1) as f32;

        for index in 0..self.applied_count {
            let start = self.ramp_start[index];
            let target = self.target[index];
            let moving =
                start.freq != target.freq || start.gain_db != target.gain_db || start.q != target.q;
            let dynamic_changed = start.dynamic != target.dynamic;
            let spec = BandSpec {
                freq: if start.freq == target.freq {
                    start.freq
                } else {
                    lerp_log(start.freq, target.freq, t)
                },
                gain_db: lerp(start.gain_db, target.gain_db, t),
                q: if start.q == target.q {
                    start.q
                } else {
                    lerp_log(start.q, target.q, t)
                },
                dynamic: target.dynamic,
                ..start
            };

            // A disabled band is identity; interpolating its parameters must
            // not install a real filter into the chain.
            if !spec.enabled {
                self.static_active[index] = false;
                self.applied[index] = spec;
                continue;
            }

            let static_active = static_stage_active(&spec);
            self.static_active[index] = static_active;
            if moving {
                if static_active {
                    let coefficients = Biquad::coefficients(
                        spec.kind,
                        self.sample_rate,
                        spec.freq,
                        spec.gain_db,
                        spec.q,
                    );
                    self.left[index].set_coefficients(coefficients);
                    self.right[index].set_coefficients(coefficients);
                } else {
                    // Reset at the identity point so a later ramp up does not
                    // resume state frozen from before the band went silent.
                    self.left[index] = Biquad::identity();
                    self.right[index] = Biquad::identity();
                }
            }
            if spec.dynamic.is_some() && (moving || dynamic_changed) {
                self.dynamic[index].configure(&spec.to_band(), self.sample_rate);
            }
            self.applied[index] = spec;
        }
        self.rebuild_chain();

        let preamp_db = lerp(self.ramp_start_preamp_db, self.target_preamp_db, t);
        if (preamp_db - self.applied_preamp_db).abs() > 1e-5 {
            self.applied_preamp_db = preamp_db;
            self.preamp = 10f32.powf(preamp_db / 20.0);
        }
    }

    fn finish_ramp(&mut self) {
        // The last step lands exactly on the target, but keep this as a guard
        // for ramps shorter than one control interval.
        self.applied = self.target;
        self.applied_count = self.target_count;
        self.applied_preamp_db = self.target_preamp_db;
        self.preamp = 10f32.powf(self.target_preamp_db / 20.0);
        self.stage = Stage::Steady;
        self.fade = 1.0;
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

    /// Replaces the whole chain at zero output. Only called when the fade has
    /// reached zero, or from `reset` before the state is cleared.
    fn apply_target_structurally(&mut self) {
        self.applied_count = self.target_count;
        self.applied_preamp_db = self.target_preamp_db;
        self.preamp = 10f32.powf(self.target_preamp_db / 20.0);

        for index in 0..MAX_MODEL_BANDS {
            let spec = self.target[index];
            let enabled = index < self.target_count && spec.enabled;
            let static_active = enabled && static_stage_active(&spec);
            self.static_active[index] = static_active;
            if static_active {
                let filter =
                    Biquad::design(spec.kind, self.sample_rate, spec.freq, spec.gain_db, spec.q);
                self.left[index] = filter;
                self.right[index] = filter;
            } else {
                self.left[index] = Biquad::identity();
                self.right[index] = Biquad::identity();
            }
            if enabled {
                self.dynamic[index].configure(&spec.to_band(), self.sample_rate);
            } else {
                self.dynamic[index].disable();
            }
            self.applied[index] = spec;
        }
        self.rebuild_chain();

        self.ramp_start = self.applied;
        self.ramp_start_preamp_db = self.applied_preamp_db;
    }

    fn rebuild_chain(&mut self) {
        self.chain_len = 0;
        for index in 0..self.applied_count {
            if self.static_active[index] || self.dynamic[index].is_active() {
                self.chain[self.chain_len] = index as u8;
                self.chain_len += 1;
            }
        }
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
                    if self.needs_ramp() {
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

pub fn soft_limit(sample: f32) -> f32 {
    const THRESHOLD: f32 = 0.891_250_9;

    let magnitude = sample.abs();
    if magnitude <= THRESHOLD {
        return sample;
    }

    let over = (magnitude - THRESHOLD) / (1.0 - THRESHOLD);
    let limited = THRESHOLD + (1.0 - THRESHOLD) * over.tanh();
    sample.signum() * limited.min(1.0)
}
