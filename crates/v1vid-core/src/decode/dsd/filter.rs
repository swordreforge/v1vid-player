use crate::decode::dsd::OUTPUT_RATE;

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
}

impl CicStage {
    fn new(factor: usize) -> Self {
        Self {
            factor,
            phase: 0,
            integrators: [0; 4],
            combs: [0; 4],
            gain: (factor as f32).powi(4),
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

            stages.push(Stage::new(design_lowpass(cutoff, rate as f32, taps), 2));
            rate = next;
        }

        Self {
            cic: CicStage::new(factor),
            stages,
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

        for &byte in &bytes[..whole] {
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
        let stages: usize = self.stages.iter().map(|stage| stage.factor).product();
        (self.cic.factor * stages).max(1)
    }

    fn decimate(&mut self, sample: f32, output: &mut Vec<f32>) {
        let mut pending = Some(sample);

        for stage in &mut self.stages {
            let Some(input) = pending else {
                break;
            };
            pending = stage.push(input);
        }

        if let Some(value) = pending {
            output.push(value);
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
    factor: usize,
    phase: usize,
}

impl Stage {
    pub(super) fn new(taps: Vec<f32>, factor: usize) -> Self {
        let mut taps = taps;
        taps.reverse();
        Self {
            history: vec![0.0; taps.len() * 2],
            taps,
            position: 0,
            factor,
            phase: 0,
        }
    }

    pub(super) fn reset(&mut self) {
        self.history.fill(0.0);
        self.position = 0;
        self.phase = 0;
    }

    pub(super) fn push(&mut self, value: f32) -> Option<f32> {
        let length = self.taps.len();
        self.history[self.position] = value;
        self.history[self.position + length] = value;

        self.position += 1;
        if self.position == length {
            self.position = 0;
        }

        if self.phase == 0 {
            let window = &self.history[self.position..self.position + length];
            let output = crate::simd::dot(&self.taps, window);
            self.phase = 1;
            Some(output)
        } else {
            self.phase += 1;
            if self.phase >= self.factor {
                self.phase = 0;
            }
            None
        }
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
