use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};

const TARGET_RATE: u32 = 48_000;

/// Sinc parameters. The tap count sets the filter quality; the interpolation
/// type only walks *between* the precomputed phases, and at 256 phases linear
/// interpolation is already far below the filter's own error while costing half
/// of cubic. That matters: this runs for every track, at every rate.
fn parameters() -> SincInterpolationParameters {
    SincInterpolationParameters {
        sinc_len: 128,
        f_cutoff: 0.95,
        interpolation: SincInterpolationType::Linear,
        oversampling_factor: 256,
        window: WindowFunction::BlackmanHarris2,
    }
}
const CHUNK_SIZE: usize = 1024;
const CHANNELS: usize = 2;

pub struct StreamResampler {
    inner: Option<SincFixedIn<f32>>,
    pending: [Vec<f32>; CHANNELS],
}

impl StreamResampler {
    /// Resamples `source_rate` to the fixed 48 kHz pipeline.
    pub fn new(source_rate: u32) -> Self {
        Self::new_to(source_rate, TARGET_RATE)
    }

    /// Resamples `source_rate` to `target_rate`.
    pub fn new_to(source_rate: u32, target_rate: u32) -> Self {
        let pending = [Vec::new(), Vec::new()];

        if source_rate == 0 || source_rate == target_rate {
            return Self {
                inner: None,
                pending,
            };
        }

        let parameters = parameters();

        let ratio = target_rate as f64 / source_rate as f64;
        let inner = SincFixedIn::<f32>::new(ratio, 1.0, parameters, CHUNK_SIZE, CHANNELS).ok();

        if inner.is_none() {
            tracing::warn!("failed to create rubato resampler for {source_rate} Hz");
        }

        Self { inner, pending }
    }

    pub fn push(&mut self, stereo: &[f32]) -> Vec<f32> {
        let Some(inner) = &mut self.inner else {
            return stereo.to_vec();
        };

        for frame in stereo.as_chunks::<CHANNELS>().0 {
            self.pending[0].push(frame[0]);
            self.pending[1].push(frame[1]);
        }

        let mut output = Vec::new();

        loop {
            let needed = inner.input_frames_next();
            if self.pending[0].len() < needed {
                break;
            }

            let input = [
                self.pending[0][..needed].to_vec(),
                self.pending[1][..needed].to_vec(),
            ];

            self.pending[0].drain(..needed);
            self.pending[1].drain(..needed);

            match inner.process(&input, None) {
                Ok(planar) => interleave(&planar, &mut output),
                Err(error) => {
                    tracing::warn!("rubato resample failed: {error}");
                    break;
                }
            }
        }

        output
    }

    pub fn finish(&mut self) -> Vec<f32> {
        let Some(inner) = &mut self.inner else {
            return Vec::new();
        };

        if self.pending[0].is_empty() {
            return Vec::new();
        }

        let input = [
            std::mem::take(&mut self.pending[0]),
            std::mem::take(&mut self.pending[1]),
        ];
        let mut output = Vec::new();

        match inner.process_partial(Some(&input), None) {
            Ok(planar) => interleave(&planar, &mut output),
            Err(error) => tracing::warn!("rubato flush failed: {error}"),
        }

        output
    }
}

fn interleave(planar: &[Vec<f32>], output: &mut Vec<f32>) {
    let frames = planar.first().map(Vec::len).unwrap_or(0);

    for frame in 0..frames {
        for channel in planar.iter().take(CHANNELS) {
            output.push(channel.get(frame).copied().unwrap_or(0.0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Serial resampling cost. Run with `cargo test -p v1vid-core -- --ignored
    /// resample_realtime` to see it; ignored because a timing test in CI is
    /// noise.
    #[test]
    #[ignore = "timing, run manually"]
    fn resample_realtime_factor() {
        use std::time::Instant;

        for (label, rate) in [("44.1k->48k", 44_100u32), ("176.4k->48k", 176_400)] {
            let mut resampler = StreamResampler::new_to(rate, 48_000);
            let input = vec![0.1f32; rate as usize * CHANNELS];
            let start = Instant::now();
            let output = resampler.push(&input);
            let elapsed = start.elapsed().as_secs_f32();
            println!(
                "{label}: {} frames in {elapsed:.3} s -> {:.1}% of one core",
                output.len() / CHANNELS,
                elapsed * 100.0
            );
        }
    }

    #[test]
    fn resamples_44k_to_48k() {
        let mut resampler = StreamResampler::new(44_100);
        let input = vec![0.1f32; 44_100 * CHANNELS];
        let mut output = resampler.push(&input);
        output.extend(resampler.finish());

        let frames = output.len() / CHANNELS;
        assert!(
            frames.abs_diff(48_000) < 2_000,
            "got {frames} frames for one second"
        );
    }

    #[test]
    fn passes_48k_through() {
        let mut resampler = StreamResampler::new(48_000);
        let input = vec![0.25f32; 256];
        assert_eq!(resampler.push(&input), input);
        assert!(resampler.finish().is_empty());
    }
}
