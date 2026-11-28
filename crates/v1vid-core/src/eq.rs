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
/// trigonometric calls while zooming or dragging.
pub struct EqResponse {
    filters: [Biquad; MAX_MODEL_BANDS],
    count: usize,
    sample_rate: f32,
}

impl EqResponse {
    /// Designs every enabled band once. Disabled bands become identity.
    pub fn new(preset: &EqPreset, sample_rate: f32) -> Self {
        let sample_rate = sample_rate.max(1.0);
        let mut filters = [Biquad::identity(); MAX_MODEL_BANDS];
        let count = preset.bands.len().min(MAX_MODEL_BANDS);
        for (index, band) in preset.bands.iter().take(count).enumerate() {
            filters[index] = if band.enabled {
                Biquad::design(band.kind, sample_rate, band.freq, band.gain_db, band.q)
            } else {
                Biquad::identity()
            };
        }
        Self {
            filters,
            count,
            sample_rate,
        }
    }

    /// One band's response, for the editor's selected-band curve.
    pub fn band(band: &EqBand, sample_rate: f32) -> Self {
        let sample_rate = sample_rate.max(1.0);
        let mut filters = [Biquad::identity(); MAX_MODEL_BANDS];
        if band.enabled {
            filters[0] = Biquad::design(band.kind, sample_rate, band.freq, band.gain_db, band.q);
        }
        Self {
            filters,
            count: 1,
            sample_rate,
        }
    }

