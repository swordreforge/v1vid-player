//! Advanced spatial processing: data model, validation and the realtime
//! control surface. DSP runs in `dsp.rs` inside the backend-neutral processor
//! in `player/output/process.rs`.
//!
//! The module stays independent of `player`, `engine`, `config` and the UI so
//! it keeps the same crate-ready boundary as `eq/`.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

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
const MAX_HRTF_PATH_BYTES: usize = 4096;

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

/// FIR room-correction configuration.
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

/// Which static HRTF source to use. `KemarNormal` / `KemarLarge` are the two
/// bundled MIT KEMAR SOFA profiles (Gardner & Martin 1995); `MetaSs2A` /
/// `MetaSs2B` are two bundled CC BY 4.0 individual listeners from the Meta
/// Sound Sphere 2 dataset (Warnecke et al. 2024), with no public ethnicity
/// label; `Custom` loads a user-supplied `.sofa` file from `sofa_path`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HrtfProfile {
    #[default]
    KemarNormal,
    KemarLarge,
    MetaSs2A,
    MetaSs2B,
    Custom,
}

impl HrtfProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::KemarNormal => "kemar_normal",
            Self::KemarLarge => "kemar_large",
            Self::MetaSs2A => "meta_ss2_a",
            Self::MetaSs2B => "meta_ss2_b",
            Self::Custom => "custom",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "kemar_normal" | "kemar-normal" | "normal" => Some(Self::KemarNormal),
            "kemar_large" | "kemar-large" | "large" => Some(Self::KemarLarge),
            "meta_ss2_a" | "meta-ss2-a" | "ss2_a" | "ss2-a" => Some(Self::MetaSs2A),
            "meta_ss2_b" | "meta-ss2-b" | "ss2_b" | "ss2-b" => Some(Self::MetaSs2B),
            "custom" | "sofa" => Some(Self::Custom),
            _ => None,
        }
    }
}

/// Static binaural HRTF configuration: two virtual speakers at +/- angle drive
/// left/right ear HRTFs. Head tracking is out of scope; this is a fixed
/// stereo-to-binaural stage and takes precedence over crossfeed while active.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HrtfConfig {
    pub enabled: bool,
    pub profile: HrtfProfile,
    /// SOFA path used only when `profile == Custom`.
    pub sofa_path: String,
    /// Half-angle between the two virtual speakers in degrees (0..=90).
    pub speaker_angle_deg: f32,
    /// Elevation of both virtual speakers in degrees (-40..=40).
    pub elevation_deg: f32,
    /// Dry/wet mix, 0..=1; 1.0 is pure binaural HRTF.
    pub mix: f32,
    /// Linear gain applied to the wet HRTF path before the limiter.
    pub preamp_db: f32,
}

impl Default for HrtfConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            profile: HrtfProfile::KemarNormal,
            sofa_path: String::new(),
            speaker_angle_deg: 30.0,
            elevation_deg: 0.0,
            mix: 1.0,
            preamp_db: 0.0,
        }
    }
}

impl HrtfConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.sofa_path.len() > MAX_HRTF_PATH_BYTES {
            return Err("HRTF SOFA path is too long".into());
        }
        if !self.speaker_angle_deg.is_finite() || !(0.0..=90.0).contains(&self.speaker_angle_deg) {
            return Err(format!(
                "HRTF speaker angle out of range: {}",
                self.speaker_angle_deg
            ));
        }
        if !self.elevation_deg.is_finite() || !(-40.0..=40.0).contains(&self.elevation_deg) {
            return Err(format!(
                "HRTF elevation out of range: {}",
                self.elevation_deg
            ));
        }
        if !self.mix.is_finite() || !(0.0..=1.0).contains(&self.mix) {
            return Err(format!("HRTF mix out of range: {}", self.mix));
        }
        if !self.preamp_db.is_finite() || !(-24.0..=24.0).contains(&self.preamp_db) {
            return Err(format!("HRTF preamp out of range: {}", self.preamp_db));
        }
        Ok(())
    }
}

/// Read-only metadata for a prepared static HRTF.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct HrtfInfo {
    pub source: String,
    pub source_rate: u32,
    pub stream_rate: u32,
    /// Longest of the four prepared ear filters at `stream_rate`, in taps.
    pub filter_len: usize,
    pub measurements: u32,
    pub note: Option<String>,
    /// Normalized average frequency response of the four prepared ear paths
    /// (peak 0 dB), for the read-only HRTF preview.
    pub response: Vec<IrResponsePoint>,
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
    /// The "空间增强" module switch: when false the matrix/M-S, channel EQ,
    /// width/balance, bass-mono and crossfeed stages are bypassed while their
    /// parameters are kept; FIR convolution is a separate module.
    #[serde(default = "default_enabled")]
    pub enhance_enabled: bool,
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
    pub hrtf: Option<HrtfConfig>,
}

