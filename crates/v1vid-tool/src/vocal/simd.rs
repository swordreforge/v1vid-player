//! Runtime-dispatched numeric kernels for MusicNN inference.
//!
//! The model is a fixed-shape CPU workload and most of its time is spent in
//! the two timbral convolutions, which are matrix products of the form
//! `W[out_ch][kernel] * P[kernel][positions]`. The scalar reference loops are
//! kept as the portable fallback; AVX2+FMA kernels are selected at runtime so
//! release builds stay baseline x86-64 (see AGENTS.md packaging notes).

/// Direct 2D convolution for one MusicNN timbral layer, fused with bias,
/// batch-norm/ReLU and the max-over-mel-bins pooling.
///
/// `input` is `[height][width]`, `weight` is `[out_ch][kh][kw]` (`kh` odd),
/// and `result` is `[height][out_ch]`. Going directly from the mel patch
/// avoids materialising the multi-megabyte im2col and convolution output
/// buffers, which is what keeps many parallel windows off the memory bus.
#[allow(clippy::too_many_arguments)]
pub(super) fn timbral_conv(
    input: &[f32],
    height: usize,
    width: usize,
    out_ch: usize,
    kh: usize,
    kw: usize,
    weight: &[f32],
    conv_bias: &[f32],
    bn_scale: &[f32],
    bn_shift: &[f32],
    result: &mut [f32],
) {
    let out_width = width - kw + 1;
    debug_assert_eq!(input.len(), height * width);
    debug_assert_eq!(weight.len(), out_ch * kh * kw);
    debug_assert_eq!(conv_bias.len(), out_ch);
    debug_assert_eq!(bn_scale.len(), out_ch);
    debug_assert_eq!(bn_shift.len(), out_ch);
    debug_assert_eq!(result.len(), height * out_ch);
    debug_assert!(kh % 2 == 1);

    #[cfg(target_arch = "x86_64")]
    if out_width >= 8
        && std::arch::is_x86_feature_detected!("avx2")
        && std::arch::is_x86_feature_detected!("fma")
    {
        // SAFETY: feature check above guarantees AVX2 and FMA support.
        unsafe {
            timbral_conv_avx2(
                input, height, width, out_ch, kh, kw, weight, conv_bias, bn_scale, bn_shift, result,
            );
        }
        return;
    }

    timbral_conv_scalar(
        input, height, width, out_width, out_ch, kh, kw, weight, conv_bias, bn_scale, bn_shift,
        result,
    );
}

