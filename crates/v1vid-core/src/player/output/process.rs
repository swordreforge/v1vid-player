//! Backend-neutral PCM block processing.
//!
//! Every output backend pulls interleaved f32 from the ring and needs the same
//! flush, pause, bit-perfect bypass, EQ, crossfeed, loudness and limiter chain.
//! Keeping it here means a backend only owns its stream and its byte layout.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};

use crate::eq::{EqControl, EqProcessor, soft_limit};
use crate::equal_loudness::{EqualLoudness, EqualLoudnessControl};
use crate::model::AudioMode;
use crate::spatial::{SpatialControl, SpatialProcessor};

/// Values shared between the engine, the UI and the audio thread.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) struct AudioControl {
    pub(crate) paused: Arc<AtomicBool>,
    pub(crate) volume: Arc<AtomicU32>,
    pub(crate) position: Arc<AtomicU64>,
    pub(crate) flush_epoch: Arc<AtomicU64>,
    pub(crate) flush_ack: Arc<AtomicU64>,
    pub(crate) native_active: Arc<AtomicBool>,
    pub(crate) level: Arc<AtomicU32>,
    pub(crate) pcm_connected: Arc<AtomicBool>,
    pub(crate) eq: Arc<EqControl>,
    pub(crate) spatial: Arc<SpatialControl>,
    pub(crate) equal_loudness: Arc<EqualLoudnessControl>,
    pub(crate) audio_mode: Arc<AtomicU8>,
    /// A DoP stream is active: its 24-bit words must not be touched.
    pub(crate) dop_active: Arc<AtomicBool>,
    /// The backend really opened an exclusive stream. Windows reports
    /// bit-perfect only when this is set; a shared fallback keeps the DSP
    /// bypass but is not bit-exact.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) exclusive_active: Arc<AtomicBool>,
    pub(crate) requested_rate: Arc<AtomicU32>,
    pub(crate) stream_rate: Arc<AtomicU32>,
    pub(crate) output_epoch: Arc<AtomicU64>,
    /// Significant bits of the track feeding the ring, for exclusive formats.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) source_bits: Arc<AtomicU8>,
    /// Backend-specific fallback reason shown next to the player status.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) backend_note: Arc<Mutex<Option<String>>>,
    /// Bumped when the backend must rebuild even if the rate did not change
    /// (DoP changes the client format at the same rate).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) format_epoch: Arc<AtomicU64>,
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) format_ack: Arc<AtomicU64>,
}

/// DSP state for one stream.
///
/// The backend owns the ring consumer and the output buffer. `process` fills a
/// block through a callback so PipeWire can write bytes and WASAPI can write
/// its native sample format without sharing an unsafe slice cast.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) struct Processor {
    consumer: rtrb::Consumer<f32>,
    paused: Arc<AtomicBool>,
    volume: Arc<AtomicU32>,
    position: Arc<AtomicU64>,
    flush_epoch: Arc<AtomicU64>,
    flush_ack: Arc<AtomicU64>,
    level: Arc<AtomicU32>,
    audio_mode: Arc<AtomicU8>,
    dop_active: Arc<AtomicBool>,
    stream_rate: Arc<AtomicU32>,
    eq: EqProcessor,
    eq_control: Arc<EqControl>,
    seen_eq_version: u64,
    seen_eq_rate: f32,
    spatial: SpatialProcessor,
    spatial_control: Arc<SpatialControl>,
    seen_spatial_version: u64,
    seen_spatial_rate: f32,
    equal_loudness: EqualLoudness,
    equal_loudness_control: Arc<EqualLoudnessControl>,
    seen_epoch: u64,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
