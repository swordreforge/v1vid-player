//! Sample-rate conversion for the decode pipeline.
//!
//! A rational polyphase resampler: the ratio is reduced to `M / L` (input to
//! output), and every output sample reads `TAPS` input samples with one of `L`
//! coefficient phases. One dot product per output frame, through the same SIMD
//! kernel the DSD decimation uses.
//!
//! This replaced `rubato`'s sinc resampler, which cost 27% of a core on every
//! track at every rate: it evaluates a fractional delay by filtering four
//! phases and interpolating between them, i.e. four dot products per sample for
//! a result this table cannot distinguish (256-phase linear interpolation has
//! the same idea, one level up). The phase table is exact here, so it is one
//! dot product and the ratio has no rounding error.

use std::sync::{Arc, Mutex, OnceLock};

use crate::simd::dot;

const TARGET_RATE: u32 = 48_000;
const CHANNELS: usize = 2;

/// Filter length per phase. With `f_cutoff` at 0.95 of the lower Nyquist this
/// leaves the transition band ~1.4 kHz wide at 44.1 kHz, which is what rubato
/// used and what the band limit of the pipeline assumes.
const TAPS: usize = 128;
/// Stopband target of the Kaiser window (β = 8.6 ≈ -70 dB).
const BETA: f32 = 8.6;
/// Above this the phase table would cost more memory than it is worth; such
/// ratios do not occur between real rates (the worst common pair, 44.1 → 48,
/// needs 160 phases).
const MAX_PHASES: u32 = 4096;
/// Recent rates keep their coefficient table in memory. A track normally uses
/// one rate pair, and rebuilding tens of thousands of `sin`/`bessel` calls per
/// track was pure startup latency.
const MAX_CACHED_TABLES: usize = 16;

pub struct StreamResampler {
    inner: Option<Polyphase>,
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

        let inner = Polyphase::new(source_rate, target_rate);

        if inner.is_none() {
            tracing::warn!("failed to build a resampler for {source_rate} -> {target_rate} Hz");
        }

        Self { inner, pending }
    }

    fn push_frames(&mut self, stereo: &[f32]) -> Option<Vec<f32>> {
        let inner = self.inner.as_mut()?;
        let frames = stereo.len() / CHANNELS;
        self.pending[0].reserve(frames);
        self.pending[1].reserve(frames);

        for frame in stereo.as_chunks::<CHANNELS>().0 {
            self.pending[0].push(frame[0]);
            self.pending[1].push(frame[1]);
        }

        Some(inner.process(&mut self.pending))
    }

    pub fn push(&mut self, stereo: &[f32]) -> Vec<f32> {
        self.push_frames(stereo).unwrap_or_else(|| stereo.to_vec())
    }

    /// Takes ownership of a decoded block so a passthrough resampler (no
    /// usable phase table) does not copy it.
    pub fn push_owned(&mut self, stereo: Vec<f32>) -> Vec<f32> {
        self.push_frames(&stereo).unwrap_or(stereo)
    }

    pub fn finish(&mut self) -> Vec<f32> {
        let Some(inner) = &mut self.inner else {
            return Vec::new();
        };

        inner.flush(&mut self.pending)
    }
}

/// Rational resampler with an exact phase table.
struct Polyphase {
    /// One row of `TAPS` coefficients per phase, oldest sample first.
    table: Arc<[f32]>,
    /// Numerator of the reduced output/input ratio (output += 1 per step).
    step_whole: usize,
    /// Position inside the input stream, in `1 / phases` samples.
    step_phase: u32,
    phases: u32,
    /// Current window: index into the pending slice and the phase to use.
    index: usize,
    phase: u32,
    /// Input frames per output frame, used only to size the output buffer.
    ratio: f64,
}

impl Polyphase {
    fn new(source_rate: u32, target_rate: u32) -> Option<Self> {
        let divisor = gcd(source_rate, target_rate);
        let l = target_rate / divisor; // phases
        let m = source_rate / divisor; // input advance

        if l == 0 || l > MAX_PHASES {
            return None;
        }

        let phases = l;
        let cutoff = 0.95 * (source_rate.min(target_rate) as f32) / 2.0;
        let table = cached_phase_table(source_rate, target_rate, phases, cutoff);

        Some(Self {
            table,
            step_whole: (m / l) as usize,
            step_phase: m % l,
            phases,
            index: 0,
            phase: 0,
            ratio: target_rate as f64 / source_rate as f64,
        })
    }

    fn process(&mut self, pending: &mut [Vec<f32>; CHANNELS]) -> Vec<f32> {
        let available = pending[0].len();
        // Every output reads the window starting at `index`; the last usable
        // start is `available - TAPS`.
        let Some(usable) = available.checked_sub(TAPS) else {
            return Vec::new();
        };

        let mut output =
            Vec::with_capacity(((usable as f64) * self.ratio) as usize * CHANNELS + CHANNELS);

        while self.index <= usable {
            let row = self.phase as usize * TAPS;
            let taps = &self.table[row..row + TAPS];

            output.push(dot(taps, &pending[0][self.index..self.index + TAPS]));
            output.push(dot(taps, &pending[1][self.index..self.index + TAPS]));

            self.advance();
        }

        // Drop what no later output can need; anything before `index` is spent.
        for channel in pending.iter_mut() {
            channel.drain(..self.index);
        }
        self.index = 0;

        output
    }

