//! Streaming active-window power spectrum for the audio-test A1 core.
//!
//! The Python v2 prototype computes one full-track average spectrum per
//! channel from windows whose RMS is above a threshold derived from the whole
//! track. To keep memory bounded, the Rust core streams the strict reader
//! twice: the first pass records only the maximum window RMS per channel, the
//! second accumulates the Hann-windowed power spectrum of active windows.
//! Both passes verify the expected frame count and check cancellation between
//! chunks.

use std::sync::Arc;

use realfft::num_complex::Complex64;
use realfft::{RealFftPlanner, RealToComplex};

use super::error::{AudioTestError, ErrorCode, Result};
use super::job::{CancelFlag, StreamLimits, stream_chunks};
use super::strict::{SampleFormat, StrictReader};

pub const MIN_NFFT: usize = 8_192;
pub const MAX_NFFT: usize = 32_768;
pub const ACTIVE_RELATIVE_DB: f64 = 40.0;
pub const ACTIVE_FLOOR_DBFS: f64 = -70.0;
const POWER_FLOOR: f64 = 1e-30;

/// Window parameters shared by both streaming passes and the evidence
/// extractor. Mirrors `analyze_v2.active_spectrum`.
#[derive(Debug, Clone, PartialEq)]
pub struct SpectrumParams {
    pub sample_rate: u32,
    pub nfft: usize,
    pub hop: usize,
    pub df: f64,
    freqs: Vec<f64>,
    hann: Vec<f64>,
    window_power: f64,
    norm: f64,
}

impl SpectrumParams {
    pub fn for_rate(sample_rate: u32) -> Result<Self> {
        if sample_rate == 0 {
            return Err(AudioTestError::new(
                ErrorCode::UnsupportedSampleRate,
                "sample rate must be non-zero",
            ));
        }
        let raw = f64::from(sample_rate) * 0.17;
        let exponent = raw.log2().round().max(0.0) as u32;
        let nfft = (1usize << exponent.min(30)).clamp(MIN_NFFT, MAX_NFFT);
        let hop = nfft / 2;
        let df = f64::from(sample_rate) / nfft as f64;
        let freqs = (0..=nfft / 2).map(|bin| bin as f64 * df).collect();
        let hann: Vec<f64> = (0..nfft)
            .map(|index| {
                let angle =
                    2.0 * std::f64::consts::PI * index as f64 / (nfft.saturating_sub(1)) as f64;
                0.5 - 0.5 * angle.cos()
            })
            .collect();
        let window_power = hann.iter().map(|value| value * value).sum::<f64>();
        let norm = f64::from(sample_rate) * window_power;
        if !norm.is_finite() || norm <= 0.0 {
            return Err(AudioTestError::new(
                ErrorCode::SpecMismatch,
                "invalid spectral window normalization",
            ));
        }
        Ok(Self {
            sample_rate,
            nfft,
            hop,
            df,
            freqs,
            hann,
            window_power,
            norm,
        })
    }

    pub fn freqs(&self) -> &[f64] {
        &self.freqs
    }

    pub fn bin_count(&self) -> usize {
        self.freqs.len()
    }

    pub fn window_power(&self) -> f64 {
        self.window_power
    }
}

/// Per-channel average spectrum result plus activity metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveSpectrum {
    pub sample_rate: u32,
    pub nfft: usize,
    pub hop: usize,
    pub df: f64,
    pub psd: Vec<f64>,
    pub max_rms_db: f64,
    pub active_windows: u64,
    pub active_seconds: f64,
}

struct WindowBuffer {
    nfft: usize,
    hop: usize,
    samples: Vec<f64>,
    fed_frames: u64,
    emitted_windows: u64,
}

impl WindowBuffer {
    fn new(nfft: usize, hop: usize) -> Self {
        Self {
            nfft,
            hop,
            samples: Vec::with_capacity(nfft),
            fed_frames: 0,
            emitted_windows: 0,
        }
    }

    fn push<F>(&mut self, input: &[f64], on_window: &mut F) -> Result<()>
    where
        F: FnMut(&[f64]) -> Result<()>,
    {
        let mut offset = 0usize;
        while offset < input.len() {
            let space = self.nfft - self.samples.len();
            let take = space.min(input.len() - offset);
            self.samples
                .extend_from_slice(&input[offset..offset + take]);
            offset += take;
            self.fed_frames = self.fed_frames.saturating_add(take as u64);
            if self.samples.len() == self.nfft {
                self.emit_window(on_window)?;
            }
        }
        Ok(())
    }

    fn emit_window<F>(&mut self, on_window: &mut F) -> Result<()>
    where
        F: FnMut(&[f64]) -> Result<()>,
    {
        on_window(&self.samples)?;
        self.emitted_windows = self.emitted_windows.saturating_add(1);
        let keep = self.nfft - self.hop;
        if keep > 0 {
            self.samples.copy_within(self.hop.., 0);
            self.samples.truncate(keep);
        } else {
            self.samples.clear();
        }
        Ok(())
    }

