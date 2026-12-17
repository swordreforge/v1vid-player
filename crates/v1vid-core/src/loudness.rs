const SAMPLE_RATE: usize = 48_000;
const BLOCK_FRAMES: usize = SAMPLE_RATE * 4 / 10;
const HOP_FRAMES: usize = SAMPLE_RATE / 10;
const ABSOLUTE_GATE_LUFS: f64 = -70.0;
const RELATIVE_GATE_LU: f64 = -10.0;
const LOUDNESS_OFFSET: f64 = -0.691;

#[derive(Debug, Clone, Copy)]
pub struct Loudness {
    pub lufs: f32,
    pub peak: f32,
}

#[derive(Debug, Clone)]
pub struct LoudnessAnalysis {
    pub lufs: f32,
    pub peak: f32,
    pub blocks: Vec<f64>,
}

pub struct EbuR128 {
    pre_left: Biquad,
    pre_right: Biquad,
    rlb_left: Biquad,
    rlb_right: Biquad,
    left: Vec<f32>,
    right: Vec<f32>,
    position: usize,
    filled: usize,
    since_hop: usize,
    sum_squares: f64,
    peak: f32,
    blocks: Vec<f64>,
}

impl Default for EbuR128 {
    fn default() -> Self {
        Self::new()
    }
}

impl EbuR128 {
    pub fn new() -> Self {
        Self {
            pre_left: Biquad::new(
                [1.53512485958697, -2.69169618940638, 1.19839281085285],
                [-1.69065929318241, 0.73248077421585],
            ),
            pre_right: Biquad::new(
                [1.53512485958697, -2.69169618940638, 1.19839281085285],
                [-1.69065929318241, 0.73248077421585],
            ),
            rlb_left: Biquad::new([1.0, -2.0, 1.0], [-1.99004745483398, 0.99007225036621]),
            rlb_right: Biquad::new([1.0, -2.0, 1.0], [-1.99004745483398, 0.99007225036621]),
            left: vec![0.0; BLOCK_FRAMES],
            right: vec![0.0; BLOCK_FRAMES],
            position: 0,
            filled: 0,
            since_hop: 0,
            sum_squares: 0.0,
            peak: 0.0,
            blocks: Vec::new(),
        }
    }

    pub fn add_interleaved(&mut self, samples: &[f32]) {
        for frame in samples.chunks(2) {
            if let [left, right] = frame {
                self.add_frame(*left, *right);
            }
        }
    }

    pub fn add_mono_interleaved(&mut self, samples: &[f32]) {
        for frame in samples.chunks(2) {
            if let [left, _] = frame {
                self.add_frame(*left, 0.0);
            }
        }
    }

    pub fn finish(self) -> Option<Loudness> {
        integrated_from_blocks(&self.blocks, self.peak)
    }

    pub fn finish_with_blocks(self) -> Option<LoudnessAnalysis> {
        let loudness = integrated_from_blocks(&self.blocks, self.peak)?;
        Some(LoudnessAnalysis {
            lufs: loudness.lufs,
            peak: loudness.peak,
            blocks: self.blocks,
        })
    }

    fn add_frame(&mut self, left: f32, right: f32) {
        self.peak = self.peak.max(left.abs()).max(right.abs());

        let left = self.rlb_left.process(self.pre_left.process(left));
        let right = self.rlb_right.process(self.pre_right.process(right));

        if self.filled == BLOCK_FRAMES {
            let old_left = self.left[self.position];
            let old_right = self.right[self.position];
            self.sum_squares -= (old_left as f64).powi(2) + (old_right as f64).powi(2);
        } else {
            self.filled += 1;
        }

        self.left[self.position] = left;
        self.right[self.position] = right;
        self.sum_squares += (left as f64).powi(2) + (right as f64).powi(2);

        self.position += 1;
        if self.position == BLOCK_FRAMES {
            self.position = 0;
        }

        self.since_hop += 1;
        if self.filled == BLOCK_FRAMES && self.since_hop >= HOP_FRAMES {
            self.blocks.push(self.sum_squares / BLOCK_FRAMES as f64);
            self.since_hop = 0;
        }
    }
}

