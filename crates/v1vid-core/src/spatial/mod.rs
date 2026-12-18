//! Advanced spatial processing: data model, validation and the realtime
//! control surface. DSP runs in `dsp.rs` inside the backend-neutral processor
//! in `player/output/process.rs`.
//!
//! The module stays independent of `player`, `engine`, `config` and the UI so
//! it keeps the same crate-ready boundary as `eq/`.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::eq::FilterKind;

/// Per-channel / per-position band cap. The product requirement is at least
/// 16 bands per channel; the fixed processor arrays mirror this constant.
pub const MAX_SPATIAL_BANDS: usize = 16;
/// Schema version written by this build. Higher versions are refused rather
/// than guessed at the IPC boundary.
pub const SPATIAL_CONFIG_VERSION: u32 = 1;
/// Fallback rate for configs and tests; playback designs at the connected
/// stream rate.
pub const DEFAULT_SAMPLE_RATE: f32 = 48_000.0;
/// Reference rate the built-in crossfeed presets were defined at (matches the
/// legacy `crossfeed.rs` weak/strong settings).
pub const CROSSFEED_REFERENCE_RATE: f32 = 48_000.0;

const WEAK_DELAY_MS: f32 = 14_000.0 / CROSSFEED_REFERENCE_RATE;
const STRONG_DELAY_MS: f32 = 18_000.0 / CROSSFEED_REFERENCE_RATE;
const WEAK_CROSS_GAIN: f32 = 0.20;
const STRONG_CROSS_GAIN: f32 = 0.35;
const WEAK_CUTOFF_HZ: f32 = 700.0;
const STRONG_CUTOFF_HZ: f32 = 900.0;
const MATRIX_LIMIT: f32 = 2.0;
const MAX_IR_PATH_BYTES: usize = 4096;

/// How channels are grouped before the per-channel EQ stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ChannelMode {
    /// L/R independent equalisation; mutually exclusive with [`Self::MidSide`].
    #[default]
    Stereo,
    /// Mid/Side equalisation; mutually exclusive with [`Self::Stereo`].
    MidSide,
    /// 2x2 channel matrix.
    Matrix,
}

impl ChannelMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stereo => "stereo",
            Self::MidSide => "mid_side",
            Self::Matrix => "matrix",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "stereo" | "lr" => Some(Self::Stereo),
            "mid_side" | "midside" | "ms" => Some(Self::MidSide),
            "matrix" => Some(Self::Matrix),
            _ => None,
        }
    }
}

/// 2x2 channel matrix:
/// `L' = ll * L + lr * R`, `R' = rl * L + rr * R`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MatrixConfig {
    pub ll: f32,
    pub lr: f32,
    pub rl: f32,
    pub rr: f32,
}

impl Default for MatrixConfig {
    fn default() -> Self {
        Self {
            ll: 1.0,
            lr: 0.0,
            rl: 0.0,
            rr: 1.0,
        }
    }
}

impl MatrixConfig {
    pub fn is_identity(&self) -> bool {
        *self == Self::default()
    }

    pub fn validate(&self) -> Result<(), String> {
        for (name, value) in [
            ("ll", self.ll),
            ("lr", self.lr),
            ("rl", self.rl),
            ("rr", self.rr),
        ] {
            if !value.is_finite() || !(-MATRIX_LIMIT..=MATRIX_LIMIT).contains(&value) {
                return Err(format!("matrix {name} out of range: {value}"));
            }
        }
        Ok(())
    }
}

/// Static band for spatial channel / mid-side EQ. Dynamic bands are deferred
/// until the detector-channel policy is defined.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpatialEqBand {
    #[serde(default)]
    pub kind: FilterKind,
    #[serde(default = "default_band_freq")]
    pub freq: f32,
    #[serde(default)]
    pub gain_db: f32,
    #[serde(default = "default_band_q")]
    pub q: f32,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

fn default_band_freq() -> f32 {
    1_000.0
}

fn default_band_q() -> f32 {
    1.0
}

fn default_enabled() -> bool {
    true
}

impl Default for SpatialEqBand {
    fn default() -> Self {
        Self::peaking(1_000.0, 0.0, 1.0)
    }
}

