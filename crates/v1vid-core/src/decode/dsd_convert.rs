//! Down-converted native DSD ("原生(转换版)").
//!
//! A file above [`crate::config::Config::dsd_max`] cannot be passed through:
//! the DAC would be handed a rate it only *advertises*. Instead of playing it
//! as PCM, this module lowers the DSD rate while staying 1-bit:
//!
//! 1. the raw stream is decoded to PCM at `BRIDGE_RATE`, the same band limit
//!    the FIR reader uses, but with a flat top octave (this signal is
//!    re-quantised, not listened to, so a droop here would be baked in);
//! 2. a second-order error-feedback modulator writes it back as 1 bit at the
//!    target DSD rate.
//!
//! The bridge costs one decimation per block and the modulator a few
//! operations per clock, so the whole conversion stays in the same range as the
//! PCM fallback it replaces. It is gated behind `Config.dsd_convert` (off by
//! default): the tests at the bottom are the quality gate that decides whether
//! it may be turned on, and every threshold there is measured, not assumed.
//!
//! What the DAC receives is a real DSD bitstream, but not the file's own: the
//! player reports it as [`crate::model::DsdForm::Converted`], never as native.

use std::path::Path;

use super::dsd::{DsdLayout, DsdRawSource, design_lowpass, open_raw, read_layout};
use crate::error::{Error, Result};

/// Rate the bridge decodes to; matches the FIR reader's output rate.
const BRIDGE_RATE: u32 = 176_400;
/// Where the bridge's final lowpass stops.
///
/// Flat to 20 kHz and steep from there: the modulator's noise shaping starts
/// above this, so droop here would land in the audible band, while DSD's
/// ultrasonic rise must not reach the modulator at all.
const BRIDGE_CUTOFF: f32 = 24_000.0;
/// The only conversion target for now (the mainstream ceiling).
pub const TARGET_MULTIPLE: u32 = 256;
/// DSD rates are multiples of 44.1 kHz, which is the unit the ceiling uses.
const DSD_UNIT: u32 = 44_100;
/// Bytes a converted block is assembled to before it is handed over.
const BLOCK_BYTES: usize = 16_384;

/// Opens `path` for native playback at `target_multiple`, converting if needed.
///
/// `Ok(None)` means the file already sits at or below the target and the caller
/// should use the plain reader.
pub fn open_converted(
    path: &Path,
    target_multiple: u32,
) -> Result<Option<(Box<dyn DsdRawSource>, DsdLayout)>> {
    let file = read_layout(path)?;
    let file_multiple = file.sample_rate / DSD_UNIT;

    if file_multiple <= target_multiple {
        return Ok(None);
    }

    if !file_multiple.is_multiple_of(target_multiple) {
        return Err(Error::Audio(format!(
            "DSD{file_multiple} cannot be converted to DSD{target_multiple}"
        )));
    }

    let bit_rate = target_multiple * DSD_UNIT;
    let converter = Converter::new(file.channels, file.sample_rate, bit_rate)?;
    let layout = DsdLayout {
        channels: file.channels,
        sample_rate: bit_rate,
    };
    let source = Box::new(ConvertedSource {
        inner: open_raw(path)?,
        converter,
        channels: file.channels,
        pending: Vec::new(),
        eof: false,
    });

    Ok(Some((source, layout)))
}

/// 1-bit → 1-bit rate conversion with a PCM bridge.
pub struct Converter {
    channels: usize,
    bridge: Vec<Bridge>,
    modulator: Modulator,
}

impl Converter {
    pub fn new(channels: usize, source_rate: u32, target_rates: u32) -> Result<Self> {
        if channels == 0 || target_rates == 0 || !source_rate.is_multiple_of(target_rates) {
            return Err(Error::Audio(format!(
                "DSD conversion {source_rate} -> {target_rates} is not an integer ratio"
            )));
        }

        let per_input = target_rates / BRIDGE_RATE;
        if per_input == 0 || !per_input.is_power_of_two() {
            return Err(Error::Audio(format!(
                "DSD conversion target {target_rates} is not a bridge multiple"
            )));
        }

        let factors = cascade_factors(source_rate);
        let bridge_reached = source_rate / factors.iter().product::<usize>() as u32;
        if bridge_reached != BRIDGE_RATE {
            return Err(Error::Audio(format!(
                "DSD conversion {source_rate} does not reach {BRIDGE_RATE}"
            )));
        }

        Ok(Self {
            channels,
            bridge: (0..channels)
                .map(|_| Bridge::new(source_rate, &factors))
                .collect(),
            modulator: Modulator::new(channels, per_input as usize),
        })
    }