    fn finish<F>(&mut self, on_window: &mut F) -> Result<()>
    where
        F: FnMut(&[f64]) -> Result<()>,
    {
        // Python pads only when the whole stream is shorter than one FFT.
        if self.emitted_windows == 0 && self.fed_frames < self.nfft as u64 {
            self.samples.resize(self.nfft, 0.0);
            on_window(&self.samples)?;
            self.emitted_windows = self.emitted_windows.saturating_add(1);
        }
        Ok(())
    }
}

fn validate_sample_format(sample_format: SampleFormat, bits_per_sample: u16) -> Result<()> {
    let valid = match sample_format {
        SampleFormat::Integer => (1..=32).contains(&bits_per_sample),
        SampleFormat::Float => matches!(bits_per_sample, 32 | 64),
        SampleFormat::Dsd => false,
    };
    if !valid {
        return Err(AudioTestError::new(
            ErrorCode::UnsupportedSampleFormat,
            format!("unsupported {sample_format:?} sample bit depth {bits_per_sample}"),
        ));
    }
    Ok(())
}

fn window_mean_square(samples: &[f64]) -> f64 {
    samples.iter().map(|value| value * value).sum::<f64>() / samples.len().max(1) as f64
}

fn rms_db(samples: &[f64]) -> f64 {
    10.0 * window_mean_square(samples).max(POWER_FLOOR).log10()
}

fn cancelled_error() -> AudioTestError {
    AudioTestError::new(ErrorCode::Cancelled, "analysis cancelled")
}

fn check_channel_count(expected: usize, chunk: &super::strict::AudioChunk) -> Result<()> {
    if chunk.channel_count() != expected {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            format!(
                "audio chunk has {} channels, expected {expected}",
                chunk.channel_count()
            ),
        ));
    }
    Ok(())
}

/// First pass: find the maximum window RMS (dBFS) per channel.
pub(crate) fn scan_max_rms(
    reader: &mut StrictReader,
    params: &SpectrumParams,
    cancel: &CancelFlag,
    limits: StreamLimits,
) -> Result<Vec<f64>> {
    let channel_count = usize::from(reader.probe().channels);
    let bits_per_sample = reader.probe().bits_per_sample;
    validate_sample_format(reader.probe().sample_format, bits_per_sample)?;
    let mut buffers: Vec<WindowBuffer> = (0..channel_count)
        .map(|_| WindowBuffer::new(params.nfft, params.hop))
        .collect();
    let mut max_rms = vec![f64::NEG_INFINITY; channel_count];
    stream_chunks(reader, cancel, limits, |chunk| {
        check_channel_count(channel_count, chunk)?;
        if let Some(float_planes) = chunk.float_channels() {
            for (channel_index, samples) in float_planes.iter().enumerate() {
                let max = &mut max_rms[channel_index];
                let buffer = &mut buffers[channel_index];
                buffer.push(samples, &mut |window| {
                    let level = rms_db(window);
                    if level > *max {
                        *max = level;
                    }
                    Ok(())
                })?;
            }
            return Ok(());
        }
        let normalized = chunk.to_normalized_f64(bits_per_sample)?;
        for (channel_index, samples) in normalized.iter().enumerate() {
            let max = &mut max_rms[channel_index];
            let buffer = &mut buffers[channel_index];
            buffer.push(samples, &mut |window| {
                let level = rms_db(window);
                if level > *max {
                    *max = level;
                }
                Ok(())
            })?;
        }
        Ok(())
    })?;
    if cancel.is_cancelled() {
        return Err(cancelled_error());
    }
    for (channel_index, buffer) in buffers.iter_mut().enumerate() {
        let max = &mut max_rms[channel_index];
        buffer.finish(&mut |window| {
            let level = rms_db(window);
            if level > *max {
                *max = level;
            }
            Ok(())
        })?;
    }
    if max_rms.iter().any(|value| !value.is_finite()) {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            "no audio windows were produced",
        ));
    }
    Ok(max_rms)
}

/// In-memory variant of [`scan_max_rms`] for one already-collected sampled
/// segment (used by lossy quick mode to avoid re-decoding the stream for each
/// range). It applies the same per-segment window buffer and finish rule.
pub(crate) fn scan_max_rms_segment(
    samples: &[Vec<f64>],
    params: &SpectrumParams,
    cancel: &CancelFlag,
) -> Result<Vec<f64>> {
    let mut max_rms = Vec::with_capacity(samples.len());
    for channel in samples {
        if cancel.is_cancelled() {
            return Err(cancelled_error());
        }
        let mut buffer = WindowBuffer::new(params.nfft, params.hop);
        let mut maximum = f64::NEG_INFINITY;
        buffer.push(channel, &mut |window| {
            let level = rms_db(window);
            if level > maximum {
                maximum = level;
            }
            Ok(())
        })?;
        buffer.finish(&mut |window| {
            let level = rms_db(window);
            if level > maximum {
                maximum = level;
            }
            Ok(())
        })?;
        max_rms.push(maximum);
    }
    if max_rms.is_empty() || max_rms.iter().any(|value| !value.is_finite()) {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            "no audio windows were produced",
        ));
    }
    Ok(max_rms)
}