impl Processor {
    pub(crate) fn new(consumer: rtrb::Consumer<f32>, control: &AudioControl) -> Self {
        let stream_rate = control.stream_rate.load(Ordering::Relaxed).max(1) as f32;
        let mut processor = Self {
            consumer,
            paused: control.paused.clone(),
            volume: control.volume.clone(),
            position: control.position.clone(),
            flush_epoch: control.flush_epoch.clone(),
            flush_ack: control.flush_ack.clone(),
            level: control.level.clone(),
            audio_mode: control.audio_mode.clone(),
            dop_active: control.dop_active.clone(),
            stream_rate: control.stream_rate.clone(),
            eq: EqProcessor::default(),
            eq_control: control.eq.clone(),
            seen_eq_version: 0,
            seen_eq_rate: 0.0,
            spatial: SpatialProcessor::default(),
            spatial_control: control.spatial.clone(),
            seen_spatial_version: 0,
            seen_spatial_rate: 0.0,
            equal_loudness: EqualLoudness::default(),
            equal_loudness_control: control.equal_loudness.clone(),
            seen_epoch: 0,
        };
        if let Some(initial) = control.spatial.initial_runtime(stream_rate) {
            let convolution = initial.convolution;
            let hrtf = initial.hrtf;
            let (conv_prepared, conv_runtime) = match convolution {
                Some(runtime) => (Some(runtime.prepared), Some(runtime.runtime)),
                None => (None, None),
            };
            let (hrtf_prepared, hrtf_runtime) = match hrtf {
                Some(runtime) => (Some(runtime.prepared), Some(runtime.runtime)),
                None => (None, None),
            };
            processor.spatial.set_preset_with_runtimes(
                &initial.preset,
                conv_prepared.as_deref(),
                conv_runtime,
                hrtf_prepared.as_deref(),
                hrtf_runtime,
                stream_rate,
            );
            processor.seen_spatial_version = control.spatial.current_version();
            processor.seen_spatial_rate = stream_rate;
        }
        processor
    }

    /// Clears the filters and reports silence. The native-DSD path calls this
    /// instead of `process` so it does not read the ring or move the position.
    pub(crate) fn native_silence(&mut self) {
        self.eq.reset();
        self.spatial.reset();
        self.equal_loudness.reset();
        self.level.store(0.0f32.to_bits(), Ordering::Relaxed);
    }