impl Default for SpatialPreset {
    fn default() -> Self {
        Self {
            name: default_preset_name(),
            enhance_enabled: true,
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
            hrtf: None,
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
        if let Some(hrtf) = &self.hrtf {
            hrtf.validate()?;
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

/// One point of the read-only IR frequency response preview (normalized so
/// the loudest point is 0 dB).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct IrResponsePoint {
    pub freq_hz: f32,
    pub gain_db: f32,
}

/// Read-only metadata for a loaded impulse response. `sample_rate` is the IR
/// file's rate; `stream_rate` is the rate the prepared convolution runs at.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct IrInfo {
    pub path: String,
    pub sample_rate: u32,
    pub stream_rate: u32,
    pub channels: u8,
    pub frames: usize,
    pub duration_ms: f32,
    /// Gain applied when `normalize = true` (peak normalization to 1.0).
    pub normalized_peak_gain_db: f32,
    pub response: Vec<IrResponsePoint>,
    pub note: Option<String>,
}

/// Runtime status reported by `player.spatial.get`: whether the FIR is loaded,
/// any load error, and the latency currently added by it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SpatialStatus {
    pub ir_loaded: bool,
    pub ir_path: Option<String>,
    pub ir_error: Option<String>,
    pub ir_info: Option<IrInfo>,
    pub hrtf_loaded: bool,
    pub hrtf_error: Option<String>,
    pub hrtf_info: Option<HrtfInfo>,
    /// Total spatial latency, FIR convolution plus HRTF when active.
    pub latency_frames: u32,
    pub latency_ms: f32,
    pub sample_rate: u32,
}

/// Flattened response for `player.spatial.get`: the persisted/live config plus
/// runtime status. The config file itself stays [`SpatialConfig`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct SpatialState {
    #[serde(flatten)]
    pub config: SpatialConfig,
    #[serde(default)]
    pub status: SpatialStatus,
}

struct SpatialInner {
    preset: SpatialPreset,
    template: Option<Arc<convolution::PreparedIr>>,
    pending: Option<Box<convolution::ConvolutionRuntime>>,
    source: Option<Arc<convolution::LoadedIr>>,
    ir_error: Option<String>,
    ir_error_path: Option<String>,
    hrtf_template: Option<Arc<hrtf::PreparedHrtf>>,
    hrtf_pending: Option<Box<convolution::ConvolutionRuntime>>,
    hrtf_source: Option<Arc<hrtf::LoadedHrtf>>,
    hrtf_error: Option<String>,
    hrtf_error_key: Option<String>,
    retired: [Option<Box<convolution::ConvolutionRuntime>>; 8],
    next_ir_id: u64,
}

/// Shared handle between the engine, the UI and the audio thread. Mirrors
/// `EqControl`: the callback only `try_lock`s and copies a small owned preset.
pub struct SpatialControl {
    enabled: AtomicBool,
    version: AtomicU64,
    inner: Mutex<SpatialInner>,
}

impl SpatialControl {
    pub fn new(preset: SpatialPreset) -> Self {
        Self {
            enabled: AtomicBool::new(false),
            version: AtomicU64::new(0),
            inner: Mutex::new(SpatialInner {
                preset,
                template: None,
                pending: None,
                source: None,
                ir_error: None,
                ir_error_path: None,
                hrtf_template: None,
                hrtf_pending: None,
                hrtf_source: None,
                hrtf_error: None,
                hrtf_error_key: None,
                retired: std::array::from_fn(|_| None),
                next_ir_id: 1,
            }),
        }
    }

