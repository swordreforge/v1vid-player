//! Split spectral evidence for the audio-test A1 core.
//!
//! This module ports the cliff-first v2 prototype (`analyze_v2.py`) onto the
//! strict PCM readers, and performs bitstream-only validation for native DSD
//! (DSF/DSDIFF raw or DST). It deliberately does not emit a production
//! `suspected_upsample` label or target list: band-limit cliffs, mirror images,
//! fixed conversion tones, ultrasonic descriptors and insufficient-data flags
//! are returned as separate evidence. Thresholds remain prototype values until
//! P1 calibration passes.

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::error::{AudioTestError, ErrorCode, Result};
use super::identity::{FileSnapshot, OpenFile};
use super::job::{CancelFlag, StreamLimits, stream_chunks};
use super::source::ResolvedSource;
use super::spectrum::{self, ActiveSpectrum, SpectrumParams};
use super::strict::{
    AudioProbe, ContainerKind, DEFAULT_CHUNK_FRAMES, DsdObservation, FlacSpanMode,
    MAX_CHUNK_FRAMES, SampleFormat, StrictReader,
};

pub const ANALYZER_NAME: &str = "cliff-v2-a1";
pub const STANDARD_RATES: [u32; 7] = [32_000, 44_100, 48_000, 88_200, 96_000, 176_400, 192_000];
pub const CLIFF_BIN_HZ: f64 = 100.0;
pub const CLIFF_MIN_DROP_DB: f64 = 15.0;
pub const CLIFF_MIN_SLOPE_DB_PER_OCTAVE: f64 = 120.0;
pub const CLIFF_RECOVERY_MARGIN_DB: f64 = 6.0;
pub const CLIFF_SEARCH_MIN_HZ: f64 = 10_000.0;
pub const CLIFF_MIN_FREQ_HZ: f64 = 12_000.0;
pub const TONE_SEARCH_HALF_HZ: f64 = 15.0;
pub const TONE_SIDE_LOW_HZ: f64 = 200.0;
pub const TONE_SIDE_HIGH_HZ: f64 = 2_400.0;
pub const TONE_MIN_PROMINENCE_DB: f64 = 5.0;
pub const MIRROR_MIN_CORRELATION: f64 = 0.90;
pub const MIRROR_MIN_SHAPE_DB: f64 = 1.5;
pub const MIN_ACTIVE_SECONDS: f64 = 2.0;
pub const MIN_EXCITATION_FRACTION: f64 = 0.03;
/// Number of linear display points in [`ChannelEvidence::spectrum_curve_dbfs`].
pub const SPECTRUM_CURVE_POINTS: usize = 256;
/// Quick/sampled mode: maximum sampled segment length and segment count.
pub const QUICK_SEGMENT_MS: u64 = 4_000;
pub const QUICK_MAX_SEGMENTS: usize = 12;
const POWER_FLOOR: f64 = 1e-30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InsufficientReason {
    ActiveDuration,
    LowExcitation,
}

/// A steep sustained drop near a standard source-rate Nyquist boundary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BandLimitCliff {
    pub frequency_hz: f64,
    pub drop_db: f64,
    pub slope_db_per_octave: f64,
    pub transition_window_hz: f64,
    pub source_rate_candidates: Vec<u32>,
    pub non_standard: bool,
}

/// Resampler imaging folded around a standard source Nyquist frequency.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MirrorImage {
    pub source_rate_hz: u32,
    pub correlation: f64,
    pub attenuation_db: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FixedConversionTone {
    pub frequency_hz: f64,
    pub prominence_db: f64,
    pub present: bool,
}

/// Fixed `fs/4` and `3fs/8` narrow spikes, reported separately from cliffs.
/// Their presence is processing-chain evidence, not proof of upsampling.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FixedConversionTones {
    pub present: bool,
    pub tones: Vec<FixedConversionTone>,
}

/// Descriptive ultrasonic measurements only; never used to judge authenticity
/// by high-frequency presence or absence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UltrasonicContent {
    pub above_24khz_rms_dbfs: f64,
    pub above_24khz_relative_db: f64,
    /// Linear spectral flatness (`geometric mean / arithmetic mean`, 0..=1) of
    /// the power-spectrum bins in `[24 kHz, Nyquist)`.
    pub above_24khz_flatness: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChannelEvidence {
    pub channel: usize,
    pub max_rms_db: f64,
    pub active_seconds: f64,
    pub active_windows: u64,
    pub excitation_fraction: f64,
    pub insufficient: bool,
    pub insufficient_reasons: Vec<InsufficientReason>,
    pub band_limit_cliffs: Vec<BandLimitCliff>,
    pub mirror_images: Vec<MirrorImage>,
    pub fixed_conversion_tones: FixedConversionTones,
    pub ultrasonic_content: UltrasonicContent,
    /// Bounded peak-hold display curve: `SPECTRUM_CURVE_POINTS` linear points
    /// from 0 Hz to Nyquist, each the maximum `psd * df` in its band in dBFS.
    /// Only for display (A2 graph); it is not used by evidence decisions.
    #[serde(default)]
    pub spectrum_curve_dbfs: Vec<f32>,
}

/// One sampled range in quick mode, relative to the analyzed track/span start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampledRange {
    pub start_ms: u64,
    pub end_ms: u64,
}

/// Coverage and quality metadata for quick/sampled mode. Full mode leaves
/// [`EvidenceReport::coverage`] empty.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SampledCoverage {
    pub source_ms: u64,
    pub sampled_ms: u64,
    pub analyzed_frames: u64,
    pub coverage_fraction: f64,
    pub sampled_segments: usize,
    /// Mean per-channel active duration across the sampled windows.
    pub effective_seconds: f64,
    /// Mean fraction of sampled windows below the activity threshold.
    pub silence_fraction: f64,
    pub ranges: Vec<SampledRange>,
}

/// Read-only observation report. Production classification and target
/// authorization remain disabled until P1 calibration passes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvidenceReport {
    pub analyzer: String,
    pub container: ContainerKind,
    #[serde(default)]
    pub sample_format: SampleFormat,
    #[serde(default)]
    pub lossy: bool,
    /// Native sample/bit clock rate. For DSD this is the 1-bit clock (e.g.
    /// 2,822,400 Hz for DSD64), and `source_frames` counts one-bit samples
    /// per channel.
    pub sample_rate: u32,
    pub bits_per_sample: u16,
    pub source_frames: u64,
    /// Original channel count when the analyzed output is a stereo downmix
    /// (currently multichannel Opus mapping family 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub downmixed_from_channels: Option<u16>,
    pub channels: Vec<ChannelEvidence>,
    /// True only when every channel has insufficient activity/coverage.
    /// DSD bitstream-only reports leave this false and set `dsd` instead.
    pub insufficient: bool,
    /// Present only for quick/sampled mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage: Option<SampledCoverage>,
    /// Present for native DSD streams. The current read-only stage validates
    /// the bitstream/container only (`spectral_analysis=false`); `channels`
    /// is empty and no cliff/mirror/tone evidence is emitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dsd: Option<DsdObservation>,
}