    /// Consumes the fractional step for one output sample.
    fn advance(&mut self) {
        self.index += self.step_whole;
        self.phase += self.step_phase;

        if self.phase >= self.phases {
            self.phase -= self.phases;
            self.index += 1;
        }
    }

    /// Emits the tail by zero-padding the window, then resets.
    fn flush(&mut self, pending: &mut [Vec<f32>; CHANNELS]) -> Vec<f32> {
        if pending[0].len() <= self.index {
            return Vec::new();
        }

        let mut output = Vec::new();
        let length = pending[0].len();
        self.index = length.saturating_sub(TAPS);
        let mut padded = [vec![0.0f32; TAPS], vec![0.0f32; TAPS]];

        while self.index < length {
            for channel in 0..CHANNELS {
                let start = self.index;
                let take = (length - start).min(TAPS);
                padded[channel][..take].copy_from_slice(&pending[channel][start..start + take]);
                padded[channel][take..].fill(0.0);
            }

            let row = self.phase as usize * TAPS;
            output.push(dot(&self.table[row..row + TAPS], &padded[0]));
            output.push(dot(&self.table[row..row + TAPS], &padded[1]));

            self.advance();
        }

        for channel in pending.iter_mut() {
            channel.clear();
        }
        self.index = 0;
        self.phase = 0;

        output
    }
}

type PhaseTableKey = (u32, u32);
type PhaseTableCache = Mutex<Vec<(PhaseTableKey, Arc<[f32]>)>>;

fn cached_phase_table(source_rate: u32, target_rate: u32, phases: u32, cutoff: f32) -> Arc<[f32]> {
    static CACHE: OnceLock<PhaseTableCache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
    let key = (source_rate, target_rate);

    if let Ok(guard) = cache.lock()
        && let Some((_, table)) = guard.iter().find(|(entry, _)| *entry == key)
    {
        return table.clone();
    }

    let built = Arc::<[f32]>::from(phase_table(source_rate as f32, phases, cutoff));

    if let Ok(mut guard) = cache.lock() {
        if let Some((_, existing)) = guard.iter().find(|(entry, _)| *entry == key) {
            return existing.clone();
        }
        if guard.len() >= MAX_CACHED_TABLES {
            guard.remove(0);
        }
        guard.push((key, built.clone()));
    }

    built
}

/// One `TAPS`-coefficient sinc per phase, each normalised to unit DC gain.
fn phase_table(sample_rate: f32, phases: u32, cutoff: f32) -> Vec<f32> {
    let mut table = vec![0.0f32; TAPS * phases as usize];
    let half = (TAPS - 1) as f32 / 2.0;
    let fc = (cutoff / sample_rate).clamp(0.0, 0.5);
    let denominator = bessel_i0(BETA);

    for phase in 0..phases {
        let offset = phase as f32 / phases as f32;
        let row = phase as usize * TAPS;
        let mut sum = 0.0;

        for tap in 0..TAPS {
            // The window starts one sample before the integer position, so the
            // fractional offset must be subtracted: adding it would sample the
            // impulse backwards and turn a 19 kHz tone into a 23 kHz ghost.
            let distance = tap as f32 - half - offset;
            let argument = 2.0 * std::f32::consts::PI * fc * distance;
            let sinc = if distance.abs() < 1e-6 {
                1.0
            } else {
                argument.sin() / argument
            };

            let ratio = (distance / half).clamp(-1.0, 1.0);
            let window = bessel_i0(BETA * (1.0 - ratio * ratio).max(0.0).sqrt()) / denominator;
            let value = 2.0 * fc * sinc * window;

            table[row + tap] = value;
            sum += value;
        }

        if sum.abs() > f32::EPSILON {
            for tap in 0..TAPS {
                table[row + tap] /= sum;
            }
        }
    }

    table
}

fn bessel_i0(value: f32) -> f32 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let squared = value * value / 4.0;

    for order in 1..24 {
        term *= squared / (order * order) as f32;
        sum += term;
    }

    sum
}

