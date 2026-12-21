//! Real-time spatial processing: 2x2 matrix / M-S, static per-channel EQ,
//! width / balance and an IIR bass-mono stage. Crossfeed and FIR convolution
//! arrive in later milestones; this stage is allocation-free in `process`.

use super::convolution::{ConvolutionRuntime, PreparedIr};
use super::crossfeed::Crossfeed;
use super::hrtf;
use crate::eq::{Biquad, FilterKind};
use crate::spatial::{
    ChannelMode, ConvolutionChannelMode, CrossfeedPreset, DEFAULT_SAMPLE_RATE, MAX_SPATIAL_BANDS,
    MatrixConfig, SpatialEqBand, SpatialPreset,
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
    enhance_enabled: bool,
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
    conv_active: bool,
    conv_ir_key: u64,
    conv_mix: f32,
    conv_preamp_db: f32,
    conv_pre_delay_ms: f32,
    conv_channel_mode: ConvolutionChannelMode,
    conv_normalize: bool,
    hrtf_active: bool,
    hrtf_key: u64,
    hrtf_mix: f32,
    hrtf_preamp_db: f32,
    /// Precomputed per-sample blend gains for the two convolution stages.
    /// Computing `powf`/clamps in the callback for every frame was measurable
    /// overhead; these are refreshed only when a preset or ramp step changes.
    conv_normalize_gain: f32,
    conv_wet_gain: f32,
    conv_dry_gain: f32,
    hrtf_wet_gain: f32,
    hrtf_dry_gain: f32,
}

impl SpatialSpec {
    fn from_preset(preset: &SpatialPreset) -> Self {
        Self::from_preset_with_templates(preset, None, None, DEFAULT_SAMPLE_RATE)
    }

    fn from_preset_with_templates(
        preset: &SpatialPreset,
        prepared_ir: Option<&PreparedIr>,
        prepared_hrtf: Option<&PreparedIr>,
        sample_rate: f32,
    ) -> Self {
        let crossfeed = preset.crossfeed.effective();
        let convolution = preset.convolution.as_ref();
        let conv_match = convolution.is_some_and(|convolution| {
            convolution.enabled
                && !convolution.ir_path.is_empty()
                && prepared_ir.is_some_and(|prepared| {
                    prepared.path() == convolution.ir_path
                        && (prepared.stream_rate() as f32 - sample_rate.max(1.0)).abs() <= 0.5
                })
        });
        let conv_ir_key = if conv_match {
            prepared_ir.map(PreparedIr::id).unwrap_or(0)
        } else {
            0
        };
        let hrtf = preset.hrtf.as_ref();
        let hrtf_match = hrtf.is_some_and(|hrtf| {
            hrtf.enabled
                && prepared_hrtf.is_some_and(|prepared| {
                    prepared.path() == hrtf::hrtf_key(hrtf)
                        && (prepared.stream_rate() as f32 - sample_rate.max(1.0)).abs() <= 0.5
                })
        });
        let hrtf_key = if hrtf_match {
            prepared_hrtf.map(PreparedIr::id).unwrap_or(0)
        } else {
            0
        };
        let conv_normalize = convolution.map(|conv| conv.normalize).unwrap_or(true);
        let conv_normalize_gain = if conv_match && conv_normalize {
            prepared_ir
                .map(|prepared| {
                    if prepared.meta.peak > 1e-12 {
                        1.0 / prepared.meta.peak
                    } else {
                        1.0
                    }
                })
                .unwrap_or(1.0)
        } else {
            1.0
        };
        let mut spec = Self {
            enhance_enabled: preset.enhance_enabled,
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
            crossfeed_on: preset.crossfeed.preset != CrossfeedPreset::Off && !hrtf_match,
            crossfeed_cutoff_hz: crossfeed.cutoff_hz,
            crossfeed_delay_ms: crossfeed.delay_ms,
            crossfeed_cross_gain: crossfeed.cross_gain,
            crossfeed_direct_gain: crossfeed.direct_gain_comp,
            conv_active: conv_match,
            conv_ir_key,
            conv_mix: convolution.map(|conv| conv.mix).unwrap_or(1.0),
            conv_preamp_db: convolution.map(|conv| conv.preamp_db).unwrap_or(0.0),
            conv_pre_delay_ms: convolution.map(|conv| conv.pre_delay_ms).unwrap_or(0.0),
            conv_channel_mode: convolution
                .map(|conv| conv.channel_mode)
                .unwrap_or_default(),
            conv_normalize,
            hrtf_active: hrtf_match,
            hrtf_key,
            hrtf_mix: hrtf.map(|hrtf| hrtf.mix).unwrap_or(1.0),
            hrtf_preamp_db: hrtf.map(|hrtf| hrtf.preamp_db).unwrap_or(0.0),
            conv_normalize_gain,
            conv_wet_gain: 0.0,
            conv_dry_gain: 1.0,
            hrtf_wet_gain: 0.0,
            hrtf_dry_gain: 1.0,
        };
        spec.update_linear_gains();
        spec
    }