#[derive(Debug, Clone)]
struct BinnedLevel {
    centers: Vec<f64>,
    levels: Vec<f64>,
}

fn band_bounds(freqs: &[f64], low: f64, high: f64) -> (usize, usize) {
    let start = freqs.partition_point(|&frequency| frequency < low);
    let end = freqs.partition_point(|&frequency| frequency < high);
    (start, end)
}

fn band_power(freqs: &[f64], psd: &[f64], df: f64, low: f64, high: f64) -> f64 {
    let (start, end) = band_bounds(freqs, low, high);
    if start >= end {
        return POWER_FLOOR;
    }
    (psd[start..end].iter().sum::<f64>() * df).max(POWER_FLOOR)
}

fn excitation_fraction(freqs: &[f64], psd: &[f64], df: f64, rate: u32) -> f64 {
    let upper = (f64::from(rate) / 2.0).min(22_050.0);
    let mut levels = Vec::new();
    let mut low = 100.0;
    while low + 250.0 <= upper {
        let power = band_power(freqs, psd, df, low, low + 250.0);
        levels.push(10.0 * power.max(POWER_FLOOR).log10());
        low += 250.0;
    }
    if levels.is_empty() {
        return 0.0;
    }
    let maximum = levels.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let active = levels
        .iter()
        .filter(|&&level| level > maximum - 40.0)
        .count();
    active as f64 / levels.len() as f64
}

fn binned_level(freqs: &[f64], psd: &[f64], df: f64, rate: u32) -> BinnedLevel {
    let nyquist = f64::from(rate) / 2.0;
    let mut centers = Vec::new();
    let mut levels = Vec::new();
    let mut low = 8_000.0;
    while low + CLIFF_BIN_HZ <= nyquist {
        let power = band_power(freqs, psd, df, low, low + CLIFF_BIN_HZ);
        centers.push(low + CLIFF_BIN_HZ / 2.0);
        levels.push(10.0 * power.max(POWER_FLOOR).log10());
        low += CLIFF_BIN_HZ;
    }
    BinnedLevel { centers, levels }
}