    /// Pulls `frames` stereo frames, applies the chain, and hands each frame to
    /// `write`. Underruns become silence and still advance the position, which
    /// is what the PipeWire callback did.
    pub(crate) fn process(&mut self, frames: usize, mut write: impl FnMut(usize, f32, f32)) {
        let epoch = self.flush_epoch.load(Ordering::Acquire);
        if epoch != self.seen_epoch {
            while self.consumer.pop().is_ok() {}
            self.eq.reset();
            self.spatial.reset();
            self.equal_loudness.reset();
            self.seen_epoch = epoch;
            self.flush_ack.store(epoch, Ordering::Release);
        }

        let paused = self.paused.load(Ordering::Relaxed);
        if paused {
            for frame in 0..frames {
                write(frame, 0.0, 0.0);
            }
            self.level.store(0.0f32.to_bits(), Ordering::Relaxed);
            return;
        }

        // Bit-perfect output must not modify the samples at all, and a DoP
        // stream is DSD data wearing a 24-bit PCM costume: any gain or filter
        // would destroy the markers.
        let bitperfect =
            AudioMode::from_u8(self.audio_mode.load(Ordering::Relaxed)) == AudioMode::Bitperfect;
        let dop = self.dop_active.load(Ordering::Relaxed);
        let bypass = bitperfect || dop;
        // `follow` reconnects at the track rate without bumping the preset
        // version, so pass the connected rate and let `apply` rebuild.
        let sample_rate = self.stream_rate.load(Ordering::Relaxed).max(1) as f32;
        self.eq_control.apply(
            &mut self.eq,
            &mut self.seen_eq_version,
            sample_rate,
            &mut self.seen_eq_rate,
        );
        self.spatial_control.apply(
            &mut self.spatial,
            &mut self.seen_spatial_version,
            sample_rate,
            &mut self.seen_spatial_rate,
        );

        if bypass {
            // Bit-perfect and DoP must not touch the samples, including the
            // spatial and loudness shelves' state.
            self.spatial.reset();
            self.equal_loudness.reset();
            let mut peak = 0.0f32;
            for frame in 0..frames {
                let left = self.consumer.pop().unwrap_or(0.0);
                let right = self.consumer.pop().unwrap_or(0.0);
                if !dop {
                    peak = peak.max(left.abs()).max(right.abs());
                }
                write(frame, left, right);
            }
            // DoP words are tiny marker-bearing samples, not audio levels: a
            // meter driven by them would sit at a constant ~5% and mean nothing.
            self.level
                .store(if dop { 0.0 } else { peak }.to_bits(), Ordering::Relaxed);
            self.position.fetch_add(frames as u64, Ordering::Relaxed);
            return;
        }

        let gain = f32::from_bits(self.volume.load(Ordering::Relaxed));
        self.equal_loudness_control
            .apply(&mut self.equal_loudness, sample_rate, gain);
        let eq_enabled = self.eq_control.enabled();
        let spatial_enabled = self.spatial_control.enabled();
        // The processor stays active while it fades out after the switch is
        // turned off; `process` becomes a passthrough once it settles.
        let loudness_enabled = self.equal_loudness.active();
        let effects_enabled = eq_enabled || spatial_enabled || loudness_enabled;

        let mut peak = 0.0f32;
        for frame in 0..frames {
            let left = self.consumer.pop().unwrap_or(0.0);
            let right = self.consumer.pop().unwrap_or(0.0);
            let (left, right) = if eq_enabled {
                self.eq.process(left, right)
            } else {
                (left, right)
            };
            let (left, right) = if spatial_enabled {
                self.spatial.process(left, right)
            } else {
                (left, right)
            };
            let (left, right) = if loudness_enabled {
                self.equal_loudness.process(left, right)
            } else {
                (left, right)
            };
            let (left, right) = if effects_enabled {
                (soft_limit(left * gain), soft_limit(right * gain))
            } else {
                (
                    (left * gain).clamp(-1.0, 1.0),
                    (right * gain).clamp(-1.0, 1.0),
                )
            };

            peak = peak.max(left.abs()).max(right.abs());
            write(frame, left, right);
        }

        self.level.store(peak.to_bits(), Ordering::Relaxed);
        self.position.fetch_add(frames as u64, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eq::EqPreset;
    use crate::equal_loudness::EqualLoudnessConfig;
    use crate::spatial::{
        ConvolutionChannelMode, ConvolutionConfig, LoadedIr, PreparedIr, SpatialPreset,
    };

    fn control() -> AudioControl {
        AudioControl {
            paused: Arc::new(AtomicBool::new(false)),
            volume: Arc::new(AtomicU32::new(1.0f32.to_bits())),
            position: Arc::new(AtomicU64::new(0)),
            flush_epoch: Arc::new(AtomicU64::new(0)),
            flush_ack: Arc::new(AtomicU64::new(0)),
            native_active: Arc::new(AtomicBool::new(false)),
            level: Arc::new(AtomicU32::new(0)),
            pcm_connected: Arc::new(AtomicBool::new(true)),
            eq: Arc::new(EqControl::new(EqPreset::default())),
            spatial: Arc::new(SpatialControl::new(SpatialPreset::default())),
            equal_loudness: Arc::new(EqualLoudnessControl::new(EqualLoudnessConfig::default())),
            audio_mode: Arc::new(AtomicU8::new(AudioMode::Fixed48.as_u8())),
            dop_active: Arc::new(AtomicBool::new(false)),
            exclusive_active: Arc::new(AtomicBool::new(false)),
            requested_rate: Arc::new(AtomicU32::new(48_000)),
            stream_rate: Arc::new(AtomicU32::new(48_000)),
            output_epoch: Arc::new(AtomicU64::new(0)),
            source_bits: Arc::new(AtomicU8::new(24)),
            backend_note: Arc::new(Mutex::new(None)),
            format_epoch: Arc::new(AtomicU64::new(0)),
            format_ack: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Runs one block and returns the written frames plus the processor.
    fn run(
        control: &AudioControl,
        samples: &[(f32, f32)],
        frames: usize,
    ) -> (Vec<(f32, f32)>, Processor) {
        let (mut producer, consumer) = rtrb::RingBuffer::new(samples.len() * 2 + 2);
        for (left, right) in samples {
            producer.push(*left).unwrap();
            producer.push(*right).unwrap();
        }

        let mut processor = Processor::new(consumer, control);
        let mut out = vec![(0.0, 0.0); frames];
        processor.process(frames, |frame, left, right| out[frame] = (left, right));
        (out, processor)
    }

    #[test]
    fn bitperfect_bypasses_volume_and_effects() {
        let control = control();
        control
            .audio_mode
            .store(AudioMode::Bitperfect.as_u8(), Ordering::Relaxed);
        control.volume.store(0.25f32.to_bits(), Ordering::Relaxed);

        let (out, _) = run(&control, &[(1.0, -1.0)], 1);

        assert_eq!(out[0], (1.0, -1.0));
    }

    #[test]
    fn bitperfect_keeps_samples_outside_unit_range_untouched() {
        let control = control();
        control
            .audio_mode
            .store(AudioMode::Bitperfect.as_u8(), Ordering::Relaxed);
        control.volume.store(0.25f32.to_bits(), Ordering::Relaxed);

        let (out, _) = run(&control, &[(2.0, -1.5)], 1);

        assert_eq!(out[0], (2.0, -1.5));
    }

    #[test]
    fn dop_bypasses_volume_like_bitperfect() {
        let control = control();
        control.dop_active.store(true, Ordering::Relaxed);
        control.volume.store(0.25f32.to_bits(), Ordering::Relaxed);

        let (out, _) = run(&control, &[(0.046875, -0.046875)], 1);

        assert_eq!(out[0], (0.046875, -0.046875));
        assert_eq!(f32::from_bits(control.level.load(Ordering::Relaxed)), 0.0);
    }

    #[test]
    fn software_volume_scales_the_block() {
        let control = control();
        control.volume.store(0.5f32.to_bits(), Ordering::Relaxed);

        let (out, _) = run(&control, &[(0.5, -0.5)], 1);

        assert!((out[0].0 - 0.25).abs() < 1e-6, "got {:?}", out[0]);
        assert!((out[0].1 + 0.25).abs() < 1e-6, "got {:?}", out[0]);
    }

    #[test]
    fn paused_writes_silence_and_does_not_advance() {
        let control = control();
        control.paused.store(true, Ordering::Relaxed);

        let (out, _) = run(&control, &[(0.5, 0.5)], 2);

        assert_eq!(out, vec![(0.0, 0.0); 2]);
        assert_eq!(control.position.load(Ordering::Relaxed), 0);
        assert_eq!(f32::from_bits(control.level.load(Ordering::Relaxed)), 0.0);
    }

    #[test]
    fn underrun_becomes_silence_and_advances_the_position() {
        let control = control();

        let (out, _) = run(&control, &[], 2);

        assert_eq!(out, vec![(0.0, 0.0); 2]);
        assert_eq!(control.position.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn a_flush_drains_the_ring_and_acknowledges() {
        let control = control();
        let (mut producer, consumer) = rtrb::RingBuffer::new(8);
        producer.push(0.5).unwrap();
        producer.push(0.5).unwrap();
        let mut processor = Processor::new(consumer, &control);

        control.flush_epoch.store(7, Ordering::Release);
        processor.process(0, |_, _, _| {});

        assert_eq!(control.flush_ack.load(Ordering::Acquire), 7);
        assert_eq!(processor.consumer.slots(), 0);
    }

    #[test]
    fn spatial_skeleton_is_bit_exact_and_bypassed_when_off_or_bitperfect() {
        let samples = [(0.123_456, -0.654_321), (0.5, -0.5), (0.875, -0.875)];
        let spatial_control = control();
        spatial_control
            .spatial
            .set(true, Some(SpatialPreset::default()));
        let (out, _) = run(&spatial_control, &samples, samples.len());
        assert_eq!(out, samples.to_vec());

        let extreme = [(2.0, -1.5), (1.0, -1.0)];
        let bitperfect = control();
        bitperfect
            .audio_mode
            .store(AudioMode::Bitperfect.as_u8(), Ordering::Relaxed);
        bitperfect.spatial.set(true, Some(SpatialPreset::default()));
        let (out, _) = run(&bitperfect, &extreme, extreme.len());
        assert_eq!(out, extreme.to_vec());
    }

    #[test]
    fn spatial_stage_applies_width_before_the_limiter() {
        let control = control();
        control.spatial.set(
            true,
            Some(SpatialPreset {
                width: 0.0,
                ..SpatialPreset::default()
            }),
        );
        let (out, _) = run(&control, &[(0.4, 0.0)], 1);
        assert!((out[0].0 - 0.2).abs() < 1e-6, "left {:?}", out[0]);
        assert!((out[0].1 - 0.2).abs() < 1e-6, "right {:?}", out[0]);
    }

    #[test]
    fn fir_stage_adds_reported_latency_and_aligns_the_impulse() {
        let control = control();
        let loaded = LoadedIr {
            path: "unit-impulse.wav".into(),
            source_rate: 48_000,
            channels: 1,
            frames: 1,
            left: vec![1.0],
            left_to_right: Vec::new(),
            right_to_left: Vec::new(),
            right: vec![1.0],
        };
        let prepared = PreparedIr::new_from_loaded(&loaded, 48_000).unwrap();
        control.spatial.install_ir(Arc::new(loaded), prepared);
        let preset = SpatialPreset {
            convolution: Some(ConvolutionConfig {
                enabled: true,
                ir_path: "unit-impulse.wav".into(),
                mix: 1.0,
                preamp_db: 0.0,
                pre_delay_ms: 0.0,
                channel_mode: ConvolutionChannelMode::TrueStereo,
                normalize: false,
            }),
            ..SpatialPreset::default()
        };
        control.spatial.set(true, Some(preset));
        let status = control.spatial.status(48_000, false);
        let latency = status.latency_frames as usize;
        assert_eq!(latency, crate::spatial::convolution_block_frames() as usize);

        let mut samples = vec![(0.0f32, 0.0f32); latency + 1];
        samples[0] = (0.5, 0.0);
        let (out, _) = run(&control, &samples, latency + 1);
        assert!(out[..latency].iter().all(|frame| *frame == (0.0, 0.0)));
        assert!(
            (out[latency].0 - 0.5).abs() < 1e-4,
            "got {:?}",
            out[latency]
        );
        assert!(out[latency].1.abs() < 1e-4, "got {:?}", out[latency]);
    }

    #[test]
    fn spatial_control_swaps_a_new_ir_while_processing() {
        let control = control();
        let first = LoadedIr {
            path: "first.wav".into(),
            source_rate: 48_000,
            channels: 1,
            frames: 1,
            left: vec![1.0],
            left_to_right: Vec::new(),
            right_to_left: Vec::new(),
            right: vec![1.0],
        };
        let prepared = PreparedIr::new_from_loaded(&first, 48_000).unwrap();
        control.spatial.install_ir(Arc::new(first), prepared);
        let mut preset = SpatialPreset {
            convolution: Some(ConvolutionConfig {
                enabled: true,
                ir_path: "first.wav".into(),
                mix: 1.0,
                preamp_db: 0.0,
                pre_delay_ms: 0.0,
                channel_mode: ConvolutionChannelMode::TrueStereo,
                normalize: false,
            }),
            ..SpatialPreset::default()
        };
        control.spatial.set(true, Some(preset.clone()));

        let (mut producer, consumer) = rtrb::RingBuffer::new(8192);
        for _ in 0..2048 {
            producer.push(0.25).unwrap();
            producer.push(0.25).unwrap();
        }
        let mut processor = Processor::new(consumer, &control);
        let mut out = vec![(0.0f32, 0.0f32); 256];
        processor.process(256, |frame, left, right| out[frame] = (left, right));

        let second = LoadedIr {
            path: "second.wav".into(),
            source_rate: 48_000,
            channels: 1,
            frames: 1,
            left: vec![0.5],
            left_to_right: Vec::new(),
            right_to_left: Vec::new(),
            right: vec![0.5],
        };
        let prepared = PreparedIr::new_from_loaded(&second, 48_000).unwrap();
        control.spatial.install_ir(Arc::new(second), prepared);
        preset.convolution.as_mut().unwrap().ir_path = "second.wav".into();
        control.spatial.set(true, Some(preset));
        for _ in 0..8 {
            processor.process(256, |frame, left, right| out[frame] = (left, right));
            assert!(
                out.iter()
                    .all(|(left, right)| left.is_finite() && right.is_finite())
            );
        }
        // The retired runtime is recycled into the control on the next block.
        assert_eq!(control.spatial.status(48_000, false).latency_frames, 256);
    }

    #[test]
    fn native_silence_resets_the_level_without_moving_the_ring() {
        let control = control();
        let (mut producer, consumer) = rtrb::RingBuffer::new(8);
        producer.push(0.5).unwrap();
        producer.push(0.5).unwrap();
        let mut processor = Processor::new(consumer, &control);
        control.level.store(1.0f32.to_bits(), Ordering::Relaxed);

        processor.native_silence();

        assert_eq!(f32::from_bits(control.level.load(Ordering::Relaxed)), 0.0);
        assert_eq!(processor.consumer.slots(), 2);
    }
}