    pub fn set(&self, enabled: bool, preset: Option<SpatialPreset>) {
        if let Ok(mut inner) = self.inner.lock() {
            if let Some(preset) = preset {
                inner.preset = preset;
            }
            for slot in &mut inner.retired {
                *slot = None;
            }
            self.enabled.store(enabled, Ordering::Release);
            self.version.fetch_add(1, Ordering::Release);
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub(crate) fn crossfeed_preset(&self) -> CrossfeedPreset {
        self.inner
            .lock()
            .map(|inner| inner.preset.crossfeed.preset)
            .unwrap_or_default()
    }

    pub fn preset_name(&self) -> String {
        self.inner
            .lock()
            .map(|inner| inner.preset.name.clone())
            .unwrap_or_else(|_| default_preset_name())
    }

    /// Copy of the preset the callback will apply. Preview writes with
    /// `persist = false` must be readable back through `player.spatial.get`.
    pub fn snapshot(&self) -> SpatialPreset {
        self.inner
            .lock()
            .map(|inner| inner.preset.clone())
            .unwrap_or_default()
    }

    pub(crate) fn current_version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }

    pub(crate) fn version_and_snapshot(&self) -> (u64, SpatialPreset) {
        let version = self.version.load(Ordering::Acquire);
        (version, self.snapshot())
    }

    pub(crate) fn has_ready_ir(&self, path: &str, stream_rate: u32) -> bool {
        self.inner.lock().is_ok_and(|inner| {
            inner.template.as_ref().is_some_and(|template| {
                template.path() == path && template.stream_rate() == stream_rate
            })
        })
    }

    pub(crate) fn cached_source(&self, path: &str) -> Option<Arc<convolution::LoadedIr>> {
        self.inner.lock().ok().and_then(|inner| {
            inner
                .source
                .as_ref()
                .filter(|source| source.path == path)
                .cloned()
        })
    }

    pub(crate) fn install_ir(
        &self,
        source: Arc<convolution::LoadedIr>,
        mut prepared: convolution::PreparedIr,
    ) {
        if let Ok(mut inner) = self.inner.lock() {
            let id = inner.next_ir_id;
            inner.next_ir_id = inner.next_ir_id.wrapping_add(1).max(1);
            prepared = prepared.with_id(id);
            let stream_rate = prepared.stream_rate();
            let template = Arc::new(prepared);
            let runtime = Box::new(convolution::ConvolutionRuntime::new(
                (*template).clone(),
                stream_rate,
            ));
            for slot in &mut inner.retired {
                *slot = None;
            }
            inner.template = Some(template);
            inner.pending = Some(runtime);
            inner.source = Some(source);
            inner.ir_error = None;
            inner.ir_error_path = None;
            self.version.fetch_add(1, Ordering::Release);
        }
    }

    pub(crate) fn set_ir_error(&self, path: &str, error: String) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.ir_error = Some(error);
            inner.ir_error_path = Some(path.to_string());
        }
    }

    pub(crate) fn has_ready_hrtf(&self, key: &str, stream_rate: u32) -> bool {
        self.inner.lock().is_ok_and(|inner| {
            inner.hrtf_template.as_ref().is_some_and(|template| {
                template.key == key && template.stream_rate() == stream_rate
            })
        })
    }

    pub(crate) fn cached_hrtf_source(&self, source_key: &str) -> Option<Arc<hrtf::LoadedHrtf>> {
        self.inner.lock().ok().and_then(|inner| {
            inner
                .hrtf_source
                .as_ref()
                .filter(|source| source.source_key == source_key)
                .cloned()
        })
    }

    pub(crate) fn install_hrtf(&self, source: Arc<hrtf::LoadedHrtf>, prepared: hrtf::PreparedHrtf) {
        if let Ok(mut inner) = self.inner.lock() {
            let id = inner.next_ir_id;
            inner.next_ir_id = inner.next_ir_id.wrapping_add(1).max(1);
            let prepared = prepared.with_id(id);
            let stream_rate = prepared.stream_rate();
            let runtime = Box::new(convolution::ConvolutionRuntime::new(
                (*prepared.template).clone(),
                stream_rate,
            ));
            for slot in &mut inner.retired {
                *slot = None;
            }
            inner.hrtf_template = Some(Arc::new(prepared));
            inner.hrtf_pending = Some(runtime);
            inner.hrtf_source = Some(source);
            inner.hrtf_error = None;
            inner.hrtf_error_key = None;
            self.version.fetch_add(1, Ordering::Release);
        }
    }

    pub(crate) fn set_hrtf_error(&self, key: &str, error: String) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.hrtf_error = Some(error);
            inner.hrtf_error_key = Some(key.to_string());
        }
    }

    /// Clones a fresh runtime for a newly created output processor. Called
    /// from `Processor::new`, never from the audio callback.
    pub(crate) fn initial_runtime(&self, stream_rate: f32) -> Option<InitialSpatial> {
        let inner = self.inner.lock().ok()?;
        let rate = stream_rate.max(1.0) as u32;
        let convolution = inner.template.as_ref().map(|template| InitialRuntime {
            prepared: template.clone(),
            runtime: Box::new(convolution::ConvolutionRuntime::new(
                (**template).clone(),
                rate,
            )),
        });
        let hrtf = inner.hrtf_template.as_ref().map(|template| InitialRuntime {
            prepared: template.template.clone(),
            runtime: Box::new(convolution::ConvolutionRuntime::new(
                (*template.template).clone(),
                rate,
            )),
        });
        if convolution.is_none() && hrtf.is_none() {
            return None;
        }
        Some(InitialSpatial {
            preset: inner.preset.clone(),
            convolution,
            hrtf,
        })
    }

    fn store_retired(
        inner: &mut SpatialInner,
        retired: Box<convolution::ConvolutionRuntime>,
    ) -> Result<(), Box<convolution::ConvolutionRuntime>> {
        for slot in &mut inner.retired {
            if slot.is_none() {
                *slot = Some(retired);
                return Ok(());
            }
        }
        Err(retired)
    }

    fn absorb_retired(
        inner: &mut SpatialInner,
        retired: &mut [Option<Box<convolution::ConvolutionRuntime>>; 2],
    ) {
        for slot in retired.iter_mut() {
            let Some(garbage) = slot.take() else {
                continue;
            };
            if let Err(garbage) = Self::store_retired(inner, garbage) {
                *slot = Some(garbage);
            }
        }
    }

    /// Applies a new preset, or rebuilds the same preset when the stream rate
    /// changed. Same-rate edits go through the queue path for later gliding.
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
            if processor.has_retired() {
                let mut retired = processor.take_retired();
                if let Ok(mut inner) = self.inner.try_lock() {
                    Self::absorb_retired(&mut inner, &mut retired);
                }
                processor.return_retired(retired);
            }
            return;
        }

        let mut retired = processor.take_retired();
        if let Ok(mut inner) = self.inner.try_lock() {
            Self::absorb_retired(&mut inner, &mut retired);
            processor.return_retired(retired);
            let pending = inner.pending.take();
            let hrtf_pending = inner.hrtf_pending.take();
            let template = inner.template.as_deref();
            let hrtf_template = inner
                .hrtf_template
                .as_ref()
                .map(|prepared| prepared.template.as_ref());
            let preset = &inner.preset;
            if rate_changed {
                processor.set_preset_with_runtimes(
                    preset,
                    template,
                    pending,
                    hrtf_template,
                    hrtf_pending,
                    sample_rate,
                );
            } else {
                processor.queue_preset_with_runtimes(
                    preset,
                    template,
                    pending,
                    hrtf_template,
                    hrtf_pending,
                    sample_rate,
                );
            }
            *seen_version = version;
            *seen_rate = sample_rate;
        } else {
            processor.return_retired(retired);
        }
    }

    pub(crate) fn status(&self, stream_rate: u32, _bypassed: bool) -> SpatialStatus {
        let Ok(inner) = self.inner.lock() else {
            return SpatialStatus::default();
        };
        let conv = inner.preset.convolution.as_ref();
        let path = conv
            .map(|convolution| convolution.ir_path.clone())
            .filter(|path| !path.is_empty());
        let rate = stream_rate.max(1);
        let matching_template = inner.template.as_ref().filter(|template| {
            path.as_deref() == Some(template.path()) && template.stream_rate() == rate
        });
        let ir_info = matching_template.map(|template| template.info().clone());
        let ir_loaded = ir_info.is_some();
        let ir_error = inner
            .ir_error
            .clone()
            .filter(|_| inner.ir_error_path.as_deref() == path.as_deref());
        let hrtf = inner.preset.hrtf.as_ref();
        let hrtf_key = hrtf.map(hrtf::hrtf_key);
        let hrtf_info = inner
            .hrtf_template
            .as_ref()
            .filter(|template| {
                hrtf_key.as_deref() == Some(template.key.as_str()) && template.stream_rate() == rate
            })
            .map(|template| template.info.clone());
        let hrtf_loaded = hrtf_info.is_some();
        let hrtf_error = inner.hrtf_error.clone().filter(|_| {
            hrtf.is_some_and(|config| config.enabled)
                && inner.hrtf_error_key.as_deref() == hrtf_key.as_deref()
        });
        let latency_frames = if _bypassed {
            0
        } else {
            self.latency_frames_with(&inner, rate)
        };
        let latency_ms = latency_frames as f32 * 1_000.0 / rate as f32;
        SpatialStatus {
            ir_loaded,
            ir_path: path,
            ir_error,
            ir_info,
            hrtf_loaded,
            hrtf_error,
            hrtf_info,
            latency_frames,
            latency_ms,
            sample_rate: rate,
        }
    }

    pub(crate) fn latency_frames(&self, stream_rate: u32) -> u32 {
        let Ok(inner) = self.inner.lock() else {
            return 0;
        };
        self.latency_frames_with(&inner, stream_rate.max(1))
    }

    pub(crate) fn latency_frames_effective(&self, stream_rate: u32, bypassed: bool) -> u32 {
        if bypassed {
            0
        } else {
            self.latency_frames(stream_rate)
        }
    }

    fn latency_frames_with(&self, inner: &SpatialInner, stream_rate: u32) -> u32 {
        if !self.enabled.load(Ordering::Relaxed) {
            return 0;
        }
        let mut total = 0u32;
        if let Some(conv) = inner.preset.convolution.as_ref()
            && conv.enabled
            && !conv.ir_path.is_empty()
            && let Some(template) = inner.template.as_ref()
            && template.path() == conv.ir_path
            && template.stream_rate() == stream_rate
        {
            let pre_delay =
                (conv.pre_delay_ms.max(0.0) * stream_rate as f32 / 1_000.0).round() as u32;
            total = total.saturating_add(template.meta.block_frames.saturating_add(pre_delay));
        }
        if let Some(hrtf) = inner.preset.hrtf.as_ref()
            && hrtf.enabled
            && let Some(template) = inner.hrtf_template.as_ref()
            && template.key == hrtf::hrtf_key(hrtf)
            && template.stream_rate() == stream_rate
        {
            total = total.saturating_add(template.template.meta.block_frames);
        }
        total
    }
}

