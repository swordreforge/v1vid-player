//! FIR room-correction impulse responses: WAV/AIFF decoding, offline
//! resampling, frequency response preview and real-time two-stage FFT
//! convolution.
//!
//! The audio callback only moves a pre-built [`ConvolutionRuntime`] into the
//! processor and then calls `process`; file IO, resampling, FFT planning and
//! all allocations happen in [`PreparedIr::from_loaded`] or when a runtime is
//! cloned outside the callback.

use std::f64::consts::PI;
use std::path::Path;
use std::sync::Arc;

use fft_convolver::{TwoStageFFTConvolver, compute_tail_block_size};
use realfft::RealFftPlanner;
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::codecs::audio::well_known::{
    CODEC_ID_PCM_F32BE, CODEC_ID_PCM_F32LE, CODEC_ID_PCM_F64BE, CODEC_ID_PCM_F64LE,
    CODEC_ID_PCM_S16BE, CODEC_ID_PCM_S16LE, CODEC_ID_PCM_S24BE, CODEC_ID_PCM_S24LE,
    CODEC_ID_PCM_S32BE, CODEC_ID_PCM_S32LE,
};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

use super::{ConvolutionChannelMode, IrInfo, IrResponsePoint};

/// Uniform head partition for the two-stage convolver. 256 frames is 5.3 ms
/// at 48 kHz and 1.3 ms at 192 kHz, which is the fixed latency the FIR stage
/// adds on top of the configured pre-delay.
pub(crate) const BLOCK_FRAMES: usize = 256;
/// Ten seconds of IR at the pipeline maximum; the decoder also enforces a
/// hard frame cap so a crafted header cannot allocate unbounded memory.
pub(crate) const MAX_IR_DURATION_MS: u64 = 10_000;
const MIN_IR_RATE: u32 = 8_000;
const MAX_IR_RATE: u32 = 384_000;
const MAX_IR_FRAMES: usize = 4_000_000;
const MAX_IR_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Source files above this are rejected before decoding. The loader only keeps
/// the first two channels (or all four for a 4-channel true-stereo IR), so
/// accepting more channels would only let a hostile header multiply decode
/// work and scratch memory.
const MAX_IR_CHANNELS: usize = 16;
const PREVIEW_POINTS: usize = 64;
const PREVIEW_MIN_HZ: f32 = 20.0;
const PREVIEW_MAX_HZ: f32 = 20_000.0;
const PREVIEW_MAX_FFT: usize = 131_072;
const MAX_PRE_DELAY_MS: f32 = 100.0;

/// A decoded IR file before it is resampled or split into convolver paths.
#[derive(Debug, Clone)]
pub(crate) struct LoadedIr {
    pub path: String,
    pub source_rate: u32,
    pub channels: u8,
    pub frames: usize,
    /// Direct path L -> L. For mono this is the duplicated mono channel; for
    /// a 4-channel true-stereo file this is channel 1 (LL).
    pub left: Vec<f32>,
    /// True-stereo cross path L -> R, from channel 2 of a 4-channel file.
    pub left_to_right: Vec<f32>,
    /// True-stereo cross path R -> L, from channel 3 of a 4-channel file.
    pub right_to_left: Vec<f32>,
    /// Direct path R -> R. For a 4-channel file this is channel 4 (RR).
    pub right: Vec<f32>,
}

impl LoadedIr {
    pub(crate) fn preview_note(&self) -> Option<String> {
        match self.channels {
            1 => Some("mono IR duplicated to L/R direct paths".into()),
            2 => None,
            4 => Some("4-channel IR mapped in file order to true-stereo LL/LR/RL/RR paths".into()),
            channels => Some(format!(
                "{channels}-channel IR: only the first two channels are used as L/R direct paths"
            )),
        }
    }
}

/// Immutable metadata shared by every clone of a prepared IR.
#[derive(Debug, Clone)]
pub(crate) struct IrMeta {
    pub info: IrInfo,
    pub peak: f32,
    pub block_frames: u32,
}