fn gcd(left: u32, right: u32) -> u32 {
    if right == 0 {
        left
    } else {
        gcd(right, left % right)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decode-sized blocks, the way the pipeline pushes.
    const CHUNK_SIZE: usize = 1024;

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
    fn resampler_tables_are_shared_between_tracks() {
        let first = StreamResampler::new_to(44_100, 48_000);
        let second = StreamResampler::new_to(44_100, 48_000);
        let first_table = &first.inner.as_ref().unwrap().table;
        let second_table = &second.inner.as_ref().unwrap().table;
        assert!(Arc::ptr_eq(first_table, second_table));
    }

    #[test]
    fn passes_48k_through() {
        let mut resampler = StreamResampler::new(48_000);
        let input = vec![0.25f32; 256];
        assert_eq!(resampler.push(&input), input);
        assert!(resampler.finish().is_empty());
    }

    /// Level of the coherent `hz` bin of a stereo-interleaved buffer, relative
    /// to a full-scale sine.
    fn tone_db(samples: &[f32], rate: f32, hz: f32) -> f32 {
        let size = samples.len() / CHANNELS;
        let bin = (hz / rate * size as f32).round();
        let mut re = 0.0f32;
        let mut im = 0.0f32;

        for frame in 0..size {
            let angle = -2.0 * std::f32::consts::PI * bin * frame as f32 / size as f32;
            re += samples[frame * CHANNELS] * angle.cos();
            im += samples[frame * CHANNELS] * angle.sin();
        }

        10.0 * (re * re + im * im).max(f32::MIN_POSITIVE).log10()
            - 20.0 * (0.5 * size as f32).log10()
    }

    fn run(rate: u32, target: u32, hz: f32) -> Vec<f32> {
        let mut resampler = StreamResampler::new_to(rate, target);
        let frames = rate as usize;
        let input: Vec<f32> = (0..frames)
            .flat_map(|frame| {
                let value =
                    0.5 * (2.0 * std::f32::consts::PI * hz * frame as f32 / rate as f32).sin();
                [value; CHANNELS]
            })
            .collect();

        // Feed in decode-sized blocks, the way the pipeline does.
        let mut output = Vec::new();
        for block in input.chunks(CHUNK_SIZE * CHANNELS) {
            output.extend(resampler.push(block));
        }
        output.extend(resampler.finish());
        output
    }

    #[test]
    fn the_audio_band_is_flat() {
        for (rate, target) in [(44_100u32, 48_000u32), (176_400, 48_000), (96_000, 48_000)] {
            let size = 32_768;
            let bin = target as f32 / size as f32;
            let low = (1_000.0 / bin).round() * bin;

            let output = run(rate, target, low);
            let window = &output[(output.len() / CHANNELS - size) * CHANNELS..];
            let level = tone_db(window, target as f32, low);

            assert!(
                (level + 6.0).abs() < 0.2,
                "{rate} -> {target}: 1 kHz came through at {level:.2} dBFS"
            );

            // And the top octave, which is where a cheap interpolation loses
            // first: 19 kHz must not droop (the 0.95 cutoff is still ~5 kHz up).
            let high = (19_000.0 / bin).round() * bin;
            let output = run(rate, target, high);
            let window = &output[(output.len() / CHANNELS - size) * CHANNELS..];
            let level = tone_db(window, target as f32, high);

            assert!(
                (level + 6.0).abs() < 0.5,
                "{rate} -> {target}: 19 kHz came through at {level:.2} dBFS"
            );
        }
    }

    #[test]
    fn content_above_the_new_nyquist_is_removed() {
        // 44.1 -> 48 keeps everything; the interesting case is a downsampling
        // ratio: 96 kHz content at 30 kHz must not fold into 18 kHz.
        let mut resampler = StreamResampler::new_to(96_000, 48_000);
        let frames = 96_000;
        let input: Vec<f32> = (0..frames)
            .flat_map(|frame| {
                let value =
                    0.5 * (2.0 * std::f32::consts::PI * 30_000.0 * frame as f32 / 96_000.0).sin();
                [value; CHANNELS]
            })
            .collect();

        let mut output = Vec::new();
        for block in input.chunks(CHUNK_SIZE * CHANNELS) {
            output.extend(resampler.push(block));
        }
        output.extend(resampler.finish());

        let size = 32_768;
        let window = &output[(output.len() / CHANNELS - size) * CHANNELS..];
        let leaked = tone_db(window, 48_000.0, 18_000.0);
        assert!(leaked < -60.0, "30 kHz folded back at {leaked:.1} dBFS");
    }

    /// Cost of the resampler alone. Run with `cargo test -p v1vid-core --
    /// --ignored resample_realtime` whenever the kernel changes.
    #[test]
    #[ignore = "timing, run manually"]
    fn resample_realtime_factor() {
        use std::time::Instant;

        for (label, rate) in [("44.1k->48k", 44_100u32), ("176.4k->48k", 176_400)] {
            let mut resampler = StreamResampler::new_to(rate, 48_000);
            let input = vec![0.1f32; rate as usize * CHANNELS];
            let start = Instant::now();
            let mut output = Vec::new();

            // Decode-sized blocks, so the per-call bookkeeping is included.
            for block in input.chunks(CHUNK_SIZE * CHANNELS) {
                output.extend(resampler.push(block));
            }

            let elapsed = start.elapsed().as_secs_f32();
            println!(
                "{label}: {} frames in {elapsed:.3} s -> {:.1}% of one core",
                output.len() / CHANNELS,
                elapsed * 100.0
            );
        }
    }
}
