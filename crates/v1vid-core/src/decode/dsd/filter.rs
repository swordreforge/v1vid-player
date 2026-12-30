use crate::decode::dsd::OUTPUT_RATE;

/// Per-byte contributions to the four CIC group sums `B0..B3`.
///
/// `factor` is the CIC decimation ratio (8/16/32), so a group is one, two or
/// four bytes. Each table row is indexed by one byte at a fixed position in
/// the group; `B_k` is a signed integer because a zero bit contributes `-1`.
/// At 4/8/16 KiB per factor these stay in L1 and replace the per-bit
/// integrator loop with a handful of loads and adds.
const fn build_cic_groups<const SLOTS: usize>(factor: i64) -> [[[i32; 4]; 256]; SLOTS] {
    let mut table = [[[0i32; 4]; 256]; SLOTS];
    let mut slot = 0usize;
    while slot < SLOTS {
        let base = (slot * 8) as i64;
        let mut value = 0usize;
        while value < 256 {
            let mut sum = [0i64; 4];
            let mut bit = 0i64;
            while bit < 8 {
                // Bit t = p + 1 within the group has q = R - p.
                let q = factor - (base + bit);
                let weights = [1, q, q * (q + 1) / 2, q * (q + 1) * (q + 2) / 6];
                let sign = if value & (1 << bit) != 0 { 1 } else { -1 };
                let mut order = 0usize;
                while order < 4 {
                    sum[order] += sign * weights[order];
                    order += 1;
                }
                bit += 1;
            }
            let mut order = 0usize;
            while order < 4 {
                table[slot][value][order] = sum[order] as i32;
                order += 1;
            }
            value += 1;
        }
        slot += 1;
    }
    table
}

const CIC_GROUPS_8: [[[i32; 4]; 256]; 1] = build_cic_groups::<1>(8);
const CIC_GROUPS_16: [[[i32; 4]; 256]; 2] = build_cic_groups::<2>(16);
const CIC_GROUPS_32: [[[i32; 4]; 256]; 4] = build_cic_groups::<4>(32);

/// DSD → PCM decimation.
///
/// The wide stage is integer arithmetic: it sums `factor` bits instead of
/// running a 191-tap FIR at the multi-megahertz rate, which was ~97% of the
/// whole DSD path. What is left runs at 705.6/352.8 kHz, where a 24 kHz
/// lowpass can be both flat to 20 kHz and steep; the old single 127-tap stage
/// at 2.8 MHz could not be both, which is why the top octave lost several dB.
pub(in crate::decode) struct ChannelFilter {
    cic: CicStage,
    stages: Vec<Stage>,
    decimation: usize,
}

/// Integer decimation to one sample per `factor` bits.
///
/// A plain moving sum is a boxcar whose first fold-back is only ~-21 dB down,
/// and with a ÷8 step that fold lands straight at 22 kHz — inside the audio
/// band, where nothing later can remove it. Four cascaded integrator/comb
/// pairs (a CIC of order 4) reach ~-96 dB there for four integer adds per bit,
/// still far cheaper than the 191-tap FIR it replaced. The arithmetic wraps on
/// purpose: the comb differences are exact for any window because the wrap
/// cancels.
struct CicStage {
    factor: usize,
    phase: usize,
    integrators: [u64; 4],
    combs: [u64; 4],
    /// `factor⁴`, the CIC's DC gain.
    gain: f32,
    /// `factor`, `C(factor+1, 2)` and `C(factor+2, 3)` for the grouped update.
    r: u64,
    c2: u64,
    c3: u64,
}

impl CicStage {
    fn new(factor: usize) -> Self {
        let r = factor as u64;
        let c2 = r * (r + 1) / 2;
        let c3 = r * (r + 1) * (r + 2) / 6;
        Self {
            factor,
            phase: 0,
            integrators: [0; 4],
            combs: [0; 4],
            gain: (factor as f32).powi(4),
            r,
            c2,
            c3,
        }
    }

    fn reset(&mut self) {
        self.phase = 0;
        self.integrators = [0; 4];
        self.combs = [0; 4];
    }