/// Precomputed IR convolvers. `Arc<IrMeta>` stays shared; the convolvers are
/// stateful and therefore cloned for each runtime instance outside callbacks.
#[derive(Clone)]
pub(crate) struct PreparedIr {
    pub id: u64,
    pub meta: Arc<IrMeta>,
    convolvers: [TwoStageFFTConvolver<f32>; 4],
}

impl PreparedIr {
    pub(crate) fn info(&self) -> &IrInfo {
        &self.meta.info
    }

    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    pub(crate) fn path(&self) -> &str {
        &self.meta.info.path
    }

    pub(crate) fn stream_rate(&self) -> u32 {
        self.meta.info.stream_rate
    }

    pub(crate) fn with_id(mut self, id: u64) -> Self {
        self.id = id;
        self
    }

    pub(crate) fn new_from_loaded(loaded: &LoadedIr, stream_rate: u32) -> Result<Self, String> {
        let source_left = resample_channel(&loaded.left, loaded.source_rate, stream_rate);
        let source_lr = resample_channel(&loaded.left_to_right, loaded.source_rate, stream_rate);
        let source_rl = resample_channel(&loaded.right_to_left, loaded.source_rate, stream_rate);
        let source_right = resample_channel(&loaded.right, loaded.source_rate, stream_rate);
        if source_left.is_empty() {
            return Err("impulse response is empty after resampling".into());
        }
        let mut left = source_left;
        let mut left_to_right = source_lr;
        let mut right_to_left = source_rl;
        let mut right = source_right;
        let peak = peak_amplitude(&[
            left.as_slice(),
            left_to_right.as_slice(),
            right_to_left.as_slice(),
            right.as_slice(),
        ]);
        if !peak.is_finite() || peak <= 1e-12 {
            return Err("impulse response is silent or contains non-finite samples".into());
        }

        // Mono/2-channel files feed the direct paths (LL/RR); a 4-channel
        // file fills all four true-stereo paths in file order LL, LR, RL, RR.
        let paths = [
            left.as_slice(),
            left_to_right.as_slice(),
            right_to_left.as_slice(),
            right.as_slice(),
        ];
        let info = IrInfo {
            path: loaded.path.clone(),
            sample_rate: loaded.source_rate,
            stream_rate,
            channels: loaded.channels,
            frames: loaded.frames,
            duration_ms: frames_to_ms(loaded.frames, loaded.source_rate),
            normalized_peak_gain_db: 20.0 * (1.0 / peak).log10(),
            response: frequency_response(&paths, stream_rate),
            note: loaded.preview_note(),
        };
        let prepared = Self::from_paths(loaded.path.clone(), info, peak, left.len(), paths)?;
        left.clear();
        left_to_right.clear();
        right_to_left.clear();
        right.clear();
        Ok(prepared)
    }

    #[cfg(test)]
    pub(crate) fn from_paths_for_test(
        path: &str,
        stream_rate: u32,
        paths: [Vec<f32>; 4],
    ) -> Result<Self, String> {
        let peak = paths
            .iter()
            .flat_map(|samples| samples.iter())
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()))
            .max(1e-12);
        let info = IrInfo {
            path: path.into(),
            sample_rate: stream_rate,
            stream_rate,
            channels: 2,
            frames: paths[0].len(),
            duration_ms: frames_to_ms(paths[0].len(), stream_rate),
            normalized_peak_gain_db: 20.0 * (1.0 / peak).log10(),
            response: frequency_response(&[&paths[0], &paths[3]], stream_rate),
            note: None,
        };
        let refs = [
            paths[0].as_slice(),
            paths[1].as_slice(),
            paths[2].as_slice(),
            paths[3].as_slice(),
        ];
        Self::from_paths(path.into(), info, peak, paths[0].len(), refs)
    }

    pub(crate) fn from_paths(
        _path: String,
        info: IrInfo,
        peak: f32,
        frames: usize,
        paths: [&[f32]; 4],
    ) -> Result<Self, String> {
        let block_frames = BLOCK_FRAMES as u32;
        let meta = Arc::new(IrMeta {
            info,
            peak,
            block_frames,
        });
        let mut convolvers: [TwoStageFFTConvolver<f32>; 4] =
            std::array::from_fn(|_| TwoStageFFTConvolver::default());
        for (slot, response) in convolvers.iter_mut().zip(paths.iter()) {
            if response.is_empty() {
                continue;
            }
            let tail = compute_tail_block_size(BLOCK_FRAMES, response.len());
            slot.init(BLOCK_FRAMES, tail, response)
                .map_err(|error| format!("cannot prepare convolution: {error}"))?;
        }
        let _ = frames;
        Ok(Self {
            id: 0,
            meta,
            convolvers,
        })
    }
}

