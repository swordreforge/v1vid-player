//! Local, sample-rate-normalized acoustic fingerprint for same-recording checks.
//!
//! Input is decoded to a fixed 8 kHz mono stream first, so 44.1/48/96/192 kHz
//! and DSD-converted sources share one frequency and time grid. Frames use a
//! Hann-windowed 1024-sample FFT (128 ms, 64 ms hop) and 16 log-spaced bands
//! between 80 and 3600 Hz. Each frame stores 32 sign bits:
//! - 16 spectral-shape bits (band log energy relative to the frame mean),
//! - 16 temporal bits (band energy rising versus the previous frame).
//!
//! Gain cancels out in both comparisons; matching searches a bounded time
//! shift for resampler/encoder delay and requires substantial active overlap,
//! so an unrelated recording or a short clip cannot pass as a duplicate.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use realfft::num_complex::Complex32;
use realfft::{RealFftPlanner, RealToComplex};

use crate::decode::Reader;
use crate::error::{Error, Result};
use crate::resample::StreamResampler;

pub(crate) const FINGERPRINT_RATE: u32 = 8_000;
/// Fingerprint and spectral analysis decode to the existing 48 kHz pipeline
/// rate first: the 48 kHz stream drives the high-frequency cutoff estimate,
/// then an internal resampler produces the rate-normalized 8 kHz fingerprint.
const SPECTRAL_RATE: u32 = 48_000;
const SPECTRAL_WINDOW: usize = 2048;
const SPECTRAL_HOP: usize = 16_384;
const WINDOW_SIZE: usize = 1024;
const HOP_SIZE: usize = 512;
const BAND_COUNT: usize = 16;
const F_MIN_HZ: f32 = 80.0;
const F_MAX_HZ: f32 = 3_600.0;

/// Frames are 64 ms apart. Search shifts up to +/- 40 frames (~2.56 s).
const MAX_SHIFT_FRAMES: i32 = 40;
/// Require at least 8 s of aligned frames and at least 60% of the shorter track.
const MIN_OVERLAP_FRAMES: usize = 125;
const MIN_OVERLAP_RATIO: f32 = 0.6;
/// A frame is active when its spectral power is within 35 dB of the track peak.
const ACTIVE_DYNAMIC_RANGE_LOG10: f32 = 3.5;
/// Fully silent / all-zero decoded streams have log10(power) near -12.
const MIN_LOG_POWER: f32 = -8.0;
const MIN_ACTIVE_BOTH_FRAMES: usize = 16;

/// Thresholds are deliberately high and will be calibrated against real
/// samples; a failed check degrades to review-only rather than a suggestion.
pub(crate) const VARIANT_FINGERPRINT_MIN: f32 = 0.78;
pub(crate) const CROSS_ALBUM_FINGERPRINT_MIN: f32 = 0.84;

/// A single active frame matches when at least 75% of its 32 descriptor bits
/// agree (resampling/codec differences scatter a few bits; a different mix or
/// arrangement fails over whole phrases).
pub(crate) const FRAME_MATCH_MIN: f32 = 0.75;
/// A same-recording suggestion also requires whole-track coverage and no long
/// locally different section. Partial matches / localized edits stay review-only.
pub(crate) const RECORDING_COVERAGE_MIN: f32 = 0.90;
pub(crate) const MAX_MISMATCH_RUN_FRAMES: usize = 12;

#[derive(Debug, Clone, Copy)]
pub(crate) struct FingerprintFrame {
    pub bits: u32,
    pub log_power: f32,
}

#[derive(Debug, Clone)]
pub(crate) struct AudioFingerprint {
    pub frames: Vec<FingerprintFrame>,
    /// Activity mask computed once from each frame's log power. Reusing it
    /// keeps pair comparisons allocation-free and avoids rescanning the track
    /// for every candidate pair.
    pub active: Vec<bool>,
    pub active_count: usize,
    pub rate: u32,
    /// Measured highest spectral-energy edge in kHz (advisory, not identity).
    pub spectral_ceiling_khz: Option<f32>,
}