#[allow(clippy::too_many_arguments)]
fn timbral_conv_scalar(
    input: &[f32],
    height: usize,
    width: usize,
    out_width: usize,
    out_ch: usize,
    kh: usize,
    kw: usize,
    weight: &[f32],
    conv_bias: &[f32],
    bn_scale: &[f32],
    bn_shift: &[f32],
    result: &mut [f32],
) {
    let pad = kh / 2;
    let kernel = kh * kw;
    for out_y in 0..height {
        let kh_start = pad.saturating_sub(out_y);
        let kh_end = (height + pad).saturating_sub(out_y).min(kh);
        for channel in 0..out_ch {
            let weights = &weight[channel * kernel..(channel + 1) * kernel];
            let bias = conv_bias[channel];
            let scale = bn_scale[channel];
            let shift = bn_shift[channel];
            let mut maximum = f32::NEG_INFINITY;
            for out_w in 0..out_width {
                let mut sum = 0.0_f32;
                for kh_index in kh_start..kh_end {
                    let source_row = (out_y + kh_index - pad) * width;
                    let weights_row = &weights[kh_index * kw..(kh_index + 1) * kw];
                    for kw_index in 0..kw {
                        sum += weights_row[kw_index] * input[source_row + out_w + kw_index];
                    }
                }
                let activated = (sum + bias).max(0.0) * scale + shift;
                if activated > maximum {
                    maximum = activated;
                }
            }
            result[out_y * out_ch + channel] = maximum;
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
#[allow(clippy::too_many_arguments)]
unsafe fn timbral_conv_avx2(
    input: &[f32],
    height: usize,
    width: usize,
    out_ch: usize,
    kh: usize,
    kw: usize,
    weight: &[f32],
    conv_bias: &[f32],
    bn_scale: &[f32],
    bn_shift: &[f32],
    result: &mut [f32],
) {
    use std::arch::x86_64::{
        _mm256_add_ps, _mm256_broadcast_ss, _mm256_fmadd_ps, _mm256_loadu_ps, _mm256_max_ps,
        _mm256_mul_ps, _mm256_set1_ps, _mm256_setzero_ps, _mm256_storeu_ps,
    };

    // SAFETY: feature checks are done by the caller; all slice lengths are
    // asserted in `timbral_conv`. Two output channels share each loaded input
    // vector (8 accumulators = 2 channels x 4 vectors of 8 positions). The
    // 32-position width chunks cover out_width 30/59 in 1/2 iterations. The
    // padded copy lets the tail vector load 5 unused lanes safely past the
    // last frame.
    unsafe {
        let mut padded = Vec::with_capacity(input.len() + 64);
        padded.extend_from_slice(input);
        padded.resize(input.len() + 64, 0.0);
        result.fill(f32::NEG_INFINITY);
        let input_ptr = padded.as_ptr();
        let weight_ptr = weight.as_ptr();
        let result_ptr = result.as_mut_ptr();
        let out_width = width - kw + 1;
        let pad = kh / 2;
        let kernel = kh * kw;
        let zero = _mm256_setzero_ps();

        for out_y in 0..height {
            let kh_start = pad.saturating_sub(out_y);
            let kh_end = (height + pad).saturating_sub(out_y).min(kh);
            let mut chunk_base = 0usize;
            while chunk_base < out_width {
                let valid = (out_width - chunk_base).min(32);
                let mut channel = 0usize;
                while channel + 2 <= out_ch {
                    let weights0 = weight_ptr.add(channel * kernel);
                    let weights1 = weight_ptr.add((channel + 1) * kernel);

                    let mut a00 = zero;
                    let mut a01 = zero;
                    let mut a02 = zero;
                    let mut a03 = zero;
                    let mut a10 = zero;
                    let mut a11 = zero;
                    let mut a12 = zero;
                    let mut a13 = zero;

                    for kh_index in kh_start..kh_end {
                        let source_row =
                            input_ptr.add((out_y + kh_index - pad) * width + chunk_base);
                        let weights0_row = weights0.add(kh_index * kw);
                        let weights1_row = weights1.add(kh_index * kw);
                        for kw_index in 0..kw {
                            let b0 = _mm256_broadcast_ss(&*weights0_row.add(kw_index));
                            let b1 = _mm256_broadcast_ss(&*weights1_row.add(kw_index));
                            let source = source_row.add(kw_index);

                            let s0 = _mm256_loadu_ps(source);
                            a00 = _mm256_fmadd_ps(b0, s0, a00);
                            a10 = _mm256_fmadd_ps(b1, s0, a10);
                            let s1 = _mm256_loadu_ps(source.add(8));
                            a01 = _mm256_fmadd_ps(b0, s1, a01);
                            a11 = _mm256_fmadd_ps(b1, s1, a11);
                            let s2 = _mm256_loadu_ps(source.add(16));
                            a02 = _mm256_fmadd_ps(b0, s2, a02);
                            a12 = _mm256_fmadd_ps(b1, s2, a12);
                            let s3 = _mm256_loadu_ps(source.add(24));
                            a03 = _mm256_fmadd_ps(b0, s3, a03);
                            a13 = _mm256_fmadd_ps(b1, s3, a13);
                        }
                    }

                    let mut values = [0.0_f32; 32];
                    for (base, [v0, v1, v2, v3]) in [
                        (channel, [a00, a01, a02, a03]),
                        (channel + 1, [a10, a11, a12, a13]),
                    ] {
                        let bias = _mm256_set1_ps(*conv_bias.get_unchecked(base));
                        let scale = _mm256_set1_ps(*bn_scale.get_unchecked(base));
                        let shift = _mm256_set1_ps(*bn_shift.get_unchecked(base));
                        macro_rules! activate {
                            ($value:expr) => {{
                                let shifted = _mm256_add_ps($value, bias);
                                _mm256_add_ps(
                                    _mm256_mul_ps(_mm256_max_ps(shifted, zero), scale),
                                    shift,
                                )
                            }};
                        }
                        let target = values.as_mut_ptr();
                        _mm256_storeu_ps(target, activate!(v0));
                        _mm256_storeu_ps(target.add(8), activate!(v1));
                        _mm256_storeu_ps(target.add(16), activate!(v2));
                        _mm256_storeu_ps(target.add(24), activate!(v3));
                        let mut maximum = f32::NEG_INFINITY;
                        for &value in &values[..valid] {
                            if value > maximum {
                                maximum = value;
                            }
                        }
                        let target = result_ptr.add(out_y * out_ch + base);
                        if maximum > *target {
                            *target = maximum;
                        }
                    }
                    channel += 2;
                }
                while channel < out_ch {
                    let weights = &weight[channel * kernel..(channel + 1) * kernel];
                    let bias = conv_bias[channel];
                    let scale = bn_scale[channel];
                    let shift = bn_shift[channel];
                    let mut maximum = f32::NEG_INFINITY;
                    for out_w in chunk_base..chunk_base + valid {
                        let mut sum = 0.0_f32;
                        for kh_index in kh_start..kh_end {
                            let source_row = (out_y + kh_index - pad) * width;
                            let weights_row = &weights[kh_index * kw..(kh_index + 1) * kw];
                            for kw_index in 0..kw {
                                sum += weights_row[kw_index] * input[source_row + out_w + kw_index];
                            }
                        }
                        let activated = (sum + bias).max(0.0) * scale + shift;
                        if activated > maximum {
                            maximum = activated;
                        }
                    }
                    let target = result_ptr.add(out_y * out_ch + channel);
                    if maximum > *target {
                        *target = maximum;
                    }
                    channel += 1;
                }
                chunk_base += 32;
            }
        }
    }
}

/// MusicNN's 1D mid convolution over time: `out[frame][channel]` followed by
/// bias, ReLU, batch-norm affine and optional residual add.
///
/// The weight tensor is `[out_ch][kernel][in_ch]` and the input is
/// `[frames][in_ch]`. The AVX2 path computes four output frames together so a
/// weight vector is loaded once and reused across four source frames (weights
/// are much larger than one source frame and otherwise stream from L2 for
/// every frame).
#[allow(clippy::too_many_arguments)]
pub(super) fn mid_conv(
    input: &[f32],
    frames: usize,
    in_ch: usize,
    out_ch: usize,
    kernel: usize,
    weight: &[f32],
    conv_bias: &[f32],
    bn_scale: &[f32],
    bn_shift: &[f32],
    residual: Option<&[f32]>,
    result: &mut [f32],
) {
    debug_assert_eq!(input.len(), frames * in_ch);
    debug_assert_eq!(weight.len(), out_ch * kernel * in_ch);
    debug_assert_eq!(conv_bias.len(), out_ch);
    debug_assert_eq!(bn_scale.len(), out_ch);
    debug_assert_eq!(bn_shift.len(), out_ch);
    debug_assert_eq!(result.len(), frames * out_ch);

    #[cfg(target_arch = "x86_64")]
    if in_ch >= 16
        && frames >= 2 * (kernel / 2) + 4
        && std::arch::is_x86_feature_detected!("avx2")
        && std::arch::is_x86_feature_detected!("fma")
    {
        // SAFETY: feature check above guarantees AVX2 and FMA support.
        unsafe {
            mid_conv_avx2(
                input, frames, in_ch, out_ch, kernel, weight, conv_bias, bn_scale, bn_shift,
                residual, result,
            );
        }
        return;
    }

    mid_conv_scalar_frames(
        input, frames, in_ch, out_ch, kernel, weight, conv_bias, bn_scale, bn_shift, residual,
        result, 0, frames,
    );
}

#[allow(clippy::too_many_arguments)]
fn mid_conv_scalar_frames(
    input: &[f32],
    frames: usize,
    in_ch: usize,
    out_ch: usize,
    kernel: usize,
    weight: &[f32],
    conv_bias: &[f32],
    bn_scale: &[f32],
    bn_shift: &[f32],
    residual: Option<&[f32]>,
    result: &mut [f32],
    start_frame: usize,
    end_frame: usize,
) {
    let pad = (kernel / 2) as isize;
    for frame in start_frame..end_frame {
        for channel in 0..out_ch {
            let mut sum = conv_bias[channel];
            for kernel_index in 0..kernel {
                let source_frame = frame as isize + kernel_index as isize - pad;
                if source_frame < 0 || source_frame >= frames as isize {
                    continue;
                }
                let weight_offset = (channel * kernel + kernel_index) * in_ch;
                let weights = &weight[weight_offset..weight_offset + in_ch];
                let source_offset = source_frame as usize * in_ch;
                let source = &input[source_offset..source_offset + in_ch];
                for (&weight, &value) in weights.iter().zip(source.iter()) {
                    sum += weight * value;
                }
            }
            let activated = sum.max(0.0) * bn_scale[channel] + bn_shift[channel];
            let value = residual
                .map(|values| activated + values[frame * out_ch + channel])
                .unwrap_or(activated);
            result[frame * out_ch + channel] = value;
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
#[allow(clippy::too_many_arguments)]
unsafe fn mid_conv_avx2(
    input: &[f32],
    frames: usize,
    in_ch: usize,
    out_ch: usize,
    kernel: usize,
    weight: &[f32],
    conv_bias: &[f32],
    bn_scale: &[f32],
    bn_shift: &[f32],
    residual: Option<&[f32]>,
    result: &mut [f32],
) {
    use std::arch::x86_64::{
        _mm256_add_ps, _mm256_fmadd_ps, _mm256_loadu_ps, _mm256_setzero_ps, _mm256_storeu_ps,
    };

    let pad = kernel / 2;
    let interior_start = pad;
    let interior_len = frames.saturating_sub(2 * pad);
    let blocks = interior_len / 4;
    let fast_end = interior_start + blocks * 4;

    // SAFETY: all bounds are checked against the lengths asserted in
    // `mid_conv`; fast blocks are strictly inside the valid padded range.
    unsafe {
        for block in 0..blocks {
            let frame0 = interior_start + block * 4;
            for channel in 0..out_ch {
                let mut a00 = _mm256_setzero_ps();
                let mut a01 = _mm256_setzero_ps();
                let mut a10 = _mm256_setzero_ps();
                let mut a11 = _mm256_setzero_ps();
                let mut a20 = _mm256_setzero_ps();
                let mut a21 = _mm256_setzero_ps();
                let mut a30 = _mm256_setzero_ps();
                let mut a31 = _mm256_setzero_ps();
                let mut tail0 = 0.0_f32;
                let mut tail1 = 0.0_f32;
                let mut tail2 = 0.0_f32;
                let mut tail3 = 0.0_f32;

                for kernel_index in 0..kernel {
                    let weight_row = weight
                        .as_ptr()
                        .add((channel * kernel + kernel_index) * in_ch);
                    let source0 = input.as_ptr().add((frame0 + kernel_index - pad) * in_ch);
                    let source1 = source0.add(in_ch);
                    let source2 = source0.add(in_ch * 2);
                    let source3 = source0.add(in_ch * 3);

                    let mut index = 0usize;
                    while index + 16 <= in_ch {
                        let w0 = _mm256_loadu_ps(weight_row.add(index));
                        let w1 = _mm256_loadu_ps(weight_row.add(index + 8));

                        let s00 = _mm256_loadu_ps(source0.add(index));
                        let s01 = _mm256_loadu_ps(source0.add(index + 8));
                        a00 = _mm256_fmadd_ps(w0, s00, a00);
                        a01 = _mm256_fmadd_ps(w1, s01, a01);

                        let s10 = _mm256_loadu_ps(source1.add(index));
                        let s11 = _mm256_loadu_ps(source1.add(index + 8));
                        a10 = _mm256_fmadd_ps(w0, s10, a10);
                        a11 = _mm256_fmadd_ps(w1, s11, a11);

                        let s20 = _mm256_loadu_ps(source2.add(index));
                        let s21 = _mm256_loadu_ps(source2.add(index + 8));
                        a20 = _mm256_fmadd_ps(w0, s20, a20);
                        a21 = _mm256_fmadd_ps(w1, s21, a21);

                        let s30 = _mm256_loadu_ps(source3.add(index));
                        let s31 = _mm256_loadu_ps(source3.add(index + 8));
                        a30 = _mm256_fmadd_ps(w0, s30, a30);
                        a31 = _mm256_fmadd_ps(w1, s31, a31);

                        index += 16;
                    }
                    while index < in_ch {
                        let w = *weight_row.add(index);
                        tail0 += w * *source0.add(index);
                        tail1 += w * *source1.add(index);
                        tail2 += w * *source2.add(index);
                        tail3 += w * *source3.add(index);
                        index += 1;
                    }
                }

                let bias = conv_bias[channel];
                let scale = bn_scale[channel];
                let shift = bn_shift[channel];
                let mut lanes = [0.0_f32; 8];
                let accumulators = [
                    (a00, a01, tail0, frame0),
                    (a10, a11, tail1, frame0 + 1),
                    (a20, a21, tail2, frame0 + 2),
                    (a30, a31, tail3, frame0 + 3),
                ];
                for (accum0, accum1, tail, frame) in accumulators {
                    _mm256_storeu_ps(lanes.as_mut_ptr(), _mm256_add_ps(accum0, accum1));
                    let sum = bias + tail + lanes.iter().sum::<f32>();
                    let activated = sum.max(0.0) * scale + shift;
                    let value = residual
                        .map(|values| activated + values[frame * out_ch + channel])
                        .unwrap_or(activated);
                    *result.as_mut_ptr().add(frame * out_ch + channel) = value;
                }
            }
        }

        if fast_end > interior_start {
            mid_conv_scalar_frames(
                input,
                frames,
                in_ch,
                out_ch,
                kernel,
                weight,
                conv_bias,
                bn_scale,
                bn_shift,
                residual,
                result,
                0,
                interior_start,
            );
        } else {
            mid_conv_scalar_frames(
                input, frames, in_ch, out_ch, kernel, weight, conv_bias, bn_scale, bn_shift,
                residual, result, 0, frames,
            );
            return;
        }
        mid_conv_scalar_frames(
            input, frames, in_ch, out_ch, kernel, weight, conv_bias, bn_scale, bn_shift, residual,
            result, fast_end, frames,
        );
    }
}

/// Overwrite `sums` with one temporal-convolution output frame before bias,
/// activation and max pooling.
///
/// `input` is `[frames][width]`, `weight` has `kernel` taps; the frame is
/// zero-padded by `pad_left` on both sides.
pub(super) fn temporal_accumulate(
    sums: &mut [f32],
    input: &[f32],
    width: usize,
    weight: &[f32],
    pad_left: usize,
    out_frame: usize,
    frames: usize,
) {
    let kernel = weight.len();
    debug_assert_eq!(sums.len(), width);
    debug_assert_eq!(input.len(), frames * width);

    let k_start = pad_left.saturating_sub(out_frame);
    let k_end = (frames + pad_left).saturating_sub(out_frame).min(kernel);

    #[cfg(target_arch = "x86_64")]
    if width >= 32
        && std::arch::is_x86_feature_detected!("avx2")
        && std::arch::is_x86_feature_detected!("fma")
    {
        // SAFETY: feature check above guarantees AVX2 and FMA support.
        unsafe {
            temporal_accumulate_avx2(
                sums, input, width, weight, out_frame, pad_left, k_start, k_end,
            );
        }
        return;
    }

    temporal_accumulate_scalar(
        sums, input, width, weight, out_frame, pad_left, k_start, k_end,
    );
}

#[allow(clippy::too_many_arguments)]
fn temporal_accumulate_scalar(
    sums: &mut [f32],
    input: &[f32],
    width: usize,
    weight: &[f32],
    out_frame: usize,
    pad_left: usize,
    k_start: usize,
    k_end: usize,
) {
    sums.fill(0.0);
    for (k, &scale) in weight.iter().enumerate().take(k_end).skip(k_start) {
        if scale == 0.0 {
            continue;
        }
        let source_frame = out_frame + k - pad_left;
        let source = &input[source_frame * width..(source_frame + 1) * width];
        for (sum, &value) in sums.iter_mut().zip(source.iter()) {
            *sum += scale * value;
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
#[allow(clippy::too_many_arguments)]
unsafe fn temporal_accumulate_avx2(
    sums: &mut [f32],
    input: &[f32],
    width: usize,
    weight: &[f32],
    out_frame: usize,
    pad_left: usize,
    k_start: usize,
    k_end: usize,
) {
    use std::arch::x86_64::{
        _mm256_broadcast_ss, _mm256_fmadd_ps, _mm256_loadu_ps, _mm256_setzero_ps, _mm256_storeu_ps,
    };

    // SAFETY: slices have the caller-checked lengths; every source frame is in
    // `k_start..k_end`, which bounds it to `0..frames`. Process 32 feature bins
    // (4 vectors) at a time so all accumulators stay in registers.
    unsafe {
        let input_ptr = input.as_ptr();
        let weight_ptr = weight.as_ptr();
        let sums_ptr = sums.as_mut_ptr();
        let mut base = 0usize;
        while base + 32 <= width {
            let mut a0 = _mm256_setzero_ps();
            let mut a1 = _mm256_setzero_ps();
            let mut a2 = _mm256_setzero_ps();
            let mut a3 = _mm256_setzero_ps();
            for k in k_start..k_end {
                let scale = _mm256_broadcast_ss(&*weight_ptr.add(k));
                let source_frame = out_frame + k - pad_left;
                let source = input_ptr.add(source_frame * width + base);
                a0 = _mm256_fmadd_ps(scale, _mm256_loadu_ps(source), a0);
                a1 = _mm256_fmadd_ps(scale, _mm256_loadu_ps(source.add(8)), a1);
                a2 = _mm256_fmadd_ps(scale, _mm256_loadu_ps(source.add(16)), a2);
                a3 = _mm256_fmadd_ps(scale, _mm256_loadu_ps(source.add(24)), a3);
            }
            let target = sums_ptr.add(base);
            _mm256_storeu_ps(target, a0);
            _mm256_storeu_ps(target.add(8), a1);
            _mm256_storeu_ps(target.add(16), a2);
            _mm256_storeu_ps(target.add(24), a3);
            base += 32;
        }
        // Tail bins use the scalar path for the same frame.
        if base < width {
            std::ptr::write_bytes(sums_ptr.add(base), 0, width - base);
            for k in k_start..k_end {
                let scale = *weight_ptr.add(k);
                let source_frame = out_frame + k - pad_left;
                let source = input_ptr.add(source_frame * width + base);
                for offset in 0..width - base {
                    *sums_ptr.add(base + offset) += scale * *source.add(offset);
                }
            }
        }
    }
}

/// Dot product of two equal-length slices.
#[inline]
pub(super) fn dot(taps: &[f32], samples: &[f32]) -> f32 {
    debug_assert_eq!(taps.len(), samples.len());

    #[cfg(target_arch = "x86_64")]
    if taps.len() >= 32
        && std::arch::is_x86_feature_detected!("avx2")
        && std::arch::is_x86_feature_detected!("fma")
    {
        // SAFETY: feature check above guarantees AVX2 and FMA support.
        return unsafe { dot_avx2(taps, samples) };
    }

    taps.iter()
        .zip(samples)
        .map(|(tap, sample)| tap * sample)
        .sum()
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn dot_avx2(taps: &[f32], samples: &[f32]) -> f32 {
    // SAFETY: the caller checks AVX2+FMA and both slices have equal length.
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
        let mut lanes = [0.0_f32; 8];
        _mm256_storeu_ps(lanes.as_mut_ptr(), total);
        let mut sum = lanes.iter().sum::<f32>();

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

    fn noise(length: usize, seed: u32, scale: f32) -> Vec<f32> {
        let mut state = seed;
        (0..length)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((state >> 8) as f32 / 8_388_608.0 - 1.0) * scale
            })
            .collect()
    }

    #[test]
    fn timbral_conv_matches_scalar_reference_for_chunked_widths() {
        for (width, kw) in [(24usize, 5usize), (48, 7), (96, 38)] {
            let height = 7;
            let out_ch = 5;
            let kh = 3;
            let out_width = width - kw + 1;
            let input = noise(height * width, width as u32, 0.3);
            let weight = noise(out_ch * kh * kw, 0x1234 + width as u32, 0.2);
            let conv_bias = noise(out_ch, 0x99, 0.1);
            let bn_scale = noise(out_ch, 0xaa, 0.5);
            let bn_shift = noise(out_ch, 0xbb, 0.1);
            let mut expected = vec![f32::NEG_INFINITY; height * out_ch];
            timbral_conv_scalar(
                &input,
                height,
                width,
                out_width,
                out_ch,
                kh,
                kw,
                &weight,
                &conv_bias,
                &bn_scale,
                &bn_shift,
                &mut expected,
            );
            let mut actual = vec![0.0_f32; height * out_ch];
            timbral_conv(
                &input,
                height,
                width,
                out_ch,
                kh,
                kw,
                &weight,
                &conv_bias,
                &bn_scale,
                &bn_shift,
                &mut actual,
            );
            for (left, right) in expected.iter().zip(actual.iter()) {
                assert!(
                    (left - right).abs() < 2e-4,
                    "width {width}: {left} vs {right}"
                );
            }
        }
    }

    #[test]
    fn mid_conv_matches_scalar_reference_for_tails_and_residual() {
        for (frames, in_ch) in [(15usize, 37usize), (23, 64), (11, 17)] {
            let out_ch = 5;
            let kernel = 7;
            let input = noise(frames * in_ch, 0x1111, 0.3);
            let weight = noise(out_ch * kernel * in_ch, 0x2222, 0.2);
            let conv_bias = noise(out_ch, 0x3333, 0.1);
            let bn_scale = noise(out_ch, 0x4444, 0.5);
            let bn_shift = noise(out_ch, 0x5555, 0.1);
            let residual = noise(frames * out_ch, 0x6666, 0.2);
            let mut expected = vec![0.0_f32; frames * out_ch];
            mid_conv_scalar_frames(
                &input,
                frames,
                in_ch,
                out_ch,
                kernel,
                &weight,
                &conv_bias,
                &bn_scale,
                &bn_shift,
                Some(&residual),
                &mut expected,
                0,
                frames,
            );
            let mut actual = vec![0.0_f32; frames * out_ch];
            mid_conv(
                &input,
                frames,
                in_ch,
                out_ch,
                kernel,
                &weight,
                &conv_bias,
                &bn_scale,
                &bn_shift,
                Some(&residual),
                &mut actual,
            );
            for (left, right) in expected.iter().zip(actual.iter()) {
                assert!(
                    (left - right).abs() < 2e-4,
                    "frames {frames} in_ch {in_ch}: {left} vs {right}"
                );
            }
        }
    }

    #[test]
    fn temporal_accumulate_matches_scalar_reference_at_edges() {
        let width = 96;
        let frames = 11;
        let kernel = 9;
        let pad_left = (kernel - 1) / 2;
        let input = noise(frames * width, 0x7777, 0.3);
        let weight = noise(kernel, 0x8888, 0.2);
        for out_frame in 0..frames {
            let k_start = pad_left.saturating_sub(out_frame);
            let k_end = (frames + pad_left).saturating_sub(out_frame).min(kernel);
            let mut expected = vec![0.0_f32; width];
            temporal_accumulate_scalar(
                &mut expected,
                &input,
                width,
                &weight,
                out_frame,
                pad_left,
                k_start,
                k_end,
            );
            let mut actual = vec![0.0_f32; width];
            temporal_accumulate(
                &mut actual,
                &input,
                width,
                &weight,
                pad_left,
                out_frame,
                frames,
            );
            for (left, right) in expected.iter().zip(actual.iter()) {
                assert!(
                    (left - right).abs() < 2e-4,
                    "frame {out_frame}: {left} vs {right}"
                );
            }
        }
    }

    #[test]
    fn dot_matches_scalar_reference() {
        for length in [32usize, 64, 65, 561, 1506] {
            let left = noise(length, 0xaaaa, 0.2);
            let right = noise(length, 0xbbbb, 0.2);
            let expected: f32 = left.iter().zip(&right).map(|(a, b)| a * b).sum();
            let actual = dot(&left, &right);
            assert!(
                (expected - actual).abs() < 5e-4 * (length as f32).sqrt() * 0.01,
                "length {length}: {expected} vs {actual}"
            );
        }
    }
}