fn source_rate_candidates(rate: u32, cutoff_hz: f64) -> Vec<u32> {
    let mut candidates: Vec<u32> = STANDARD_RATES
        .iter()
        .copied()
        .filter(|&source_rate| {
            if source_rate >= rate {
                return false;
            }
            let source_nyquist = f64::from(source_rate) / 2.0;
            0.80 * source_nyquist <= cutoff_hz && cutoff_hz <= 1.03 * source_nyquist
        })
        .collect();
    candidates.sort_by(|&left, &right| {
        let left_distance = (cutoff_hz / (0.975 * f64::from(left) / 2.0) - 1.0).abs();
        let right_distance = (cutoff_hz / (0.975 * f64::from(right) / 2.0) - 1.0).abs();
        left_distance
            .partial_cmp(&right_distance)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    candidates
}

fn median(values: &mut [f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(|left, right| left.total_cmp(right));
    let middle = values.len() / 2;
    if values.len() % 2 == 0 {
        (values[middle - 1] + values[middle]) / 2.0
    } else {
        values[middle]
    }
}

fn median_copy(values: &[f64]) -> f64 {
    let mut copy = values.to_vec();
    median(&mut copy)
}

/// NumPy's default `percentile(..., method="linear")`.
fn percentile_linear(values: &[f64], percent: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|left, right| left.total_cmp(right));
    let position = (sorted.len() - 1) as f64 * percent / 100.0;
    let lower = position.floor() as usize;
    let upper = position.ceil() as usize;
    if lower == upper {
        sorted[lower]
    } else {
        let fraction = position - lower as f64;
        sorted[lower] * (1.0 - fraction) + sorted[upper] * fraction
    }
}

fn linear_interp(x: f64, xp: &[f64], fp: &[f64]) -> f64 {
    if xp.is_empty() || fp.is_empty() {
        return 0.0;
    }
    if x <= xp[0] {
        return fp[0];
    }
    let last = xp.len() - 1;
    if x >= xp[last] {
        return fp[last];
    }
    let mut low = 0usize;
    let mut high = last;
    while high - low > 1 {
        let middle = (low + high) / 2;
        if xp[middle] <= x {
            low = middle;
        } else {
            high = middle;
        }
    }
    let span = xp[high] - xp[low];
    if span == 0.0 {
        return fp[low];
    }
    let fraction = (x - xp[low]) / span;
    fp[low] + fraction * (fp[high] - fp[low])
}

fn find_cliffs(binned: &BinnedLevel, rate: u32) -> Vec<BandLimitCliff> {
    let centers = &binned.centers;
    let level = &binned.levels;
    if level.len() < 80 {
        return Vec::new();
    }
    let nyquist = f64::from(rate) / 2.0;
    let mut candidates = Vec::new();
    for (gap_hz, span_hz, max_width) in [(300.0, 1_500.0, 3_500.0), (500.0, 2_500.0, 7_000.0)] {
        let gap = ((gap_hz / CLIFF_BIN_HZ).round() as usize).max(1);
        let span = ((span_hz / CLIFF_BIN_HZ).round() as usize).max(2);
        let start = gap + span;
        let Some(stop) = level.len().checked_sub(gap + span + 1) else {
            continue;
        };
        if level.len() < 2 * (gap + span) + 2 || start >= stop {
            continue;
        }
        for index in start..stop {
            let center_hz = centers[index];
            if center_hz < CLIFF_SEARCH_MIN_HZ || center_hz > (nyquist - 500.0).min(80_000.0) {
                continue;
            }
            let below = median_copy(&level[index - gap - span..index - gap]);
            let above = median_copy(&level[index + gap + 1..index + gap + 1 + span]);
            let drop = below - above;
            if drop < CLIFF_MIN_DROP_DB {
                continue;
            }
            let low_hz = centers[index - gap - span];
            let high_hz = centers[index + gap + span];
            let slope = drop / (high_hz / low_hz).log2().max(1e-9);
            if slope < CLIFF_MIN_SLOPE_DB_PER_OCTAVE {
                continue;
            }
            let recovery = below - percentile_linear(&level[index + gap + 1..], 90.0);
            if recovery < CLIFF_RECOVERY_MARGIN_DB {
                continue;
            }
            let candidates_for_cliff = source_rate_candidates(rate, center_hz);
            candidates.push(BandLimitCliff {
                frequency_hz: center_hz,
                drop_db: drop,
                slope_db_per_octave: slope,
                transition_window_hz: span_hz.min(max_width),
                source_rate_candidates: candidates_for_cliff.clone(),
                non_standard: candidates_for_cliff.is_empty(),
            });
        }
    }
    let mut sorted_by_drop = candidates;
    sorted_by_drop.sort_by(|left, right| right.drop_db.total_cmp(&left.drop_db));
    let mut kept: Vec<BandLimitCliff> = Vec::new();
    for candidate in sorted_by_drop {
        if kept
            .iter()
            .all(|existing| (candidate.frequency_hz - existing.frequency_hz).abs() > 2_000.0)
        {
            kept.push(candidate);
        }
    }
    kept.sort_by(|left, right| left.frequency_hz.total_cmp(&right.frequency_hz));
    kept
}

fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.iter().sum::<f64>() / values.len() as f64
}

fn population_stddev(values: &[f64]) -> f64 {
    let average = mean(values);
    let variance = values
        .iter()
        .map(|value| {
            let delta = value - average;
            delta * delta
        })
        .sum::<f64>()
        / values.len().max(1) as f64;
    variance.sqrt()
}

fn correlation(left: &[f64], right: &[f64]) -> f64 {
    let left_mean = mean(left);
    let right_mean = mean(right);
    let mut numerator = 0.0;
    let mut left_square = 0.0;
    let mut right_square = 0.0;
    for (&left_value, &right_value) in left.iter().zip(right.iter()) {
        let left_delta = left_value - left_mean;
        let right_delta = right_value - right_mean;
        numerator += left_delta * right_delta;
        left_square += left_delta * left_delta;
        right_square += right_delta * right_delta;
    }
    let denominator = (left_square * right_square).sqrt();
    if denominator <= 0.0 {
        return f64::NAN;
    }
    numerator / denominator
}

fn find_mirrors(binned: &BinnedLevel, rate: u32) -> Vec<MirrorImage> {
    let centers = &binned.centers;
    let level = &binned.levels;
    if centers.is_empty() {
        return Vec::new();
    }
    let nyquist = f64::from(rate) / 2.0;
    let mut found = Vec::new();
    for source_rate in STANDARD_RATES {
        if source_rate >= rate {
            continue;
        }
        let source_rate_f = f64::from(source_rate);
        let source_nyquist = source_rate_f / 2.0;
        if source_nyquist < 12_000.0 || source_nyquist > nyquist {
            continue;
        }
        let max_offset = 10_000.0_f64.min(source_nyquist - 1_000.0);
        let low = 1_000.0_f64.max(source_nyquist - max_offset);
        let high = source_nyquist - 300.0;
        if high <= low + 500.0 {
            continue;
        }
        let count = ((high - low) / 100.0).ceil() as usize;
        let mut passband = Vec::with_capacity(count);
        let mut image = Vec::with_capacity(count);
        let mut skip = false;
        for step in 0..count {
            let sample_hz = low + step as f64 * 100.0;
            if sample_hz >= high {
                break;
            }
            let mirror_hz = source_rate_f - sample_hz;
            if mirror_hz >= nyquist - 100.0 {
                skip = true;
                break;
            }
            passband.push(linear_interp(sample_hz, centers, level));
            image.push(linear_interp(mirror_hz, centers, level));
        }
        if skip {
            continue;
        }
        if population_stddev(&passband) < MIRROR_MIN_SHAPE_DB
            || population_stddev(&image) < MIRROR_MIN_SHAPE_DB
        {
            continue;
        }
        let correlation_value = correlation(&passband, &image);
        if correlation_value.is_finite() && correlation_value >= MIRROR_MIN_CORRELATION {
            let differences: Vec<f64> = passband
                .iter()
                .zip(image.iter())
                .map(|(&pass, &folded)| pass - folded)
                .collect();
            found.push(MirrorImage {
                source_rate_hz: source_rate,
                correlation: correlation_value,
                attenuation_db: median_copy(&differences),
            });
        }
    }
    found
}

fn tone_prominence(freqs: &[f64], levels: &[f64], hz: f64) -> Option<f64> {
    let mut tone_max = f64::NEG_INFINITY;
    let mut has_tone = false;
    let mut side_levels = Vec::new();
    for (&frequency, &level) in freqs.iter().zip(levels.iter()) {
        if (frequency - hz).abs() <= TONE_SEARCH_HALF_HZ {
            has_tone = true;
            if level > tone_max {
                tone_max = level;
            }
        }
        let below = (hz - TONE_SIDE_HIGH_HZ..=hz - TONE_SIDE_LOW_HZ).contains(&frequency);
        let above = (hz + TONE_SIDE_LOW_HZ..=hz + TONE_SIDE_HIGH_HZ).contains(&frequency);
        if below || above {
            side_levels.push(level);
        }
    }
    if !has_tone || side_levels.len() < 20 {
        return None;
    }
    let side_median = median_copy(&side_levels);
    Some(tone_max - side_median)
}

fn find_fixed_tones(freqs: &[f64], psd: &[f64], rate: u32) -> FixedConversionTones {
    if rate < 88_200 {
        return FixedConversionTones {
            present: false,
            tones: Vec::new(),
        };
    }
    let levels: Vec<f64> = psd
        .iter()
        .map(|&power| 10.0 * power.max(POWER_FLOOR).log10())
        .collect();
    let mut tones = Vec::new();
    let rate_f = f64::from(rate);
    for frequency_hz in [rate_f / 4.0, 3.0 * rate_f / 8.0] {
        let Some(prominence_db) = tone_prominence(freqs, &levels, frequency_hz) else {
            continue;
        };
        tones.push(FixedConversionTone {
            frequency_hz,
            prominence_db,
            present: prominence_db >= TONE_MIN_PROMINENCE_DB,
        });
    }
    let present = tones.len() >= 2 && tones.iter().all(|tone| tone.present);
    FixedConversionTones { present, tones }
}

fn ultrasonic_content(freqs: &[f64], psd: &[f64], df: f64, rate: u32) -> UltrasonicContent {
    let nyquist = f64::from(rate) / 2.0;
    let high_band = if nyquist > 24_000.0 {
        band_power(freqs, psd, df, 24_000.0, nyquist)
    } else {
        POWER_FLOOR
    };
    let audible = band_power(freqs, psd, df, 100.0, 20_000.0);
    let rms_dbfs = 10.0 * high_band.max(POWER_FLOOR).log10();
    let relative_db = 10.0 * (high_band.max(POWER_FLOOR) / audible.max(POWER_FLOOR)).log10();
    let (start, end) = band_bounds(freqs, 24_000.0, nyquist);
    let flatness = if nyquist > 24_000.0 && start < end {
        let bins = &psd[start..end];
        let log_sum = bins
            .iter()
            .map(|&power| power.max(POWER_FLOOR).ln())
            .sum::<f64>();
        let arithmetic = bins
            .iter()
            .map(|&power| power.max(POWER_FLOOR))
            .sum::<f64>()
            / bins.len() as f64;
        if arithmetic > 0.0 {
            let geometric = (log_sum / bins.len() as f64).exp();
            Some((geometric / arithmetic).clamp(0.0, 1.0))
        } else {
            None
        }
    } else {
        None
    };
    UltrasonicContent {
        above_24khz_rms_dbfs: rms_dbfs,
        above_24khz_relative_db: relative_db,
        above_24khz_flatness: flatness,
    }
}

fn spectrum_curve_dbfs(freqs: &[f64], psd: &[f64], df: f64, sample_rate: u32) -> Vec<f32> {
    if psd.is_empty() || freqs.len() != psd.len() {
        return Vec::new();
    }
    let nyquist = f64::from(sample_rate) / 2.0;
    let last_point = SPECTRUM_CURVE_POINTS.saturating_sub(1).max(1) as f64;
    let mut curve = Vec::with_capacity(SPECTRUM_CURVE_POINTS);
    for point in 0..SPECTRUM_CURVE_POINTS {
        let low = point as f64 * nyquist / last_point;
        let start = freqs.partition_point(|&frequency| frequency < low);
        let end = if point + 1 == SPECTRUM_CURVE_POINTS {
            freqs.len()
        } else {
            let high = (point + 1) as f64 * nyquist / last_point;
            freqs.partition_point(|&frequency| frequency < high)
        };
        let peak = if start < end {
            psd[start..end].iter().copied().fold(0.0_f64, f64::max)
        } else if let Some(&value) = psd.get(start.min(psd.len() - 1)) {
            value
        } else {
            POWER_FLOOR
        };
        let level = 10.0 * (peak.max(POWER_FLOOR) * df).log10();
        curve.push(level as f32);
    }
    curve
}

fn channel_evidence(
    channel: usize,
    params: &SpectrumParams,
    spectrum: &ActiveSpectrum,
) -> ChannelEvidence {
    let freqs = params.freqs();
    let psd = &spectrum.psd;
    let df = params.df;
    let rate = params.sample_rate;
    let excitation = excitation_fraction(freqs, psd, df, rate);
    let binned = binned_level(freqs, psd, df, rate);
    let cliffs = find_cliffs(&binned, rate);
    let mirrors = find_mirrors(&binned, rate);
    let fixed_conversion_tones = find_fixed_tones(freqs, psd, rate);
    let ultrasonic = ultrasonic_content(freqs, psd, df, rate);
    let spectrum_curve_dbfs = spectrum_curve_dbfs(freqs, psd, df, rate);
    let mut insufficient_reasons = Vec::new();
    if spectrum.active_seconds < MIN_ACTIVE_SECONDS {
        insufficient_reasons.push(InsufficientReason::ActiveDuration);
    }
    if excitation < MIN_EXCITATION_FRACTION {
        insufficient_reasons.push(InsufficientReason::LowExcitation);
    }
    ChannelEvidence {
        channel,
        max_rms_db: spectrum.max_rms_db,
        active_seconds: spectrum.active_seconds,
        active_windows: spectrum.active_windows,
        excitation_fraction: excitation,
        insufficient: !insufficient_reasons.is_empty(),
        insufficient_reasons,
        band_limit_cliffs: cliffs,
        mirror_images: mirrors,
        fixed_conversion_tones,
        ultrasonic_content: ultrasonic,
        spectrum_curve_dbfs,
    }
}

fn dsd_report(probe: &AudioProbe, coverage: Option<SampledCoverage>) -> Result<EvidenceReport> {
    let dsd = probe.dsd_observation().ok_or_else(|| {
        AudioTestError::new(
            ErrorCode::SpecMismatch,
            "DSD stream is missing DSD probe metadata",
        )
    })?;
    Ok(EvidenceReport {
        analyzer: ANALYZER_NAME.to_string(),
        container: probe.container,
        sample_format: probe.sample_format,
        lossy: probe.lossy,
        sample_rate: probe.sample_rate,
        bits_per_sample: probe.bits_per_sample,
        source_frames: probe.source_frames,
        downmixed_from_channels: probe.downmixed_from_channels,
        channels: Vec::new(),
        insufficient: false,
        coverage,
        dsd: Some(dsd),
    })
}

fn analyze_dsd_quick(
    path: &Path,
    span_ms: Option<(u64, u64)>,
    snapshot: &FileSnapshot,
    probe: &AudioProbe,
    cancel: &CancelFlag,
    limits: StreamLimits,
) -> Result<EvidenceReport> {
    let ranges = quick_sampled_ranges(probe.source_frames, probe.sample_rate);
    let sampling_ranges = if ranges.is_empty() {
        vec![SampledRange {
            start_ms: 0,
            end_ms: 0,
        }]
    } else {
        ranges.clone()
    };
    let mut analyzed_frames = 0u64;
    for range in &sampling_ranges {
        if cancel.is_cancelled() {
            return Err(AudioTestError::new(
                ErrorCode::Cancelled,
                "analysis cancelled",
            ));
        }
        let abs_span = quick_span_for_range(span_ms, *range);
        let mut reader = open_quick_segment(path, snapshot, probe, abs_span)?;
        stream_chunks(&mut reader, cancel, limits, |_chunk| Ok(()))?;
        analyzed_frames = analyzed_frames.saturating_add(reader.probe().source_frames);
        reader.file().verify_handle_unchanged()?;
        reader.file().verify_path_unchanged()?;
    }
    let final_open = OpenFile::open_read_only(path)?;
    if final_open.snapshot() != snapshot {
        return Err(AudioTestError::new(
            ErrorCode::FileChanged,
            format!("file changed during quick analysis: {}", path.display()),
        ));
    }
    final_open.verify_path_unchanged()?;
    let source_ms = (u128::from(probe.source_frames) * 1000 / u128::from(probe.sample_rate)) as u64;
    let sampled_ms = ranges
        .iter()
        .map(|range| range.end_ms.saturating_sub(range.start_ms))
        .sum::<u64>();
    let coverage = SampledCoverage {
        source_ms,
        sampled_ms,
        analyzed_frames,
        coverage_fraction: analyzed_frames as f64 / (probe.source_frames.max(1) as f64),
        sampled_segments: ranges.len(),
        effective_seconds: 0.0,
        silence_fraction: 0.0,
        ranges,
    };
    dsd_report(probe, Some(coverage))
}

fn analyze_file_with_snapshot(
    path: &Path,
    span_ms: Option<(u64, u64)>,
    expected_snapshot: Option<&FileSnapshot>,
    cancel: &CancelFlag,
    limits: StreamLimits,
) -> Result<EvidenceReport> {
    if cancel.is_cancelled() {
        return Err(AudioTestError::new(
            ErrorCode::Cancelled,
            "analysis cancelled",
        ));
    }
    let open_file = OpenFile::open_read_only(path)?;
    let snapshot = open_file.snapshot().clone();
    if let Some(expected) = expected_snapshot
        && expected != &snapshot
    {
        return Err(AudioTestError::new(
            ErrorCode::FileChanged,
            format!("file changed before analysis: {}", path.display()),
        ));
    }
    let mut reader = StrictReader::open_file(open_file, span_ms, DEFAULT_CHUNK_FRAMES)?;
    let probe = reader.probe().clone();
    if probe.sample_format == SampleFormat::Dsd {
        // No spectral pass needs small PCM-style chunks; use the largest
        // bounded chunk to cut DSD allocations and syscalls roughly 4x.
        drop(reader);
        let reopen = OpenFile::open_read_only(path)?;
        if reopen.snapshot() != &snapshot {
            return Err(AudioTestError::new(
                ErrorCode::FileChanged,
                format!("file changed before DSD validation: {}", path.display()),
            ));
        }
        let mut reader = StrictReader::open_file(reopen, span_ms, MAX_CHUNK_FRAMES)?;
        if reader.probe() != &probe {
            return Err(AudioTestError::new(
                ErrorCode::FileChanged,
                format!(
                    "audio stream changed before DSD validation: {}",
                    path.display()
                ),
            ));
        }
        stream_chunks(&mut reader, cancel, limits, |_chunk| Ok(()))?;
        reader.file().verify_handle_unchanged()?;
        reader.file().verify_path_unchanged()?;
        return dsd_report(&probe, None);
    }
    let params = SpectrumParams::for_rate(probe.sample_rate)?;
    let max_rms = spectrum::scan_max_rms(&mut reader, &params, cancel, limits)?;
    reader.file().verify_handle_unchanged()?;
    reader.file().verify_path_unchanged()?;
    drop(reader);

    let second_open = OpenFile::open_read_only(path)?;
    if second_open.snapshot() != &snapshot {
        return Err(AudioTestError::new(
            ErrorCode::FileChanged,
            format!("file changed between analysis passes: {}", path.display()),
        ));
    }
    let mut reader = StrictReader::open_file(second_open, span_ms, DEFAULT_CHUNK_FRAMES)?;
    if reader.probe() != &probe {
        return Err(AudioTestError::new(
            ErrorCode::FileChanged,
            format!(
                "audio stream changed between analysis passes: {}",
                path.display()
            ),
        ));
    }
    let active = spectrum::accumulate_active_psd(&mut reader, &params, &max_rms, cancel, limits)?;
    reader.file().verify_handle_unchanged()?;
    reader.file().verify_path_unchanged()?;
    drop(reader);

    let channels: Vec<ChannelEvidence> = active
        .iter()
        .enumerate()
        .map(|(index, channel)| channel_evidence(index, &params, channel))
        .collect();
    let insufficient = channels.iter().all(|channel| channel.insufficient);
    Ok(EvidenceReport {
        analyzer: ANALYZER_NAME.to_string(),
        container: probe.container,
        sample_format: probe.sample_format,
        lossy: probe.lossy,
        sample_rate: probe.sample_rate,
        bits_per_sample: probe.bits_per_sample,
        source_frames: probe.source_frames,
        downmixed_from_channels: probe.downmixed_from_channels,
        channels,
        insufficient,
        coverage: None,
        dsd: None,
    })
}

/// Analyzes a strict FLAC/WAV/RF64/AIFF/WavPack/APE/TTA file (optionally a CUE span) and returns split
/// read-only spectral evidence. The source is reopened for the second pass and
/// both passes verify that the file stayed unchanged. No target list,
/// production classification or write path is produced.
pub fn analyze_file(
    path: &Path,
    span_ms: Option<(u64, u64)>,
    cancel: &CancelFlag,
    limits: StreamLimits,
) -> Result<EvidenceReport> {
    analyze_file_with_snapshot(path, span_ms, None, cancel, limits)
}

/// Same as [`analyze_file`] for a resolved track source, additionally checking
/// the already-open source handle and its immutable snapshot.
pub fn analyze_source(
    source: &ResolvedSource,
    cancel: &CancelFlag,
    limits: StreamLimits,
) -> Result<EvidenceReport> {
    source.file.verify_handle_unchanged()?;
    source.file.verify_path_unchanged()?;
    let expected = source.file.snapshot().clone();
    let report = analyze_file_with_snapshot(
        &source.media_path,
        source.span_ms,
        Some(&expected),
        cancel,
        limits,
    )?;
    source.file.verify_handle_unchanged()?;
    source.file.verify_path_unchanged()?;
    Ok(report)
}

/// Plan quick-mode ranges in milliseconds relative to the analyzed track/span.
/// At most 12 × 4 s, evenly spread including both ends; overlapping/touching
/// short-file ranges merge so no region is sampled twice.
pub(crate) fn quick_sampled_ranges(source_frames: u64, sample_rate: u32) -> Vec<SampledRange> {
    if source_frames == 0 || sample_rate == 0 {
        return Vec::new();
    }
    let total_ms = (u128::from(source_frames) * 1000 / u128::from(sample_rate)) as u64;
    if total_ms == 0 {
        return vec![SampledRange {
            start_ms: 0,
            end_ms: 0,
        }];
    }
    if total_ms <= QUICK_SEGMENT_MS {
        return vec![SampledRange {
            start_ms: 0,
            end_ms: total_ms,
        }];
    }
    let planned = total_ms
        .div_ceil(QUICK_SEGMENT_MS)
        .min(QUICK_MAX_SEGMENTS as u64) as usize;
    let max_start = total_ms - QUICK_SEGMENT_MS;
    let denominator = planned.saturating_sub(1).max(1) as u64;
    let mut raw = Vec::with_capacity(planned);
    for index in 0..planned {
        let start_ms = if planned == 1 {
            0
        } else {
            max_start.saturating_mul(index as u64) / denominator
        };
        let end_ms = start_ms.saturating_add(QUICK_SEGMENT_MS).min(total_ms);
        raw.push(SampledRange { start_ms, end_ms });
    }
    let mut merged: Vec<SampledRange> = Vec::new();
    for range in raw {
        if let Some(last) = merged.last_mut()
            && range.start_ms <= last.end_ms
        {
            last.end_ms = last.end_ms.max(range.end_ms);
        } else {
            merged.push(range);
        }
    }
    merged
}

fn quick_span_for_range(span_ms: Option<(u64, u64)>, range: SampledRange) -> Option<(u64, u64)> {
    if range.end_ms <= range.start_ms {
        return span_ms;
    }
    let base_start = span_ms.map_or(0, |(start, _)| start);
    let start = base_start.saturating_add(range.start_ms);
    let mut end = base_start.saturating_add(range.end_ms);
    if let Some((_, limit)) = span_ms {
        end = end.min(limit);
    }
    (end > start).then_some((start, end))
}

fn open_quick_segment(
    path: &Path,
    snapshot: &FileSnapshot,
    probe: &AudioProbe,
    abs_span: Option<(u64, u64)>,
) -> Result<StrictReader> {
    let open_file = OpenFile::open_read_only(path)?;
    if open_file.snapshot() != snapshot {
        return Err(AudioTestError::new(
            ErrorCode::FileChanged,
            format!("file changed during quick analysis: {}", path.display()),
        ));
    }
    let span_mode = if abs_span.is_some() {
        FlacSpanMode::SeekSpan
    } else {
        FlacSpanMode::FullFile
    };
    let chunk_frames = if probe.sample_format == SampleFormat::Dsd {
        MAX_CHUNK_FRAMES
    } else {
        DEFAULT_CHUNK_FRAMES
    };
    let reader =
        StrictReader::open_file_with_flac_span_mode(open_file, abs_span, chunk_frames, span_mode)?;
    let current = reader.probe();
    if current.container != probe.container
        || current.sample_format != probe.sample_format
        || current.lossy != probe.lossy
        || current.sample_rate != probe.sample_rate
        || current.channels != probe.channels
        || current.bits_per_sample != probe.bits_per_sample
        || current.total_frames != probe.total_frames
    {
        return Err(AudioTestError::new(
            ErrorCode::FileChanged,
            format!(
                "audio stream changed during quick analysis: {}",
                path.display()
            ),
        ));
    }
    reader.file().verify_handle_unchanged()?;
    reader.file().verify_path_unchanged()?;
    Ok(reader)
}

fn active_window_count(frames: u64, nfft: usize, hop: usize) -> u64 {
    let nfft = nfft as u64;
    let hop = hop.max(1) as u64;
    if frames < nfft {
        1
    } else {
        (frames - nfft) / hop + 1
    }
}

struct QuickAccumulation {
    max_rms: Vec<f64>,
    psd_sums: Vec<Vec<f64>>,
    active_windows: Vec<u64>,
    analyzed_frames: u64,
    total_windows: u64,
}

#[allow(clippy::too_many_arguments)]
fn accumulate_quick_streaming(
    path: &Path,
    snapshot: &FileSnapshot,
    probe: &AudioProbe,
    params: &SpectrumParams,
    sampling_ranges: &[SampledRange],
    span_ms: Option<(u64, u64)>,
    cancel: &CancelFlag,
    limits: StreamLimits,
) -> Result<QuickAccumulation> {
    let channel_count = usize::from(probe.channels);
    let mut max_rms = vec![f64::NEG_INFINITY; channel_count];
    let mut analyzed_frames = 0u64;
    let mut total_windows = 0u64;
    for range in sampling_ranges {
        if cancel.is_cancelled() {
            return Err(AudioTestError::new(
                ErrorCode::Cancelled,
                "analysis cancelled",
            ));
        }
        let abs_span = quick_span_for_range(span_ms, *range);
        let mut reader = open_quick_segment(path, snapshot, probe, abs_span)?;
        analyzed_frames = analyzed_frames.saturating_add(reader.probe().source_frames);
        total_windows = total_windows.saturating_add(active_window_count(
            reader.probe().source_frames,
            params.nfft,
            params.hop,
        ));
        let segment_max = spectrum::scan_max_rms(&mut reader, params, cancel, limits)?;
        if segment_max.len() != channel_count {
            return Err(AudioTestError::new(
                ErrorCode::SpecMismatch,
                "quick scan returned an unexpected channel count",
            ));
        }
        for (maximum, value) in max_rms.iter_mut().zip(segment_max) {
            if value > *maximum {
                *maximum = value;
            }
        }
        reader.file().verify_handle_unchanged()?;
        reader.file().verify_path_unchanged()?;
    }
    if max_rms.iter().any(|value| !value.is_finite()) {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            "quick scan produced no audio windows",
        ));
    }

    let bin_count = params.bin_count();
    let mut psd_sums = vec![vec![0.0_f64; bin_count]; channel_count];
    let mut active_windows = vec![0u64; channel_count];
    let mut fft_workspace = spectrum::FftWorkspace::new(params.nfft);
    for range in sampling_ranges {
        if cancel.is_cancelled() {
            return Err(AudioTestError::new(
                ErrorCode::Cancelled,
                "analysis cancelled",
            ));
        }
        let abs_span = quick_span_for_range(span_ms, *range);
        let mut reader = open_quick_segment(path, snapshot, probe, abs_span)?;
        let active = spectrum::accumulate_active_psd_with_workspace(
            &mut reader,
            params,
            &max_rms,
            &mut fft_workspace,
            cancel,
            limits,
        )?;
        if active.len() != channel_count {
            return Err(AudioTestError::new(
                ErrorCode::SpecMismatch,
                "quick spectrum returned an unexpected channel count",
            ));
        }
        for (channel_index, segment) in active.iter().enumerate() {
            if segment.active_windows > 0 {
                let weight = segment.active_windows as f64;
                for (sum, value) in psd_sums[channel_index].iter_mut().zip(segment.psd.iter()) {
                    *sum += *value * weight;
                }
            }
            active_windows[channel_index] =
                active_windows[channel_index].saturating_add(segment.active_windows);
        }
        reader.file().verify_handle_unchanged()?;
        reader.file().verify_path_unchanged()?;
    }
    Ok(QuickAccumulation {
        max_rms,
        psd_sums,
        active_windows,
        analyzed_frames,
        total_windows,
    })
}