struct ChannelAccumulator {
    buffer: WindowBuffer,
    power_sum: Vec<f64>,
    threshold_db: f64,
    active_windows: u64,
}

pub(crate) struct FftWorkspace {
    r2c: Arc<dyn RealToComplex<f64>>,
    input: Vec<f64>,
    spectrum: Vec<Complex64>,
    scratch: Vec<Complex64>,
}

impl FftWorkspace {
    pub(crate) fn new(nfft: usize) -> Self {
        let mut planner = RealFftPlanner::<f64>::new();
        let r2c = planner.plan_fft_forward(nfft);
        let input = r2c.make_input_vec();
        let spectrum = r2c.make_output_vec();
        let scratch = r2c.make_scratch_vec();
        Self {
            r2c,
            input,
            spectrum,
            scratch,
        }
    }

    fn accumulate(
        &mut self,
        window: &[f64],
        params: &SpectrumParams,
        power_sum: &mut [f64],
    ) -> Result<()> {
        for (index, (sample, hann)) in window.iter().zip(params.hann.iter()).enumerate() {
            self.input[index] = sample * hann;
        }
        self.r2c
            .process_with_scratch(&mut self.input, &mut self.spectrum, &mut self.scratch)
            .map_err(|error| {
                AudioTestError::new(
                    ErrorCode::DecodeFailed,
                    format!("spectrum FFT failed: {error:?}"),
                )
            })?;
        let inverse_norm = 1.0 / params.norm;
        let bin_count = self.spectrum.len();
        for (index, bin) in self.spectrum.iter().enumerate() {
            let mut power = (bin.re * bin.re + bin.im * bin.im) * inverse_norm;
            if index > 0 && index + 1 < bin_count {
                power *= 2.0;
            }
            power_sum[index] += power;
        }
        Ok(())
    }
}

fn process_active_window(
    window: &[f64],
    threshold_db: f64,
    params: &SpectrumParams,
    workspace: &mut FftWorkspace,
    power_sum: &mut [f64],
    active_windows: &mut u64,
    cancel: &CancelFlag,
) -> Result<()> {
    if cancel.is_cancelled() {
        return Err(cancelled_error());
    }
    if rms_db(window) <= threshold_db {
        return Ok(());
    }
    workspace.accumulate(window, params, power_sum)?;
    *active_windows = active_windows.saturating_add(1);
    Ok(())
}

fn finish_active_spectrum(
    power_sum: &[f64],
    active_windows: u64,
    max_rms_db: f64,
    params: &SpectrumParams,
) -> ActiveSpectrum {
    let bin_count = params.bin_count();
    let psd = if active_windows > 0 {
        power_sum
            .iter()
            .map(|&sum| sum / active_windows as f64)
            .collect()
    } else {
        vec![POWER_FLOOR; bin_count]
    };
    let active_seconds = active_windows as f64 * params.hop as f64 / f64::from(params.sample_rate);
    ActiveSpectrum {
        sample_rate: params.sample_rate,
        nfft: params.nfft,
        hop: params.hop,
        df: params.df,
        psd,
        max_rms_db,
        active_windows,
        active_seconds,
    }
}

/// Second pass: accumulate the average PSD over windows above the global
/// activity threshold. Allocates a fresh FFT workspace for the call.
pub(crate) fn accumulate_active_psd(
    reader: &mut StrictReader,
    params: &SpectrumParams,
    max_rms_db: &[f64],
    cancel: &CancelFlag,
    limits: StreamLimits,
) -> Result<Vec<ActiveSpectrum>> {
    let mut workspace = FftWorkspace::new(params.nfft);
    accumulate_active_psd_with_workspace(reader, params, max_rms_db, &mut workspace, cancel, limits)
}