/// One prepared runtime/template pair cloned for a new output processor.
pub(crate) struct InitialRuntime {
    pub prepared: Arc<convolution::PreparedIr>,
    pub runtime: Box<convolution::ConvolutionRuntime>,
}

/// Templates and fresh runtimes for a new output processor.
pub(crate) struct InitialSpatial {
    pub preset: SpatialPreset,
    pub convolution: Option<InitialRuntime>,
    pub hrtf: Option<InitialRuntime>,
}

/// Validates an IR file and returns its metadata without building the FFT
/// convolvers (used by tooling and the fuzz target).
pub fn inspect_ir(path: &std::path::Path) -> Result<IrInfo, String> {
    let loaded = load_ir(path)?;
    let peak = [
        &loaded.left,
        &loaded.left_to_right,
        &loaded.right_to_left,
        &loaded.right,
    ]
    .into_iter()
    .flat_map(|path| path.iter())
    .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    if !peak.is_finite() || peak <= 1e-12 {
        return Err("impulse response is silent or contains non-finite samples".into());
    }
    Ok(IrInfo {
        path: loaded.path.clone(),
        sample_rate: loaded.source_rate,
        stream_rate: loaded.source_rate,
        channels: loaded.channels,
        frames: loaded.frames,
        duration_ms: loaded.frames as f32 * 1_000.0 / loaded.source_rate.max(1) as f32,
        normalized_peak_gain_db: 20.0 * (1.0 / peak).log10(),
        response: Vec::new(),
        note: loaded.preview_note(),
    })
}

/// Validates a SOFA HRTF file and builds its four virtual-speaker paths at the
/// default 48 kHz rate, returning metadata without touching playback. Used by
/// tooling and the fuzz target.
pub fn inspect_hrtf(path: &std::path::Path) -> Result<HrtfInfo, String> {
    let config = HrtfConfig {
        profile: HrtfProfile::Custom,
        sofa_path: path.to_string_lossy().into_owned(),
        ..HrtfConfig::default()
    };
    let source = std::sync::Arc::new(hrtf::LoadedHrtf::load(&config)?);
    let prepared = hrtf::prepare_hrtf(&source, &config, 48_000)?;
    Ok(prepared.info)
}

mod convolution;
mod crossfeed;
mod dsp;
mod hrtf;

#[cfg(test)]
pub(crate) use convolution::LoadedIr;
pub(crate) use convolution::{PreparedIr, load_ir};
pub(crate) use hrtf::{LoadedHrtf, hrtf_key, hrtf_source_key, prepare_hrtf};
#[cfg(test)]
pub(crate) fn convolution_block_frames() -> u32 {
    convolution::BLOCK_FRAMES as u32
}
pub(crate) use dsp::SpatialProcessor;
#[cfg(test)]
#[path = "tests.rs"]
mod tests;