#[allow(clippy::too_many_arguments)]
fn accumulate_quick_lossy_single_pass(
    path: &Path,
    snapshot: &FileSnapshot,
    probe: &AudioProbe,
    params: &SpectrumParams,
    sampling_ranges: &[SampledRange],
    abs_spans: &[(u64, u64)],
    cancel: &CancelFlag,
    limits: StreamLimits,
) -> Result<QuickAccumulation> {
    let channel_count = usize::from(probe.channels);
    let rate = probe.sample_rate;
    let mut range_frames = Vec::with_capacity(sampling_ranges.len());
    for &(start_ms, end_ms) in abs_spans {
        let start = crate::decode::ms_to_frames(start_ms, rate);
        let end = crate::decode::ms_to_frames(end_ms, rate);
        if end <= start {
            return Err(AudioTestError::new(
                ErrorCode::CueSpanInvalid,
                format!("empty quick lossy span {start_ms}..{end_ms} ms"),
            ));
        }
        range_frames.push((start, end));
    }
    let envelope_start_ms =
        abs_spans.iter().map(|span| span.0).min().ok_or_else(|| {
            AudioTestError::new(ErrorCode::SpecMismatch, "quick ranges are empty")
        })?;
    let envelope_end_ms =
        abs_spans.iter().map(|span| span.1).max().ok_or_else(|| {
            AudioTestError::new(ErrorCode::SpecMismatch, "quick ranges are empty")
        })?;
    let envelope_start = crate::decode::ms_to_frames(envelope_start_ms, rate);
    let envelope_end = crate::decode::ms_to_frames(envelope_end_ms, rate);

    let mut collected: Vec<Vec<Vec<f64>>> = range_frames
        .iter()
        .map(|&(start, end)| {
            let capacity = usize::try_from(end - start).map_err(|_| {
                AudioTestError::new(ErrorCode::LimitExceeded, "quick lossy range too large")
            })?;
            Ok((0..channel_count)
                .map(|_| Vec::with_capacity(capacity))
                .collect())
        })
        .collect::<Result<Vec<_>>>()?;

    let mut reader = open_quick_segment(
        path,
        snapshot,
        probe,
        Some((envelope_start_ms, envelope_end_ms)),
    )?;
    if reader.probe().source_frames != envelope_end - envelope_start {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            "lossy quick envelope frame count mismatch",
        ));
    }
    let mut chunk_start = envelope_start;
    stream_chunks(&mut reader, cancel, limits, |chunk| {
        if chunk.channel_count() != channel_count {
            return Err(AudioTestError::new(
                ErrorCode::SpecMismatch,
                "lossy quick chunk channel count mismatch",
            ));
        }
        let Some(planes) = chunk.float_channels() else {
            return Err(AudioTestError::new(
                ErrorCode::SpecMismatch,
                "lossy quick chunk is not floating-point",
            ));
        };
        let frames = chunk.frames() as u64;
        let chunk_end = chunk_start.checked_add(frames).ok_or_else(|| {
            AudioTestError::new(ErrorCode::SpecMismatch, "lossy quick frame overflow")
        })?;
        for (range_index, &(range_start, range_end)) in range_frames.iter().enumerate() {
            let overlap_start = chunk_start.max(range_start);
            let overlap_end = chunk_end.min(range_end);
            if overlap_start >= overlap_end {
                continue;
            }
            let local_start = (overlap_start - chunk_start) as usize;
            let local_end = (overlap_end - chunk_start) as usize;
            for (channel, plane) in planes.iter().enumerate() {
                collected[range_index][channel].extend_from_slice(&plane[local_start..local_end]);
            }
        }
        chunk_start = chunk_end;
        Ok(())
    })?;
    if chunk_start != envelope_end {
        return Err(AudioTestError::new(
            ErrorCode::FrameGap,
            "lossy quick decode ended before the envelope end",
        ));
    }
    reader.file().verify_handle_unchanged()?;
    reader.file().verify_path_unchanged()?;
    drop(reader);

    let mut analyzed_frames = 0u64;
    let mut total_windows = 0u64;
    for (range_index, &(start, end)) in range_frames.iter().enumerate() {
        let frames = end - start;
        analyzed_frames = analyzed_frames.saturating_add(frames);
        total_windows =
            total_windows.saturating_add(active_window_count(frames, params.nfft, params.hop));
        if collected[range_index]
            .iter()
            .any(|plane| plane.len() as u64 != frames)
        {
            return Err(AudioTestError::new(
                ErrorCode::FrameGap,
                "lossy quick collected frame count mismatch",
            ));
        }
    }

    let mut max_rms = vec![f64::NEG_INFINITY; channel_count];
    for range in &collected {
        if cancel.is_cancelled() {
            return Err(AudioTestError::new(
                ErrorCode::Cancelled,
                "analysis cancelled",
            ));
        }
        let segment_max = spectrum::scan_max_rms_segment(range, params, cancel)?;
        if segment_max.len() != channel_count {
            return Err(AudioTestError::new(
                ErrorCode::SpecMismatch,
                "quick scan returned an unexpected channel count",
            ));
        }
        for (maximum, value) in max_rms.iter_mut().zip(segment_max) {
            if value > *maximum {
                *maximum = value;
            }
        }
    }
    if max_rms.iter().any(|value| !value.is_finite()) {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            "quick scan produced no audio windows",
        ));
    }

    let bin_count = params.bin_count();
    let mut psd_sums = vec![vec![0.0_f64; bin_count]; channel_count];
    let mut active_windows = vec![0u64; channel_count];
    let mut fft_workspace = spectrum::FftWorkspace::new(params.nfft);
    for range in &collected {
        if cancel.is_cancelled() {
            return Err(AudioTestError::new(
                ErrorCode::Cancelled,
                "analysis cancelled",
            ));
        }
        let active = spectrum::accumulate_active_psd_segment(
            range,
            params,
            &max_rms,
            &mut fft_workspace,
            cancel,
        )?;
        if active.len() != channel_count {
            return Err(AudioTestError::new(
                ErrorCode::SpecMismatch,
                "quick spectrum returned an unexpected channel count",
            ));
        }
        for (channel_index, segment) in active.iter().enumerate() {
            if segment.active_windows > 0 {
                let weight = segment.active_windows as f64;
                for (sum, value) in psd_sums[channel_index].iter_mut().zip(segment.psd.iter()) {
                    *sum += *value * weight;
                }
            }
            active_windows[channel_index] =
                active_windows[channel_index].saturating_add(segment.active_windows);
        }
    }
    Ok(QuickAccumulation {
        max_rms,
        psd_sums,
        active_windows,
        analyzed_frames,
        total_windows,
    })
}