/// Mutable convolution state owned by one `SpatialProcessor`.
pub(crate) struct ConvolutionRuntime {
    pub prepared: PreparedIr,
    pub channel_mode: ConvolutionChannelMode,
    pre_delay_left: Vec<f32>,
    pre_delay_right: Vec<f32>,
    pre_delay_cap: usize,
    pre_delay_pos: usize,
    pre_delay_samples: usize,
    dry_left: [f32; BLOCK_FRAMES],
    dry_right: [f32; BLOCK_FRAMES],
    dry_pos: usize,
    input_left: [f32; BLOCK_FRAMES],
    input_right: [f32; BLOCK_FRAMES],
    input_fill: usize,
    output_left: [f32; BLOCK_FRAMES],
    output_right: [f32; BLOCK_FRAMES],
    next_left: [f32; BLOCK_FRAMES],
    next_right: [f32; BLOCK_FRAMES],
    scratch: [f32; BLOCK_FRAMES],
    output_pos: usize,
    output_valid: bool,
}

impl ConvolutionRuntime {
    pub(crate) fn new(prepared: PreparedIr, stream_rate: u32) -> Self {
        let rate = stream_rate.max(1) as f32;
        let cap = ((MAX_PRE_DELAY_MS * rate / 1_000.0).ceil() as usize).max(1) + 1;
        Self {
            prepared,
            channel_mode: ConvolutionChannelMode::TrueStereo,
            pre_delay_left: vec![0.0; cap],
            pre_delay_right: vec![0.0; cap],
            pre_delay_cap: cap,
            pre_delay_pos: 0,
            pre_delay_samples: 0,
            dry_left: [0.0; BLOCK_FRAMES],
            dry_right: [0.0; BLOCK_FRAMES],
            dry_pos: 0,
            input_left: [0.0; BLOCK_FRAMES],
            input_right: [0.0; BLOCK_FRAMES],
            input_fill: 0,
            output_left: [0.0; BLOCK_FRAMES],
            output_right: [0.0; BLOCK_FRAMES],
            next_left: [0.0; BLOCK_FRAMES],
            next_right: [0.0; BLOCK_FRAMES],
            scratch: [0.0; BLOCK_FRAMES],
            output_pos: 0,
            output_valid: false,
        }
    }

    pub(crate) fn id(&self) -> u64 {
        self.prepared.id
    }

    pub(crate) fn normalize_gain(&self) -> f32 {
        if self.prepared.meta.peak > 1e-12 {
            1.0 / self.prepared.meta.peak
        } else {
            1.0
        }
    }

    pub(crate) fn set_channel_mode(&mut self, mode: ConvolutionChannelMode) {
        self.channel_mode = mode;
    }

    pub(crate) fn set_pre_delay_ms(&mut self, delay_ms: f32, stream_rate: f32) {
        let samples = (delay_ms.max(0.0) * stream_rate / 1_000.0).round();
        self.pre_delay_samples = (samples.max(0.0) as usize).min(self.pre_delay_cap - 1);
    }

    pub(crate) fn latency_frames(&self) -> u32 {
        (BLOCK_FRAMES as u32).saturating_add(self.pre_delay_samples as u32)
    }

    pub(crate) fn reset(&mut self) {
        self.pre_delay_left.fill(0.0);
        self.pre_delay_right.fill(0.0);
        self.pre_delay_pos = 0;
        self.dry_left.fill(0.0);
        self.dry_right.fill(0.0);
        self.dry_pos = 0;
        self.input_left.fill(0.0);
        self.input_right.fill(0.0);
        self.input_fill = 0;
        self.output_left.fill(0.0);
        self.output_right.fill(0.0);
        self.next_left.fill(0.0);
        self.next_right.fill(0.0);
        self.scratch.fill(0.0);
        self.output_pos = 0;
        self.output_valid = false;
        for convolver in &mut self.prepared.convolvers {
            convolver.reset();
        }
    }

