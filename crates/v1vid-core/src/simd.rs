//! One hot numeric kernel shared by the DSD decimation and the resampler.
//!
//! Rust keeps floating-point additions in order, so a plain `iter().sum()` dot
//! product stays a scalar dependency chain no matter what the compiler is
//! allowed to assume. Both of the paths below run one dot product per output
//! sample, which makes that chain the whole cost, so the kernel is explicit:
//! four independent vector accumulators, summed at the end.
//!
//! The accumulation order is fixed per instruction set, so a run is repeatable
//! on one machine. The scalar fallback is what the rest of the code would
//! produce.

/// Dot product of two equal-length slices.
#[inline]
pub(crate) fn dot(taps: &[f32], samples: &[f32]) -> f32 {
    debug_assert_eq!(taps.len(), samples.len());

    #[cfg(target_arch = "x86_64")]
    if taps.len() >= 32
        && std::arch::is_x86_feature_detected!("avx2")
        && std::arch::is_x86_feature_detected!("fma")
    {
        // SAFETY: the feature check above guarantees the kernel may run.
        return unsafe { dot_avx2(taps, samples) };
    }

    #[cfg(target_arch = "aarch64")]
    if taps.len() >= 16 {
        // NEON is part of the aarch64 baseline.
        return unsafe { dot_neon(taps, samples) };
    }

    scalar(taps, samples)
}

#[inline]
pub(crate) fn scalar(taps: &[f32], samples: &[f32]) -> f32 {
    taps.iter()
        .zip(samples)
        .map(|(tap, sample)| tap * sample)
        .sum()
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn dot_avx2(taps: &[f32], samples: &[f32]) -> f32 {
    // SAFETY: the caller checks `avx2` + `fma`, and both slices have the same
    // length so every load stays inside them.
    unsafe {
        use std::arch::x86_64::{
            _mm256_add_ps, _mm256_fmadd_ps, _mm256_loadu_ps, _mm256_setzero_ps, _mm256_storeu_ps,
        };

        let length = taps.len();
        let mut sum0 = _mm256_setzero_ps();
        let mut sum1 = _mm256_setzero_ps();
        let mut sum2 = _mm256_setzero_ps();
        let mut sum3 = _mm256_setzero_ps();
        let mut index = 0;

        while index + 32 <= length {
            sum0 = _mm256_fmadd_ps(
                _mm256_loadu_ps(taps.as_ptr().add(index)),
                _mm256_loadu_ps(samples.as_ptr().add(index)),
                sum0,
            );
            sum1 = _mm256_fmadd_ps(
                _mm256_loadu_ps(taps.as_ptr().add(index + 8)),
                _mm256_loadu_ps(samples.as_ptr().add(index + 8)),
                sum1,
            );
            sum2 = _mm256_fmadd_ps(
                _mm256_loadu_ps(taps.as_ptr().add(index + 16)),
                _mm256_loadu_ps(samples.as_ptr().add(index + 16)),
                sum2,
            );
            sum3 = _mm256_fmadd_ps(
                _mm256_loadu_ps(taps.as_ptr().add(index + 24)),
                _mm256_loadu_ps(samples.as_ptr().add(index + 24)),
                sum3,
            );
            index += 32;
        }

        while index + 8 <= length {
            sum0 = _mm256_fmadd_ps(
                _mm256_loadu_ps(taps.as_ptr().add(index)),
                _mm256_loadu_ps(samples.as_ptr().add(index)),
                sum0,
            );
            index += 8;
        }

        let total = _mm256_add_ps(_mm256_add_ps(sum0, sum1), _mm256_add_ps(sum2, sum3));
        let mut lanes = [0.0f32; 8];
        _mm256_storeu_ps(lanes.as_mut_ptr(), total);
        let mut sum = lanes.iter().sum::<f32>();

        while index < length {
            sum += taps[index] * samples[index];
            index += 1;
        }

        sum
    }
}

#[cfg(target_arch = "aarch64")]
unsafe fn dot_neon(taps: &[f32], samples: &[f32]) -> f32 {
    // SAFETY: NEON is part of the aarch64 baseline, and both slices have the
    // same length so every load stays inside them.
    unsafe {
        use std::arch::aarch64::{vaddq_f32, vaddvq_f32, vdupq_n_f32, vfmaq_f32, vld1q_f32};

        let length = taps.len();
        let mut sum0 = vdupq_n_f32(0.0);
        let mut sum1 = vdupq_n_f32(0.0);
        let mut sum2 = vdupq_n_f32(0.0);
        let mut sum3 = vdupq_n_f32(0.0);
        let mut index = 0;

        while index + 16 <= length {
            sum0 = vfmaq_f32(
                sum0,
                vld1q_f32(taps.as_ptr().add(index)),
                vld1q_f32(samples.as_ptr().add(index)),
            );
            sum1 = vfmaq_f32(
                sum1,
                vld1q_f32(taps.as_ptr().add(index + 4)),
                vld1q_f32(samples.as_ptr().add(index + 4)),
            );
            sum2 = vfmaq_f32(
                sum2,
                vld1q_f32(taps.as_ptr().add(index + 8)),
                vld1q_f32(samples.as_ptr().add(index + 8)),
            );
            sum3 = vfmaq_f32(
                sum3,
                vld1q_f32(taps.as_ptr().add(index + 12)),
                vld1q_f32(samples.as_ptr().add(index + 12)),
            );
            index += 16;
        }

        while index + 4 <= length {
            sum0 = vfmaq_f32(
                sum0,
                vld1q_f32(taps.as_ptr().add(index)),
                vld1q_f32(samples.as_ptr().add(index)),
            );
            index += 4;
        }

        let mut sum = vaddvq_f32(vaddq_f32(vaddq_f32(sum0, sum1), vaddq_f32(sum2, sum3)));

        while index < length {
            sum += taps[index] * samples[index];
            index += 1;
        }

        sum
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kernel_matches_the_scalar_path() {
        for length in [32, 33, 63, 64, 128, 255, 256] {
            let taps: Vec<f32> = (0..length)
                .map(|i| ((i * 7 % 13) as f32 - 6.0) / 10.0)
                .collect();
            let samples: Vec<f32> = (0..length)
                .map(|i| ((i * 5 % 11) as f32 - 5.0) / 8.0)
                .collect();

            let vector = dot(&taps, &samples);
            let reference = scalar(&taps, &samples);

            // Different reduction order, same product: the difference is the
            // floating-point round-off of summing 32..256 terms.
            assert!(
                (vector - reference).abs() <= 1e-4 * length as f32,
                "length {length}: {vector} vs {reference}"
            );
        }
    }
}