fn finalize_quick_report(
    path: &Path,
    snapshot: &FileSnapshot,
    probe: &AudioProbe,
    params: &SpectrumParams,
    ranges: Vec<SampledRange>,
    accumulation: QuickAccumulation,
) -> Result<EvidenceReport> {
    let channel_count = usize::from(probe.channels);
    let bin_count = params.bin_count();
    let QuickAccumulation {
        max_rms,
        psd_sums,
        active_windows,
        analyzed_frames,
        total_windows,
    } = accumulation;
    let active_spectra: Vec<ActiveSpectrum> = (0..channel_count)
        .map(|channel| {
            let windows = active_windows[channel];
            let psd = if windows > 0 {
                psd_sums[channel]
                    .iter()
                    .map(|&sum| sum / windows as f64)
                    .collect()
            } else {
                vec![POWER_FLOOR; bin_count]
            };
            let active_seconds = windows as f64 * params.hop as f64 / f64::from(params.sample_rate);
            ActiveSpectrum {
                sample_rate: params.sample_rate,
                nfft: params.nfft,
                hop: params.hop,
                df: params.df,
                psd,
                max_rms_db: max_rms[channel],
                active_windows: windows,
                active_seconds,
            }
        })
        .collect();
    let channels: Vec<ChannelEvidence> = active_spectra
        .iter()
        .enumerate()
        .map(|(index, spectrum)| channel_evidence(index, params, spectrum))
        .collect();
    let effective_seconds = if channels.is_empty() {
        0.0
    } else {
        channels
            .iter()
            .map(|channel| channel.active_seconds)
            .sum::<f64>()
            / channels.len() as f64
    };
    let active_fraction = if total_windows == 0 || active_windows.is_empty() {
        0.0
    } else {
        active_windows
            .iter()
            .map(|&windows| (windows as f64 / total_windows as f64).clamp(0.0, 1.0))
            .sum::<f64>()
            / active_windows.len() as f64
    };
    let source_ms = (u128::from(probe.source_frames) * 1000 / u128::from(probe.sample_rate)) as u64;
    let sampled_ms = ranges
        .iter()
        .map(|range| range.end_ms.saturating_sub(range.start_ms))
        .sum::<u64>();
    let coverage = SampledCoverage {
        source_ms,
        sampled_ms,
        analyzed_frames,
        coverage_fraction: analyzed_frames as f64 / (probe.source_frames.max(1) as f64),
        sampled_segments: ranges.len(),
        effective_seconds,
        silence_fraction: (1.0 - active_fraction).clamp(0.0, 1.0),
        ranges,
    };
    let final_open = OpenFile::open_read_only(path)?;
    if final_open.snapshot() != snapshot {
        return Err(AudioTestError::new(
            ErrorCode::FileChanged,
            format!("file changed during quick analysis: {}", path.display()),
        ));
    }
    final_open.verify_path_unchanged()?;
    let insufficient = channels.iter().all(|channel| channel.insufficient);
    Ok(EvidenceReport {
        analyzer: ANALYZER_NAME.to_string(),
        container: probe.container,
        sample_format: probe.sample_format,
        lossy: probe.lossy,
        sample_rate: probe.sample_rate,
        bits_per_sample: probe.bits_per_sample,
        source_frames: probe.source_frames,
        downmixed_from_channels: probe.downmixed_from_channels,
        channels,
        insufficient,
        coverage: Some(coverage),
        dsd: None,
    })
}