    fn update_linear_gains(&mut self) {
        let hrtf_mix = self.hrtf_mix.clamp(0.0, 1.0);
        self.hrtf_wet_gain = hrtf_mix * 10f32.powf(self.hrtf_preamp_db / 20.0);
        self.hrtf_dry_gain = 1.0 - hrtf_mix;

        let conv_mix = self.conv_mix.clamp(0.0, 1.0);
        self.conv_wet_gain =
            conv_mix * 10f32.powf(self.conv_preamp_db / 20.0) * self.conv_normalize_gain;
        self.conv_dry_gain = 1.0 - conv_mix;
    }

    fn is_structural_change(&self, next: &Self) -> bool {
        self.enhance_enabled != next.enhance_enabled
            || self.channel_mode != next.channel_mode
            || self.bass_enabled != next.bass_enabled
            || self.crossfeed_on != next.crossfeed_on
            || self.crossfeed_delay_ms != next.crossfeed_delay_ms
            || self.conv_active != next.conv_active
            || self.conv_ir_key != next.conv_ir_key
            || self.conv_channel_mode != next.conv_channel_mode
            || self.conv_normalize != next.conv_normalize
            || (self.conv_pre_delay_ms - next.conv_pre_delay_ms).abs() > 1e-4
            || self.hrtf_active != next.hrtf_active
            || self.hrtf_key != next.hrtf_key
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
            || self.conv_mix != next.conv_mix
            || self.conv_preamp_db != next.conv_preamp_db
            || self.hrtf_mix != next.hrtf_mix
            || self.hrtf_preamp_db != next.hrtf_preamp_db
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
    /// Every configured band is active, so the chain is just `filters[..count]`
    /// and can be traversed without a per-band branch or index-table lookup.
    all_active: bool,
    count: usize,
}

impl Default for EqBank {
    fn default() -> Self {
        Self {
            filters: [Biquad::identity(); MAX_SPATIAL_BANDS],
            active: [false; MAX_SPATIAL_BANDS],
            all_active: true,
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
        self.refresh_active();
    }

    fn refresh_active(&mut self) {
        self.all_active = self.active[..self.count.min(MAX_SPATIAL_BANDS)]
            .iter()
            .all(|&active| active);
    }

    #[inline]
    fn process(&mut self, mut sample: f32) -> f32 {
        if self.all_active {
            for filter in &mut self.filters[..self.count] {
                sample = filter.process(sample);
            }
        } else {
            for index in 0..self.count {
                if self.active[index] {
                    sample = self.filters[index].process(sample);
                }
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
    runtime: Option<Box<ConvolutionRuntime>>,
    incoming: Option<Box<ConvolutionRuntime>>,
    hrtf_runtime: Option<Box<ConvolutionRuntime>>,
    hrtf_incoming: Option<Box<ConvolutionRuntime>>,
    retired: [Option<Box<ConvolutionRuntime>>; 2],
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
            runtime: None,
            incoming: None,
            hrtf_runtime: None,
            hrtf_incoming: None,
            retired: [None, None],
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
    /// at startup, on a rate change, and when callers want a hard rebuild.
    pub fn set_preset(&mut self, preset: &SpatialPreset, sample_rate: f32) {
        self.set_preset_with_runtimes(preset, None, None, None, None, sample_rate);
    }

    #[cfg(test)]
    pub(crate) fn set_preset_with_runtime(
        &mut self,
        preset: &SpatialPreset,
        prepared: Option<&PreparedIr>,
        runtime: Option<Box<ConvolutionRuntime>>,
        sample_rate: f32,
    ) {
        self.set_preset_with_runtimes(preset, prepared, runtime, None, None, sample_rate);
    }

    pub(crate) fn set_preset_with_runtimes(
        &mut self,
        preset: &SpatialPreset,
        prepared: Option<&PreparedIr>,
        runtime: Option<Box<ConvolutionRuntime>>,
        prepared_hrtf: Option<&PreparedIr>,
        hrtf_runtime: Option<Box<ConvolutionRuntime>>,
        sample_rate: f32,
    ) {
        self.sample_rate = sample_rate.max(1.0);
        if let Some(runtime) = runtime {
            self.incoming = Some(runtime);
        }
        if let Some(runtime) = hrtf_runtime {
            self.hrtf_incoming = Some(runtime);
        }
        self.target = SpatialSpec::from_preset_with_templates(
            preset,
            prepared,
            prepared_hrtf,
            self.sample_rate,
        );
        self.apply_target_structurally();
        self.stage = Stage::Steady;
        self.fade = 1.0;
        self.fade_remaining = 0;
        self.ramp_remaining = 0;
        self.tick = 0;
    }

    /// Applies an edit without resetting filter state. Numeric changes glide;
    /// channel mode, bass-mono enable, IR swap or band layout changes fade out,
    /// swap state and fade in. A rate change still takes the hard rebuild path.
    #[cfg(test)]
    pub(crate) fn queue_preset(&mut self, preset: &SpatialPreset, sample_rate: f32) {
        self.queue_preset_with_runtimes(preset, None, None, None, None, sample_rate);
    }

    #[cfg(test)]
    pub(crate) fn queue_preset_with_runtime(
        &mut self,
        preset: &SpatialPreset,
        prepared: Option<&PreparedIr>,
        runtime: Option<Box<ConvolutionRuntime>>,
        sample_rate: f32,
    ) {
        self.queue_preset_with_runtimes(preset, prepared, runtime, None, None, sample_rate);
    }

    pub(crate) fn queue_preset_with_runtimes(
        &mut self,
        preset: &SpatialPreset,
        prepared: Option<&PreparedIr>,
        runtime: Option<Box<ConvolutionRuntime>>,
        prepared_hrtf: Option<&PreparedIr>,
        hrtf_runtime: Option<Box<ConvolutionRuntime>>,
        sample_rate: f32,
    ) {
        let sample_rate = sample_rate.max(1.0);
        if (sample_rate - self.sample_rate).abs() > 0.5 {
            self.set_preset_with_runtimes(
                preset,
                prepared,
                runtime,
                prepared_hrtf,
                hrtf_runtime,
                sample_rate,
            );
            return;
        }
        if let Some(runtime) = runtime {
            self.incoming = Some(runtime);
        }
        if let Some(runtime) = hrtf_runtime {
            self.hrtf_incoming = Some(runtime);
        }

        let spec =
            SpatialSpec::from_preset_with_templates(preset, prepared, prepared_hrtf, sample_rate);
        let structural = self.applied.is_structural_change(&spec)
            || (spec.conv_active
                && self
                    .runtime
                    .as_ref()
                    .is_none_or(|runtime| runtime.id() != spec.conv_ir_key))
            || (spec.hrtf_active
                && self
                    .hrtf_runtime
                    .as_ref()
                    .is_none_or(|runtime| runtime.id() != spec.hrtf_key));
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

    /// Fixed processing latency in frames added by the active FIR and/or HRTF
    /// convolution stages. Both stages are sequential, so their latencies add.
    pub fn latency_frames(&self) -> u32 {
        let mut total = 0u32;
        if self.applied.conv_active
            && let Some(runtime) = self.runtime.as_ref()
        {
            total = total.saturating_add(runtime.latency_frames());
        }
        if self.applied.hrtf_active
            && let Some(runtime) = self.hrtf_runtime.as_ref()
        {
            total = total.saturating_add(runtime.latency_frames());
        }
        total
    }

    pub(crate) fn has_retired(&self) -> bool {
        self.retired.iter().any(Option::is_some)
    }

    pub(crate) fn take_retired(&mut self) -> [Option<Box<ConvolutionRuntime>>; 2] {
        std::mem::take(&mut self.retired)
    }

    pub(crate) fn return_retired(&mut self, retired: [Option<Box<ConvolutionRuntime>>; 2]) {
        for mut runtime in retired {
            let Some(runtime) = runtime.take() else {
                continue;
            };
            if let Some(slot) = self.retired.iter_mut().find(|slot| slot.is_none()) {
                *slot = Some(runtime);
            } else {
                // Capacity is one slot per convolution stage; only a bug could
                // reach this path. Never free a runtime inside the callback.
                std::mem::forget(runtime);
            }
        }
    }

    fn retire(&mut self, runtime: Box<ConvolutionRuntime>) {
        if let Some(slot) = self.retired.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(runtime);
        } else {
            std::mem::forget(runtime);
        }
    }

    #[inline]
    pub fn process(&mut self, left: f32, right: f32) -> (f32, f32) {
        self.advance();

        let (mut left, mut right) = if self.applied.enhance_enabled {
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

            if self.applied.width != 1.0 || self.applied.balance != 0.0 || self.applied.bass_enabled
            {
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
            (left, right)
        } else {
            (left, right)
        };

        if self.applied.hrtf_active
            && let Some(runtime) = self.hrtf_runtime.as_mut()
        {
            let (wet_left, wet_right, dry_left, dry_right) = runtime.process(left, right);
            left = dry_left * self.applied.hrtf_dry_gain + wet_left * self.applied.hrtf_wet_gain;
            right = dry_right * self.applied.hrtf_dry_gain + wet_right * self.applied.hrtf_wet_gain;
        }

        if self.applied.conv_active
            && let Some(runtime) = self.runtime.as_mut()
        {
            let (wet_left, wet_right, dry_left, dry_right) = runtime.process(left, right);
            left = dry_left * self.applied.conv_dry_gain + wet_left * self.applied.conv_wet_gain;
            right = dry_right * self.applied.conv_dry_gain + wet_right * self.applied.conv_wet_gain;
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
        if let Some(runtime) = self.runtime.as_mut() {
            runtime.reset();
        }
        if let Some(runtime) = self.hrtf_runtime.as_mut() {
            runtime.reset();
        }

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

        let active_key = if self.applied.conv_active {
            self.applied.conv_ir_key
        } else {
            0
        };
        let current_matches = active_key != 0
            && self
                .runtime
                .as_ref()
                .is_some_and(|runtime| runtime.id() == active_key);
        if !current_matches {
            if let Some(old) = self.runtime.take() {
                self.retire(old);
            }
            if active_key != 0 {
                let from_incoming = self
                    .incoming
                    .as_ref()
                    .is_some_and(|runtime| runtime.id() == active_key);
                if from_incoming {
                    self.runtime = self.incoming.take();
                }
            }
            if self.runtime.is_none() {
                self.applied.conv_active = false;
                self.applied.conv_ir_key = 0;
            }
        }
        if let Some(runtime) = self.runtime.as_mut() {
            runtime.set_channel_mode(self.applied.conv_channel_mode);
            runtime.set_pre_delay_ms(self.applied.conv_pre_delay_ms, rate);
        }

        let hrtf_active_key = if self.applied.hrtf_active {
            self.applied.hrtf_key
        } else {
            0
        };
        let hrtf_current_matches = hrtf_active_key != 0
            && self
                .hrtf_runtime
                .as_ref()
                .is_some_and(|runtime| runtime.id() == hrtf_active_key);
        if !hrtf_current_matches {
            if let Some(old) = self.hrtf_runtime.take() {
                self.retire(old);
            }
            if hrtf_active_key != 0 {
                let from_incoming = self
                    .hrtf_incoming
                    .as_ref()
                    .is_some_and(|runtime| runtime.id() == hrtf_active_key);
                if from_incoming {
                    self.hrtf_runtime = self.hrtf_incoming.take();
                }
            }
            if self.hrtf_runtime.is_none() {
                self.applied.hrtf_active = false;
                self.applied.hrtf_key = 0;
            }
        }
        if let Some(runtime) = self.hrtf_runtime.as_mut() {
            runtime.set_channel_mode(ConvolutionChannelMode::TrueStereo);
            runtime.set_pre_delay_ms(0.0, rate);
        }
        if let Some(runtime) = self.runtime.as_ref() {
            self.applied.conv_normalize_gain = if self.applied.conv_normalize {
                runtime.normalize_gain()
            } else {
                1.0
            };
        }
        self.applied.update_linear_gains();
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
        applied.conv_mix = lerp(start.conv_mix, target.conv_mix, t);
        applied.conv_preamp_db = lerp(start.conv_preamp_db, target.conv_preamp_db, t);
        applied.hrtf_mix = lerp(start.hrtf_mix, target.hrtf_mix, t);
        applied.hrtf_preamp_db = lerp(start.hrtf_preamp_db, target.hrtf_preamp_db, t);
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
        self.applied.update_linear_gains();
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
        bank.refresh_active();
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