    /// Returns `(wet_left, wet_right, dry_left, dry_right)`. Wet is delayed by
    /// the block partition plus pre-delay; dry is delayed by the block
    /// partition only, so a dry/wet blend aligns at zero pre-delay.
    #[inline]
    pub(crate) fn process(&mut self, left: f32, right: f32) -> (f32, f32, f32, f32) {
        let wet_left = if self.output_valid {
            self.output_left[self.output_pos]
        } else {
            0.0
        };
        let wet_right = if self.output_valid {
            self.output_right[self.output_pos]
        } else {
            0.0
        };
        if self.output_valid {
            self.output_pos += 1;
            if self.output_pos == BLOCK_FRAMES {
                self.output_valid = false;
                self.output_pos = 0;
            }
        }

        let dry_left = self.dry_left[self.dry_pos];
        let dry_right = self.dry_right[self.dry_pos];
        self.dry_left[self.dry_pos] = left;
        self.dry_right[self.dry_pos] = right;
        self.dry_pos += 1;
        if self.dry_pos == BLOCK_FRAMES {
            self.dry_pos = 0;
        }

        let delay = self.pre_delay_samples;
        let read_index = if self.pre_delay_pos >= delay {
            self.pre_delay_pos - delay
        } else {
            self.pre_delay_pos + self.pre_delay_cap - delay
        };
        self.pre_delay_left[self.pre_delay_pos] = left;
        self.pre_delay_right[self.pre_delay_pos] = right;
        let delayed_left = self.pre_delay_left[read_index];
        let delayed_right = self.pre_delay_right[read_index];
        self.pre_delay_pos += 1;
        if self.pre_delay_pos == self.pre_delay_cap {
            self.pre_delay_pos = 0;
        }

        self.input_left[self.input_fill] = delayed_left;
        self.input_right[self.input_fill] = delayed_right;
        self.input_fill += 1;
        if self.input_fill == BLOCK_FRAMES {
            self.process_block();
            self.input_fill = 0;
            self.output_pos = 0;
            self.output_valid = true;
        }

        (wet_left, wet_right, dry_left, dry_right)
    }

    fn process_block(&mut self) {
        self.next_left.fill(0.0);
        self.next_right.fill(0.0);

        let Self {
            prepared,
            input_left,
            input_right,
            scratch,
            next_left,
            next_right,
            channel_mode,
            ..
        } = self;

        // LL: left input -> left output
        run_convolver(&mut prepared.convolvers[0], input_left, scratch, next_left);
        // LR: left input -> right output (cross, true stereo only)
        if *channel_mode == ConvolutionChannelMode::TrueStereo {
            run_convolver(&mut prepared.convolvers[1], input_left, scratch, next_right);
            run_convolver(&mut prepared.convolvers[2], input_right, scratch, next_left);
        }
        // RR: right input -> right output
        run_convolver(
            &mut prepared.convolvers[3],
            input_right,
            scratch,
            next_right,
        );

        std::mem::swap(&mut self.output_left, &mut self.next_left);
        std::mem::swap(&mut self.output_right, &mut self.next_right);
    }
}

#[inline]
fn run_convolver(
    convolver: &mut TwoStageFFTConvolver<f32>,
    input: &[f32; BLOCK_FRAMES],
    scratch: &mut [f32; BLOCK_FRAMES],
    output: &mut [f32; BLOCK_FRAMES],
) {
    if convolver.process(input, scratch).is_err() {
        scratch.fill(0.0);
    }
    for (out, value) in output.iter_mut().zip(scratch.iter()) {
        *out += *value;
    }
}

pub(crate) fn frames_to_ms(frames: usize, rate: u32) -> f32 {
    if rate == 0 {
        return 0.0;
    }
    frames as f32 * 1_000.0 / rate as f32
}