fn analyze_file_with_snapshot_quick(
    path: &Path,
    span_ms: Option<(u64, u64)>,
    expected_snapshot: Option<&FileSnapshot>,
    cancel: &CancelFlag,
    limits: StreamLimits,
) -> Result<EvidenceReport> {
    analyze_file_with_snapshot_quick_mode(path, span_ms, expected_snapshot, cancel, limits, true)
}

#[cfg(test)]
pub(super) fn analyze_file_quick_streaming_reference(
    path: &Path,
    span_ms: Option<(u64, u64)>,
    cancel: &CancelFlag,
    limits: StreamLimits,
) -> Result<EvidenceReport> {
    analyze_file_with_snapshot_quick_mode(path, span_ms, None, cancel, limits, false)
}

fn analyze_file_with_snapshot_quick_mode(
    path: &Path,
    span_ms: Option<(u64, u64)>,
    expected_snapshot: Option<&FileSnapshot>,
    cancel: &CancelFlag,
    limits: StreamLimits,
    single_pass_lossy: bool,
) -> Result<EvidenceReport> {
    if cancel.is_cancelled() {
        return Err(AudioTestError::new(
            ErrorCode::Cancelled,
            "analysis cancelled",
        ));
    }
    let probe_open = OpenFile::open_read_only(path)?;
    let snapshot = probe_open.snapshot().clone();
    if let Some(expected) = expected_snapshot
        && expected != &snapshot
    {
        return Err(AudioTestError::new(
            ErrorCode::FileChanged,
            format!("file changed before analysis: {}", path.display()),
        ));
    }
    let probe_reader = StrictReader::open_file(probe_open, span_ms, DEFAULT_CHUNK_FRAMES)?;
    let probe = probe_reader.probe().clone();
    probe_reader.file().verify_handle_unchanged()?;
    probe_reader.file().verify_path_unchanged()?;
    drop(probe_reader);

    if probe.sample_format == SampleFormat::Dsd {
        return analyze_dsd_quick(path, span_ms, &snapshot, &probe, cancel, limits);
    }
    let params = SpectrumParams::for_rate(probe.sample_rate)?;
    let ranges = quick_sampled_ranges(probe.source_frames, probe.sample_rate);
    let sampling_ranges = if ranges.is_empty() {
        vec![SampledRange {
            start_ms: 0,
            end_ms: 0,
        }]
    } else {
        ranges.clone()
    };
    let abs_spans: Vec<Option<(u64, u64)>> = sampling_ranges
        .iter()
        .map(|range| quick_span_for_range(span_ms, *range))
        .collect();
    let accumulation = if single_pass_lossy
        && probe.lossy
        && !abs_spans.is_empty()
        && abs_spans.iter().all(Option::is_some)
    {
        let abs_spans: Vec<(u64, u64)> = abs_spans
            .into_iter()
            .map(|span| span.expect("checked above"))
            .collect();
        accumulate_quick_lossy_single_pass(
            path,
            &snapshot,
            &probe,
            &params,
            &sampling_ranges,
            &abs_spans,
            cancel,
            limits,
        )?
    } else {
        accumulate_quick_streaming(
            path,
            &snapshot,
            &probe,
            &params,
            &sampling_ranges,
            span_ms,
            cancel,
            limits,
        )?
    };
    finalize_quick_report(path, &snapshot, &probe, &params, ranges, accumulation)
}

/// Quick/sampled read-only analysis: at most 12 × 4 s ranges (merged when
/// short), always using span seeks and reporting partial coverage. It is for
/// observation only; a quick report never implies full-file verification.
pub fn analyze_file_quick(
    path: &Path,
    span_ms: Option<(u64, u64)>,
    cancel: &CancelFlag,
    limits: StreamLimits,
) -> Result<EvidenceReport> {
    analyze_file_with_snapshot_quick(path, span_ms, None, cancel, limits)
}

/// Quick/sampled variant of [`analyze_source`].
pub fn analyze_source_quick(
    source: &ResolvedSource,
    cancel: &CancelFlag,
    limits: StreamLimits,
) -> Result<EvidenceReport> {
    source.file.verify_handle_unchanged()?;
    source.file.verify_path_unchanged()?;
    let expected = source.file.snapshot().clone();
    let report = analyze_file_with_snapshot_quick(
        &source.media_path,
        source.span_ms,
        Some(&expected),
        cancel,
        limits,
    )?;
    source.file.verify_handle_unchanged()?;
    source.file.verify_path_unchanged()?;
    Ok(report)
}
