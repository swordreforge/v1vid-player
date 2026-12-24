//! MusicNN preprocessing: 3.0 s, 16 kHz mono -> 187 x 96 log-mel patch.

use std::f64::consts::PI;
use std::sync::OnceLock;

use crate::vocal::error::VocalError;

pub const SAMPLE_RATE: usize = 16_000;
pub const WINDOW_SAMPLES: usize = 48_000;
pub const N_FFT: usize = 512;
pub const HOP_LENGTH: usize = 256;
pub const N_MELS: usize = 96;
pub const PATCH_FRAMES: usize = 187;
pub const N_BINS: usize = N_FFT / 2 + 1;

static MEL_BASIS: OnceLock<Vec<f32>> = OnceLock::new();
static MEL_RANGES: OnceLock<Vec<(usize, usize)>> = OnceLock::new();
static WINDOW: OnceLock<Vec<f64>> = OnceLock::new();

fn hz_to_mel(hz: f64) -> f64 {
    const F_SP: f64 = 200.0 / 3.0;
    const MIN_LOG_HZ: f64 = 1000.0;
    if hz < MIN_LOG_HZ {
        hz / F_SP
    } else {
        let min_log_mel = MIN_LOG_HZ / F_SP;
        let logstep = (6.4_f64).ln() / 27.0;
        min_log_mel + (hz / MIN_LOG_HZ).ln() / logstep
    }
}

fn mel_to_hz(mel: f64) -> f64 {
    const F_SP: f64 = 200.0 / 3.0;
    const MIN_LOG_HZ: f64 = 1000.0;
    let min_log_mel = MIN_LOG_HZ / F_SP;
    if mel < min_log_mel {
        mel * F_SP
    } else {
        let logstep = (6.4_f64).ln() / 27.0;
        MIN_LOG_HZ * ((mel - min_log_mel) * logstep).exp()
    }
}

fn build_mel_basis() -> Vec<f32> {
    let fmin = 0.0;
    let fmax = 8000.0;
    let mel_min = hz_to_mel(fmin);
    let mel_max = hz_to_mel(fmax);
    let mut mel_f = Vec::with_capacity(N_MELS + 2);
    for index in 0..N_MELS + 2 {
        let fraction = index as f64 / (N_MELS + 1) as f64;
        mel_f.push(mel_to_hz(mel_min + (mel_max - mel_min) * fraction));
    }
    let mut fft_freqs = Vec::with_capacity(N_BINS);
    for index in 0..N_BINS {
        fft_freqs.push(index as f64 * (SAMPLE_RATE as f64 / 2.0) / (N_BINS - 1) as f64);
    }
    let mut basis = vec![0.0_f32; N_MELS * N_BINS];
    for mel in 0..N_MELS {
        let lower_hz = mel_f[mel];
        let center_hz = mel_f[mel + 1];
        let upper_hz = mel_f[mel + 2];
        let lower_width = center_hz - lower_hz;
        let upper_width = upper_hz - center_hz;
        let enorm = 2.0 / (upper_hz - lower_hz);
        for (bin, &freq) in fft_freqs.iter().enumerate() {
            let lower = (freq - lower_hz) / lower_width;
            let upper = (upper_hz - freq) / upper_width;
            let weight = lower.min(upper).max(0.0);
            basis[mel * N_BINS + bin] = (weight * enorm) as f32;
        }
    }
    basis
}

fn mel_basis() -> &'static [f32] {
    MEL_BASIS.get_or_init(build_mel_basis)
}

/// Non-zero bin range of each triangular mel filter. The filters are sparse:
/// 96 filters over 257 FFT bins touch only ~500 weights in total, so skipping
/// the zero weights avoids almost all of the projection work.
fn mel_ranges() -> &'static [(usize, usize)] {
    MEL_RANGES.get_or_init(|| {
        let basis = mel_basis();
        (0..N_MELS)
            .map(|mel| {
                let row = &basis[mel * N_BINS..(mel + 1) * N_BINS];
                let start = row.iter().position(|&weight| weight != 0.0).unwrap_or(0);
                let end = row
                    .iter()
                    .rposition(|&weight| weight != 0.0)
                    .map(|index| index + 1)
                    .unwrap_or(start);
                (start, end)
            })
            .collect()
    })
}