impl AudioFingerprint {
    pub(crate) fn new(frames: Vec<FingerprintFrame>, rate: u32) -> Self {
        let max_power = frames
            .iter()
            .map(|frame| frame.log_power)
            .fold(f32::NEG_INFINITY, f32::max);
        let (active, active_count) = if !max_power.is_finite() || max_power <= MIN_LOG_POWER {
            (vec![false; frames.len()], 0)
        } else {
            let threshold = max_power - ACTIVE_DYNAMIC_RANGE_LOG10;
            let active: Vec<bool> = frames
                .iter()
                .map(|frame| frame.log_power > threshold)
                .collect();
            let count = active.iter().filter(|value| **value).count();
            (active, count)
        };
        Self {
            frames,
            active,
            active_count,
            rate,
            spectral_ceiling_khz: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct FingerprintMatch {
    pub similarity: f32,
    pub shift_frames: i32,
    pub overlap_frames: usize,
    pub active_frames: usize,
    pub matched_frames: usize,
    pub content_frames: usize,
    pub matched_fraction: f32,
    pub longest_mismatch_run: usize,
}

impl FingerprintMatch {
    pub(crate) fn matched(&self, threshold: f32) -> bool {
        self.similarity >= threshold
            && self.matched_fraction >= RECORDING_COVERAGE_MIN
            && self.longest_mismatch_run <= MAX_MISMATCH_RUN_FRAMES
    }

    pub(crate) fn longest_mismatch_seconds(&self) -> f32 {
        self.longest_mismatch_run as f32 * (HOP_SIZE as f32 / FINGERPRINT_RATE as f32)
    }
}

struct FingerprintLayout {
    band_bins: Vec<(usize, usize)>,
    window: Vec<f32>,
}

fn fingerprint_layout() -> &'static FingerprintLayout {
    static LAYOUT: OnceLock<FingerprintLayout> = OnceLock::new();
    LAYOUT.get_or_init(|| {
        let bin_hz = FINGERPRINT_RATE as f32 / WINDOW_SIZE as f32;
        let spectrum_len = WINDOW_SIZE / 2 + 1;
        let max_bin = spectrum_len.saturating_sub(1).max(1);
        let mut band_bins = Vec::with_capacity(BAND_COUNT);
        for band in 0..BAND_COUNT {
            let low = F_MIN_HZ * (F_MAX_HZ / F_MIN_HZ).powf(band as f32 / BAND_COUNT as f32);
            let high = F_MIN_HZ * (F_MAX_HZ / F_MIN_HZ).powf((band + 1) as f32 / BAND_COUNT as f32);
            let start = ((low / bin_hz).floor() as usize).clamp(1, max_bin);
            let end = ((high / bin_hz).ceil() as usize).clamp(start + 1, max_bin + 1);
            band_bins.push((start, end.max(start + 1)));
        }
        let window = (0..WINDOW_SIZE)
            .map(|index| {
                let angle = 2.0 * std::f32::consts::PI * index as f32 / (WINDOW_SIZE - 1) as f32;
                0.5 - 0.5 * angle.cos()
            })
            .collect();
        FingerprintLayout { band_bins, window }
    })
}

fn fft_plan() -> Arc<dyn RealToComplex<f32>> {
    static PLAN: OnceLock<Arc<dyn RealToComplex<f32>>> = OnceLock::new();
    PLAN.get_or_init(|| {
        let mut planner = RealFftPlanner::<f32>::new();
        planner.plan_fft_forward(WINDOW_SIZE)
    })
    .clone()
}

fn spectral_fft_plan() -> Arc<dyn RealToComplex<f32>> {
    static PLAN: OnceLock<Arc<dyn RealToComplex<f32>>> = OnceLock::new();
    PLAN.get_or_init(|| {
        let mut planner = RealFftPlanner::<f32>::new();
        planner.plan_fft_forward(SPECTRAL_WINDOW)
    })
    .clone()
}

fn spectral_window() -> &'static [f32] {
    static WINDOW: OnceLock<Vec<f32>> = OnceLock::new();
    WINDOW.get_or_init(|| hann_window(SPECTRAL_WINDOW))
}

fn hann_window(size: usize) -> Vec<f32> {
    (0..size)
        .map(|index| {
            let angle = 2.0 * std::f32::consts::PI * index as f32 / (size.saturating_sub(1)) as f32;
            0.5 - 0.5 * angle.cos()
        })
        .collect()
}

struct SpectralAnalyzer {
    r2c: Arc<dyn RealToComplex<f32>>,
    input: Vec<f32>,
    spectrum: Vec<Complex32>,
    pending: Vec<f32>,
    window: &'static [f32],
    power_sum: Vec<f64>,
    windows: usize,
}

impl SpectralAnalyzer {
    fn new() -> Result<Self> {
        let r2c = spectral_fft_plan();
        let input = r2c.make_input_vec();
        let spectrum = r2c.make_output_vec();
        let power_sum = vec![0.0f64; spectrum.len()];
        Ok(Self {
            r2c,
            input,
            spectrum,
            pending: Vec::with_capacity(SPECTRAL_HOP),
            window: spectral_window(),
            power_sum,
            windows: 0,
        })
    }