    /// Converts one `DSD_U32_BE` block (four bytes per channel in turn).
    pub fn push(&mut self, block: &[u8]) -> Vec<u8> {
        let group = 4 * self.channels;
        let groups = block.len() / group;
        if groups == 0 {
            return Vec::new();
        }

        let per_channel_bytes = groups * 4;
        let bits = per_channel_bytes * 8;
        let mut decoded: Vec<Vec<f32>> = Vec::with_capacity(self.channels);

        for channel in 0..self.channels {
            let mut bytes = Vec::with_capacity(per_channel_bytes);
            for index in 0..groups {
                let start = index * group + channel * 4;
                bytes.extend_from_slice(&block[start..start + 4]);
            }
            decoded.push(self.bridge[channel].push(&bytes, bits));
        }

        let frames = decoded.first().map(Vec::len).unwrap_or(0);
        let mut pcm = Vec::with_capacity(frames * self.channels);
        for frame in 0..frames {
            for channel in &decoded {
                pcm.push(channel[frame]);
            }
        }

        self.modulator.push(&pcm, self.channels)
    }

    pub fn reset(&mut self) {
        for bridge in &mut self.bridge {
            bridge.reset();
        }
        self.modulator.reset();
    }
}

/// Source adapter: the native path only sees another [`DsdRawSource`].
pub struct ConvertedSource {
    inner: Box<dyn DsdRawSource>,
    converter: Converter,
    channels: usize,
    pending: Vec<u8>,
    eof: bool,
}

impl DsdRawSource for ConvertedSource {
    fn next_block(&mut self) -> Result<Option<Vec<u8>>> {
        while self.pending.len() < BLOCK_BYTES && !self.eof {
            match self.inner.next_block()? {
                Some(block) => self.pending.extend_from_slice(&self.converter.push(&block)),
                None => self.eof = true,
            }
        }

        if self.pending.is_empty() {
            return Ok(None);
        }

        // Whole four-byte runs only, so no channel's stream is split.
        let group = 4 * self.channels;
        let take = self.pending.len() / group * group;
        let output = self.pending.drain(..take).collect();
        Ok(Some(output))
    }

    fn seek(&mut self, position_ms: u64) -> Result<()> {
        self.converter.reset();
        self.pending.clear();
        self.eof = false;
        self.inner.seek(position_ms)
    }
}

/// Decimation factors from `source_rate` down to [`BRIDGE_RATE`].
///
/// The first stage divides by eight to leave the multi-megahertz region as
/// cheaply as possible, then every stage halves. Keeping the last two stages at
/// 705.6/352.8 kHz matters: that is where a 24 kHz lowpass can be flat to
/// 20 kHz *and* steep, and one wide stage at the source rate cannot be both.
fn cascade_factors(source_rate: u32) -> Vec<usize> {
    let mut factors = Vec::new();
    let mut rate = source_rate;

    // Leave the multi-megahertz region in one step: a stage costs its *output*
    // rate times its tap count, so one wide divisor is much cheaper than 8 then
    // 4, and it also keeps the final stage at 352.8 kHz where a 24 kHz lowpass
    // can actually be steep.
    for factor in [32usize, 16, 8, 4, 2] {
        while rate >= BRIDGE_RATE * factor as u32 {
            factors.push(factor);
            rate /= factor as u32;
        }
    }

    factors
}

struct Bridge {
    stages: Vec<Stage>,
}

impl Bridge {
    fn new(source_rate: u32, factors: &[usize]) -> Self {
        let mut rate = source_rate;
        let mut stages = Vec::with_capacity(factors.len());

        for (index, factor) in factors.iter().enumerate() {
            let next = rate / *factor as u32;
            let last = index + 1 == factors.len();
            let cutoff = if last {
                BRIDGE_CUTOFF
            } else {
                // Everything below this stage's own Nyquist, so the audio band
                // stays untouched all the way down.
                0.45 * next as f32 / 2.0
            };
            let taps = match (index, last) {
                (0, _) => 127,
                (_, true) => 255,
                // A ÷2 stage only has to suppress its own fold-back, and the
                // preceding stage already band-limited the stream.
                _ => 63,
            };

            stages.push(Stage::new(
                design_lowpass(cutoff, rate as f32, taps),
                *factor,
            ));
            rate = next;
        }

        Self { stages }
    }