fn peak_amplitude(paths: &[&[f32]]) -> f32 {
    paths
        .iter()
        .flat_map(|path| path.iter())
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()))
}

fn supported_codec(codec_id: symphonia::core::codecs::audio::AudioCodecId) -> bool {
    matches!(
        codec_id,
        CODEC_ID_PCM_S16LE
            | CODEC_ID_PCM_S16BE
            | CODEC_ID_PCM_S24LE
            | CODEC_ID_PCM_S24BE
            | CODEC_ID_PCM_S32LE
            | CODEC_ID_PCM_S32BE
            | CODEC_ID_PCM_F32LE
            | CODEC_ID_PCM_F32BE
            | CODEC_ID_PCM_F64LE
            | CODEC_ID_PCM_F64BE
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IrFormat {
    Wav,
    Aiff,
}

impl IrFormat {
    fn label(self) -> &'static str {
        match self {
            Self::Wav => "WAV",
            Self::Aiff => "AIFF",
        }
    }

    fn hint_extension(self) -> &'static str {
        match self {
            Self::Wav => "wav",
            Self::Aiff => "aiff",
        }
    }
}

fn ir_format(path: &Path) -> Result<IrFormat, String> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("wav") | Some("wave") => Ok(IrFormat::Wav),
        Some("aif") | Some("aiff") | Some("aifc") => Ok(IrFormat::Aiff),
        Some(other) => Err(format!(
            "unsupported impulse response format .{other}; expected WAV or AIFF"
        )),
        None => Err("impulse response has no file extension; expected .wav or .aiff".into()),
    }
}