    fn push_mono(&mut self, sample: f32) -> Result<()> {
        self.pending.push(sample);
        if self.pending.len() >= SPECTRAL_HOP {
            self.process_window()?;
            self.pending.drain(..SPECTRAL_HOP);
        }
        Ok(())
    }

    fn process_window(&mut self) -> Result<()> {
        let Self {
            r2c,
            input,
            spectrum,
            pending,
            window,
            power_sum,
            windows,
        } = self;
        for (index, target) in input.iter_mut().enumerate() {
            *target = pending[index] * window[index];
        }
        r2c.process(input, spectrum)
            .map_err(|error| Error::Audio(format!("spectral FFT: {error:?}")))?;
        let total = spectrum[1..]
            .iter()
            .map(|bin| {
                f64::from(bin.re) * f64::from(bin.re) + f64::from(bin.im) * f64::from(bin.im)
            })
            .sum::<f64>();
        if total <= 1e-6 {
            return Ok(());
        }
        for (sum, bin) in power_sum.iter_mut().zip(spectrum.iter()) {
            *sum += f64::from(bin.re) * f64::from(bin.re) + f64::from(bin.im) * f64::from(bin.im);
        }
        *windows += 1;
        Ok(())
    }

    fn finish(self) -> Option<f32> {
        if self.windows < 4 {
            return None;
        }
        let power = &self.power_sum;
        if power.len() < 3 {
            return None;
        }
        let bin_hz = f64::from(SPECTRAL_RATE) / SPECTRAL_WINDOW as f64;
        let max_bin = ((22_000.0 / bin_hz).floor() as usize).min(power.len() - 2);
        let ref_lo = ((100.0 / bin_hz).ceil() as usize).clamp(1, max_bin);
        let ref_hi = ((4_000.0 / bin_hz).floor() as usize).clamp(ref_lo, max_bin);
        let reference = power[ref_lo..=ref_hi].iter().sum::<f64>() / (ref_hi - ref_lo + 1) as f64;
        if !reference.is_finite() || reference <= 0.0 {
            return None;
        }
        let threshold = reference * 1e-5;
        for bin in (1..=max_bin).rev() {
            let smoothed = (power[bin - 1] + power[bin] + power[bin + 1]) / 3.0;
            if smoothed >= threshold {
                return Some((bin as f64 * bin_hz / 1000.0) as f32);
            }
        }
        None
    }
}

struct FingerprintExtractor {
    r2c: Arc<dyn RealToComplex<f32>>,
    input: Vec<f32>,
    spectrum: Vec<Complex32>,
    pending: Vec<f32>,
    window: &'static [f32],
    band_bins: &'static [(usize, usize)],
    prev_bands: [f32; BAND_COUNT],
    frames: Vec<FingerprintFrame>,
}

impl FingerprintExtractor {
    fn new(expected_frames: Option<usize>) -> Result<Self> {
        let r2c = fft_plan();
        let input = r2c.make_input_vec();
        let spectrum = r2c.make_output_vec();
        let layout = fingerprint_layout();
        Ok(Self {
            r2c,
            input,
            spectrum,
            pending: Vec::with_capacity(WINDOW_SIZE * 2),
            window: &layout.window,
            band_bins: &layout.band_bins,
            prev_bands: [0.0; BAND_COUNT],
            frames: Vec::with_capacity(expected_frames.unwrap_or(0)),
        })
    }

    fn push_mono(&mut self, sample: f32) -> Result<()> {
        self.pending.push(sample);
        while self.pending.len() >= WINDOW_SIZE {
            self.process_window()?;
            self.pending.drain(..HOP_SIZE);
        }
        Ok(())
    }