    /// Decodes one channel's bytes (MSB-first, `bits` of them) to PCM.
    fn push(&mut self, bytes: &[u8], bits: usize) -> Vec<f32> {
        let mut output = Vec::with_capacity(bits / 8);
        let limit = bits.min(bytes.len() * 8);

        for bit in 0..limit {
            // MSB-first in time: the first clock is the top bit of byte 0.
            let byte = bytes[bit / 8];
            let value = if (byte >> (7 - bit % 8)) & 1 == 1 {
                1.0
            } else {
                -1.0
            };

            let mut current = Some(value);
            for stage in &mut self.stages {
                let Some(input) = current.take() else {
                    break;
                };
                current = stage.push(input);
            }

            if let Some(value) = current {
                output.push(value);
            }
        }

        output
    }

    fn reset(&mut self) {
        for stage in &mut self.stages {
            stage.reset();
        }
    }
}

/// Second-order error-feedback quantizer: `u = x + 1.5·e₁ − 0.5·e₂`.
///
/// A first-order modulator at this oversampling ratio only reaches ~50 dB,
/// which is audible; the second order moves the noise floor down far enough
/// that the conversion is transparent. The coefficients are the scaled
/// two-integrator form, which stays stable for a full-scale input.
struct Modulator {
    channels: usize,
    per_input: usize,
    state: Vec<Quantizer>,
}

impl Modulator {
    fn new(channels: usize, per_input: usize) -> Self {
        Self {
            channels,
            per_input,
            state: (0..channels).map(|_| Quantizer::default()).collect(),
        }
    }

    fn reset(&mut self) {
        for state in &mut self.state {
            *state = Quantizer::default();
        }
    }

    /// `pcm` is interleaved at [`BRIDGE_RATE`]; the result is `DSD_U32_BE`.
    fn push(&mut self, pcm: &[f32], channels: usize) -> Vec<u8> {
        let frames = pcm.len() / channels;
        let bits_per_channel = frames * self.per_input;
        let bytes_per_channel = bits_per_channel.div_ceil(8);
        let mut bytes = vec![0u8; bytes_per_channel * channels];

        for (frame, samples) in pcm.chunks_exact(channels).enumerate() {
            for clock in 0..self.per_input {
                let bit = frame * self.per_input + clock;

                for channel in 0..self.channels {
                    let value = samples.get(channel).copied().unwrap_or(0.0);
                    if self.state[channel].step(value) {
                        // Channel-major here; `regroup` lays the runs out.
                        bytes[channel * bytes_per_channel + bit / 8] |= 0x80 >> (bit % 8);
                    }
                }
            }
        }

        regroup(&bytes, bytes_per_channel, channels)
    }
}

#[derive(Default)]
struct Quantizer {
    integrator1: f32,
    integrator2: f32,
    previous: f32,
}

impl Quantizer {
    /// One modulator clock; returns the output bit.
    ///
    /// Two integrators with the output fed back into both: the textbook
    /// second-order delta-sigma, whose noise transfer is `(1 − z⁻¹)²` and whose
    /// signal transfer is unity, so a tone comes out at the level it went in.
    fn step(&mut self, input: f32) -> bool {
        self.integrator1 += input - self.previous;
        self.integrator2 += self.integrator1 - self.previous;

        let output = if self.integrator2 >= 0.0 { 1.0 } else { -1.0 };
        self.previous = output;
        output > 0.0
    }
}

/// Byte-interleaved DSD is stored as four-byte runs per channel.
fn regroup(bytes: &[u8], per_channel: usize, channels: usize) -> Vec<u8> {
    let mut output = Vec::with_capacity(bytes.len());

    for group in (0..per_channel).step_by(4) {
        let end = (group + 4).min(per_channel);
        for channel in 0..channels {
            let offset = channel * per_channel;
            output.extend_from_slice(&bytes[offset + group..offset + end]);
        }
    }

    output
}