    /// One DSD bit; returns the decimated mean on every `factor`-th bit.
    fn push(&mut self, bit: bool) -> Option<f32> {
        // ±1 in two's complement, so a wrapping add is the integration.
        let value = if bit { 1u64 } else { u64::MAX };
        self.integrators[0] = self.integrators[0].wrapping_add(value);
        for index in 1..4 {
            self.integrators[index] =
                self.integrators[index].wrapping_add(self.integrators[index - 1]);
        }

        self.phase += 1;
        if self.phase < self.factor {
            return None;
        }
        self.phase = 0;

        let mut sample = self.integrators[3];
        for comb in &mut self.combs {
            let delayed = std::mem::replace(comb, sample);
            sample = sample.wrapping_sub(delayed);
        }

        Some(sample as i64 as f32 / self.gain)
    }

    /// Processes one complete `factor`-bit group at once. `bytes` holds the
    /// group LSB-first in chronological order; `phase` must be zero.
    ///
    /// The four cascaded integrators over R bits reduce to the affine update
    /// below. With `p` the bit position in the group, the input-side sums are
    /// weighted by `C(R - p + k - 1, k)`; they are recovered from the byte
    /// moments instead of iterating every bit. All arithmetic is wrapping like
    /// [`Self::push`], so the decimated integer and float result are identical.
    fn push_group(&mut self, bytes: &[u8]) -> f32 {
        debug_assert_eq!(self.phase, 0);
        debug_assert_eq!(bytes.len(), self.factor / 8);

        let (b0, b1, b2, b3) = match (self.factor, bytes) {
            (8, &[byte]) => {
                let row = CIC_GROUPS_8[0][byte as usize];
                (
                    i64::from(row[0]) as u64,
                    i64::from(row[1]) as u64,
                    i64::from(row[2]) as u64,
                    i64::from(row[3]) as u64,
                )
            }
            (16, &[first, second]) => {
                let a = CIC_GROUPS_16[0][first as usize];
                let b = CIC_GROUPS_16[1][second as usize];
                (
                    (i64::from(a[0]) + i64::from(b[0])) as u64,
                    (i64::from(a[1]) + i64::from(b[1])) as u64,
                    (i64::from(a[2]) + i64::from(b[2])) as u64,
                    (i64::from(a[3]) + i64::from(b[3])) as u64,
                )
            }
            (_, &[a, b, c, d]) => {
                let a = CIC_GROUPS_32[0][a as usize];
                let b = CIC_GROUPS_32[1][b as usize];
                let c = CIC_GROUPS_32[2][c as usize];
                let d = CIC_GROUPS_32[3][d as usize];
                (
                    (i64::from(a[0]) + i64::from(b[0]) + i64::from(c[0]) + i64::from(d[0])) as u64,
                    (i64::from(a[1]) + i64::from(b[1]) + i64::from(c[1]) + i64::from(d[1])) as u64,
                    (i64::from(a[2]) + i64::from(b[2]) + i64::from(c[2]) + i64::from(d[2])) as u64,
                    (i64::from(a[3]) + i64::from(b[3]) + i64::from(c[3]) + i64::from(d[3])) as u64,
                )
            }
            _ => unreachable!("CIC group length must match factor"),
        };

        let old = self.integrators;
        let i1 = old[0].wrapping_add(b0);
        let i2 = old[1]
            .wrapping_add(self.r.wrapping_mul(old[0]))
            .wrapping_add(b1);
        let i3 = old[2]
            .wrapping_add(self.r.wrapping_mul(old[1]))
            .wrapping_add(self.c2.wrapping_mul(old[0]))
            .wrapping_add(b2);
        let i4 = old[3]
            .wrapping_add(self.r.wrapping_mul(old[2]))
            .wrapping_add(self.c2.wrapping_mul(old[1]))
            .wrapping_add(self.c3.wrapping_mul(old[0]))
            .wrapping_add(b3);
        self.integrators = [i1, i2, i3, i4];

        let mut sample = i4;
        for comb in &mut self.combs {
            let delayed = std::mem::replace(comb, sample);
            sample = sample.wrapping_sub(delayed);
        }

        sample as i64 as f32 / self.gain
    }
}