/// Same as [`accumulate_active_psd`] with a caller-owned FFT workspace so
/// quick mode can reuse one FFT plan and scratch buffers across all sampled
/// segments of the same stream.
pub(crate) fn accumulate_active_psd_with_workspace(
    reader: &mut StrictReader,
    params: &SpectrumParams,
    max_rms_db: &[f64],
    workspace: &mut FftWorkspace,
    cancel: &CancelFlag,
    limits: StreamLimits,
) -> Result<Vec<ActiveSpectrum>> {
    let channel_count = usize::from(reader.probe().channels);
    if max_rms_db.len() != channel_count {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            format!(
                "max RMS channel count {} does not match stream channels {channel_count}",
                max_rms_db.len()
            ),
        ));
    }
    let bits_per_sample = reader.probe().bits_per_sample;
    validate_sample_format(reader.probe().sample_format, bits_per_sample)?;
    let thresholds: Vec<f64> = max_rms_db
        .iter()
        .map(|max| ACTIVE_FLOOR_DBFS.max(max - ACTIVE_RELATIVE_DB))
        .collect();
    let mut channels: Vec<ChannelAccumulator> = thresholds
        .iter()
        .map(|&threshold_db| ChannelAccumulator {
            buffer: WindowBuffer::new(params.nfft, params.hop),
            power_sum: vec![0.0; params.bin_count()],
            threshold_db,
            active_windows: 0,
        })
        .collect();
    stream_chunks(reader, cancel, limits, |chunk| {
        check_channel_count(channel_count, chunk)?;
        if let Some(float_planes) = chunk.float_channels() {
            for (channel_index, samples) in float_planes.iter().enumerate() {
                let channel = &mut channels[channel_index];
                let ChannelAccumulator {
                    buffer,
                    power_sum,
                    threshold_db,
                    active_windows,
                } = channel;
                buffer.push(samples, &mut |window| {
                    process_active_window(
                        window,
                        *threshold_db,
                        params,
                        workspace,
                        power_sum,
                        active_windows,
                        cancel,
                    )
                })?;
            }
            return Ok(());
        }
        let normalized = chunk.to_normalized_f64(bits_per_sample)?;
        for (channel_index, samples) in normalized.iter().enumerate() {
            let channel = &mut channels[channel_index];
            let ChannelAccumulator {
                buffer,
                power_sum,
                threshold_db,
                active_windows,
            } = channel;
            buffer.push(samples, &mut |window| {
                process_active_window(
                    window,
                    *threshold_db,
                    params,
                    workspace,
                    power_sum,
                    active_windows,
                    cancel,
                )
            })?;
        }
        Ok(())
    })?;
    if cancel.is_cancelled() {
        return Err(cancelled_error());
    }
    for channel in &mut channels {
        let ChannelAccumulator {
            buffer,
            power_sum,
            threshold_db,
            active_windows,
        } = channel;
        buffer.finish(&mut |window| {
            process_active_window(
                window,
                *threshold_db,
                params,
                workspace,
                power_sum,
                active_windows,
                cancel,
            )
        })?;
    }
    Ok(channels
        .into_iter()
        .enumerate()
        .map(|(channel_index, channel)| {
            finish_active_spectrum(
                &channel.power_sum,
                channel.active_windows,
                max_rms_db[channel_index],
                params,
            )
        })
        .collect())
}

/// In-memory variant of [`accumulate_active_psd_with_workspace`] for one
/// already-collected sampled segment. It reuses the caller's FFT workspace
/// and mirrors the exact segment/window boundaries of the streaming path.
pub(crate) fn accumulate_active_psd_segment(
    samples: &[Vec<f64>],
    params: &SpectrumParams,
    max_rms_db: &[f64],
    workspace: &mut FftWorkspace,
    cancel: &CancelFlag,
) -> Result<Vec<ActiveSpectrum>> {
    let channel_count = samples.len();
    if max_rms_db.len() != channel_count {
        return Err(AudioTestError::new(
            ErrorCode::SpecMismatch,
            format!(
                "max RMS channel count {} does not match samples channels {channel_count}",
                max_rms_db.len()
            ),
        ));
    }
    let thresholds: Vec<f64> = max_rms_db
        .iter()
        .map(|max| ACTIVE_FLOOR_DBFS.max(max - ACTIVE_RELATIVE_DB))
        .collect();
    let mut spectra = Vec::with_capacity(channel_count);
    for (channel_index, samples) in samples.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(cancelled_error());
        }
        let threshold_db = thresholds[channel_index];
        let mut buffer = WindowBuffer::new(params.nfft, params.hop);
        let mut power_sum = vec![0.0; params.bin_count()];
        let mut active_windows = 0u64;
        buffer.push(samples, &mut |window| {
            process_active_window(
                window,
                threshold_db,
                params,
                workspace,
                &mut power_sum,
                &mut active_windows,
                cancel,
            )
        })?;
        buffer.finish(&mut |window| {
            process_active_window(
                window,
                threshold_db,
                params,
                workspace,
                &mut power_sum,
                &mut active_windows,
                cancel,
            )
        })?;
        spectra.push(finish_active_spectrum(
            &power_sum,
            active_windows,
            max_rms_db[channel_index],
            params,
        ));
    }
    Ok(spectra)
}
