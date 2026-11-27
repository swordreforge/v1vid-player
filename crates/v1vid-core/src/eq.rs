use std::f32::consts::PI;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use biquad::{Biquad as _, Coefficients, DirectForm2Transposed, Type};
use serde::{Deserialize, Serialize};

pub const MAX_BANDS: usize = 16;
/// Upper bound for the fixed processor arrays. The editor and importers stop
/// at `MAX_BANDS` for now; keeping the model at 32 avoids reworking the
/// allocation-free callback when the UI grows.
pub const MAX_MODEL_BANDS: usize = 32;
/// Fallback rate for configs and tests. Playback always designs at the
/// connected stream rate, because `follow` can run at 44.1, 96 or 192 kHz.
pub const DEFAULT_SAMPLE_RATE: f32 = 48_000.0;

/// Shape of one EQ band. AutoEQ's `PK`/`LSC`/`HSC`/`LPQ`/`HPQ` map onto the
/// same RBJ designs; `LP`/`HP` are accepted as aliases when importing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FilterKind {
    #[default]
    Peaking,
    LowShelf,
    HighShelf,
    LowPass,
    HighPass,
    BandPass,
    Notch,
    AllPass,
}

impl FilterKind {
    fn biquad_type(self, gain_db: f32) -> Type<f32> {
        match self {
            Self::Peaking => Type::PeakingEQ(gain_db),
            Self::LowShelf => Type::LowShelf(gain_db),
            Self::HighShelf => Type::HighShelf(gain_db),
            Self::LowPass => Type::LowPass,
            Self::HighPass => Type::HighPass,
            Self::BandPass => Type::BandPass,
            Self::Notch => Type::Notch,
            Self::AllPass => Type::AllPass,
        }
    }

    /// Only these types use `Gain`; a missing gain on a filter or shelf is an
    /// import error, while LP/HP/BP/notch/all-pass lines are gain-less.
    fn uses_gain(self) -> bool {
        matches!(self, Self::Peaking | Self::LowShelf | Self::HighShelf)
    }

    /// Accepts both CLI names (`peaking`, `low_shelf`, …) and AutoEQ tokens
    /// (`PK`, `LSC`, `HPQ`, …). Used by the importer and `ctl eq band`.
    pub fn parse_name(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "pk" | "peak" | "peaking" => Some(Self::Peaking),
            "ls" | "lsc" | "lowshelf" | "low_shelf" => Some(Self::LowShelf),
            "hs" | "hsc" | "highshelf" | "high_shelf" => Some(Self::HighShelf),
            "lp" | "lpq" | "lowpass" | "low_pass" => Some(Self::LowPass),
            "hp" | "hpq" | "highpass" | "high_pass" => Some(Self::HighPass),
            "bp" | "bandpass" | "band_pass" => Some(Self::BandPass),
            "no" | "notch" => Some(Self::Notch),
            "ap" | "allpass" | "all_pass" => Some(Self::AllPass),
            _ => None,
        }
    }

    fn from_autoeq(token: &str) -> Option<Self> {
        Self::parse_name(token)
    }
}

/// Dynamic-mode selector for a band. The DSP is implemented in M1 step 3;
/// the data model is stored now so presets can carry it without a migration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DynamicMode {
    #[default]
    Cut,
    Boost,
}