impl ChannelFilter {
    pub(in crate::decode) fn new(sample_rate: u32) -> Self {
        // One step leaves the multi-megahertz region, but never below 352.8 kHz:
        // that is where the steep final stage still has room to work.
        let mut factor = 8usize;
        while factor < 32 && (sample_rate as usize) / (factor * 2) >= 352_800 {
            factor *= 2;
        }

        let mut rate = sample_rate as usize / factor;
        let mut stages = Vec::new();

        while rate > OUTPUT_RATE as usize {
            let next = rate / 2;
            let last = next == OUTPUT_RATE as usize;
            let cutoff = if last {
                // Flat to 20 kHz, and out of the audio band before the first
                // fold-back at 156 kHz.
                24_000.0
            } else {
                0.45 * next as f32 / 2.0
            };
            let taps = if last { 255 } else { 63 };

            stages.push(Stage::new(design_lowpass(cutoff, rate as f32, taps)));
            rate = next;
        }

        // Every FIR stage decimates by two; keep the chain factor as a field
        // so a block does not recompute it through the Vec on every call.
        let decimation = (factor << stages.len()).max(1);
        Self {
            cic: CicStage::new(factor),
            stages,
            decimation,
        }
    }

    pub(in crate::decode) fn reset(&mut self) {
        self.cic.reset();
        for stage in &mut self.stages {
            stage.reset();
        }
    }

    #[cfg(test)]
    pub(in crate::decode) fn process(&mut self, bytes: &[u8], valid_bits: usize) -> Vec<f32> {
        let valid = valid_bits.min(bytes.len() * 8);
        let mut output = Vec::with_capacity(valid / self.decimation());
        self.process_into(bytes, valid_bits, &mut output);
        output
    }

    /// Appends the decimated samples to `output` after clearing it, letting a
    /// reader reuse one channel buffer across blocks instead of allocating a
    /// fresh vector per block.
    pub(in crate::decode) fn process_into(
        &mut self,
        bytes: &[u8],
        valid_bits: usize,
        output: &mut Vec<f32>,
    ) {
        let valid = valid_bits.min(bytes.len() * 8);
        let whole = valid / 8;
        let tail = valid % 8;
        output.clear();
        output.reserve(valid / self.decimation());

        let group_bytes = self.cic.factor / 8;
        let mut index = 0;
        if self.cic.phase == 0 {
            while index + group_bytes <= whole {
                let sample = self.cic.push_group(&bytes[index..index + group_bytes]);
                self.decimate(sample, output);
                index += group_bytes;
            }
        }

        for &byte in &bytes[index..whole] {
            for bit in 0..8 {
                if let Some(sample) = self.cic.push((byte >> bit) & 1 == 1) {
                    self.decimate(sample, output);
                }
            }
        }

        if tail > 0 {
            let byte = bytes[whole];
            for bit in 0..tail {
                if let Some(sample) = self.cic.push((byte >> bit) & 1 == 1) {
                    self.decimate(sample, output);
                }
            }
        }
    }

    fn decimation(&self) -> usize {
        self.decimation
    }

    #[inline]
    fn decimate(&mut self, sample: f32, output: &mut Vec<f32>) {
        match self.stages.as_mut_slice() {
            // DSD64/128/256 normally take this branch: one final FIR stage.
            [stage] => {
                if let Some(value) = stage.push(sample) {
                    output.push(value);
                }
            }
            stages => {
                let mut value = sample;
                for stage in stages {
                    match stage.push(value) {
                        Some(next) => value = next,
                        None => return,
                    }
                }
                output.push(value);
            }
        }
    }
}

pub(super) struct Stage {
    /// Highest-first taps, reversed at construction so the dot product can run
    /// over a contiguous window of the doubled history buffer.
    taps: Vec<f32>,
    /// The last `taps.len()` samples written twice: `[p..p+n]` is always the
    /// window in chronological order, which avoids a modulo per tap.
    history: Vec<f32>,
    position: usize,
    /// Every FIR stage decimates by two: `false` emits on this input, `true`
    /// skips the next one.
    skip_next: bool,
}

impl Stage {
    pub(super) fn new(taps: Vec<f32>) -> Self {
        let mut taps = taps;
        taps.reverse();
        Self {
            history: vec![0.0; taps.len() * 2],
            taps,
            position: 0,
            skip_next: false,
        }
    }

    pub(super) fn reset(&mut self) {
        self.history.fill(0.0);
        self.position = 0;
        self.skip_next = false;
    }

    #[inline]
    pub(super) fn push(&mut self, value: f32) -> Option<f32> {
        let length = self.taps.len();
        self.history[self.position] = value;
        self.history[self.position + length] = value;

        self.position += 1;
        if self.position == length {
            self.position = 0;
        }

        if self.skip_next {
            self.skip_next = false;
            return None;
        }
        self.skip_next = true;
        let window = &self.history[self.position..self.position + length];
        Some(crate::simd::dot(&self.taps, window))
    }
}