impl SpatialEqBand {
    pub fn peaking(freq: f32, gain_db: f32, q: f32) -> Self {
        Self {
            kind: FilterKind::Peaking,
            freq,
            gain_db,
            q,
            enabled: true,
        }
    }

    fn validate(&self, error_prefix: &str) -> Result<(), String> {
        if !self.freq.is_finite() || !(10.0..=24_000.0).contains(&self.freq) {
            return Err(format!("{error_prefix}: freq out of range: {}", self.freq));
        }
        if !self.gain_db.is_finite() || !(-24.0..=24.0).contains(&self.gain_db) {
            return Err(format!(
                "{error_prefix}: gain out of range: {}",
                self.gain_db
            ));
        }
        if !self.q.is_finite() || !(0.1..=10.0).contains(&self.q) {
            return Err(format!("{error_prefix}: Q out of range: {}", self.q));
        }
        Ok(())
    }
}

/// First-version bass-mono stage: an IIR crossover. A short-FIR variant is
/// deferred until the latency budget is revisited.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BassMonoConfig {
    pub enabled: bool,
    pub freq_hz: f32,
}

impl Default for BassMonoConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            freq_hz: 120.0,
        }
    }
}

impl BassMonoConfig {
    fn validate(&self) -> Result<(), String> {
        if !self.freq_hz.is_finite() || !(20.0..=500.0).contains(&self.freq_hz) {
            return Err(format!("bass mono freq out of range: {}", self.freq_hz));
        }
        Ok(())
    }
}

/// Crossfeed preset selector. `Weak` / `Strong` preserve the legacy fixed
/// modes; `Custom` reads the explicit parameters below.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CrossfeedPreset {
    #[default]
    Off,
    Weak,
    Strong,
    Custom,
}

impl CrossfeedPreset {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Weak => "weak",
            Self::Strong => "strong",
            Self::Custom => "custom",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "off" => Some(Self::Off),
            "weak" => Some(Self::Weak),
            "strong" => Some(Self::Strong),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CrossfeedConfig {
    pub preset: CrossfeedPreset,
    pub cutoff_hz: f32,
    pub delay_ms: f32,
    pub cross_gain: f32,
    pub direct_gain_comp: f32,
}

impl Default for CrossfeedConfig {
    fn default() -> Self {
        Self {
            preset: CrossfeedPreset::Off,
            cutoff_hz: WEAK_CUTOFF_HZ,
            delay_ms: WEAK_DELAY_MS,
            cross_gain: WEAK_CROSS_GAIN,
            direct_gain_comp: 1.0 - WEAK_CROSS_GAIN * 0.5,
        }
    }
}

/// Parameters actually used by the crossfeed stage after resolving a preset.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EffectiveCrossfeed {
    pub cutoff_hz: f32,
    pub delay_ms: f32,
    pub cross_gain: f32,
    pub direct_gain_comp: f32,
}

impl CrossfeedConfig {
    /// Builds a config with a preset and its matching parameter defaults.
    pub fn with_preset(preset: CrossfeedPreset) -> Self {
        let mut config = Self {
            preset,
            ..Self::default()
        };
        match preset {
            CrossfeedPreset::Off => {
                config.cross_gain = 0.0;
                config.direct_gain_comp = 1.0;
            }
            CrossfeedPreset::Weak => {}
            CrossfeedPreset::Strong => {
                config.cutoff_hz = STRONG_CUTOFF_HZ;
                config.delay_ms = STRONG_DELAY_MS;
                config.cross_gain = STRONG_CROSS_GAIN;
                config.direct_gain_comp = 1.0 - STRONG_CROSS_GAIN * 0.5;
            }
            CrossfeedPreset::Custom => {}
        }
        config
    }

