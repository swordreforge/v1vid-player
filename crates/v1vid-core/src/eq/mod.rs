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
    /// import error, while LP/HP/BP/notch/all-pass lines are gain-less. The
    /// editor uses this to hide a gain slider that does nothing.
    pub fn uses_gain(self) -> bool {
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

/// Dynamic-mode selector for a band. `Cut` attenuates the band when its level
/// is above the threshold; `Boost` raises it when the band is below the
/// threshold. Both use the same soft-knee curve, just mirrored around it.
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EqBand {
    #[serde(default)]
    pub kind: FilterKind,
    #[serde(default = "default_freq")]
    pub freq: f32,
    #[serde(default)]
    pub gain_db: f32,
    #[serde(default = "default_q")]
    pub q: f32,
    /// Old presets have no such field and stay enabled. Disabled bands are
    /// identity in the static chain and their dynamic detector is off, so an
    /// editor can bypass a band without deleting it.
    #[serde(default = "default_enabled")]
    pub enabled: bool,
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
            enabled: true,
            dynamic: None,
        }
    }

    /// Magnitude of this band alone, in dB. Disabled bands return 0 so the
    /// editor can draw a selected band without special-casing bypass.
    pub fn response_db(&self, freq: f32, sample_rate: f32) -> f32 {
        if !self.enabled {
            return 0.0;
        }
        Biquad::design(
            self.kind,
            sample_rate.max(1.0),
            self.freq,
            self.gain_db,
            self.q,
        )
        .magnitude_db(freq, sample_rate.max(1.0))
    }
}

fn default_freq() -> f32 {
    1000.0
}

fn default_q() -> f32 {
    1.0
}