fn hann_window() -> &'static [f64] {
    WINDOW.get_or_init(|| {
        (0..N_FFT)
            .map(|index| {
                let value = 0.5 - 0.5 * (2.0 * PI * index as f64 / N_FFT as f64).cos();
                (value as f32) as f64
            })
            .collect()
    })
}

/// In-place radix-2 complex FFT on power-of-two input.
fn fft_in_place(real: &mut [f64], imaginary: &mut [f64]) {
    let n = real.len();
    debug_assert_eq!(n, imaginary.len());
    debug_assert!(n.is_power_of_two());

    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            real.swap(i, j);
            imaginary.swap(i, j);
        }
    }

    let mut length = 2usize;
    while length <= n {
        let angle = -2.0 * PI / length as f64;
        let w_len_real = angle.cos();
        let w_len_imag = angle.sin();
        let half = length / 2;
        let mut start = 0usize;
        while start < n {
            let mut w_real = 1.0_f64;
            let mut w_imag = 0.0_f64;
            for offset in 0..half {
                let even = start + offset;
                let odd = even + half;
                let odd_real = real[odd] * w_real - imaginary[odd] * w_imag;
                let odd_imag = real[odd] * w_imag + imaginary[odd] * w_real;
                real[odd] = real[even] - odd_real;
                imaginary[odd] = imaginary[even] - odd_imag;
                real[even] += odd_real;
                imaginary[even] += odd_imag;
                let next_real = w_real * w_len_real - w_imag * w_len_imag;
                w_imag = w_real * w_len_imag + w_imag * w_len_real;
                w_real = next_real;
            }
            start += length;
        }
        length <<= 1;
    }
}

/// Build the MusicNN `(187, 96)` log-mel patch.
///
/// Short input is zero-padded to 3 s; input longer than 3 s uses its first
/// 3 s, matching the Python prototype. Returns a flat row-major buffer.
pub fn log_mel_patch(samples: &[f32]) -> Result<Vec<f32>, VocalError> {
    if samples.is_empty() {
        return Err(VocalError::EmptyWindow);
    }
    let mut padded = vec![0.0_f32; N_FFT / 2 + WINDOW_SAMPLES + N_FFT / 2];
    let offset = N_FFT / 2;
    let copy_len = samples.len().min(WINDOW_SAMPLES);
    padded[offset..offset + copy_len].copy_from_slice(&samples[..copy_len]);

    let basis = mel_basis();
    let ranges = mel_ranges();
    let window = hann_window();
    let mut output = vec![0.0_f32; PATCH_FRAMES * N_MELS];
    let mut real = vec![0.0_f64; N_FFT];
    let mut imaginary = vec![0.0_f64; N_FFT];
    let mut power = vec![0.0_f64; N_BINS];

    for frame in 0..PATCH_FRAMES {
        let frame_start = frame * HOP_LENGTH;
        for index in 0..N_FFT {
            let sample = padded[frame_start + index] as f64;
            real[index] = sample * window[index];
            imaginary[index] = 0.0;
        }
        fft_in_place(&mut real, &mut imaginary);
        for bin in 0..N_BINS {
            power[bin] = real[bin] * real[bin] + imaginary[bin] * imaginary[bin];
        }
        for (mel, &(start, end)) in ranges.iter().enumerate() {
            let weights = &basis[mel * N_BINS + start..mel * N_BINS + end];
            let bins = &power[start..end];
            let mut sum = 0.0_f64;
            for (&weight, &bin_power) in weights.iter().zip(bins.iter()) {
                sum += weight as f64 * bin_power;
            }
            output[frame * N_MELS + mel] = (10_000.0 * sum + 1.0).log10() as f32;
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mel_basis_has_musicnn_shape_and_is_finite() {
        assert_eq!(mel_basis().len(), N_MELS * N_BINS);
        assert!(mel_basis().iter().all(|value| value.is_finite()));
    }

    #[test]
    fn log_mel_patch_pads_short_input_and_rejects_empty_input() {
        let samples = vec![0.1_f32; 1000];
        let patch = log_mel_patch(&samples).unwrap();
        assert_eq!(patch.len(), PATCH_FRAMES * N_MELS);
        assert!(patch.iter().all(|value| value.is_finite()));
        assert_eq!(log_mel_patch(&[]), Err(VocalError::EmptyWindow));
    }
}