pub(super) fn design_lowpass(cutoff: f32, sample_rate: f32, taps: usize) -> Vec<f32> {
    let middle = (taps - 1) as f32 / 2.0;
    let fc = (cutoff / sample_rate).clamp(0.0, 0.5);
    let beta = 8.6;
    let denominator = bessel_i0(beta);
    let mut coefficients = Vec::with_capacity(taps);
    let mut sum = 0.0;

    for index in 0..taps {
        let x = index as f32 - middle;
        let argument = 2.0 * std::f32::consts::PI * fc * x;
        let sinc = if x.abs() < 1e-6 {
            1.0
        } else {
            argument.sin() / argument
        };

        let ratio = 2.0 * index as f32 / (taps - 1) as f32 - 1.0;
        let window = bessel_i0(beta * (1.0 - ratio * ratio).max(0.0).sqrt()) / denominator;
        let value = 2.0 * fc * sinc * window;

        coefficients.push(value);
        sum += value;
    }

    if sum.abs() > f32::EPSILON {
        for value in &mut coefficients {
            *value /= sum;
        }
    }

    coefficients
}

fn bessel_i0(value: f32) -> f32 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let squared = value * value / 4.0;

    for order in 1..24 {
        term *= squared / (order * order) as f32;
        sum += term;
        if term.abs() < 1e-9 {
            break;
        }
    }

    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    fn next_byte(state: &mut u32) -> u8 {
        *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (*state >> 24) as u8
    }

    #[test]
    fn grouped_cic_update_matches_bitwise_push() {
        for factor in [8usize, 16, 32] {
            let mut grouped = CicStage::new(factor);
            let mut bitwise = CicStage::new(factor);
            let mut seed = 0x1234_5678u32;
            let width = factor / 8;
            for _ in 0..512 {
                let bytes: Vec<u8> = (0..width).map(|_| next_byte(&mut seed)).collect();
                let fast = grouped.push_group(&bytes);
                let mut slow = None;
                for &byte in &bytes {
                    for bit in 0..8 {
                        if let Some(sample) = bitwise.push((byte >> bit) & 1 == 1) {
                            slow = Some(sample);
                        }
                    }
                }
                let slow = slow.expect("a full group emits one sample");
                assert_eq!(fast.to_bits(), slow.to_bits(), "factor {factor}");
                assert_eq!(grouped.integrators, bitwise.integrators);
                assert_eq!(grouped.combs, bitwise.combs);
                assert_eq!(grouped.phase, bitwise.phase);
            }
        }
    }

    #[test]
    fn filtered_output_is_independent_of_chunk_boundaries() {
        let bytes: Vec<u8> = (0..2048u32)
            .map(|value| (value.wrapping_mul(37) >> 3) as u8)
            .collect();
        for factor in [2_822_400u32, 5_644_800, 11_289_600, 22_579_200] {
            let all = ChannelFilter::new(factor).process(&bytes, bytes.len() * 8);

            // Splitting at arbitrary byte boundaries may leave the CIC phase
            // misaligned across calls (factor 16/32); the per-bit fallback
            // must still produce bit-identical output.
            let mut split = ChannelFilter::new(factor);
            let mut joined = Vec::new();
            for chunk in bytes.chunks(97) {
                joined.extend(split.process(chunk, chunk.len() * 8));
            }
            assert_eq!(all.len(), joined.len(), "factor {factor}");
            for (left, right) in all.iter().zip(&joined) {
                assert_eq!(left.to_bits(), right.to_bits(), "factor {factor}");
            }

            // A trailing partial byte must match processing those same bits in
            // one call.
            let tail_bits = 5usize;
            let last = bytes.len() - 1;
            let all_expected = ChannelFilter::new(factor).process(&bytes, last * 8 + tail_bits);
            let mut split_tail = ChannelFilter::new(factor);
            let mut combined = split_tail.process(&bytes[..last], last * 8);
            combined.extend(split_tail.process(&bytes[last..], tail_bits));
            assert_eq!(all_expected.len(), combined.len(), "factor {factor} tail");
            for (left, right) in all_expected.iter().zip(&combined) {
                assert_eq!(left.to_bits(), right.to_bits(), "factor {factor} tail");
            }
        }
    }
}