/// Loads a WAV or AIFF/AIFF-C impulse response (PCM 16/24/32-bit or 32/64-bit
/// float). Mono is duplicated to L/R; 4-channel files fill LL/LR/RL/RR in file
/// order; any other multichannel count uses the first two channels and adds a
/// preview note.
pub(crate) fn load_ir(path: &Path) -> Result<LoadedIr, String> {
    let format_kind = ir_format(path)?;

    let metadata = std::fs::metadata(path)
        .map_err(|error| format!("cannot open IR {}: {error}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!("IR {} is not a regular file", path.display()));
    }
    if metadata.len() > MAX_IR_FILE_BYTES {
        return Err(format!(
            "IR file is too large ({} bytes; limit {MAX_IR_FILE_BYTES})",
            metadata.len()
        ));
    }

    let file = std::fs::File::open(path)
        .map_err(|error| format!("cannot open IR {}: {error}", path.display()))?;
    let source = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(format_kind.hint_extension());
    let format_label = format_kind.label();
    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            source,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|error| format!("cannot parse {format_label} IR: {error}"))?;

    let track = format
        .default_track(TrackType::Audio)
        .ok_or_else(|| format!("{format_label} IR has no audio track"))?;
    let audio_params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .ok_or_else(|| format!("{format_label} IR has no audio codec parameters"))?;
    let track_id = track.id;

    if !supported_codec(audio_params.codec) {
        return Err(format!(
            "unsupported {format_label} IR codec; expected PCM 16/24/32-bit or 32/64-bit float"
        ));
    }
    let channels = audio_params
        .channels
        .as_ref()
        .map(|channels| channels.count())
        .unwrap_or(0);
    if channels == 0 || channels > MAX_IR_CHANNELS {
        return Err(format!(
            "unsupported {format_label} IR channel count {channels}; expected 1..={MAX_IR_CHANNELS} channels"
        ));
    }
    let source_rate = audio_params
        .sample_rate
        .ok_or_else(|| format!("{format_label} IR has no sample rate"))?;
    if !(MIN_IR_RATE..=MAX_IR_RATE).contains(&source_rate) {
        return Err(format!(
            "IR sample rate {source_rate} Hz is outside {MIN_IR_RATE}..={MAX_IR_RATE} Hz"
        ));
    }
    if let Some(bits) = audio_params.bits_per_sample {
        let valid = match audio_params.sample_format {
            Some(symphonia::core::audio::sample::SampleFormat::F32)
            | Some(symphonia::core::audio::sample::SampleFormat::F64) => bits == 32 || bits == 64,
            _ => matches!(bits, 16 | 24 | 32),
        };
        if !valid {
            return Err(format!(
                "unsupported {format_label} IR sample width {bits}-bit; expected PCM 16/24/32-bit or float 32/64-bit"
            ));
        }
    }

    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(audio_params, &AudioDecoderOptions::default())
        .map_err(|error| format!("cannot create {format_label} IR decoder: {error}"))?;

    let max_frames =
        ((source_rate as u64 * MAX_IR_DURATION_MS / 1_000) as usize).min(MAX_IR_FRAMES);
    let mut left = Vec::new();
    let mut left_to_right = Vec::new();
    let mut right_to_left = Vec::new();
    let mut right = Vec::new();
    let mut total_frames = 0usize;
    let mut scratch: Vec<f32> = Vec::new();

    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(SymphoniaError::IoError(io)) if io.kind() == std::io::ErrorKind::UnexpectedEof => {
                break;
            }
            Err(error) => return Err(format!("cannot read {format_label} IR packet: {error}")),
        };
        if packet.track_id != track_id {
            continue;
        }
        let audio = match decoder.decode(&packet) {
            Ok(audio) => audio,
            Err(SymphoniaError::DecodeError(_)) | Err(SymphoniaError::IoError(_)) => break,
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(error) => return Err(format!("cannot decode {format_label} IR: {error}")),
        };
        let spec = audio.spec();
        if spec.rate() != source_rate || spec.channels().count() != channels {
            return Err(format!("{format_label} IR format changed mid-stream"));
        }
        let sample_count = audio.samples_interleaved();
        if sample_count == 0 {
            continue;
        }
        let frames = sample_count / channels;
        if frames == 0 {
            continue;
        }
        if total_frames.saturating_add(frames) > max_frames {
            return Err(format!(
                "IR is too long: more than {MAX_IR_DURATION_MS} ms at {source_rate} Hz"
            ));
        }
        scratch.resize(sample_count, 0.0);
        audio.copy_to_slice_interleaved(&mut scratch);
        if scratch.iter().any(|sample| !sample.is_finite()) {
            return Err("IR contains non-finite samples".into());
        }
        left.reserve(frames);
        right.reserve(frames);
        match channels {
            1 => {
                left.extend_from_slice(&scratch);
                right.extend_from_slice(&scratch);
            }
            2 => {
                for frame in scratch.as_chunks::<2>().0 {
                    left.push(frame[0]);
                    right.push(frame[1]);
                }
            }
            4 => {
                left_to_right.reserve(frames);
                right_to_left.reserve(frames);
                for frame in scratch.as_chunks::<4>().0 {
                    left.push(frame[0]);
                    left_to_right.push(frame[1]);
                    right_to_left.push(frame[2]);
                    right.push(frame[3]);
                }
            }
            _ => {
                for frame in scratch.chunks_exact(channels) {
                    left.push(frame[0]);
                    right.push(frame[1]);
                }
            }
        }
        total_frames += frames;
    }

    if total_frames == 0 {
        return Err("IR contains no audio samples".into());
    }

    Ok(LoadedIr {
        path: path.to_string_lossy().into_owned(),
        source_rate,
        channels: channels as u8,
        frames: total_frames,
        left,
        left_to_right,
        right_to_left,
        right,
    })
}