fn default_enabled() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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

        for (index, raw_line) in text.lines().enumerate() {
            let number = index + 1;
            let line = raw_line.trim();
            if let Some(rest) = line.strip_prefix("Preamp:") {
                preset.preamp_db = parse_first_number(rest)
                    .ok_or_else(|| format!("line {number}: invalid preamp line: {line}"))?;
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
                .ok_or_else(|| format!("line {number}: unsupported filter type: {line}"))?;

            let freq = token_after(&tokens, "Fc")
                .and_then(parse_number)
                .ok_or_else(|| format!("line {number}: missing Fc: {line}"))?;
            let gain_db = if kind.uses_gain() {
                token_after(&tokens, "Gain")
                    .and_then(parse_number)
                    .ok_or_else(|| format!("line {number}: missing Gain: {line}"))?
            } else {
                0.0
            };
            let q = token_after(&tokens, "Q")
                .and_then(parse_number)
                .ok_or_else(|| format!("line {number}: missing Q: {line}"))?;

            if !freq.is_finite() || !(10.0..=24_000.0).contains(&freq) {
                return Err(format!("line {number}: freq out of range: {line}"));
            }
            if !gain_db.is_finite() || !(-24.0..=24.0).contains(&gain_db) {
                return Err(format!("line {number}: gain out of range: {line}"));
            }
            if !q.is_finite() || !(0.1..=10.0).contains(&q) {
                return Err(format!("line {number}: Q out of range: {line}"));
            }

            if preset.bands.len() >= MAX_BANDS {
                return Err(format!("too many filters (max {MAX_BANDS})"));
            }

            preset.bands.push(EqBand {
                kind,
                freq,
                gain_db,
                q,
                enabled: true,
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

    /// Magnitude of the static response at `freq`, in dB, summing every
    /// enabled band. The preamp is excluded (editors show it separately), and
    /// so is dynamic gain: it depends on program level, so the editor draws
    /// its range around the static curve instead.
    pub fn response_db(&self, freq: f32, sample_rate: f32) -> f32 {
        EqResponse::new(self, sample_rate).response_db(freq)
    }

    /// Maximum boost across 20 Hz–20 kHz, evaluated with the same sample rate
    /// the filters will run at. A 1 kHz band designed for 48 kHz is a 2 kHz
    /// band at 96 kHz, so the preamp compensation has to follow the stream.
    ///
    /// Dynamic boost bands add headroom on top of their static curve: the
    /// dynamic bell can raise the band by up to `range_db`, so the preamp has
    /// to leave room for that maximum or the limiter does the work instead.
    pub fn auto_preamp(&self, sample_rate: f32) -> f32 {
        let sample_rate = sample_rate.max(1.0);
        let max_freq = 20_000.0f32.min(sample_rate * 0.49);
        if max_freq <= 20.0 {
            return 0.0;
        }

        let response = EqResponse::new(self, sample_rate);
        let mut max_gain = 0.0f32;
        for step in 0..=300 {
            let freq = 20.0 * (max_freq / 20.0).powf(step as f32 / 300.0);
            let mut gain = response.response_db(freq);
            for band in &self.bands {
                if !band.enabled {
                    continue;
                }
                if let Some(dynamic) = &band.dynamic
                    && dynamic.mode == DynamicMode::Boost
                    && dynamic.range_db > 0.0
                {
                    gain += Biquad::design(
                        FilterKind::Peaking,
                        sample_rate,
                        band.freq,
                        dynamic.range_db,
                        band.q,
                    )
                    .magnitude_db(freq, sample_rate);
                }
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

/// Precomputed static response of a preset.
///
/// Coefficients depend only on the band parameters, not on the evaluation
/// frequency. The editor draws a few hundred points per redraw, so designing
/// each band once and only evaluating the magnitude avoids thousands of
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

    /// Copy of the preset the callback will apply. The IPC handlers use this
    /// so `player.eq.get` reports a preview written with `persist = false`
    /// instead of the last saved config.
    pub fn snapshot(&self) -> EqPreset {
        self.preset
            .lock()
            .map(|preset| preset.clone())
            .unwrap_or_default()
    }

    /// Applies a new preset, or rebuilds the same preset when the stream rate
    /// changed. `follow` mode reconnects at the track rate without bumping the
    /// preset version, so the version check alone would leave stale
    /// coefficients designed for the previous rate.
    ///
    /// Same-rate edits go through `queue_preset`, which glides numeric
    /// parameters and fades structural changes instead of resetting the whole
    /// chain on every UI preview.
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
            if rate_changed {
                processor.set_preset(&preset, sample_rate);
            } else {
                processor.queue_preset(&preset, sample_rate);
            }
            *seen_version = version;
            *seen_rate = sample_rate;
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Biquad {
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

    fn coefficients(
        kind: FilterKind,
        sample_rate: f32,
        freq: f32,
        gain_db: f32,
        q: f32,
    ) -> Coefficients<f32> {
        let sample_rate = sample_rate.max(1.0);
        let max_freq = (sample_rate * 0.49).max(10.0);
        let freq = freq.clamp(10.0, max_freq);
        let q = q.clamp(0.1, 10.0);
        let normalized_f0 = (freq / (sample_rate * 0.5)).clamp(1e-4, 0.999);
        Coefficients::from_normalized_params(kind.biquad_type(gain_db), normalized_f0, q)
            .unwrap_or_else(|_| identity_coefficients())
    }

    pub(crate) fn design(
        kind: FilterKind,
        sample_rate: f32,
        freq: f32,
        gain_db: f32,
        q: f32,
    ) -> Self {
        let coefficients = Self::coefficients(kind, sample_rate, freq, gain_db, q);
        Self {
            coefficients,
            state: DirectForm2Transposed::new(coefficients),
        }
    }

    /// Changes a filter's coefficients while keeping its state. Used by the
    /// volume-dependent loudness shelves, whose gain follows the volume in
    /// small steps; rebuilding the state would click on every update.
    pub(crate) fn retune(
        &mut self,
        kind: FilterKind,
        sample_rate: f32,
        freq: f32,
        gain_db: f32,
        q: f32,
    ) {
        let coefficients = Self::coefficients(kind, sample_rate, freq, gain_db, q);
        self.coefficients = coefficients;
        self.state.update_coefficients(coefficients);
    }

    pub(crate) fn process(&mut self, sample: f32) -> f32 {
        self.state.run(sample)
    }

    pub(crate) fn magnitude_db(&self, freq: f32, sample_rate: f32) -> f32 {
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

    pub(crate) fn reset(&mut self) {
        self.state.reset_state();
    }
}

/// Soft-knee width of the dynamic curve. Six dB is wide enough that a
/// steady tone crossing the threshold does not click, but narrow enough that
/// the curve still reaches the requested ratio quickly.
mod dsp;
mod response;

pub(crate) use dsp::EqProcessor;
pub use dsp::soft_limit;
#[cfg(test)]
pub(crate) use dsp::{DynamicBand, dynamic_curve_db};
pub use response::EqResponse;

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