    /// Resolves preset values; `Custom` uses the explicit fields.
    pub fn effective(&self) -> EffectiveCrossfeed {
        match self.preset {
            CrossfeedPreset::Off => EffectiveCrossfeed {
                cutoff_hz: WEAK_CUTOFF_HZ,
                delay_ms: 0.0,
                cross_gain: 0.0,
                direct_gain_comp: 1.0,
            },
            CrossfeedPreset::Weak => EffectiveCrossfeed {
                cutoff_hz: WEAK_CUTOFF_HZ,
                delay_ms: WEAK_DELAY_MS,
                cross_gain: WEAK_CROSS_GAIN,
                direct_gain_comp: 1.0 - WEAK_CROSS_GAIN * 0.5,
            },
            CrossfeedPreset::Strong => EffectiveCrossfeed {
                cutoff_hz: STRONG_CUTOFF_HZ,
                delay_ms: STRONG_DELAY_MS,
                cross_gain: STRONG_CROSS_GAIN,
                direct_gain_comp: 1.0 - STRONG_CROSS_GAIN * 0.5,
            },
            CrossfeedPreset::Custom => EffectiveCrossfeed {
                cutoff_hz: self.cutoff_hz,
                delay_ms: self.delay_ms,
                cross_gain: self.cross_gain,
                direct_gain_comp: self.direct_gain_comp,
            },
        }
    }

    fn validate(&self) -> Result<(), String> {
        if !self.cutoff_hz.is_finite() || !(100.0..=3_000.0).contains(&self.cutoff_hz) {
            return Err(format!("crossfeed cutoff out of range: {}", self.cutoff_hz));
        }
        if !self.delay_ms.is_finite() || !(0.05..=2.0).contains(&self.delay_ms) {
            return Err(format!("crossfeed delay out of range: {}", self.delay_ms));
        }
        if !self.cross_gain.is_finite() || !(0.0..=0.8).contains(&self.cross_gain) {
            return Err(format!("crossfeed gain out of range: {}", self.cross_gain));
        }
        if !self.direct_gain_comp.is_finite() || !(0.0..=1.5).contains(&self.direct_gain_comp) {
            return Err(format!(
                "crossfeed direct gain out of range: {}",
                self.direct_gain_comp
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ConvolutionChannelMode {
    /// Two IR paths: L->L and R->R.
    Stereo,
    /// Four IR paths including L<->R cross terms.
    #[default]
    TrueStereo,
}

impl ConvolutionChannelMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stereo => "stereo",
            Self::TrueStereo => "true_stereo",
        }
    }
}

/// FIR room-correction configuration. Loading and partitioned FFT convolution
/// arrive in M4.3; M4.0 stores and validates the contract only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConvolutionConfig {
    pub enabled: bool,
    pub ir_path: String,
    pub mix: f32,
    pub preamp_db: f32,
    pub pre_delay_ms: f32,
    pub channel_mode: ConvolutionChannelMode,
    pub normalize: bool,
}

impl Default for ConvolutionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            ir_path: String::new(),
            mix: 1.0,
            preamp_db: 0.0,
            pre_delay_ms: 0.0,
            channel_mode: ConvolutionChannelMode::TrueStereo,
            normalize: true,
        }
    }
}

impl ConvolutionConfig {
    fn validate(&self) -> Result<(), String> {
        if self.ir_path.len() > MAX_IR_PATH_BYTES {
            return Err("convolution IR path is too long".into());
        }
        if !self.mix.is_finite() || !(0.0..=1.0).contains(&self.mix) {
            return Err(format!("convolution mix out of range: {}", self.mix));
        }
        if !self.preamp_db.is_finite() || !(-60.0..=24.0).contains(&self.preamp_db) {
            return Err(format!(
                "convolution preamp out of range: {}",
                self.preamp_db
            ));
        }
        if !self.pre_delay_ms.is_finite() || !(0.0..=100.0).contains(&self.pre_delay_ms) {
            return Err(format!(
                "convolution pre-delay out of range: {}",
                self.pre_delay_ms
            ));
        }
        Ok(())
    }
}

fn default_preset_name() -> String {
    "Default".into()
}

/// One complete spatial configuration, with optional saved snapshots kept
/// alongside the active preset in [`SpatialConfig`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpatialPreset {
    #[serde(default = "default_preset_name")]
    pub name: String,
    pub channel_mode: ChannelMode,
    pub matrix: MatrixConfig,
    pub left_eq: Vec<SpatialEqBand>,
    pub right_eq: Vec<SpatialEqBand>,
    pub mid_eq: Vec<SpatialEqBand>,
    pub side_eq: Vec<SpatialEqBand>,
    pub width: f32,
    pub balance: f32,
    pub bass_mono: BassMonoConfig,
    pub crossfeed: CrossfeedConfig,
    pub convolution: Option<ConvolutionConfig>,
}