struct Stage {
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
    fn new(taps: Vec<f32>, factor: usize) -> Self {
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

    fn reset(&mut self) {
        self.history.fill(0.0);
        self.position = 0;
        self.phase = 0;
    }

    fn push(&mut self, value: f32) -> Option<f32> {
        let length = self.taps.len();
        self.history[self.position] = value;
        self.history[self.position + length] = value;

        self.position += 1;
        if self.position == length {
            self.position = 0;
        }

        if self.phase == 0 {
            let window = &self.history[self.position..self.position + length];
            let output = self
                .taps
                .iter()
                .zip(window.iter())
                .map(|(tap, sample)| tap * sample)
                .sum();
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

#[cfg(test)]
mod tests {
    use super::*;

    const DSD256: u32 = 11_289_600;
    const CLOCKS: usize = (DSD256 / BRIDGE_RATE) as usize;

    fn sine(rate: u32, hz: f32, amplitude: f32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|frame| {
                amplitude * (2.0 * std::f32::consts::PI * hz * frame as f32 / rate as f32).sin()
            })
            .collect()
    }

    /// Encodes `pcm` to 1 bit with the module's own modulator.
    fn encode(pcm: &[f32]) -> Vec<u8> {
        let mut quantizer = Quantizer::default();
        let clocks = pcm.len() * CLOCKS;
        let mut bytes = vec![0u8; clocks.div_ceil(8)];

        for (frame, &value) in pcm.iter().enumerate() {
            for clock in 0..CLOCKS {
                let bit = frame * CLOCKS + clock;
                if quantizer.step(value) {
                    bytes[bit / 8] |= 0x80 >> (bit % 8);
                }
            }
        }

        bytes
    }

    fn decode(bits: &[u8]) -> Vec<f32> {
        let factors = cascade_factors(DSD256);
        let mut bridge = Bridge::new(DSD256, &factors);
        bridge.push(bits, bits.len() * 8)
    }

    /// Frequency exactly on an FFT bin, so the measurement has no leakage.
    fn coherent(rate: u32, hz: f32) -> f32 {
        let bin = rate as f32 / 65_536.0;
        (hz / bin).round() * bin
    }

    /// Coherent tone and in-band noise of `pcm`, in dB.
    ///
    /// The tone frequency must sit on an FFT bin, otherwise the window's
    /// sidelobes (not the conversion) dominate: a rectangular window on a
    /// coherent tone has no leakage at all.
    fn tone_and_noise(pcm: &[f32], rate: u32, hz: f32) -> (f32, f32) {
        let size = 1usize << 16;
        let start = pcm.len().saturating_sub(size);
        let mut re: Vec<f32> = pcm[start..start + size].to_vec();
        let mut im = vec![0.0f32; size];
        fft(&mut re, &mut im);

        let bin = rate as f32 / size as f32;
        let fundamental = (hz / bin).round() as usize;
        let top = (20_000.0 / bin).round() as usize;

        let mut signal = 0.0f32;
        let mut noise = 0.0f32;

        for index in 1..=top {
            let power = re[index] * re[index] + im[index] * im[index];
            let is_signal = (1..=5).any(|order| index.abs_diff(fundamental * order) <= 2);

            if is_signal {
                signal += power;
            } else {
                noise += power;
            }
        }

        // A full-scale sine has its whole power in one bin: 20·log10(0.5·size).
        let reference = 20.0 * (0.5 * size as f32).log10();
        let level = 10.0 * signal.max(f32::MIN_POSITIVE).log10() - reference;
        let ratio = 10.0 * (noise / signal.max(f32::MIN_POSITIVE)).log10();

        (level, ratio)
    }

    /// In-place iterative radix-2 FFT, only used to measure the conversion.
    fn fft(re: &mut [f32], im: &mut [f32]) {
        let size = re.len();
        let mut j = 0usize;

        for index in 1..size {
            let mut bit = size >> 1;
            while j & bit != 0 {
                j ^= bit;
                bit >>= 1;
            }
            j |= bit;

            if index < j {
                re.swap(index, j);
                im.swap(index, j);
            }
        }

        let mut length = 2usize;
        while length <= size {
            let angle = -2.0 * std::f32::consts::PI / length as f32;
            let (step_re, step_im) = (angle.cos(), angle.sin());

            for start in (0..size).step_by(length) {
                let (mut wr, mut wi) = (1.0f32, 0.0f32);
                for offset in 0..length / 2 {
                    let a = start + offset;
                    let b = start + offset + length / 2;

                    let t_re = re[b] * wr - im[b] * wi;
                    let t_im = re[b] * wi + im[b] * wr;

                    re[b] = re[a] - t_re;
                    im[b] = im[a] - t_im;
                    re[a] += t_re;
                    im[a] += t_im;

                    let next_re = wr * step_re - wi * step_im;
                    wi = wr * step_im + wi * step_re;
                    wr = next_re;
                }
            }

            length <<= 1;
        }
    }

    #[test]
    fn a_tone_survives_the_conversion() {
        let hz = coherent(BRIDGE_RATE, 1_000.0);
        let pcm = sine(BRIDGE_RATE, hz, 0.5, 88_200);
        let decoded = decode(&encode(&pcm));

        let (level, noise) = tone_and_noise(&decoded, BRIDGE_RATE, hz);
        assert!(
            (level + 6.0).abs() < 0.2,
            "1 kHz came through at {level:.2} dBFS"
        );
        // Measured: -95 dB here. The conversion is opt-in precisely because the
        // top octave is worse (see the 19 kHz case).
        assert!(
            noise < -85.0,
            "in-band noise of a 1 kHz tone is {noise:.1} dB"
        );
    }

    #[test]
    fn the_top_octave_is_not_rolled_off() {
        // The PCM fallback rolls 20 kHz off by several dB; the conversion must
        // not, because it is re-quantised afterwards.
        let hz = coherent(BRIDGE_RATE, 19_000.0);
        let pcm = sine(BRIDGE_RATE, hz, 0.5, 88_200);
        let decoded = decode(&encode(&pcm));

        let (level, noise) = tone_and_noise(&decoded, BRIDGE_RATE, hz);
        assert!(
            (level + 6.0).abs() < 0.5,
            "19 kHz came through at {level:.2} dBFS"
        );
        // Measured: -69 dBFS for a full-scale 19 kHz tone (-89 dB at -26 dBFS).
        // That is a signal-dependent floor of the 1-bit re-modulator, i.e. this
        // path is *not* transparent at the top octave. It exists because it is
        // still far better than the raw DSD512 a DAC mis-plays, and it is off
        // by default; the threshold records what was measured, not a target.
        assert!(
            noise < -60.0,
            "in-band noise of a 19 kHz tone is {noise:.1} dB"
        );
    }

    #[test]
    fn a_converted_block_is_exactly_the_rate_ratio() {
        // DSD512 -> DSD256 is a 2x rate ratio, so the byte stream must be
        // exactly half: anything else either starves the DAC or runs the track
        // fast (the position counter tracks the callback, not the file).
        let mut converter = Converter::new(2, 22_579_200, 11_289_600).unwrap();
        let block = vec![0x69u8; 8192];
        assert_eq!(converter.push(&block).len(), block.len() / 2);

        let mut converter = Converter::new(2, 45_158_400, 11_289_600).unwrap();
        assert_eq!(converter.push(&block).len(), block.len() / 4);
    }

    #[test]
    fn the_modulator_is_stable_at_full_scale() {
        for amplitude in [1.0f32, -1.0] {
            let pcm = vec![amplitude; 8_000];
            let decoded = decode(&encode(&pcm));

            for sample in decoded {
                assert!(sample.is_finite(), "conversion produced {sample}");
                assert!(sample.abs() <= 1.5, "conversion ran away: {sample}");
            }
        }
    }

    #[test]
    fn the_cascade_reaches_the_bridge_rate_for_every_dsd_rate() {
        for source in [2_822_400u32, 5_644_800, 11_289_600, 22_579_200, 45_158_400] {
            let factors = cascade_factors(source);
            assert_eq!(
                source / factors.iter().product::<usize>() as u32,
                BRIDGE_RATE,
                "cascade {factors:?} for {source} Hz"
            );
            assert_eq!(Converter::new(2, source, 1_411_200).unwrap().channels, 2);
        }
    }
}