/// Normalized average frequency response of one or more prepared IR paths
/// (peak 0 dB). Shared by the FIR room-correction preview and the static HRTF
/// preview in `hrtf.rs`.
pub(crate) fn frequency_response(paths: &[&[f32]], stream_rate: u32) -> Vec<IrResponsePoint> {
    let total = paths.iter().map(|path| path.len()).max().unwrap_or(0);
    if total == 0 || stream_rate == 0 {
        return Vec::new();
    }
    let fft_size = total.next_power_of_two().clamp(2_048, PREVIEW_MAX_FFT);
    let mut planner = RealFftPlanner::<f32>::new();
    let r2c = planner.plan_fft_forward(fft_size);
    let mut input = vec![0.0f32; fft_size];
    let mut spectrum = r2c.make_output_vec();
    let bin_count = spectrum.len();
    let mut power_sum = vec![0.0f32; bin_count];
    let mut active_paths = 0usize;
    for path in paths.iter().filter(|path| !path.is_empty()) {
        input.fill(0.0);
        let take = path.len().min(fft_size);
        input[..take].copy_from_slice(&path[..take]);
        if r2c.process(&mut input, &mut spectrum).is_err() {
            return Vec::new();
        }
        for (sum, bin) in power_sum.iter_mut().zip(spectrum.iter()) {
            *sum += bin.norm_sqr();
        }
        active_paths += 1;
    }
    if active_paths == 0 {
        return Vec::new();
    }

    let max_bin = bin_count.saturating_sub(1);
    let bin_hz = stream_rate as f64 / fft_size as f64;
    let max_hz = PREVIEW_MAX_HZ
        .min(stream_rate as f32 * 0.45)
        .max(PREVIEW_MIN_HZ);
    let mut points = Vec::with_capacity(PREVIEW_POINTS);
    let mut power = Vec::with_capacity(PREVIEW_POINTS);
    for index in 0..PREVIEW_POINTS {
        let fraction = index as f64 / (PREVIEW_POINTS - 1) as f64;
        let freq = PREVIEW_MIN_HZ as f64 * (max_hz as f64 / PREVIEW_MIN_HZ as f64).powf(fraction);
        let position = freq / bin_hz;
        let lower = (position.floor() as usize).min(max_bin);
        let upper = (lower + 1).min(max_bin);
        let mix = (position - lower as f64) as f32;
        let combined = power_sum[lower] * (1.0 - mix) + power_sum[upper] * mix;
        points.push(IrResponsePoint {
            freq_hz: freq as f32,
            gain_db: 0.0,
        });
        power.push(combined);
    }
    let max_power = power.iter().copied().fold(0.0f32, f32::max).max(1e-30);
    for (point, value) in points.iter_mut().zip(power) {
        point.gain_db = (10.0 * (value / max_power).max(1e-12).log10()).clamp(-60.0, 0.0);
    }
    points
}

/// Offline windowed-sinc resampler for IR paths, aligned so an impulse at
/// input sample `k` lands near output sample `k * target / source`.
pub(crate) fn resample_channel(input: &[f32], source_rate: u32, target_rate: u32) -> Vec<f32> {
    if input.is_empty() || source_rate == 0 || target_rate == 0 || source_rate == target_rate {
        return input.to_vec();
    }
    let divisor = gcd(source_rate, target_rate);
    let l = target_rate / divisor;
    let m = source_rate / divisor;
    if l == 0 || l > 4096 {
        return resample_channel_direct(input, source_rate, target_rate);
    }
    let radius = 32usize;
    let taps = radius * 2;
    let fc = 0.5 * 0.95 * (source_rate.min(target_rate) as f64 / source_rate as f64);
    let cutoff = (target_rate.min(source_rate) as f64 / 2.0) * 0.95;
    let _ = cutoff;
    let denominator = bessel_i0(8.6);
    let mut table = vec![0.0f32; l as usize * taps];
    for phase in 0..l {
        let fraction = phase as f64 / l as f64;
        let row = phase as usize * taps;
        for tap in 0..taps {
            let distance = radius as f64 + fraction - tap as f64;
            table[row + tap] = kernel_weight(distance, fc, radius as f64, denominator) as f32;
        }
    }
    let input_len = input.len();
    let output_len =
        (((input_len - 1) as f64 * target_rate as f64 / source_rate as f64).floor() as usize) + 1;
    let mut output = Vec::with_capacity(output_len.max(1));
    let mut position = 0usize;
    for _ in 0..output_len {
        let whole = position / l as usize;
        let phase = (position % l as usize) * taps;
        let start = whole as isize - radius as isize;
        let mut sum = 0.0f64;
        for tap in 0..taps {
            let index = start + tap as isize;
            if index >= 0 && (index as usize) < input_len {
                let weight = table[phase + tap] as f64;
                sum += input[index as usize] as f64 * weight;
            }
        }
        output.push(sum as f32);
        position += m as usize;
    }
    output
}