impl DynamicMode {
    pub fn parse_name(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "cut" | "down" => Some(Self::Cut),
            "boost" | "up" => Some(Self::Boost),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DynamicParams {
    pub mode: DynamicMode,
    pub threshold_db: f32,
    pub ratio: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    pub range_db: f32,
    pub detect_q: Option<f32>,
}

impl Default for DynamicParams {
    fn default() -> Self {
        Self {
            mode: DynamicMode::Cut,
            threshold_db: -24.0,
            ratio: 2.0,
            attack_ms: 5.0,
            release_ms: 100.0,
            range_db: 12.0,
            detect_q: None,
        }
    }
}

impl DynamicParams {
    fn validate(&self) -> Result<(), String> {
        if !self.threshold_db.is_finite() || !(-60.0..=0.0).contains(&self.threshold_db) {
            return Err(format!("threshold out of range: {}", self.threshold_db));
        }
        if !self.ratio.is_finite() || !(1.0..=20.0).contains(&self.ratio) {
            return Err(format!("ratio out of range: {}", self.ratio));
        }
        if !self.attack_ms.is_finite() || !(0.5..=200.0).contains(&self.attack_ms) {
            return Err(format!("attack out of range: {}", self.attack_ms));
        }
        if !self.release_ms.is_finite() || !(5.0..=2_000.0).contains(&self.release_ms) {
            return Err(format!("release out of range: {}", self.release_ms));
        }
        if !self.range_db.is_finite() || !(0.0..=24.0).contains(&self.range_db) {
            return Err(format!("range out of range: {}", self.range_db));
        }
        if let Some(q) = self.detect_q
            && (!q.is_finite() || !(0.5..=4.0).contains(&q))
        {
            return Err(format!("detect Q out of range: {q}"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EqBand {
    #[serde(default)]
    pub kind: FilterKind,
    #[serde(default = "default_freq")]
    pub freq: f32,
    #[serde(default)]
    pub gain_db: f32,
    #[serde(default = "default_q")]
    pub q: f32,
    #[serde(default)]
    pub dynamic: Option<DynamicParams>,
}

impl EqBand {
    pub fn peaking(freq: f32, gain_db: f32, q: f32) -> Self {
        Self {
            kind: FilterKind::Peaking,
            freq,
            gain_db,
            q,
            dynamic: None,
        }
    }
}

fn default_freq() -> f32 {
    1000.0
}

fn default_q() -> f32 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EqPreset {
    #[serde(default = "default_name")]
    pub name: String,
    #[serde(default)]
    pub preamp_db: f32,
    #[serde(default)]
    pub bands: Vec<EqBand>,
}

fn default_name() -> String {
    "Flat".into()
}

impl Default for EqPreset {
    fn default() -> Self {
        Self::flat()
    }
}

impl EqPreset {
    pub fn flat() -> Self {
        let bands = (0..MAX_BANDS)
            .map(|index| {
                let position = index as f32 / (MAX_BANDS - 1) as f32;
                let freq = 20.0 * (20_000.0f32 / 20.0).powf(position);
                EqBand::peaking(freq, 0.0, std::f32::consts::SQRT_2)
            })
            .collect();

        Self {
            name: "Flat".into(),
            preamp_db: 0.0,
            bands,
        }
    }

    pub fn leteciel_mira() -> Self {
        Self {
            name: "Leteciel MIRA (JM-1)".into(),
            preamp_db: -3.5,
            bands: vec![
                EqBand::peaking(488.0, 3.8, 0.60),
                EqBand::peaking(2156.0, -3.9, 1.36),
                EqBand::peaking(4608.0, -6.0, 2.00),
                EqBand::peaking(20.0, -1.9, 1.26),
                EqBand::peaking(35.0, -2.3, 0.86),
                EqBand::peaking(8957.0, -2.5, 2.00),
                EqBand::peaking(3429.0, 4.0, 2.00),
                EqBand::peaking(1038.0, -1.2, 1.58),
                EqBand::peaking(161.0, 0.5, 1.42),
                EqBand::peaking(64.0, -0.9, 1.51),
            ],
        }
    }

    pub fn from_autoeq(
        text: &str,
        name: impl Into<String>,
        sample_rate: f32,
    ) -> Result<Self, String> {
        let mut preset = Self {
            name: name.into(),
            preamp_db: 0.0,
            bands: Vec::new(),
        };
        let mut preamp_seen = false;

        for line in text.lines() {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("Preamp:") {
                preset.preamp_db = parse_first_number(rest)
                    .ok_or_else(|| format!("invalid preamp line: {line}"))?;
                preamp_seen = true;
                continue;
            }

            if !line.starts_with("Filter") {
                continue;
            }
            if line
                .split_whitespace()
                .any(|token| token.eq_ignore_ascii_case("OFF"))
            {
                continue;
            }

            let tokens: Vec<&str> = line.split_whitespace().collect();
            let kind = tokens
                .iter()
                .find_map(|token| FilterKind::from_autoeq(token))
                .ok_or_else(|| format!("unsupported filter type: {line}"))?;

            let freq = token_after(&tokens, "Fc")
                .and_then(parse_number)
                .ok_or_else(|| format!("missing Fc: {line}"))?;
            let gain_db = if kind.uses_gain() {
                token_after(&tokens, "Gain")
                    .and_then(parse_number)
                    .ok_or_else(|| format!("missing Gain: {line}"))?
            } else {
                0.0
            };
            let q = token_after(&tokens, "Q")
                .and_then(parse_number)
                .ok_or_else(|| format!("missing Q: {line}"))?;

            if !freq.is_finite() || !(10.0..=24_000.0).contains(&freq) {
                return Err(format!("freq out of range: {line}"));
            }
            if !gain_db.is_finite() || !(-24.0..=24.0).contains(&gain_db) {
                return Err(format!("gain out of range: {line}"));
            }
            if !q.is_finite() || !(0.1..=10.0).contains(&q) {
                return Err(format!("Q out of range: {line}"));
            }

            if preset.bands.len() >= MAX_BANDS {
                return Err(format!("too many filters (max {MAX_BANDS})"));
            }

            preset.bands.push(EqBand {
                kind,
                freq,
                gain_db,
                q,
                dynamic: None,
            });
        }

        if preset.bands.is_empty() {
            return Err("no parametric filters found".into());
        }

        let auto_preamp = preset.auto_preamp(sample_rate);
        if !preamp_seen || auto_preamp < preset.preamp_db {
            preset.preamp_db = auto_preamp;
        }

        preset.validate()?;
        Ok(preset)
    }

    /// Maximum boost across 20 Hz–20 kHz, evaluated with the same sample rate
    /// the filters will run at. A 1 kHz band designed for 48 kHz is a 2 kHz
    /// band at 96 kHz, so the preamp compensation has to follow the stream.
    pub fn auto_preamp(&self, sample_rate: f32) -> f32 {
        let sample_rate = sample_rate.max(1.0);
        let max_freq = 20_000.0f32.min(sample_rate * 0.49);
        if max_freq <= 20.0 {
            return 0.0;
        }

        let mut max_gain = 0.0f32;
        for step in 0..=300 {
            let freq = 20.0 * (max_freq / 20.0).powf(step as f32 / 300.0);
            let mut gain = 0.0f32;
            for band in &self.bands {
                gain += Biquad::design(band.kind, sample_rate, band.freq, band.gain_db, band.q)
                    .magnitude_db(freq, sample_rate);
            }
            max_gain = max_gain.max(gain);
        }

        if max_gain > 0.0 {
            -(max_gain + 0.2)
        } else {
            0.0
        }
    }

    /// Validates the preset at the IPC/import boundary. The audio callback
    /// still clamps, but a bad saved preset should fail before it reaches the
    /// realtime path.
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("preset name is empty".into());
        }
        if !self.preamp_db.is_finite() || !(-60.0..=24.0).contains(&self.preamp_db) {
            return Err(format!("preamp out of range: {}", self.preamp_db));
        }
        if self.bands.len() > MAX_BANDS {
            return Err(format!(
                "too many bands ({} > {MAX_BANDS})",
                self.bands.len()
            ));
        }

        for (index, band) in self.bands.iter().enumerate() {
            let number = index + 1;
            if !band.freq.is_finite() || !(10.0..=24_000.0).contains(&band.freq) {
                return Err(format!("band {number}: freq out of range: {}", band.freq));
            }
            if !band.gain_db.is_finite() || !(-24.0..=24.0).contains(&band.gain_db) {
                return Err(format!(
                    "band {number}: gain out of range: {}",
                    band.gain_db
                ));
            }
            if !band.q.is_finite() || !(0.1..=10.0).contains(&band.q) {
                return Err(format!("band {number}: Q out of range: {}", band.q));
            }
            if let Some(dynamic) = &band.dynamic {
                dynamic
                    .validate()
                    .map_err(|error| format!("band {number}: {error}"))?;
            }
        }

        Ok(())
    }
}

fn token_after<'a>(tokens: &'a [&str], key: &str) -> Option<&'a str> {
    let index = tokens.iter().position(|token| *token == key)?;
    tokens.get(index + 1).copied()
}

fn parse_first_number(text: &str) -> Option<f32> {
    text.split_whitespace().find_map(parse_number)
}

fn parse_number(text: &str) -> Option<f32> {
    text.trim_end_matches("dB").parse().ok()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EqConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub preset: EqPreset,
    /// Named user presets. Kept next to the active preset so `config.json`
    /// stays the single source of truth for the CLI and the daemon.
    #[serde(default)]
    pub saved: Vec<EqPreset>,
    /// Schema version for future migrations. Old configs load as version 1.
    #[serde(default = "eq_config_version")]
    pub version: u32,
}

fn eq_config_version() -> u32 {
    1
}

impl Default for EqConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            preset: EqPreset::leteciel_mira(),
            saved: Vec::new(),
            version: eq_config_version(),
        }
    }
}