    fn process_window(&mut self) -> Result<()> {
        let Self {
            r2c,
            input,
            spectrum,
            pending,
            window,
            band_bins,
            prev_bands,
            frames,
        } = self;
        for (index, target) in input.iter_mut().enumerate() {
            *target = pending[index] * window[index];
        }
        r2c.process(input, spectrum)
            .map_err(|error| Error::Audio(format!("fingerprint FFT: {error:?}")))?;

        let mut bands = [0.0f32; BAND_COUNT];
        let mut total_power = 0.0f64;
        for (band, &(start, end)) in band_bins.iter().enumerate() {
            let mut band_power = 0.0f64;
            for bin in &spectrum[start..end] {
                let power =
                    f64::from(bin.re) * f64::from(bin.re) + f64::from(bin.im) * f64::from(bin.im);
                band_power += power;
            }
            total_power += band_power;
            let average = band_power / (end - start).max(1) as f64;
            bands[band] = (average + 1e-12).log10() as f32;
        }
        let mean = bands.iter().sum::<f32>() / BAND_COUNT as f32;
        let mut bits = 0u32;
        for band in 0..BAND_COUNT {
            if bands[band] > mean {
                bits |= 1u32 << band;
            }
            if bands[band] > prev_bands[band] {
                bits |= 1u32 << (BAND_COUNT + band);
            }
        }
        *prev_bands = bands;
        frames.push(FingerprintFrame {
            bits,
            log_power: ((total_power + 1e-12).log10()) as f32,
        });
        Ok(())
    }