fn resample_channel_direct(input: &[f32], source_rate: u32, target_rate: u32) -> Vec<f32> {
    let radius = 32usize;
    let taps = radius * 2;
    let fc = 0.5 * 0.95 * (source_rate.min(target_rate) as f64 / source_rate as f64);
    let denominator = bessel_i0(8.6);
    let input_len = input.len();
    let output_len =
        (((input_len - 1) as f64 * target_rate as f64 / source_rate as f64).floor() as usize) + 1;
    let mut output = Vec::with_capacity(output_len.max(1));
    for index in 0..output_len {
        let p = index as f64 * source_rate as f64 / target_rate as f64;
        let start = p.floor() as isize - radius as isize;
        let mut sum = 0.0f64;
        for tap in 0..taps {
            let sample_index = start + tap as isize;
            if sample_index < 0 || sample_index as usize >= input_len {
                continue;
            }
            let distance = p - sample_index as f64;
            let weight = kernel_weight(distance, fc, radius as f64, denominator);
            sum += input[sample_index as usize] as f64 * weight;
        }
        output.push(sum as f32);
    }
    output
}

fn kernel_weight(distance: f64, fc: f64, radius: f64, denominator: f64) -> f64 {
    if distance.abs() >= radius {
        return 0.0;
    }
    let x = 2.0 * fc * distance;
    let sinc = if x.abs() < 1e-9 {
        1.0
    } else {
        (PI * x).sin() / (PI * x)
    };
    let ratio = (distance / radius).clamp(-1.0, 1.0);
    let window = bessel_i0(8.6 * (1.0 - ratio * ratio).max(0.0).sqrt()) / denominator;
    2.0 * fc * sinc * window
}

fn bessel_i0(value: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let squared = value * value / 4.0;
    for order in 1..32 {
        term *= squared / (order * order) as f64;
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

    #[test]
    fn resampling_keeps_an_impulse_at_the_scaled_position() {
        for (source, target) in [(48_000u32, 96_000u32), (44_100, 48_000), (96_000, 48_000)] {
            let mut impulse = vec![0.0f32; source as usize / 10];
            impulse[1_000] = 1.0;
            let output = resample_channel(&impulse, source, target);
            let expected = (1_000.0 * target as f64 / source as f64).round() as usize;
            let peak = output
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
                .unwrap();
            assert!(
                peak.0.abs_diff(expected) <= 1,
                "{source}->{target}: impulse at {} expected {expected}",
                peak.0
            );
            // Downsampling low-passes the impulse, so its peak is lower at
            // the target rate; what matters here is the aligned position and
            // that the resampler did not zero or explode the signal.
            assert!(peak.1.abs() > 0.4, "impulse amplitude {}", peak.1);
        }
    }

    #[test]
    fn resampling_preserves_a_passband_sine() {
        for (source, target) in [(44_100u32, 48_000u32), (96_000, 48_000), (48_000, 96_000)] {
            let frames = source as usize;
            let input: Vec<f32> = (0..frames)
                .map(|index| {
                    0.5 * (2.0 * std::f64::consts::PI * 1_000.0 * index as f64 / source as f64)
                        .sin() as f32
                })
                .collect();
            let output = resample_channel(&input, source, target);
            let skip = target as usize / 10;
            let tail_start = output.len().saturating_sub(target as usize / 5);
            let rms = (output[skip..tail_start]
                .iter()
                .map(|sample| sample * sample)
                .sum::<f32>()
                / (tail_start - skip).max(1) as f32)
                .sqrt();
            let expected = 0.5 / std::f32::consts::SQRT_2;
            assert!(
                (rms - expected).abs() < 0.02,
                "{source}->{target}: rms {rms} expected {expected}"
            );
        }
    }

    #[test]
    fn flat_ir_reports_a_flat_preview() {
        let mut impulse = vec![0.0f32; 4096];
        impulse[0] = 1.0;
        let response = frequency_response(&[&impulse, &impulse], 48_000);
        assert_eq!(response.len(), PREVIEW_POINTS);
        assert!(response.iter().all(|point| point.gain_db.abs() < 0.2));
    }
}