impl Default for SpatialPreset {
    fn default() -> Self {
        Self {
            name: default_preset_name(),
            channel_mode: ChannelMode::Stereo,
            matrix: MatrixConfig::default(),
            left_eq: Vec::new(),
            right_eq: Vec::new(),
            mid_eq: Vec::new(),
            side_eq: Vec::new(),
            width: 1.0,
            balance: 0.0,
            bass_mono: BassMonoConfig::default(),
            crossfeed: CrossfeedConfig::default(),
            convolution: None,
        }
    }
}

impl SpatialPreset {
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("spatial preset name is empty".into());
        }
        if !self.width.is_finite() || !(0.0..=2.0).contains(&self.width) {
            return Err(format!("width out of range: {}", self.width));
        }
        if !self.balance.is_finite() || !(-1.0..=1.0).contains(&self.balance) {
            return Err(format!("balance out of range: {}", self.balance));
        }
        self.matrix.validate()?;
        self.bass_mono.validate()?;
        self.crossfeed.validate()?;
        if let Some(convolution) = &self.convolution {
            convolution.validate()?;
        }
        for (label, bands) in [
            ("left_eq", &self.left_eq),
            ("right_eq", &self.right_eq),
            ("mid_eq", &self.mid_eq),
            ("side_eq", &self.side_eq),
        ] {
            if bands.len() > MAX_SPATIAL_BANDS {
                return Err(format!(
                    "{label}: too many bands ({} > {MAX_SPATIAL_BANDS})",
                    bands.len()
                ));
            }
            for (index, band) in bands.iter().enumerate() {
                band.validate(&format!("{label} band {}", index + 1))?;
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpatialConfig {
    pub enabled: bool,
    pub preset: SpatialPreset,
    /// Named user presets, kept next to the active preset like `EqConfig.saved`.
    pub saved: Vec<SpatialPreset>,
    pub version: u32,
}

fn spatial_config_version() -> u32 {
    SPATIAL_CONFIG_VERSION
}

impl Default for SpatialConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            preset: SpatialPreset::default(),
            saved: Vec::new(),
            version: spatial_config_version(),
        }
    }
}

impl SpatialConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.version > SPATIAL_CONFIG_VERSION {
            return Err(format!(
                "unsupported spatial config version {} (max {SPATIAL_CONFIG_VERSION})",
                self.version
            ));
        }
        self.preset.validate()?;
        for saved in &self.saved {
            saved.validate()?;
        }
        Ok(())
    }
}

/// Shared handle between the engine, the UI and the audio thread. Mirrors
/// `EqControl`: the callback only `try_lock`s and copies a small owned preset.
pub struct SpatialControl {
    enabled: AtomicBool,
    version: AtomicU64,
    preset: Mutex<SpatialPreset>,
}

impl SpatialControl {
    pub fn new(preset: SpatialPreset) -> Self {
        Self {
            enabled: AtomicBool::new(false),
            version: AtomicU64::new(0),
            preset: Mutex::new(preset),
        }
    }

    pub fn set(&self, enabled: bool, preset: Option<SpatialPreset>) {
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

    pub(crate) fn crossfeed_preset(&self) -> CrossfeedPreset {
        self.preset
            .lock()
            .map(|preset| preset.crossfeed.preset)
            .unwrap_or_default()
    }

    pub fn preset_name(&self) -> String {
        self.preset
            .lock()
            .map(|preset| preset.name.clone())
            .unwrap_or_else(|_| default_preset_name())
    }

    /// Copy of the preset the callback will apply. Preview writes with
    /// `persist = false` must be readable back through `player.spatial.get`.
    pub fn snapshot(&self) -> SpatialPreset {
        self.preset
            .lock()
            .map(|preset| preset.clone())
            .unwrap_or_default()
    }

    /// Applies a new preset, or rebuilds the same preset when the stream rate
    /// changed. Same-rate edits go through `queue_preset` for later gliding.
    pub fn apply(
        &self,
        processor: &mut SpatialProcessor,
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

mod crossfeed;
mod dsp;

pub(crate) use dsp::SpatialProcessor;
#[cfg(test)]
#[path = "tests.rs"]
mod tests;