pub fn integrated_from_blocks(blocks: &[f64], peak: f32) -> Option<Loudness> {
    let absolute_gate = energy_for_lufs(ABSOLUTE_GATE_LUFS);
    // Two passes over the block energies: the old code collected two
    // intermediate `Vec<f64>` (tens of thousands of blocks on a long track)
    // only to sum and count them.
    let mut absolute_sum = 0.0;
    let mut absolute_count = 0usize;
    for &energy in blocks {
        if energy > absolute_gate {
            absolute_sum += energy;
            absolute_count += 1;
        }
    }

    if absolute_count == 0 {
        return None;
    }

    let ungated_energy = absolute_sum / absolute_count as f64;
    let ungated_lufs = lufs_for_energy(ungated_energy);
    let relative_gate = energy_for_lufs(ungated_lufs + RELATIVE_GATE_LU);

    let mut gated_sum = 0.0;
    let mut gated_count = 0usize;
    for &energy in blocks {
        if energy > absolute_gate && energy > relative_gate {
            gated_sum += energy;
            gated_count += 1;
        }
    }

    if gated_count == 0 {
        return None;
    }

    let integrated_energy = gated_sum / gated_count as f64;
    Some(Loudness {
        lufs: lufs_for_energy(integrated_energy) as f32,
        peak,
    })
}

fn lufs_for_energy(energy: f64) -> f64 {
    LOUDNESS_OFFSET + 10.0 * energy.max(1e-20).log10()
}

fn energy_for_lufs(lufs: f64) -> f64 {
    10f64.powf((lufs - LOUDNESS_OFFSET) / 10.0)
}

#[derive(Debug, Clone, Copy)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    fn new(b: [f64; 3], a: [f64; 2]) -> Self {
        Self {
            b0: b[0] as f32,
            b1: b[1] as f32,
            b2: b[2] as f32,
            a1: a[0] as f32,
            a2: a[1] as f32,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn process(&mut self, input: f32) -> f32 {
        let output = self.b0 * input + self.z1;
        self.z1 = self.b1 * input - self.a1 * output + self.z2;
        self.z2 = self.b2 * input - self.a2 * output;
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_short_input() {
        let mut analyzer = EbuR128::new();
        analyzer.add_interleaved(&vec![0.0; 48_000]);
        assert!(analyzer.finish().is_none());
    }

    #[test]
    fn measures_a_steady_sine() {
        let mut analyzer = EbuR128::new();
        let mut samples = Vec::new();
        let amplitude = 0.1f32;
        let frequency = 1000.0f32;

        for frame in 0..(SAMPLE_RATE * 3) {
            let value = amplitude
                * (2.0 * std::f32::consts::PI * frequency * frame as f32 / SAMPLE_RATE as f32)
                    .sin();
            samples.push(value);
            samples.push(value);
        }

        analyzer.add_interleaved(&samples);
        let loudness = analyzer.finish().expect("loudness");
        assert!(loudness.lufs.is_finite());
        assert!((-30.0..=-10.0).contains(&loudness.lufs));
        assert!(loudness.peak >= amplitude);
    }

    #[test]
    fn integrated_loudness_matches_the_two_gate_reference() {
        // Reference implementation of the two-stage EBU R128 gating used by
        // `integrated_from_blocks`, kept explicit in the test.
        let blocks = [1e-9, 1e-4, 3e-4, 2e-4, 4.5e-4, 1e-8];
        let absolute_gate = energy_for_lufs(ABSOLUTE_GATE_LUFS);
        let absolute: Vec<f64> = blocks
            .into_iter()
            .filter(|energy| *energy > absolute_gate)
            .collect();
        let ungated = absolute.iter().sum::<f64>() / absolute.len() as f64;
        let relative_gate = energy_for_lufs(lufs_for_energy(ungated) + RELATIVE_GATE_LU);
        let gated: Vec<f64> = absolute
            .into_iter()
            .filter(|energy| *energy > relative_gate)
            .collect();
        let expected = lufs_for_energy(gated.iter().sum::<f64>() / gated.len() as f64) as f32;

        let actual = integrated_from_blocks(&blocks, 0.5).expect("integrated loudness");
        assert!((actual.lufs - expected).abs() < 1e-6);
        assert_eq!(actual.peak, 0.5);
        assert!(integrated_from_blocks(&[0.0, 1e-12], 0.5).is_none());
    }

    #[test]
    fn k_weighting_is_finite() {
        let mut analyzer = EbuR128::new();
        analyzer.add_interleaved(&vec![0.5; 48_000 * 2]);
        let loudness = analyzer.finish().expect("loudness");
        assert!(loudness.lufs.is_finite());
    }
}