pub struct EqControl {
    enabled: AtomicBool,
    version: AtomicU64,
    preset: Mutex<EqPreset>,
}

impl EqControl {
    pub fn new(preset: EqPreset) -> Self {
        Self {
            enabled: AtomicBool::new(false),
            version: AtomicU64::new(0),
            preset: Mutex::new(preset),
        }
    }

    pub fn set(&self, enabled: bool, preset: Option<EqPreset>) {
        if let Some(preset) = preset
            && let Ok(mut slot) = self.preset.lock()
        {
            *slot = preset;
        }
        self.enabled.store(enabled, Ordering::Release);
        self.version.fetch_add(1, Ordering::Release);
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn preset_name(&self) -> String {
        self.preset
            .lock()
            .map(|preset| preset.name.clone())
            .unwrap_or_else(|_| "Flat".into())
    }

    /// Applies a new preset, or rebuilds the same preset when the stream rate
    /// changed. `follow` mode reconnects at the track rate without bumping the
    /// preset version, so the version check alone would leave stale
    /// coefficients designed for the previous rate.
    pub fn apply(
        &self,
        processor: &mut EqProcessor,
        seen_version: &mut u64,
        sample_rate: f32,
        seen_rate: &mut f32,
    ) {
        let version = self.version.load(Ordering::Acquire);
        let sample_rate = sample_rate.max(1.0);
        let rate_changed = (sample_rate - *seen_rate).abs() > 0.5;
        if version == *seen_version && !rate_changed {
            return;
        }

        if let Ok(preset) = self.preset.try_lock() {
            processor.set_preset(&preset, sample_rate);
            *seen_version = version;
            *seen_rate = sample_rate;
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Biquad {
    coefficients: Coefficients<f32>,
    state: DirectForm2Transposed<f32>,
}

fn identity_coefficients() -> Coefficients<f32> {
    Coefficients {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    }
}

impl Biquad {
    fn identity() -> Self {
        let coefficients = identity_coefficients();
        Self {
            coefficients,
            state: DirectForm2Transposed::new(coefficients),
        }
    }

    fn design(kind: FilterKind, sample_rate: f32, freq: f32, gain_db: f32, q: f32) -> Self {
        let sample_rate = sample_rate.max(1.0);
        let max_freq = (sample_rate * 0.49).max(10.0);
        let freq = freq.clamp(10.0, max_freq);
        let q = q.clamp(0.1, 10.0);
        let normalized_f0 = (freq / (sample_rate * 0.5)).clamp(1e-4, 0.999);
        let coefficients =
            Coefficients::from_normalized_params(kind.biquad_type(gain_db), normalized_f0, q)
                .unwrap_or_else(|_| identity_coefficients());

        Self {
            coefficients,
            state: DirectForm2Transposed::new(coefficients),
        }
    }

    fn process(&mut self, sample: f32) -> f32 {
        self.state.run(sample)
    }

    fn magnitude_db(&self, freq: f32, sample_rate: f32) -> f32 {
        let w = 2.0 * PI * freq / sample_rate.max(1.0);
        let (sin1, cos1) = (w.sin(), w.cos());
        let (sin2, cos2) = (2.0 * w).sin_cos();
        let numerator =
            (self.coefficients.b0 + self.coefficients.b1 * cos1 + self.coefficients.b2 * cos2)
                .hypot(self.coefficients.b1 * sin1 + self.coefficients.b2 * sin2);
        let denominator = (1.0 + self.coefficients.a1 * cos1 + self.coefficients.a2 * cos2)
            .hypot(self.coefficients.a1 * sin1 + self.coefficients.a2 * sin2);
        20.0 * (numerator / denominator.max(1e-12)).log10()
    }

    fn reset(&mut self) {
        self.state.reset_state();
    }
}

pub struct EqProcessor {
    left: [Biquad; MAX_MODEL_BANDS],
    right: [Biquad; MAX_MODEL_BANDS],
    count: usize,
    preamp: f32,
    sample_rate: f32,
}

impl Default for EqProcessor {
    fn default() -> Self {
        Self {
            left: [Biquad::identity(); MAX_MODEL_BANDS],
            right: [Biquad::identity(); MAX_MODEL_BANDS],
            count: 0,
            preamp: 1.0,
            sample_rate: DEFAULT_SAMPLE_RATE,
        }
    }
}

impl EqProcessor {
    /// Designs the biquads at `sample_rate`, which must be the rate the
    /// callback is actually running at. A filter designed for 48 kHz and run
    /// at 96 kHz puts its centre at twice the requested frequency.
    pub fn set_preset(&mut self, preset: &EqPreset, sample_rate: f32) {
        self.sample_rate = sample_rate.max(1.0);
        self.preamp = 10f32.powf(preset.preamp_db / 20.0);
        self.count = preset.bands.len().min(MAX_MODEL_BANDS);

        for index in 0..MAX_MODEL_BANDS {
            if let Some(band) = preset.bands.get(index) {
                let filter =
                    Biquad::design(band.kind, self.sample_rate, band.freq, band.gain_db, band.q);
                self.left[index] = filter;
                self.right[index] = filter;
            } else {
                self.left[index] = Biquad::identity();
                self.right[index] = Biquad::identity();
            }
        }
    }

    /// The sample rate the current coefficients were designed for.
    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    pub fn process(&mut self, left: f32, right: f32) -> (f32, f32) {
        let mut left = left * self.preamp;
        let mut right = right * self.preamp;

        for index in 0..self.count {
            left = self.left[index].process(left);
            right = self.right[index].process(right);
        }

        (left, right)
    }

    pub fn reset(&mut self) {
        for filter in &mut self.left {
            filter.reset();
        }
        for filter in &mut self.right {
            filter.reset();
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_gain(processor: &mut EqProcessor, freq: f32, sample_rate: f32) -> f32 {
        let total = (sample_rate * 0.5) as usize;
        let step = 2.0 * PI * freq / sample_rate;
        let mut phase = 0.0f32;
        let mut input_energy = 0.0f64;
        let mut output_energy = 0.0f64;

        for index in 0..total {
            let input = phase.sin() * 0.1;
            phase += step;
            if phase > 2.0 * PI {
                phase -= 2.0 * PI;
            }
            let (left, _) = processor.process(input, input);
            if index >= total / 2 {
                input_energy += f64::from(input * input);
                output_energy += f64::from(left * left);
            }
        }

        (10.0 * (output_energy / input_energy).log10()) as f32
    }

    fn peak_preset(freq: f32, gain_db: f32) -> EqPreset {
        EqPreset {
            name: "test".into(),
            preamp_db: 0.0,
            bands: vec![EqBand::peaking(freq, gain_db, 1.0)],
        }
    }

    #[test]
    fn flat_preset_is_unity() {
        let mut processor = EqProcessor::default();
        processor.set_preset(&EqPreset::flat(), DEFAULT_SAMPLE_RATE);
        let (left, right) = processor.process(0.25, -0.5);
        assert!((left - 0.25).abs() < 1e-6);
        assert!((right + 0.5).abs() < 1e-6);
    }

    #[test]
    fn peaking_filter_hits_requested_gain() {
        let filter = Biquad::design(FilterKind::Peaking, DEFAULT_SAMPLE_RATE, 1000.0, 6.0, 1.0);
        assert!((filter.magnitude_db(1000.0, DEFAULT_SAMPLE_RATE) - 6.0).abs() < 0.05);
    }

    #[test]
    fn peaking_gain_holds_at_supported_rates() {
        for rate in [44_100.0, 48_000.0, 96_000.0, 192_000.0] {
            let filter = Biquad::design(FilterKind::Peaking, rate, 1000.0, 6.0, 1.0);
            let gain = filter.magnitude_db(1000.0, rate);
            assert!((gain - 6.0).abs() < 0.05, "gain {gain} at {rate} Hz");
        }
    }

    #[test]
    fn filter_types_have_expected_response() {
        let rate = DEFAULT_SAMPLE_RATE;

        let low_shelf = Biquad::design(FilterKind::LowShelf, rate, 200.0, 6.0, 0.707);
        assert!((low_shelf.magnitude_db(20.0, rate) - 6.0).abs() < 0.5);
        assert!(low_shelf.magnitude_db(10_000.0, rate).abs() < 0.5);

        let high_shelf = Biquad::design(FilterKind::HighShelf, rate, 5_000.0, 6.0, 0.707);
        assert!((high_shelf.magnitude_db(15_000.0, rate) - 6.0).abs() < 0.5);
        assert!(high_shelf.magnitude_db(100.0, rate).abs() < 0.5);

        let low_pass = Biquad::design(FilterKind::LowPass, rate, 1_000.0, 0.0, 0.707);
        assert!((low_pass.magnitude_db(1_000.0, rate) + 3.0).abs() < 0.3);
        assert!(low_pass.magnitude_db(10_000.0, rate) < -30.0);
        assert!(low_pass.magnitude_db(100.0, rate).abs() < 0.3);

        let high_pass = Biquad::design(FilterKind::HighPass, rate, 1_000.0, 0.0, 0.707);
        assert!((high_pass.magnitude_db(1_000.0, rate) + 3.0).abs() < 0.3);
        assert!(high_pass.magnitude_db(100.0, rate) < -30.0);
        assert!(high_pass.magnitude_db(10_000.0, rate).abs() < 0.3);

        let notch = Biquad::design(FilterKind::Notch, rate, 1_000.0, 0.0, 1.0);
        assert!(notch.magnitude_db(1_000.0, rate) < -40.0);
        assert!(notch.magnitude_db(100.0, rate).abs() < 0.5);

        // `biquad`'s BandPass is the constant-skirt variant, so its peak gain
        // is Q; use Q=1 here to test the 0 dB centre.
        let band_pass = Biquad::design(FilterKind::BandPass, rate, 1_000.0, 0.0, 1.0);
        let band_peak = band_pass.magnitude_db(1_000.0, rate);
        assert!(band_peak.abs() < 0.1, "band-pass peak {band_peak}");
        assert!(band_pass.magnitude_db(100.0, rate) < -19.0);

        let all_pass = Biquad::design(FilterKind::AllPass, rate, 1_000.0, 0.0, 1.0);
        for freq in [100.0, 1_000.0, 10_000.0] {
            assert!(all_pass.magnitude_db(freq, rate).abs() < 0.05);
        }
    }

    #[test]
    fn parses_autoeq_profile() {
        let text = "\
Preamp: -3.5 dB
Filter 1: ON PK Fc 488 Hz Gain 3.8 dB Q 0.60
Filter 2: ON PK Fc 2156 Hz Gain -3.9 dB Q 1.36
";
        let preset = EqPreset::from_autoeq(text, "test", DEFAULT_SAMPLE_RATE).unwrap();
        assert_eq!(preset.name, "test");
        assert_eq!(preset.bands.len(), 2);
        assert!((preset.bands[0].freq - 488.0).abs() < 1e-3);
        assert!((preset.bands[0].gain_db - 3.8).abs() < 1e-3);
        assert!(preset.preamp_db <= 0.0);
    }

    #[test]
    fn parses_autoeq_filter_types() {
        let text = "\
Filter 1: ON LSC Fc 105 Hz Gain 5.5 dB Q 0.70
Filter 2: ON HSC Fc 10000 Hz Gain -4.0 dB Q 0.70
Filter 3: ON LPQ Fc 20000 Hz Q 0.70
Filter 4: ON HPQ Fc 30 Hz Q 0.70
Filter 5: OFF PK Fc 1000 Hz Gain 12.0 dB Q 1.0
";
        let preset = EqPreset::from_autoeq(text, "types", DEFAULT_SAMPLE_RATE).unwrap();
        assert_eq!(preset.bands.len(), 4);
        assert_eq!(preset.bands[0].kind, FilterKind::LowShelf);
        assert_eq!(preset.bands[1].kind, FilterKind::HighShelf);
        assert_eq!(preset.bands[2].kind, FilterKind::LowPass);
        assert_eq!(preset.bands[2].gain_db, 0.0);
        assert_eq!(preset.bands[3].kind, FilterKind::HighPass);
    }

    #[test]
    fn rejects_unknown_autoeq_filter_type() {
        let text = "Filter 1: ON XX Fc 1000 Hz Gain 0 dB Q 1.0";
        assert!(EqPreset::from_autoeq(text, "bad", DEFAULT_SAMPLE_RATE).is_err());
    }

    #[test]
    fn old_band_without_kind_defaults_to_peaking() {
        let json =
            r#"{"name":"old","preamp_db":0.0,"bands":[{"freq":1000.0,"gain_db":3.0,"q":1.0}]}"#;
        let preset: EqPreset = serde_json::from_str(json).unwrap();
        assert_eq!(preset.bands[0].kind, FilterKind::Peaking);
    }

    #[test]
    fn flat_preset_tracks_the_current_band_limit() {
        let preset = EqPreset::flat();
        assert_eq!(preset.bands.len(), MAX_BANDS);
        preset.validate().unwrap();
    }

    #[test]
    fn validate_rejects_too_many_bands() {
        let bands = (0..=MAX_BANDS)
            .map(|index| EqBand::peaking(100.0 + index as f32, 0.0, 1.0))
            .collect();
        let preset = EqPreset {
            name: "too many".into(),
            preamp_db: 0.0,
            bands,
        };
        assert!(preset.validate().is_err());
    }

    #[test]
    fn validate_rejects_bad_dynamic_params() {
        let mut band = EqBand::peaking(1000.0, -3.0, 1.0);
        band.dynamic = Some(DynamicParams {
            threshold_db: 10.0,
            ..DynamicParams::default()
        });
        let preset = EqPreset {
            name: "dynamic".into(),
            preamp_db: 0.0,
            bands: vec![band],
        };
        assert!(preset.validate().is_err());
    }

    #[test]
    fn old_eq_config_gets_saved_and_version_defaults() {
        let json = r#"{"enabled":true,"preset":{"name":"old","preamp_db":0.0,"bands":[{"freq":1000.0,"gain_db":3.0,"q":1.0}]}}"#;
        let config: EqConfig = serde_json::from_str(json).unwrap();
        assert!(config.enabled);
        assert!(config.saved.is_empty());
        assert_eq!(config.version, 1);
        assert_eq!(config.preset.bands[0].kind, FilterKind::Peaking);
        assert!(config.preset.bands[0].dynamic.is_none());
    }

    #[test]
    fn dynamic_params_roundtrip() {
        let mut band = EqBand::peaking(1000.0, 0.0, 1.0);
        band.dynamic = Some(DynamicParams {
            mode: DynamicMode::Boost,
            threshold_db: -30.0,
            ratio: 3.0,
            attack_ms: 8.0,
            release_ms: 120.0,
            range_db: 6.0,
            detect_q: Some(1.0),
        });
        let preset = EqPreset {
            name: "dynamic".into(),
            preamp_db: 0.0,
            bands: vec![band],
        };
        preset.validate().unwrap();

        let text = serde_json::to_string(&preset).unwrap();
        let back: EqPreset = serde_json::from_str(&text).unwrap();
        let dynamic = back.bands[0].dynamic.unwrap();
        assert_eq!(dynamic.mode, DynamicMode::Boost);
        assert!((dynamic.threshold_db + 30.0).abs() < 1e-6);
    }

    #[test]
    fn auto_preamp_compensates_boost() {
        let preset = peak_preset(1000.0, 6.0);
        for rate in [44_100.0, 48_000.0, 96_000.0, 192_000.0] {
            let preamp = preset.auto_preamp(rate);
            assert!(preamp < -6.0, "preamp {preamp} at {rate} Hz");
        }
    }

    /// This is the regression for the old fixed-48k bug: designing at 96 kHz
    /// and processing at 96 kHz must still hit the requested 1 kHz gain.
    #[test]
    fn processor_designs_at_stream_rate() {
        let mut processor = EqProcessor::default();
        processor.set_preset(&peak_preset(1000.0, 6.0), 96_000.0);
        assert!((processor.sample_rate() - 96_000.0).abs() < 1.0);

        let gain = sine_gain(&mut processor, 1000.0, 96_000.0);
        assert!((gain - 6.0).abs() < 0.2, "gain {gain} at 96 kHz");
    }

    #[test]
    fn eq_control_rebuilds_on_rate_change() {
        let control = EqControl::new(peak_preset(1000.0, 6.0));
        let mut processor = EqProcessor::default();
        let mut seen_version = 0;
        let mut seen_rate = 0.0;

        control.apply(&mut processor, &mut seen_version, 48_000.0, &mut seen_rate);
        assert!((processor.sample_rate() - 48_000.0).abs() < 1.0);

        // Same preset version, new stream rate: `apply` must still rebuild.
        control.apply(&mut processor, &mut seen_version, 96_000.0, &mut seen_rate);
        assert!((processor.sample_rate() - 96_000.0).abs() < 1.0);

        let gain = sine_gain(&mut processor, 1000.0, 96_000.0);
        assert!((gain - 6.0).abs() < 0.2, "gain {gain} at 96 kHz");
    }

    #[test]
    fn soft_limiter_leaves_normal_signal_untouched() {
        assert_eq!(soft_limit(0.5), 0.5);
        assert!(soft_limit(2.0).abs() <= 1.0);
    }
}