    fn finish(self) -> AudioFingerprint {
        AudioFingerprint::new(self.frames, FINGERPRINT_RATE)
    }
}

fn expected_frame_capacity(duration_ms: u64) -> Option<usize> {
    if duration_ms == 0 {
        return None;
    }
    let hop_ms = HOP_SIZE as u64 * 1000 / u64::from(FINGERPRINT_RATE);
    let frames = duration_ms.div_ceil(hop_ms.max(1));
    Some(frames.min(1_000_000) as usize)
}

/// Computes the local fingerprint of one audio file. `Ok(None)` is cancel.
#[cfg(test)]
pub(crate) fn fingerprint_audio(
    path: &Path,
    cancel: &(dyn Fn() -> bool + Sync),
) -> Result<Option<AudioFingerprint>> {
    fingerprint_audio_with_duration(path, 0, cancel)
}

fn feed_spectral_block(
    samples: &[f32],
    channels: usize,
    mono: &mut Vec<f32>,
    stereo: &mut Vec<f32>,
    spectral: &mut SpectralAnalyzer,
    downsampler: &mut StreamResampler,
    extractor: &mut FingerprintExtractor,
) -> Result<()> {
    let channels = channels.max(1);
    let frames = samples.len() / channels;
    mono.clear();
    mono.reserve(frames);
    stereo.clear();
    stereo.reserve(frames * 2);
    for frame in samples.chunks_exact(channels) {
        let mixed = frame.iter().sum::<f32>() / channels as f32;
        mono.push(mixed);
        stereo.push(mixed);
        stereo.push(mixed);
    }
    for &sample in mono.iter() {
        spectral.push_mono(sample)?;
    }
    let resampled = downsampler.push(stereo);
    for frame in resampled.as_chunks::<2>().0 {
        extractor.push_mono(frame[0])?;
    }
    Ok(())
}

/// Same as [`fingerprint_audio`], using the library duration as an allocation
/// hint for the frame vector. The hint never changes the output.
pub(crate) fn fingerprint_audio_with_duration(
    path: &Path,
    duration_ms: u64,
    cancel: &(dyn Fn() -> bool + Sync),
) -> Result<Option<AudioFingerprint>> {
    if cancel() {
        return Ok(None);
    }
    let mut reader = Reader::open(path)?;
    reader.set_target_rate(SPECTRAL_RATE);
    let mut extractor = FingerprintExtractor::new(expected_frame_capacity(duration_ms))?;
    let mut spectral = SpectralAnalyzer::new()?;
    let mut downsampler = StreamResampler::new_to(SPECTRAL_RATE, FINGERPRINT_RATE);
    let mut mono = Vec::new();
    let mut stereo = Vec::new();
    while let Some(decoded) = reader.next_audio()? {
        if cancel() {
            return Ok(None);
        }
        feed_spectral_block(
            &decoded.samples,
            decoded.channels,
            &mut mono,
            &mut stereo,
            &mut spectral,
            &mut downsampler,
            &mut extractor,
        )?;
    }
    if cancel() {
        return Ok(None);
    }
    let tail = reader.finish_audio();
    if !tail.is_empty() {
        feed_spectral_block(
            &tail,
            2,
            &mut mono,
            &mut stereo,
            &mut spectral,
            &mut downsampler,
            &mut extractor,
        )?;
    }
    let resampled_tail = downsampler.finish();
    for frame in resampled_tail.as_chunks::<2>().0 {
        extractor.push_mono(frame[0])?;
    }
    let spectral_ceiling_khz = spectral.finish();
    let mut fingerprint = extractor.finish();
    fingerprint.spectral_ceiling_khz = spectral_ceiling_khz;
    Ok(Some(fingerprint))
}

/// Compares two fingerprints, searching a bounded offset. Similarity is the
/// fraction of matching descriptor bits over aligned active frames.
pub(crate) fn compare_fingerprints(
    first: &AudioFingerprint,
    second: &AudioFingerprint,
) -> FingerprintMatch {
    let length_a = first.frames.len();
    let length_b = second.frames.len();
    if first.rate != second.rate || length_a < MIN_OVERLAP_FRAMES || length_b < MIN_OVERLAP_FRAMES {
        return FingerprintMatch::default();
    }
    if first.active_count == 0 || second.active_count == 0 {
        return FingerprintMatch::default();
    }
    let active_a = &first.active;
    let active_b = &second.active;

    let shorter = length_a.min(length_b);
    let mut best = FingerprintMatch::default();
    for shift in -MAX_SHIFT_FRAMES..=MAX_SHIFT_FRAMES {
        let shift_isize = shift as isize;
        let start_a = if shift_isize < 0 {
            (-shift_isize) as usize
        } else {
            0
        };
        let start_b = if shift_isize >= 0 {
            shift_isize as usize
        } else {
            0
        };
        if start_a >= length_a || start_b >= length_b {
            continue;
        }
        let overlap = (length_a - start_a).min(length_b - start_b);
        if overlap < MIN_OVERLAP_FRAMES || (overlap as f32) < shorter as f32 * MIN_OVERLAP_RATIO {
            continue;
        }

        let mut active_a_overlap = 0usize;
        let mut active_b_overlap = 0usize;
        let mut active_both = 0usize;
        let mut content_frames = 0usize;
        let mut matched_frames = 0usize;
        let mut mismatches = 0u64;
        let mut mismatch_run = 0usize;
        let mut longest_mismatch_run = 0usize;
        for offset in 0..overlap {
            let a_active = active_a[start_a + offset];
            let b_active = active_b[start_b + offset];
            if a_active {
                active_a_overlap += 1;
            }
            if b_active {
                active_b_overlap += 1;
            }
            let content = a_active || b_active;
            if content {
                content_frames += 1;
            }
            let frame_matched = if a_active && b_active {
                active_both += 1;
                let differing = (first.frames[start_a + offset].bits
                    ^ second.frames[start_b + offset].bits)
                    .count_ones();
                mismatches += u64::from(differing);
                let frame_similarity = 1.0 - differing as f32 / 32.0;
                frame_similarity >= FRAME_MATCH_MIN
            } else {
                false
            };
            if frame_matched {
                matched_frames += 1;
                mismatch_run = 0;
            } else if content {
                mismatch_run += 1;
                longest_mismatch_run = longest_mismatch_run.max(mismatch_run);
            } else {
                mismatch_run = 0;
            }
        }
        let min_active = active_a_overlap.min(active_b_overlap);
        if active_both < MIN_ACTIVE_BOTH_FRAMES
            || active_both * 3 < min_active
            || active_both * 10 < overlap
            || content_frames == 0
        {
            continue;
        }
        let similarity = (1.0 - mismatches as f64 / (active_both as f64 * 32.0)) as f32;
        let matched_fraction = matched_frames as f32 / content_frames as f32;
        if similarity > best.similarity {
            best = FingerprintMatch {
                similarity,
                shift_frames: shift,
                overlap_frames: overlap,
                active_frames: active_both,
                matched_frames,
                content_frames,
                matched_fraction,
                longest_mismatch_run,
            };
        }
    }
    best
}