    /// Magnitude of the precomputed chain at `freq`, in dB.
    pub fn response_db(&self, freq: f32) -> f32 {
        self.filters[..self.count]
            .iter()
            .map(|filter| filter.magnitude_db(freq, self.sample_rate))
            .sum()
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
fn dynamic_curve_db(over_db: f32, slope: f32, range_db: f32) -> f32 {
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
struct Svf {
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
struct DynamicBand {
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
    gain_db: f32,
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
    fn configure(&mut self, band: &EqBand, sample_rate: f32) {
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

    fn target_gain_db(&self, level_db: f32) -> f32 {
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
    fn process(&mut self, dry_left: f32, dry_right: f32, left: f32, right: f32) -> (f32, f32) {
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
struct BandSpec {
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

        for index in 0..self.applied_count {
            left = self.left[index].process(left);
            right = self.right[index].process(right);

            if self.dynamic[index].active {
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
                self.applied[index] = spec;
                continue;
            }

            if moving {
                self.left[index].retune(
                    spec.kind,
                    self.sample_rate,
                    spec.freq,
                    spec.gain_db,
                    spec.q,
                );
                self.right[index].retune(
                    spec.kind,
                    self.sample_rate,
                    spec.freq,
                    spec.gain_db,
                    spec.q,
                );
            }
            if spec.dynamic.is_some() && (moving || dynamic_changed) {
                self.dynamic[index].configure(&spec.to_band(), self.sample_rate);
            }
            self.applied[index] = spec;
        }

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
            if index < self.target_count && spec.enabled {
                let filter =
                    Biquad::design(spec.kind, self.sample_rate, spec.freq, spec.gain_db, spec.q);
                self.left[index] = filter;
                self.right[index] = filter;
                self.dynamic[index].configure(&spec.to_band(), self.sample_rate);
            } else {
                self.left[index] = Biquad::identity();
                self.right[index] = Biquad::identity();
                self.dynamic[index].disable();
            }
            self.applied[index] = spec;
        }

        self.ramp_start = self.applied;
        self.ramp_start_preamp_db = self.applied_preamp_db;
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

    fn dynamic_preset(
        mode: DynamicMode,
        threshold_db: f32,
        ratio: f32,
        range_db: f32,
        attack_ms: f32,
        release_ms: f32,
    ) -> EqPreset {
        let mut band = EqBand::peaking(1_000.0, 0.0, 1.0);
        band.dynamic = Some(DynamicParams {
            mode,
            threshold_db,
            ratio,
            attack_ms,
            release_ms,
            range_db,
            detect_q: Some(1.0),
        });
        EqPreset {
            name: "dynamic".into(),
            preamp_db: 0.0,
            bands: vec![band],
        }
    }

    /// Steady tone through both channels; returns the measured L/R gain in dB
    /// over the last quarter of the run, after the envelope has settled.
    fn steady_tone_gain(
        processor: &mut EqProcessor,
        frequency: f32,
        left_amplitude: f32,
        right_amplitude: f32,
        sample_rate: f32,
        seconds: f32,
    ) -> (f32, f32) {
        let total = (sample_rate * seconds) as usize;
        let window = total / 4;
        let step = 2.0 * PI * frequency / sample_rate;
        let mut left_phase = 0.0f32;
        let mut right_phase = 0.0f32;
        let mut left_in = 0.0f64;
        let mut right_in = 0.0f64;
        let mut left_out = 0.0f64;
        let mut right_out = 0.0f64;

        for index in 0..total {
            let left = left_phase.sin() * left_amplitude;
            let right = right_phase.sin() * right_amplitude;
            left_phase += step;
            right_phase += step;
            if left_phase > 2.0 * PI {
                left_phase -= 2.0 * PI;
            }
            if right_phase > 2.0 * PI {
                right_phase -= 2.0 * PI;
            }

            let (out_left, out_right) = processor.process(left, right);
            if index >= total - window {
                left_in += f64::from(left * left);
                right_in += f64::from(right * right);
                left_out += f64::from(out_left * out_left);
                right_out += f64::from(out_right * out_right);
            }
        }

        let db = |input: f64, output: f64| 10.0 * (output / input.max(1e-30)).log10() as f32;
        (db(left_in, left_out), db(right_in, right_out))
    }

    /// Level the detector sees for a sine of `amplitude` at the band centre:
    /// the band-pass is normalised to unity peak, and the envelope tracks
    /// mean power, so a sine reads `amplitude / sqrt(2)` in dBFS.
    fn tone_level_db(amplitude: f32) -> f32 {
        10.0 * (amplitude * amplitude / 2.0).log10()
    }

    fn cut_gain_db(amplitude: f32, threshold_db: f32, ratio: f32, range_db: f32) -> f32 {
        -dynamic_curve_db(
            tone_level_db(amplitude) - threshold_db,
            1.0 - 1.0 / ratio,
            range_db,
        )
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
    fn disabled_band_is_bypassed() {
        let rate = DEFAULT_SAMPLE_RATE;
        let mut band = EqBand::peaking(1_000.0, 12.0, 1.0);
        band.enabled = false;
        // The detector must be off too, not just the static biquad.
        band.dynamic = Some(DynamicParams {
            mode: DynamicMode::Boost,
            threshold_db: -60.0,
            range_db: 24.0,
            ..DynamicParams::default()
        });
        let preset = EqPreset {
            name: "bypass".into(),
            preamp_db: 0.0,
            bands: vec![band],
        };

        assert!(preset.response_db(1_000.0, rate).abs() < 1e-6);

        let mut processor = EqProcessor::default();
        processor.set_preset(&preset, rate);
        for _ in 0..512 {
            let (left, right) = processor.process(0.25, -0.5);
            assert!((left - 0.25).abs() < 1e-6);
            assert!((right + 0.5).abs() < 1e-6);
        }
    }

    #[test]
    fn ramping_a_disabled_band_keeps_it_bypassed() {
        let rate = 48_000.0;
        let mut band = EqBand::peaking(1_000.0, 0.0, 1.0);
        band.enabled = false;
        let mut preset = EqPreset::flat();
        preset.bands = vec![band];

        let mut processor = EqProcessor::default();
        processor.set_preset(&preset, rate);

        let mut changed = preset.clone();
        changed.bands[0].gain_db = 24.0;
        processor.queue_preset(&changed, rate);

        for _ in 0..1_024 {
            let (left, right) = processor.process(0.25, 0.25);
            assert!((left - 0.25).abs() < 1e-5);
            assert!((right - 0.25).abs() < 1e-5);
        }
    }

    #[test]
    fn response_matches_enabled_bands() {
        let rate = DEFAULT_SAMPLE_RATE;
        let mut low_shelf = EqBand::peaking(1_000.0, -4.0, 1.2);
        low_shelf.kind = FilterKind::LowShelf;
        let mut disabled = EqBand::peaking(10_000.0, 3.0, 0.7);
        disabled.enabled = false;
        let preset = EqPreset {
            name: "response".into(),
            preamp_db: 0.0,
            bands: vec![EqBand::peaking(80.0, 5.0, 0.8), low_shelf, disabled],
        };

        for freq in [20.0, 80.0, 200.0, 1_000.0, 5_000.0, 10_000.0, 20_000.0] {
            let expected = Biquad::design(FilterKind::Peaking, rate, 80.0, 5.0, 0.8)
                .magnitude_db(freq, rate)
                + Biquad::design(FilterKind::LowShelf, rate, 1_000.0, -4.0, 1.2)
                    .magnitude_db(freq, rate);
            let measured = preset.response_db(freq, rate);
            assert!(
                (measured - expected).abs() < 0.01,
                "{freq} Hz: {measured} vs {expected}"
            );
        }
    }

    #[test]
    fn response_snapshot_matches_the_preset() {
        let rate = 48_000.0;
        let mut preset = EqPreset::flat();
        preset.bands = vec![
            EqBand::peaking(80.0, 5.0, 0.8),
            EqBand::peaking(1_000.0, -4.0, 1.2),
        ];
        let response = EqResponse::new(&preset, rate);
        for freq in [20.0, 80.0, 500.0, 1_000.0, 10_000.0] {
            assert!((response.response_db(freq) - preset.response_db(freq, rate)).abs() < 0.01);
        }

        let band = EqResponse::band(&preset.bands[0], rate);
        for freq in [50.0, 80.0, 200.0] {
            assert!(
                (band.response_db(freq) - preset.bands[0].response_db(freq, rate)).abs() < 0.01
            );
        }
    }

    #[test]
    fn band_response_is_zero_when_disabled() {
        let rate = DEFAULT_SAMPLE_RATE;
        let mut band = EqBand::peaking(1_000.0, 6.0, 1.0);
        assert!((band.response_db(1_000.0, rate) - 6.0).abs() < 0.05);

        band.enabled = false;
        assert_eq!(band.response_db(1_000.0, rate), 0.0);
    }

    #[test]
    fn auto_preamp_ignores_disabled_bands() {
        let rate = DEFAULT_SAMPLE_RATE;
        let mut band = EqBand::peaking(100.0, 12.0, 1.0);
        band.enabled = false;
        let mut preset = EqPreset {
            name: "disabled boost".into(),
            preamp_db: 0.0,
            bands: vec![band],
        };
        assert_eq!(preset.auto_preamp(rate), 0.0);

        preset.bands[0].enabled = true;
        assert!(preset.auto_preamp(rate) < -10.0);
    }

    #[test]
    fn eq_control_snapshot_reads_the_live_preset() {
        let control = EqControl::new(EqPreset::flat());
        let mut preset = EqPreset::flat();
        preset.name = "live".into();
        preset.bands[0].gain_db = 3.0;
        control.set(true, Some(preset));

        assert!(control.enabled());
        let snapshot = control.snapshot();
        assert_eq!(snapshot.name, "live");
        assert!((snapshot.bands[0].gain_db - 3.0).abs() < 1e-6);
    }

    #[test]
    fn live_gain_ramp_does_not_click() {
        let rate = 48_000.0;
        let mut quiet = EqPreset::flat();
        quiet.bands = vec![EqBand::peaking(1_000.0, -24.0, 1.0)];
        let mut loud = quiet.clone();
        loud.bands[0].gain_db = 24.0;

        let mut processor = EqProcessor::default();
        processor.set_preset(&quiet, rate);

        let step = 2.0 * PI * 1_000.0 / rate;
        let amplitude = 0.01f32;
        let mut phase = 0.0f32;
        let mut previous = 0.0f32;

        for _ in 0..(rate as usize / 10) {
            let input = amplitude * phase.sin();
            phase += step;
            let (output, _) = processor.process(input, input);
            previous = output;
        }

        processor.queue_preset(&loud, rate);

        // The 30 ms glide plus 50 ms of settle: the first 50 ms covers the
        // transition, the last 30 ms is the reference derivative.
        let mut transition_max = 0.0f32;
        let mut steady_max = 0.0f32;
        for index in 0..(rate as usize * 8 / 100) {
            let input = amplitude * phase.sin();
            phase += step;
            let (output, _) = processor.process(input, input);
            let delta = (output - previous).abs();
            if index < (rate as usize * 5 / 100) {
                transition_max = transition_max.max(delta);
            } else {
                steady_max = steady_max.max(delta);
            }
            previous = output;
        }

        assert!(transition_max.is_finite());
        assert!(
            transition_max <= steady_max * 1.5 + 1e-5,
            "transition {transition_max} vs steady {steady_max}"
        );
    }

    #[test]
    fn structural_change_fades_without_click() {
        let rate = 48_000.0;
        let mut one = EqPreset::flat();
        one.bands = vec![EqBand::peaking(1_000.0, 6.0, 1.0)];
        let mut two = one.clone();
        two.bands.push(EqBand::peaking(2_000.0, -6.0, 1.0));

        let mut processor = EqProcessor::default();
        processor.set_preset(&one, rate);

        let step = 2.0 * PI * 1_000.0 / rate;
        let amplitude = 0.05f32;
        let mut phase = 0.0f32;
        let mut previous = 0.0f32;

        for _ in 0..(rate as usize / 10) {
            let input = amplitude * phase.sin();
            phase += step;
            let (output, _) = processor.process(input, input);
            previous = output;
        }

        processor.queue_preset(&two, rate);

        let mut transition_max = 0.0f32;
        let mut steady_max = 0.0f32;
        for index in 0..(rate as usize * 6 / 100) {
            let input = amplitude * phase.sin();
            phase += step;
            let (output, _) = processor.process(input, input);
            let delta = (output - previous).abs();
            if index < (rate as usize * 2 / 100) {
                transition_max = transition_max.max(delta);
            } else {
                steady_max = steady_max.max(delta);
            }
            previous = output;
        }

        assert!(transition_max.is_finite());
        assert!(
            transition_max <= steady_max * 1.5 + 1e-5,
            "transition {transition_max} vs steady {steady_max}"
        );
    }

    #[test]
    fn live_ramp_reaches_the_target_response() {
        let rate = 48_000.0;
        let mut quiet = EqPreset::flat();
        quiet.bands = vec![EqBand::peaking(1_000.0, 0.0, 1.0)];
        let mut loud = quiet.clone();
        loud.bands[0].gain_db = 12.0;

        let mut processor = EqProcessor::default();
        processor.set_preset(&quiet, rate);
        processor.queue_preset(&loud, rate);

        let gain = sine_gain(&mut processor, 1_000.0, rate);
        assert!((gain - 12.0).abs() < 0.1, "gain {gain}");
    }

    #[test]
    fn structural_fade_applies_the_new_bands() {
        let rate = 48_000.0;
        let mut one = EqPreset::flat();
        one.bands = vec![EqBand::peaking(1_000.0, 0.0, 1.0)];
        let mut two = one.clone();
        two.bands.push(EqBand::peaking(100.0, 12.0, 1.0));

        let mut processor = EqProcessor::default();
        processor.set_preset(&one, rate);
        processor.queue_preset(&two, rate);

        let gain = sine_gain(&mut processor, 100.0, rate);
        assert!((gain - 12.0).abs() < 0.5, "gain {gain}");
    }

    #[test]
    fn live_preamp_ramp_reaches_the_target_level() {
        let rate = 48_000.0;
        let mut preset = EqPreset::flat();
        preset.bands.clear();
        let mut quiet = preset.clone();
        quiet.preamp_db = -6.0;

        let mut processor = EqProcessor::default();
        processor.set_preset(&preset, rate);
        processor.queue_preset(&quiet, rate);

        let gain = sine_gain(&mut processor, 1_000.0, rate);
        assert!((gain + 6.0).abs() < 0.1, "gain {gain}");
    }

    #[test]
    fn reset_during_a_fade_keeps_the_pending_preset() {
        let rate = 48_000.0;
        let mut one = EqPreset::flat();
        one.bands = vec![EqBand::peaking(1_000.0, 0.0, 1.0)];
        let mut two = one.clone();
        two.bands.push(EqBand::peaking(100.0, 12.0, 1.0));

        let mut processor = EqProcessor::default();
        processor.set_preset(&one, rate);
        processor.queue_preset(&two, rate);
        // One millisecond in, the fade has not finished.
        for _ in 0..(rate as usize / 1_000) {
            processor.process(0.1, 0.1);
        }
        processor.reset();

        let gain = sine_gain(&mut processor, 100.0, rate);
        assert!((gain - 12.0).abs() < 0.5, "gain {gain}");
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
        let error = EqPreset::from_autoeq(text, "bad", DEFAULT_SAMPLE_RATE).unwrap_err();
        assert!(error.contains("line 1"), "{error}");
    }

    #[test]
    fn old_band_without_kind_defaults_to_peaking() {
        let json =
            r#"{"name":"old","preamp_db":0.0,"bands":[{"freq":1000.0,"gain_db":3.0,"q":1.0}]}"#;
        let preset: EqPreset = serde_json::from_str(json).unwrap();
        assert_eq!(preset.bands[0].kind, FilterKind::Peaking);
        assert!(preset.bands[0].enabled);
    }

    #[test]
    fn band_enabled_roundtrips() {
        let mut band = EqBand::peaking(1_000.0, 0.0, 1.0);
        band.enabled = false;
        let json = serde_json::to_string(&band).unwrap();
        let back: EqBand = serde_json::from_str(&json).unwrap();
        assert!(!back.enabled);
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

    #[test]
    fn dynamic_curve_is_continuous_and_capped() {
        // Above the knee the curve is the plain ratio slope.
        assert!((dynamic_curve_db(10.0, 0.75, 12.0) - 7.5).abs() < 1e-4);
        // Below the knee it is flat.
        assert_eq!(dynamic_curve_db(-10.0, 0.75, 12.0), 0.0);
        // `range_db` is a hard ceiling.
        assert!((dynamic_curve_db(40.0, 0.75, 12.0) - 12.0).abs() < 1e-4);
        // The knee itself is smooth: the value at 0 dB is small and positive.
        let at_threshold = dynamic_curve_db(0.0, 0.75, 12.0);
        assert!(at_threshold > 0.0);
        assert!(at_threshold < dynamic_curve_db(3.0, 0.75, 12.0));
    }

    #[test]
    fn dynamic_cut_reduces_a_tone_above_threshold() {
        let (threshold, ratio, range) = (-20.0, 4.0, 12.0);
        let mut processor = EqProcessor::default();
        processor.set_preset(
            &dynamic_preset(DynamicMode::Cut, threshold, ratio, range, 5.0, 100.0),
            DEFAULT_SAMPLE_RATE,
        );

        let (left_gain, right_gain) =
            steady_tone_gain(&mut processor, 1_000.0, 0.5, 0.5, DEFAULT_SAMPLE_RATE, 0.5);
        let expected = cut_gain_db(0.5, threshold, ratio, range);

        assert!(
            (left_gain - expected).abs() < 1.0,
            "left gain {left_gain} dB, expected {expected} dB"
        );
        assert!((right_gain - left_gain).abs() < 0.2);
    }

    #[test]
    fn dynamic_cut_holds_at_supported_rates() {
        let (threshold, ratio, range) = (-20.0, 4.0, 12.0);
        let expected = cut_gain_db(0.5, threshold, ratio, range);

        // The detector and bell are designed at the stream rate, so the same
        // preset has to reach the same reduction at 44.1/96/192 kHz.
        for rate in [44_100.0, 96_000.0, 192_000.0] {
            let mut processor = EqProcessor::default();
            processor.set_preset(
                &dynamic_preset(DynamicMode::Cut, threshold, ratio, range, 5.0, 100.0),
                rate,
            );
            let (gain, _) = steady_tone_gain(&mut processor, 1_000.0, 0.5, 0.5, rate, 0.4);
            assert!(
                (gain - expected).abs() < 1.0,
                "gain {gain} dB at {rate} Hz, expected {expected} dB"
            );
        }
    }

    #[test]
    fn dynamic_cut_ignores_a_tone_outside_the_band() {
        let mut processor = EqProcessor::default();
        processor.set_preset(
            &dynamic_preset(DynamicMode::Cut, -20.0, 8.0, 12.0, 5.0, 100.0),
            DEFAULT_SAMPLE_RATE,
        );

        // Same amplitude, but an octave and a half below the 1 kHz band: the
        // detector band-pass rejects it and the static/bell response is flat.
        let (gain, _) = steady_tone_gain(&mut processor, 100.0, 0.5, 0.5, DEFAULT_SAMPLE_RATE, 0.5);
        assert!(gain.abs() < 0.3, "gain {gain} dB at 100 Hz");
    }

    #[test]
    fn dynamic_bands_are_stereo_linked() {
        let (threshold, ratio, range) = (-20.0, 4.0, 12.0);
        let mut processor = EqProcessor::default();
        processor.set_preset(
            &dynamic_preset(DynamicMode::Cut, threshold, ratio, range, 5.0, 100.0),
            DEFAULT_SAMPLE_RATE,
        );

        // The loud left channel sets the gain; the quiet right channel has to
        // receive the same reduction instead of keeping its level.
        let (left_gain, right_gain) =
            steady_tone_gain(&mut processor, 1_000.0, 0.5, 0.05, DEFAULT_SAMPLE_RATE, 0.5);
        let expected = cut_gain_db(0.5, threshold, ratio, range);
        assert!((left_gain - expected).abs() < 1.0, "left {left_gain}");
        assert!(
            (right_gain - left_gain).abs() < 0.3,
            "left {left_gain} dB, right {right_gain} dB"
        );
    }

    #[test]
    fn dynamic_boost_lifts_a_tone_below_threshold() {
        let (threshold, ratio, range) = (-20.0, 2.0, 6.0);
        let mut processor = EqProcessor::default();
        processor.set_preset(
            &dynamic_preset(DynamicMode::Boost, threshold, ratio, range, 5.0, 100.0),
            DEFAULT_SAMPLE_RATE,
        );

        let (gain, _) = steady_tone_gain(
            &mut processor,
            1_000.0,
            0.05,
            0.05,
            DEFAULT_SAMPLE_RATE,
            1.0,
        );
        let under = threshold - tone_level_db(0.05);
        let expected = dynamic_curve_db(under, 0.5, range);
        assert!(
            (gain - expected).abs() < 1.0,
            "boost {gain} dB, expected {expected} dB"
        );
    }

    #[test]
    fn auto_preamp_reserves_dynamic_boost_headroom() {
        let static_preamp = peak_preset(1_000.0, 0.0).auto_preamp(DEFAULT_SAMPLE_RATE);
        assert_eq!(static_preamp, 0.0);

        let mut band = EqBand::peaking(1_000.0, 0.0, 1.0);
        band.dynamic = Some(DynamicParams {
            mode: DynamicMode::Boost,
            range_db: 9.0,
            ..DynamicParams::default()
        });
        let preset = EqPreset {
            name: "boost".into(),
            preamp_db: 0.0,
            bands: vec![band],
        };
        let preamp = preset.auto_preamp(DEFAULT_SAMPLE_RATE);
        assert!(preamp < -9.0, "preamp {preamp} dB");
    }

    #[test]
    fn dynamic_attack_and_release_follow_the_time_constants() {
        let rate = DEFAULT_SAMPLE_RATE;
        let preset = dynamic_preset(DynamicMode::Cut, -20.0, 4.0, 12.0, 20.0, 100.0);
        let mut dynamic = DynamicBand::default();
        dynamic.configure(&preset.bands[0], rate);

        let final_gain = dynamic.target_gain_db(tone_level_db(0.5));
        assert!(final_gain < -6.0, "final gain {final_gain}");

        let step = 2.0 * PI * 1_000.0 / rate;
        let mut phase = 0.0f32;
        for _ in 0..(rate * 0.020) as usize {
            let input = phase.sin() * 0.5;
            phase += step;
            if phase > 2.0 * PI {
                phase -= 2.0 * PI;
            }
            dynamic.process(input, input, input, input);
        }

        // One attack time constant is ~63% of the way. The detector envelope
        // adds about 1 ms, so allow a wide band around that.
        let attack_fraction = dynamic.gain_db / final_gain;
        assert!(
            (0.45..=0.80).contains(&attack_fraction),
            "attack reached {attack_fraction:.2} after 20 ms"
        );

        // One release time constant leaves ~37% of the reduction.
        for _ in 0..(rate * 0.100) as usize {
            dynamic.process(0.0, 0.0, 0.0, 0.0);
        }
        let release_fraction = dynamic.gain_db / final_gain;
        assert!(
            (0.20..=0.55).contains(&release_fraction),
            "release left {release_fraction:.2} after 100 ms"
        );
    }

    #[test]
    fn dynamic_bands_stay_finite_on_extreme_input() {
        let mut preset = EqPreset {
            name: "stress".into(),
            preamp_db: 0.0,
            bands: Vec::new(),
        };
        for index in 0..MAX_BANDS {
            let position = index as f32 / (MAX_BANDS - 1) as f32;
            let freq = 20.0 * (20_000.0f32 / 20.0).powf(position);
            let mut band = EqBand::peaking(freq, if index % 2 == 0 { 6.0 } else { -6.0 }, 2.0);
            band.dynamic = Some(DynamicParams {
                mode: if index % 3 == 0 {
                    DynamicMode::Boost
                } else {
                    DynamicMode::Cut
                },
                threshold_db: -30.0,
                ratio: 8.0,
                attack_ms: 0.5,
                release_ms: 5.0,
                range_db: 18.0,
                detect_q: Some(0.7),
            });
            preset.bands.push(band);
        }

        let mut processor = EqProcessor::default();
        processor.set_preset(&preset, 192_000.0);
        let mut state = 0x1234_5678u32;

        for index in 0..(192_000 * 2) {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (state as f32 / u32::MAX as f32) * 2.0 - 1.0;
            let input = if index % 97 == 0 { 4.0 * noise } else { noise };
            let (left, right) = processor.process(input, -input);
            assert!(
                left.is_finite() && right.is_finite(),
                "non-finite output at sample {index}"
            );
        }
    }

    /// Timing benchmark, not a correctness gate: run it explicitly with
    /// `cargo test --release -p v1vid-core dynamic_processor_realtime_budget
    /// -- --ignored --nocapture`. The plan's targets are 16 static bands at
    /// 192 kHz under 2% of one core and 10 dynamic bands under 8%.
    #[test]
    #[ignore = "timing benchmark"]
    fn dynamic_processor_realtime_budget() {
        let rate = 192_000.0;
        let seconds = 5.0;
        let total = (rate * seconds) as usize;

        let mut static_preset = EqPreset {
            name: "static".into(),
            preamp_db: -6.0,
            bands: Vec::new(),
        };
        let mut with_dynamic = static_preset.clone();
        with_dynamic.name = "dynamic".into();
        for index in 0..MAX_BANDS {
            let position = index as f32 / (MAX_BANDS - 1) as f32;
            let freq = 20.0 * (20_000.0f32 / 20.0).powf(position);
            let band = EqBand::peaking(freq, 0.0, 1.0);
            static_preset.bands.push(band);
            let mut band = EqBand::peaking(freq, 0.0, 1.0);
            if index < 10 {
                band.dynamic = Some(DynamicParams {
                    threshold_db: -24.0,
                    ..DynamicParams::default()
                });
            }
            with_dynamic.bands.push(band);
        }

        for preset in [&static_preset, &with_dynamic] {
            let mut processor = EqProcessor::default();
            processor.set_preset(preset, rate);

            let started = std::time::Instant::now();
            for index in 0..total {
                let input = ((index as f32) * 0.01).sin() * 0.5;
                let (left, right) = processor.process(input, input * 0.9);
                assert!(left.is_finite() && right.is_finite());
            }
            let elapsed = started.elapsed().as_secs_f64();
            let realtime = f64::from(seconds) / elapsed;
            let core_percent = 100.0 / realtime;

            println!(
                "{:?} @192 kHz: {elapsed:.3}s for {seconds:.1}s audio, \
                 {realtime:.1}x realtime, {core_percent:.2}% of one core",
                preset.name
            );
        }
    }
}
