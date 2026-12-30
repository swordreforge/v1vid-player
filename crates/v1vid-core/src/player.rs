use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crossbeam_channel::{Sender, unbounded};
use rtrb::RingBuffer;
use serde::{Deserialize, Serialize};

use crate::eq::{EqControl, EqPreset};
use crate::equal_loudness::{EqualLoudnessConfig, EqualLoudnessControl};
use crate::error::{Error, Result};
use crate::hardware_volume::HardwareVolume;
use crate::model::{
    AudioMode, DsdForm, DsdMode, LoopMode, PlaybackStatus, PlayerState, ReplayGainMode, Track,
    VolumeControl,
};
use crate::replaygain;
use crate::sink::OutputPreference;
use crate::spatial::{
    HrtfConfig, HrtfInfo, IrInfo, LoadedHrtf, PreparedIr, SpatialControl, SpatialPreset,
    SpatialStatus, hrtf_key, hrtf_source_key, load_ir, prepare_hrtf,
};

#[cfg(target_os = "linux")]
mod cpu;
mod hotplug;
mod mix;
#[cfg(target_os = "linux")]
mod native_dsd;
mod output;
mod playback;
mod queue;
mod state;

use crate::decode::SAMPLE_RATE;
use hotplug::OutputWatch;
use output::{AudioControl, run_audio};
use playback::run_decoder;
use state::{
    OutputState, PendingTrack, Shared, apply_hardware_volume_state, cached_volume_control,
};

/// Fastest rate the ring is sized for; `follow`/`bitperfect` fall back to
/// `SAMPLE_RATE` above this so the stream never plays at the wrong speed.
const MAX_RATE: u32 = 384_000;
const CHANNELS: usize = 2;
/// Ring depth in seconds. The allocation covers this many seconds at
/// [`MAX_RATE`]; `mix::ring_limit` also caps the fill at the same duration for
/// the actual stream rate, so 44.1 kHz does not prefetch 26 seconds.
const RING_SECONDS: usize = 3;
const RING_SAMPLES: usize = MAX_RATE as usize * CHANNELS * RING_SECONDS;
const DEFAULT_VOLUME: f32 = 0.7;

#[derive(Debug)]
pub enum PlayerCommand {
    Load {
        track: Arc<Track>,
    },
    PlayQueue {
        tracks: Vec<Arc<Track>>,
        index: usize,
    },
    /// Updates an idle (stopped) queue's paths after files moved, without
    /// starting playback.
    ReplaceQueue {
        tracks: Arc<[Arc<Track>]>,
        index: usize,
    },
    JumpTo(usize),
    Play,
    Pause,
    Resume,
    Stop,
    Next,
    Previous,
    Seek(u64),
    SetLoop(LoopMode),
    SetVolume(f32),
    Shutdown,
}

pub struct Player {
    tx: Sender<PlayerCommand>,
    state: Arc<Mutex<PlayerState>>,
    queue_tracks: Arc<Mutex<Arc<[Arc<Track>]>>>,
    position_frames: Arc<AtomicU64>,
    pending_track: PendingTrack,
    pending_start_frames: Arc<AtomicU64>,
    current_start_frames: Arc<AtomicU64>,
    finish_at_frames: Arc<AtomicU64>,
    pending_queue_index: Arc<AtomicUsize>,
    volume: Arc<AtomicU32>,
    loop_mode: Arc<AtomicU8>,
    crossfade_ms: Arc<AtomicU64>,
    dsd_mode: Arc<AtomicU8>,
    replaygain_mode: Arc<AtomicU8>,
    replaygain_target_lufs: Arc<AtomicU32>,
    audio_mode: Arc<AtomicU8>,
    /// Rate the audio thread should connect the stream at.
    requested_rate: Arc<AtomicU32>,
    /// Rate the stream is actually running at.
    stream_rate: Arc<AtomicU32>,
    /// A DoP stream is active.
    dop_active: Arc<AtomicBool>,
    /// The backend actually holds an exclusive stream.
    exclusive_active: Arc<AtomicBool>,
    /// This process forced `clock.force-rate` and must undo it.
    clock_forced: Arc<AtomicBool>,
    eq: Arc<EqControl>,
    spatial: Arc<SpatialControl>,
    spatial_ir_lock: Arc<Mutex<()>>,
    equal_loudness: Arc<EqualLoudnessControl>,
    native_active: Arc<AtomicBool>,
    /// True once the passthrough stream is actually running.
    native_playing: Arc<AtomicBool>,
    /// Highest DSD multiple the native path may use.
    dsd_max: Arc<AtomicU32>,
    dsd_convert: Arc<AtomicBool>,
    native_converted: Arc<AtomicBool>,
    /// Peak of the last audio block, 0..1.
    level: Arc<AtomicU32>,
    hardware: Arc<Mutex<Option<HardwareVolume>>>,
    /// Last hardware volume per stable device key; never carried across
    /// different outputs.
    saved_hardware: Arc<Mutex<HashMap<String, f32>>>,
    output_epoch: Arc<AtomicU64>,
    /// Default output, its description and its resolved PCM hardware volume.
    /// Refreshed when the output changes, not on every volume step.
    output: Arc<Mutex<OutputState>>,
    output_watch: Arc<Mutex<OutputWatch>>,
    monitor_shutdown: Arc<AtomicBool>,
    /// Backend fallback reason, currently WASAPI exclusive -> shared.
    backend_note: Arc<Mutex<Option<String>>>,
}

fn prepare_spatial_ir(
    spatial: &SpatialControl,
    stream_rate: u32,
) -> std::result::Result<(), String> {
    let preset = spatial.snapshot();
    let Some(convolution) = preset.convolution.as_ref() else {
        return Ok(());
    };
    if !convolution.enabled || convolution.ir_path.trim().is_empty() {
        return Ok(());
    }
    if spatial.has_ready_ir(&convolution.ir_path, stream_rate) {
        return Ok(());
    }
    let source = match spatial.cached_source(&convolution.ir_path) {
        Some(source) => source,
        None => Arc::new(load_ir(std::path::Path::new(&convolution.ir_path))?),
    };
    let prepared = PreparedIr::new_from_loaded(&source, stream_rate)?;
    spatial.install_ir(source, prepared);
    Ok(())
}

fn prepare_spatial_hrtf(
    spatial: &SpatialControl,
    stream_rate: u32,
) -> std::result::Result<(), String> {
    let preset = spatial.snapshot();
    let Some(hrtf) = preset.hrtf.as_ref() else {
        return Ok(());
    };
    if !hrtf.enabled {
        return Ok(());
    }
    let key = hrtf_key(hrtf);
    if spatial.has_ready_hrtf(&key, stream_rate) {
        return Ok(());
    }
    let source_key = hrtf_source_key(hrtf);
    let source = match spatial.cached_hrtf_source(&source_key) {
        Some(source) => source,
        None => Arc::new(LoadedHrtf::load(hrtf)?),
    };
    let prepared = prepare_hrtf(&source, hrtf, stream_rate)?;
    spatial.install_hrtf(source, prepared);
    Ok(())
}

/// Repairs shared graph/card state a previous daemon may have left behind.
fn recover_startup_devices() {
    // A previous daemon killed mid-switch can leave the graph forced to a
    // rate, and this process would not know to clear it. Nothing else
    // sets `clock.force-rate`, so every start begins from the default.
    crate::sink::force_clock_rate(None);

    // The same is true of the card profile and the sink's `PortConfig`:
    // native DSD switches both and they are shared with every other
    // application, so a daemon that died before undoing them leaves the
    // whole card silent until it is re-plugged.
    #[cfg(target_os = "linux")]
    native_dsd::recover_leftover();
}

/// Keeps the main loop's spatial IR/HRTF runtime ready in the background.
fn spawn_spatial_worker(
    worker_spatial: Arc<SpatialControl>,
    worker_rate: Arc<AtomicU32>,
    worker_shutdown: Arc<AtomicBool>,
    worker_lock: Arc<Mutex<()>>,
) -> Result<()> {
    std::thread::Builder::new()
        .name("v1vid-spatial-ir".into())
        .spawn(move || {
            let mut last_attempt: Option<(String, u32, std::time::Instant)> = None;
            let mut last_hrtf_attempt: Option<(String, u32, std::time::Instant)> = None;
            while !worker_shutdown.load(Ordering::Relaxed) {
                let rate = worker_rate.load(Ordering::Relaxed).max(1);
                let (_, preset) = worker_spatial.version_and_snapshot();
                let requested = preset.convolution.as_ref().and_then(|convolution| {
                    (convolution.enabled && !convolution.ir_path.trim().is_empty())
                        .then(|| convolution.ir_path.clone())
                });
                if let Some(path) = requested {
                    if worker_spatial.has_ready_ir(&path, rate) {
                        last_attempt = None;
                    } else {
                        let now = std::time::Instant::now();
                        let retry = last_attempt
                            .as_ref()
                            .is_none_or(|(old_path, old_rate, at)| {
                                old_path != &path
                                    || *old_rate != rate
                                    || now.duration_since(*at) >= std::time::Duration::from_secs(2)
                            });
                        if retry {
                            last_attempt = Some((path.clone(), rate, now));
                            if let Ok(_guard) = worker_lock.lock()
                                && let Err(error) = prepare_spatial_ir(&worker_spatial, rate)
                            {
                                worker_spatial.set_ir_error(&path, error);
                            }
                        }
                    }
                } else {
                    last_attempt = None;
                }

                let requested_hrtf = preset
                    .hrtf
                    .as_ref()
                    .filter(|hrtf| hrtf.enabled)
                    .map(hrtf_key);
                if let Some(key) = requested_hrtf {
                    if worker_spatial.has_ready_hrtf(&key, rate) {
                        last_hrtf_attempt = None;
                    } else {
                        let now = std::time::Instant::now();
                        let retry =
                            last_hrtf_attempt
                                .as_ref()
                                .is_none_or(|(old_key, old_rate, at)| {
                                    old_key != &key
                                        || *old_rate != rate
                                        || now.duration_since(*at)
                                            >= std::time::Duration::from_secs(2)
                                });
                        if retry {
                            last_hrtf_attempt = Some((key.clone(), rate, now));
                            if let Ok(_guard) = worker_lock.lock()
                                && let Err(error) = prepare_spatial_hrtf(&worker_spatial, rate)
                            {
                                worker_spatial.set_hrtf_error(&key, error);
                            }
                        }
                    }
                } else {
                    last_hrtf_attempt = None;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        })?;
    Ok(())
}

/// Stopped-player queue/current snapshot saved in a slimming journal so
/// rollback can restore exactly the pre-apply queue slots.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlayerQueueSnapshot {
    pub tracks: Vec<Track>,
    pub index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<Track>,
}

/// Pure queue-remap transform used by `Player::slim_remap_removed` and tests:
/// removed paths become their keeper and duplicate paths collapse to the first
/// slot; the current track follows its replacement.
pub(crate) fn remap_queue_snapshot(
    snapshot: &PlayerQueueSnapshot,
    replacements: &HashMap<String, Track>,
) -> (PlayerQueueSnapshot, usize) {
    let mut seen = HashSet::with_capacity(snapshot.tracks.len());
    let mut rewritten = Vec::with_capacity(snapshot.tracks.len());
    let mut changed = 0usize;
    for track in &snapshot.tracks {
        let mapped = if let Some(keeper) = replacements.get(&track.path) {
            changed += 1;
            keeper.clone()
        } else {
            track.clone()
        };
        if seen.insert(mapped.path.clone()) {
            rewritten.push(mapped);
        } else {
            changed += 1;
        }
    }
    let mut current = snapshot.current.clone();
    if let Some(track) = current.as_mut()
        && let Some(keeper) = replacements.get(&track.path)
    {
        *track = keeper.clone();
    }
    let index = if rewritten.is_empty() {
        0
    } else if let Some(track) = current.as_ref() {
        rewritten
            .iter()
            .position(|item| item.path == track.path)
            .unwrap_or_else(|| snapshot.index.min(rewritten.len() - 1))
    } else {
        snapshot.index.min(rewritten.len() - 1)
    };
    (
        PlayerQueueSnapshot {
            tracks: rewritten,
            index,
            current,
        },
        changed,
    )
}

impl Player {
    pub fn new() -> Result<Self> {
        recover_startup_devices();

        let (producer, consumer) = RingBuffer::<f32>::new(RING_SAMPLES);
        let (tx, rx) = unbounded();

        let state = Arc::new(Mutex::new(PlayerState {
            volume: DEFAULT_VOLUME,
            loudness_amount: 1.0,
            dsd_max: crate::model::DSD_MAX_DEFAULT,
            ..Default::default()
        }));
        let queue_tracks: Arc<Mutex<Arc<[Arc<Track>]>>> = Arc::new(Mutex::new(Arc::from([])));
        let position_frames = Arc::new(AtomicU64::new(0));
        let pending_track: PendingTrack = Arc::new(Mutex::new(None));
        let pending_start_frames = Arc::new(AtomicU64::new(0));
        let current_start_frames = Arc::new(AtomicU64::new(0));
        let finish_at_frames = Arc::new(AtomicU64::new(0));
        let pending_queue_index = Arc::new(AtomicUsize::new(0));
        let volume = Arc::new(AtomicU32::new(DEFAULT_VOLUME.to_bits()));
        let paused = Arc::new(AtomicBool::new(true));
        let flush_epoch = Arc::new(AtomicU64::new(0));
        let flush_ack = Arc::new(AtomicU64::new(0));
        let loop_mode = Arc::new(AtomicU8::new(LoopMode::Off.as_u8()));
        let crossfade_ms = Arc::new(AtomicU64::new(0));
        let dsd_mode = Arc::new(AtomicU8::new(DsdMode::Auto.as_u8()));
        let replaygain_mode = Arc::new(AtomicU8::new(ReplayGainMode::Off.as_u8()));
        let replaygain_target_lufs =
            Arc::new(AtomicU32::new(replaygain::R128_TARGET_LUFS.to_bits()));
        let audio_mode = Arc::new(AtomicU8::new(AudioMode::Fixed48.as_u8()));
        let clock_forced = Arc::new(AtomicBool::new(false));
        let requested_rate = Arc::new(AtomicU32::new(SAMPLE_RATE));
        let stream_rate = Arc::new(AtomicU32::new(SAMPLE_RATE));
        let source_bits = Arc::new(AtomicU8::new(24));
        let dop_active = Arc::new(AtomicBool::new(false));
        let exclusive_active = Arc::new(AtomicBool::new(false));
        let backend_note = Arc::new(Mutex::new(None));
        let format_epoch = Arc::new(AtomicU64::new(0));
        let format_ack = Arc::new(AtomicU64::new(0));
        let native_active = Arc::new(AtomicBool::new(false));
        let native_playing = Arc::new(AtomicBool::new(false));
        let dsd_max = Arc::new(AtomicU32::new(crate::model::DSD_MAX_DEFAULT));
        let dsd_convert = Arc::new(AtomicBool::new(false));
        let native_converted = Arc::new(AtomicBool::new(false));
        let hardware = Arc::new(Mutex::new(None));
        let saved_hardware = Arc::new(Mutex::new(HashMap::new()));
        let output_epoch = Arc::new(AtomicU64::new(0));
        let output = Arc::new(Mutex::new(OutputState::default()));
        let pcm_connected = Arc::new(AtomicBool::new(true));
        // Post-DSP peak of the last callback block, as f32 bits. Read by
        // `player.level` for visualisations; never written by anything else.
        let level = Arc::new(AtomicU32::new(0));
        let eq = Arc::new(EqControl::new(EqPreset::flat()));
        let spatial = Arc::new(SpatialControl::new(SpatialPreset::default()));
        let equal_loudness = Arc::new(EqualLoudnessControl::new(EqualLoudnessConfig::default()));

        let shared = Shared {
            state: state.clone(),
            queue_tracks: queue_tracks.clone(),
            paused: paused.clone(),
            volume: volume.clone(),
            position: position_frames.clone(),
            pending_track: pending_track.clone(),
            pending_start: pending_start_frames.clone(),
            current_start: current_start_frames.clone(),
            finish_at: finish_at_frames.clone(),
            pending_queue_index: pending_queue_index.clone(),
            flush_epoch: flush_epoch.clone(),
            flush_ack: flush_ack.clone(),
            loop_mode: loop_mode.clone(),
            crossfade_ms: crossfade_ms.clone(),
            dsd_mode: dsd_mode.clone(),
            replaygain_mode: replaygain_mode.clone(),
            replaygain_target_lufs: replaygain_target_lufs.clone(),
            native_active: native_active.clone(),
            native_playing: native_playing.clone(),
            native_converted: native_converted.clone(),
            dsd_max: dsd_max.clone(),
            dsd_convert: dsd_convert.clone(),
            hardware: hardware.clone(),
            saved_hardware: saved_hardware.clone(),
            pcm_connected: pcm_connected.clone(),
            audio_mode: audio_mode.clone(),
            requested_rate: requested_rate.clone(),
            stream_rate: stream_rate.clone(),
            source_bits: source_bits.clone(),
            dop_active: dop_active.clone(),
            format_epoch: format_epoch.clone(),
            format_ack: format_ack.clone(),
            clock_forced: clock_forced.clone(),
            output: output.clone(),
            output_epoch: output_epoch.clone(),
        };

        let output_watch = Arc::new(Mutex::new(OutputWatch {
            watched: crate::sink::default_sink_name(),
            ..Default::default()
        }));
        let monitor_shutdown = Arc::new(AtomicBool::new(false));

        if output_watch
            .lock()
            .ok()
            .and_then(|watch| watch.watched.clone())
            .as_deref()
            .is_some_and(crate::sink::is_virtual_name)
        {
            shared.output_lost("输出设备不可用（虚拟输出）");
        }

        hotplug::spawn(
            shared.clone(),
            output_epoch.clone(),
            output_watch.clone(),
            monitor_shutdown.clone(),
        );

        let audio_paused = paused.clone();
        let audio_volume = volume.clone();
        let audio_position = position_frames.clone();
        let audio_flush_epoch = flush_epoch.clone();
        let audio_flush_ack = flush_ack.clone();
        let audio_native_active = native_active.clone();
        let audio_level = level.clone();
        let audio_pcm_connected = pcm_connected.clone();
        let audio_eq = eq.clone();
        let audio_spatial = spatial.clone();
        let audio_equal_loudness = equal_loudness.clone();
        let audio_output_epoch = output_epoch.clone();
        let audio_mode = audio_mode.clone();
        let audio_dop_active = dop_active.clone();
        let audio_exclusive_active = exclusive_active.clone();
        let audio_format_epoch = format_epoch.clone();
        let audio_format_ack = format_ack.clone();
        let audio_requested_rate = requested_rate.clone();
        let audio_stream_rate = stream_rate.clone();
        let audio_source_bits = source_bits.clone();
        let audio_backend_note = backend_note.clone();
        let stored_audio_mode = audio_mode.clone();

        std::thread::Builder::new()
            .name("v1vid-audio".into())
            .spawn(move || {
                if let Err(error) = run_audio(
                    consumer,
                    AudioControl {
                        paused: audio_paused,
                        volume: audio_volume,
                        position: audio_position,
                        flush_epoch: audio_flush_epoch,
                        flush_ack: audio_flush_ack,
                        native_active: audio_native_active,
                        level: audio_level,
                        pcm_connected: audio_pcm_connected,
                        eq: audio_eq,
                        spatial: audio_spatial,
                        equal_loudness: audio_equal_loudness,
                        audio_mode,
                        dop_active: audio_dop_active,
                        exclusive_active: audio_exclusive_active,
                        requested_rate: audio_requested_rate,
                        stream_rate: audio_stream_rate,
                        output_epoch: audio_output_epoch,
                        source_bits: audio_source_bits,
                        backend_note: audio_backend_note,
                        format_epoch: audio_format_epoch,
                        format_ack: audio_format_ack,
                    },
                ) {
                    tracing::error!("audio output stopped: {error}");
                }
            })?;

        std::thread::Builder::new()
            .name("v1vid-decoder".into())
            .spawn(move || run_decoder(rx, producer, shared))?;

        let spatial_ir_lock = Arc::new(Mutex::new(()));
        spawn_spatial_worker(
            spatial.clone(),
            stream_rate.clone(),
            monitor_shutdown.clone(),
            spatial_ir_lock.clone(),
        )?;

        let player = Self {
            tx,
            state,
            queue_tracks,
            position_frames,
            pending_track,
            pending_start_frames,
            current_start_frames,
            finish_at_frames,
            pending_queue_index,
            volume,
            loop_mode,
            crossfade_ms,
            dsd_mode,
            replaygain_mode,
            replaygain_target_lufs,
            audio_mode: stored_audio_mode,
            requested_rate,
            stream_rate,
            dop_active,
            exclusive_active,
            clock_forced,
            eq,
            spatial,
            spatial_ir_lock,
            equal_loudness,
            native_active,
            native_playing,
            native_converted,
            dsd_max,
            dsd_convert,
            level,
            hardware,
            saved_hardware,
            output_epoch,
            output,
            output_watch,
            monitor_shutdown,
            backend_note,
        };

        player.refresh_output_info();
        Ok(player)
    }

    /// Asks the output backend to re-create its stream on the next tick. Used
    /// after the system default output changes or an endpoint is selected.
    pub fn reconnect_output(&self) -> Result<()> {
        self.refresh_output_info();

        // Native/DoP install a dedicated mixer; output changes invalidate it.
        if let Ok(mut slot) = self.hardware.lock() {
            *slot = None;
        }

        // Restore only this device's saved level, never a value remembered for
        // a different output.
        if self.audio_mode.load(Ordering::Relaxed) == AudioMode::Bitperfect.as_u8()
            && let Some(hardware) = self.hardware_for_output(true)
            && let Some(saved) = self
                .saved_hardware
                .lock()
                .ok()
                .and_then(|saved| saved.get(hardware.key()).copied())
            && let Err(error) = hardware.set(saved)
        {
            tracing::warn!("restore hardware volume on output change: {error}");
        }

        self.refresh_hardware_state();
        self.output_epoch.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Updates the sink the hotplug monitor should protect.
    pub fn watch_output(&self, node_name: Option<String>) {
        if let Ok(mut watch) = self.output_watch.lock() {
            watch.watched = node_name.clone();
            watch.seen_default = node_name;
            watch.notice_active = false;
        }

        if let Ok(mut state) = self.state.lock() {
            state.output_notice = None;
        }
    }

    /// Sets the sink the player keeps as the system default while it is
    /// available. `None` restores plain follow-the-default behaviour.
    pub fn set_output_preference(&self, preference: Option<OutputPreference>) {
        if let Ok(mut watch) = self.output_watch.lock() {
            watch.claim_pending = preference.is_some();
            watch.preferred_name = None;
            watch.preferred = preference;
            watch.last_claim_failure = None;
            // An explicit choice from the user overrides whatever held the
            // default before; the monitor gets one fresh attempt.
            watch.claim_attempt = None;
            watch.overridden_by = None;
        }

        if let Ok(mut state) = self.state.lock() {
            state.output_notice = None;
        }
    }

    /// Peak amplitude of the last audio block, 0..1. Zero while paused or
    /// stopped. Cheap enough to poll a few dozen times a second.
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    pub fn state(&self) -> PlayerState {
        let mut state = self
            .state
            .lock()
            .map(|state| state.clone())
            .unwrap_or_default();

        let frames = self.position_frames.load(Ordering::Relaxed);
        let pending_start = self.pending_start_frames.load(Ordering::Relaxed);
        let promoted = if pending_start > 0 && frames >= pending_start {
            self.pending_track
                .lock()
                .ok()
                .and_then(|mut pending| pending.take())
        } else {
            None
        };

        if let Some((track, duration_ms)) = promoted {
            state.track = Some(track);
            state.duration_ms = duration_ms;
            state.queue_index = self.pending_queue_index.load(Ordering::Relaxed);
            self.current_start_frames
                .store(pending_start, Ordering::Relaxed);
            self.pending_start_frames.store(0, Ordering::Relaxed);

            if let Ok(mut shared) = self.state.lock() {
                shared.track = state.track.clone();
                shared.duration_ms = state.duration_ms;
                shared.queue_index = state.queue_index;
            }
        }

        let finish_at = self.finish_at_frames.load(Ordering::Relaxed);
        let finished = finish_at > 0 && frames >= finish_at;

        if finished {
            state.status = PlaybackStatus::Stopped;
            self.finish_at_frames.store(0, Ordering::Relaxed);
            // The buffer has drained at the track's own rate. Restore the
            // default graph rate only now: doing it when scheduling the finish
            // flushed the tail and made progress jump back when the stream
            // rate changed.
            if self.clock_forced.swap(false, Ordering::Relaxed) {
                crate::sink::force_clock_rate(None);
                self.requested_rate.store(SAMPLE_RATE, Ordering::Relaxed);
            }
            if let Ok(mut shared) = self.state.lock() {
                shared.status = PlaybackStatus::Stopped;
            }
        }

        let stream_rate = self.stream_rate.load(Ordering::Relaxed);
        let rate = stream_rate.max(1) as u64;
        let current_start = self.current_start_frames.load(Ordering::Relaxed);
        let dsp_bypassed = AudioMode::from_u8(self.audio_mode.load(Ordering::Relaxed))
            == AudioMode::Bitperfect
            || self.native_playing.load(Ordering::Relaxed)
            || self.dop_active.load(Ordering::Relaxed);
        let spatial_latency = self
            .spatial
            .latency_frames_effective(stream_rate, dsp_bypassed);
        state.position_ms = if state.status == PlaybackStatus::Stopped {
            if finished { state.duration_ms } else { 0 }
        } else {
            compensated_position_ms(frames, current_start, spatial_latency, rate)
        };
        state.spatial_latency_frames = spatial_latency;
        state.spatial_latency_ms = spatial_latency as f32 * 1_000.0 / stream_rate.max(1) as f32;
        state.crossfade_ms = self.crossfade_ms.load(Ordering::Relaxed);
        state.dsd_mode = DsdMode::from_u8(self.dsd_mode.load(Ordering::Relaxed));
        state.dsd_max = self.dsd_max.load(Ordering::Relaxed);
        state.dsd_convert = self.dsd_convert.load(Ordering::Relaxed);
        state.audio_mode = AudioMode::from_u8(self.audio_mode.load(Ordering::Relaxed));
        state.output_rate = stream_rate;
        state.eq_enabled = self.eq.enabled();
        state.eq_preset = self.eq.preset_name();
        state.spatial_enabled = self.spatial.enabled();
        state.replaygain_mode =
            ReplayGainMode::from_u8(self.replaygain_mode.load(Ordering::Relaxed));
        state.replaygain_target_lufs =
            f32::from_bits(self.replaygain_target_lufs.load(Ordering::Relaxed));
        state.crossfeed = self.spatial.crossfeed_preset();
        state.native_dsd = self.native_playing.load(Ordering::Relaxed);
        state.dsd_form = if !state.native_dsd {
            DsdForm::Pcm
        } else if self.native_converted.load(Ordering::Relaxed) {
            DsdForm::Converted
        } else {
            DsdForm::Native
        };
        state.bitperfect = bitperfect_in_effect(
            state.audio_mode,
            state.native_dsd,
            self.exclusive_active.load(Ordering::Relaxed),
            self.dop_active.load(Ordering::Relaxed),
            cfg!(windows),
        );
        // The hardware mixer owns the level whenever the DSP is bypassed,
        // including a shared fallback that is no longer bit-perfect. A sink
        // without a hardware mixer is explicitly `Unavailable`: output stays
        // at unity and the software volume is not silently applied.
        //
        // Read only the cached mixer value here. `state()` is polled at 500 ms
        // by the UI; on Linux `HardwareVolume::read()` spawns `pactl list
        // sinks`, so explicit transitions call `refresh_hardware_state()`
        // instead.
        let bypasses = self.volume_bypasses();
        let (volume_control, hardware_volume) = cached_volume_control(
            bypasses,
            bypasses && self.hardware_for_mode(false).is_some(),
            state.hardware_volume,
        );
        state.volume_control = Some(volume_control);
        state.hardware_volume = hardware_volume;
        state.volume = match volume_control {
            VolumeControl::Software => f32::from_bits(self.volume.load(Ordering::Relaxed)),
            VolumeControl::Hardware => hardware_volume.unwrap_or(1.0),
            VolumeControl::Unavailable => 1.0,
        };
        state.output_device = self
            .output
            .lock()
            .ok()
            .and_then(|output| output.description.clone());
        // A backend fallback (for example WASAPI exclusive -> shared) is a
        // status note, not an output loss: playback keeps running.
        if state.output_notice.is_none()
            && let Ok(note) = self.backend_note.lock()
            && let Some(note) = note.as_deref()
        {
            state.output_notice = Some(note.to_string());
        }
        state
    }

    pub fn load(&self, track: Track) -> Result<()> {
        if let Some(error) = track.invalid_reference_error() {
            return Err(Error::Other(error));
        }
        let track = Arc::new(track);
        if let Ok(mut state) = self.state.lock() {
            state.status = PlaybackStatus::Playing;
            state.track = Some(track.clone());
            state.position_ms = 0;
            state.duration_ms = track.duration_ms;
            state.queue_len = 1;
            state.queue_index = 0;
        }

        self.send(PlayerCommand::Load { track })
    }

    pub fn play_queue(&self, tracks: Vec<Track>, index: usize) -> Result<()> {
        if tracks.is_empty() {
            return Err(Error::Audio("empty queue".into()));
        }
        if let Some(error) = tracks.iter().find_map(Track::invalid_reference_error) {
            return Err(Error::Other(error));
        }

        let index = index.min(tracks.len() - 1);
        let tracks: Vec<Arc<Track>> = tracks.into_iter().map(Arc::new).collect();

        if let Some(track) = tracks.get(index)
            && let Ok(mut state) = self.state.lock()
        {
            state.status = PlaybackStatus::Playing;
            state.track = Some(track.clone());
            state.position_ms = 0;
            state.duration_ms = track.duration_ms;
            state.queue_len = tracks.len();
            state.queue_index = index;
        }

        self.send(PlayerCommand::PlayQueue { tracks, index })
    }

    /// Snapshot of the decoder's current queue, in playback order.
    pub fn queue(&self) -> Vec<Track> {
        self.queue_tracks
            .lock()
            .map(|tracks| tracks.iter().map(|track| (**track).clone()).collect())
            .unwrap_or_default()
    }

    /// Paths of the decoder's current queue, for saving a playlist without
    /// cloning every track's metadata.
    pub fn queue_paths(&self) -> Vec<String> {
        self.queue_tracks
            .lock()
            .map(|tracks| tracks.iter().map(|track| track.path.clone()).collect())
            .unwrap_or_default()
    }

    /// Rewrites queued and current track paths after a file relocation.
    /// Only allowed while playback is stopped: the decoder updates its idle
    /// queue through a `ReplaceQueue` command without starting it.
    pub fn relocate_paths(
        &self,
        path_map: &HashMap<String, String>,
        media_map: &HashMap<String, String>,
        album_map: &HashMap<String, String>,
        cover_map: &HashMap<String, String>,
    ) -> Result<usize> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| Error::Other("player state lock poisoned".into()))?;
        if state.status != PlaybackStatus::Stopped {
            return Err(Error::Other("请先停止播放再移动当前队列中的文件".into()));
        }

        let rewrite = |track: &Arc<Track>| -> Option<Arc<Track>> {
            let old_path = track.path.clone();
            let new_path = path_map.get(&old_path)?;
            let mut changed = (**track).clone();
            changed.path = new_path.clone();
            if let Some(media) = &track.media_path
                && let Some(new_media) = media_map.get(media)
            {
                changed.media_path = Some(new_media.clone());
            }
            if let Some(album) = album_map.get(&old_path) {
                changed.album = album.clone();
            }
            if let Some(cover) = cover_map.get(&old_path) {
                changed.cover_path = Some(cover.clone());
            }
            if let Some(reference) = changed.reference.as_mut()
                && let Some(keeper) = reference.keeper_path.as_deref()
                && let Some(new_keeper) = path_map.get(keeper).or_else(|| media_map.get(keeper))
            {
                reference.keeper_path = Some(new_keeper.clone());
            }
            Some(Arc::new(changed))
        };

        let mut queue = self
            .queue_tracks
            .lock()
            .map_err(|_| Error::Other("player queue lock poisoned".into()))?;
        let old_queue = queue.clone();
        let mut changed = 0usize;
        let mut rewritten = Vec::with_capacity(old_queue.len());
        for track in old_queue.iter() {
            match rewrite(track) {
                Some(updated) => {
                    changed += 1;
                    rewritten.push(updated);
                }
                None => rewritten.push(track.clone()),
            }
        }

        if let Some(track) = state.track.as_ref()
            && let Some(updated) = rewrite(track)
        {
            state.track = Some(updated);
        }
        if changed > 0 {
            let rewritten: Arc<[Arc<Track>]> = rewritten.into();
            *queue = rewritten.clone();
            let index = state.queue_index.min(rewritten.len().saturating_sub(1));
            let _ = self.tx.send(PlayerCommand::ReplaceQueue {
                tracks: rewritten,
                index,
            });
        }
        Ok(changed)
    }

    /// Snapshots the idle queue and current track. Playback must be stopped.
    pub(crate) fn queue_snapshot(&self) -> Result<PlayerQueueSnapshot> {
        let state = self
            .state
            .lock()
            .map_err(|_| Error::Other("player state lock poisoned".into()))?;
        if state.status != PlaybackStatus::Stopped {
            return Err(Error::Other("请先停止播放再操作曲库文件".into()));
        }
        let queue = self
            .queue_tracks
            .lock()
            .map_err(|_| Error::Other("player queue lock poisoned".into()))?;
        Ok(PlayerQueueSnapshot {
            tracks: queue.iter().map(|track| (**track).clone()).collect(),
            index: state.queue_index,
            current: state.track.as_ref().map(|track| (**track).clone()),
        })
    }

    /// Rewrites an idle queue/current track after slimming removes duplicate
    /// paths: removed entries become their keeper and duplicate keeper slots
    /// collapse into the first occurrence.
    pub(crate) fn slim_remap_removed(
        &self,
        replacements: &HashMap<String, Track>,
    ) -> Result<usize> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| Error::Other("player state lock poisoned".into()))?;
        if state.status != PlaybackStatus::Stopped {
            return Err(Error::Other("请先停止播放再操作曲库文件".into()));
        }
        let mut queue = self
            .queue_tracks
            .lock()
            .map_err(|_| Error::Other("player queue lock poisoned".into()))?;
        let current_snapshot = PlayerQueueSnapshot {
            tracks: queue.iter().map(|track| (**track).clone()).collect(),
            index: state.queue_index,
            current: state.track.as_ref().map(|track| (**track).clone()),
        };
        let (rewritten, changed) = remap_queue_snapshot(&current_snapshot, replacements);
        if changed > 0 {
            let queue_tracks: Arc<[Arc<Track>]> = rewritten
                .tracks
                .iter()
                .cloned()
                .map(Arc::new)
                .collect::<Vec<_>>()
                .into();
            *queue = queue_tracks.clone();
            state.track = rewritten.current.clone().map(Arc::new);
            state.queue_index = rewritten.index;
            state.queue_len = rewritten.tracks.len();
            let _ = self.tx.send(PlayerCommand::ReplaceQueue {
                tracks: queue_tracks,
                index: rewritten.index,
            });
        }
        Ok(changed)
    }

    /// Restores the idle queue/current snapshot recorded before slimming.
    pub(crate) fn restore_queue_snapshot(&self, snapshot: &PlayerQueueSnapshot) -> Result<()> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| Error::Other("player state lock poisoned".into()))?;
        if state.status != PlaybackStatus::Stopped {
            return Err(Error::Other("请先停止播放再回滚曲库操作".into()));
        }
        let mut queue = self
            .queue_tracks
            .lock()
            .map_err(|_| Error::Other("player queue lock poisoned".into()))?;
        let rewritten: Vec<Arc<Track>> = snapshot.tracks.iter().cloned().map(Arc::new).collect();
        let rewritten: Arc<[Arc<Track>]> = rewritten.into();
        let index = if rewritten.is_empty() {
            0
        } else {
            snapshot.index.min(rewritten.len() - 1)
        };
        *queue = rewritten.clone();
        state.track = snapshot
            .current
            .clone()
            .map(Arc::new)
            .or_else(|| rewritten.get(index).cloned());
        state.queue_index = index;
        state.queue_len = rewritten.len();
        let _ = self.tx.send(PlayerCommand::ReplaceQueue {
            tracks: rewritten,
            index,
        });
        Ok(())
    }

    pub fn jump_to(&self, index: usize) -> Result<()> {
        self.send(PlayerCommand::JumpTo(index))
    }

    pub fn next(&self) -> Result<()> {
        self.send(PlayerCommand::Next)
    }

    pub fn previous(&self) -> Result<()> {
        self.send(PlayerCommand::Previous)
    }

    pub fn seek(&self, position_ms: u64) -> Result<()> {
        self.send(PlayerCommand::Seek(position_ms))
    }

    pub fn set_loop(&self, mode: LoopMode) -> Result<()> {
        self.loop_mode.store(mode.as_u8(), Ordering::Relaxed);

        if let Ok(mut state) = self.state.lock() {
            state.loop_mode = mode;
        }

        self.send(PlayerCommand::SetLoop(mode))
    }

    pub fn set_crossfade(&self, crossfade_ms: u64) -> Result<()> {
        let crossfade_ms = crossfade_ms.min(30_000);
        self.crossfade_ms.store(crossfade_ms, Ordering::Relaxed);

        if let Ok(mut state) = self.state.lock() {
            state.crossfade_ms = crossfade_ms;
        }

        Ok(())
    }

    pub fn set_dsd_mode(&self, mode: DsdMode) -> Result<()> {
        self.dsd_mode.store(mode.as_u8(), Ordering::Relaxed);

        if let Ok(mut state) = self.state.lock() {
            state.dsd_mode = mode;
        }

        Ok(())
    }

    /// Enables or disables the down-converted passthrough path.
    pub fn set_dsd_convert(&self, enabled: bool) -> Result<()> {
        self.dsd_convert.store(enabled, Ordering::Relaxed);

        if let Ok(mut state) = self.state.lock() {
            state.dsd_convert = enabled;
        }

        Ok(())
    }

    /// Sets the highest DSD multiple the native path may use.
    ///
    /// Only the values the readers accept are allowed: a silently clamped
    /// ceiling would play a file the user explicitly asked to fall back.
    pub fn set_dsd_max(&self, max: u32) -> Result<()> {
        if !crate::model::dsd_max_is_valid(max) {
            return Err(Error::Other(format!(
                "dsd max must be one of {:?}",
                crate::model::DSD_MAX_CHOICES
            )));
        }

        self.dsd_max.store(max, Ordering::Relaxed);

        if let Ok(mut state) = self.state.lock() {
            state.dsd_max = max;
        }

        Ok(())
    }

    pub fn set_audio_mode(&self, mode: AudioMode) -> Result<()> {
        self.audio_mode.store(mode.as_u8(), Ordering::Relaxed);

        // Entering bit-perfect: resolve the current output's hardware control
        // now so the slider state is right before the first move. Never apply
        // a level saved for a different device, and leave the output at unity
        // when no hardware control exists.
        if mode == AudioMode::Bitperfect {
            self.refresh_output_info();

            if let Some(hardware) = self.hardware_for_output(true)
                && let Some(saved) = self
                    .saved_hardware
                    .lock()
                    .ok()
                    .and_then(|saved| saved.get(hardware.key()).copied())
                && let Err(error) = hardware.set(saved)
            {
                tracing::warn!("restore hardware volume: {error}");
            }
        }

        if mode == AudioMode::Fixed48 {
            // Leaving the following modes: hand the graph rate back now, but
            // keep the current stream at its rate. Changing requested_rate here
            // would reconnect the output mid-track while the reader still
            // produces the old rate; the next track switches to 48 kHz.
            if self.clock_forced.swap(false, Ordering::Relaxed) {
                crate::sink::force_clock_rate(None);
            }
        }

        if let Ok(mut state) = self.state.lock() {
            state.audio_mode = mode;
            if mode != AudioMode::Bitperfect
                && !self.dop_active.load(Ordering::Relaxed)
                && !self.native_active.load(Ordering::Relaxed)
            {
                state.volume_control = Some(VolumeControl::Software);
                state.hardware_volume = None;
                state.volume = f32::from_bits(self.volume.load(Ordering::Relaxed));
            }
        }

        if mode == AudioMode::Bitperfect {
            self.refresh_hardware_state();
        }

        Ok(())
    }

    pub fn set_replaygain_mode(&self, mode: ReplayGainMode) -> Result<()> {
        self.replaygain_mode.store(mode.as_u8(), Ordering::Relaxed);

        if let Ok(mut state) = self.state.lock() {
            state.replaygain_mode = mode;
        }

        Ok(())
    }

    pub fn set_replaygain_target(&self, lufs: f32) -> Result<()> {
        let lufs = lufs.clamp(-30.0, -10.0);
        self.replaygain_target_lufs
            .store(lufs.to_bits(), Ordering::Relaxed);

        if let Ok(mut state) = self.state.lock() {
            state.replaygain_target_lufs = lufs;
        }

        Ok(())
    }

    /// Rate the PCM stream is actually running at. EQ coefficients must be
    /// designed for this, not for the 48 kHz fallback.
    pub(crate) fn output_rate(&self) -> u32 {
        self.stream_rate.load(Ordering::Relaxed).max(1)
    }

    /// Runtime EQ state. This can differ from `config.eq` while the editor is
    /// previewing with `persist = false`; `player.eq.get` uses it so the UI
    /// reads back what the callback is actually applying.
    pub fn eq_runtime(&self) -> (bool, EqPreset) {
        (self.eq.enabled(), self.eq.snapshot())
    }

    pub fn set_eq(&self, enabled: bool, preset: Option<EqPreset>) -> Result<()> {
        let preset_name = preset.as_ref().map(|preset| preset.name.clone());
        self.eq.set(enabled, preset);

        if let Ok(mut state) = self.state.lock() {
            state.eq_enabled = enabled;
            if let Some(name) = preset_name {
                state.eq_preset = name;
            }
        }

        Ok(())
    }

    /// Runtime spatial state. Like `eq_runtime`, preview writes with
    /// `persist = false` are visible here before they reach `config.json`.
    pub fn spatial_runtime(&self) -> (bool, SpatialPreset) {
        (self.spatial.enabled(), self.spatial.snapshot())
    }

    pub fn set_spatial(&self, enabled: bool, preset: Option<SpatialPreset>) -> Result<()> {
        self.spatial.set(enabled, preset);

        if let Ok(mut state) = self.state.lock() {
            state.spatial_enabled = enabled;
        }

        // Loading a missing/bad IR or HRTF must never block playback: the
        // status reports the error and that module stays bypassed.
        if let Err(error) = self.refresh_spatial_ir() {
            tracing::warn!("spatial IR not ready: {error}");
        }
        if let Err(error) = self.refresh_spatial_hrtf() {
            tracing::warn!("spatial HRTF not ready: {error}");
        }

        Ok(())
    }

    /// Loads and validates an IR file for the current stream rate and makes it
    /// the cached convolution template. Does not modify the spatial preset.
    pub fn load_spatial_ir(&self, path: &str) -> std::result::Result<IrInfo, String> {
        let _guard = self
            .spatial_ir_lock
            .lock()
            .map_err(|_| "spatial IR loader lock is poisoned".to_string())?;
        let stream_rate = self.stream_rate.load(Ordering::Relaxed).max(1);
        let loaded = Arc::new(load_ir(std::path::Path::new(path))?);
        let prepared = PreparedIr::new_from_loaded(&loaded, stream_rate)?;
        let info = prepared.info().clone();
        self.spatial.install_ir(loaded, prepared);
        Ok(info)
    }

    /// Loads a static HRTF profile (or custom SOFA file), extracts the two
    /// virtual-speaker filters at the current stream rate, and installs the
    /// prepared kernel. Does not modify the spatial preset.
    pub fn load_spatial_hrtf(&self, config: &HrtfConfig) -> std::result::Result<HrtfInfo, String> {
        config.validate()?;
        let _guard = self
            .spatial_ir_lock
            .lock()
            .map_err(|_| "spatial IR loader lock is poisoned".to_string())?;
        let stream_rate = self.stream_rate.load(Ordering::Relaxed).max(1);
        let source_key = hrtf_source_key(config);
        let source = match self.spatial.cached_hrtf_source(&source_key) {
            Some(source) => source,
            None => Arc::new(LoadedHrtf::load(config)?),
        };
        let prepared = prepare_hrtf(&source, config, stream_rate)?;
        let info = prepared.info.clone();
        self.spatial.install_hrtf(source, prepared);
        Ok(info)
    }

    pub fn spatial_status(&self) -> SpatialStatus {
        let stream_rate = self.stream_rate.load(Ordering::Relaxed).max(1);
        let bypassed = AudioMode::from_u8(self.audio_mode.load(Ordering::Relaxed))
            == AudioMode::Bitperfect
            || self.native_playing.load(Ordering::Relaxed)
            || self.dop_active.load(Ordering::Relaxed);
        self.spatial.status(stream_rate, bypassed)
    }

    fn refresh_spatial_ir(&self) -> std::result::Result<(), String> {
        let Ok(_guard) = self.spatial_ir_lock.try_lock() else {
            // The background worker is already preparing an IR; it re-reads
            // the preset on the next tick, so a slider drag never blocks IPC.
            return Ok(());
        };
        let stream_rate = self.stream_rate.load(Ordering::Relaxed).max(1);
        match prepare_spatial_ir(&self.spatial, stream_rate) {
            Ok(()) => Ok(()),
            Err(error) => {
                if let Some(path) = self.spatial.snapshot().convolution.and_then(|convolution| {
                    (convolution.enabled && !convolution.ir_path.trim().is_empty())
                        .then_some(convolution.ir_path)
                }) {
                    self.spatial.set_ir_error(&path, error.clone());
                }
                Err(error)
            }
        }
    }

    fn refresh_spatial_hrtf(&self) -> std::result::Result<(), String> {
        let Ok(_guard) = self.spatial_ir_lock.try_lock() else {
            // The background worker is already preparing audio DSP data; it
            // re-reads the preset on the next tick, so IPC never blocks.
            return Ok(());
        };
        let stream_rate = self.stream_rate.load(Ordering::Relaxed).max(1);
        match prepare_spatial_hrtf(&self.spatial, stream_rate) {
            Ok(()) => Ok(()),
            Err(error) => {
                if let Some(hrtf) = self.spatial.snapshot().hrtf {
                    let key = hrtf_key(&hrtf);
                    self.spatial.set_hrtf_error(&key, error.clone());
                }
                Err(error)
            }
        }
    }

    pub fn set_equal_loudness(&self, config: EqualLoudnessConfig) -> Result<()> {
        let config = config.sanitized();
        self.equal_loudness.set(config);

        if let Ok(mut state) = self.state.lock() {
            state.loudness_enabled = config.enabled;
            state.loudness_amount = config.amount;
        }

        Ok(())
    }

    pub fn play(&self) -> Result<()> {
        self.send(PlayerCommand::Play)
    }

    pub fn pause(&self) -> Result<()> {
        self.send(PlayerCommand::Pause)
    }

    pub fn resume(&self) -> Result<()> {
        let (needs_reconnect, status) = self
            .state
            .lock()
            .map(|state| (state.output_notice.is_some(), state.status))
            .unwrap_or((false, PlaybackStatus::Stopped));
        if needs_reconnect {
            self.output_epoch.fetch_add(1, Ordering::Relaxed);
        }

        if status == PlaybackStatus::Stopped {
            self.send(PlayerCommand::Play)
        } else {
            self.send(PlayerCommand::Resume)
        }
    }

    pub fn stop(&self) -> Result<()> {
        self.send(PlayerCommand::Stop)
    }

    fn volume_bypasses(&self) -> bool {
        self.audio_mode.load(Ordering::Relaxed) == AudioMode::Bitperfect.as_u8()
            || self.dop_active.load(Ordering::Relaxed)
            || self.native_active.load(Ordering::Relaxed)
    }

    /// Re-reads the active hardware mixer once and mirrors it into the cached
    /// state. Only explicit transitions call this; `state()` never spawns a
    /// subprocess.
    fn refresh_hardware_state(&self) {
        let bypasses = self.volume_bypasses();
        let hardware = if bypasses {
            self.hardware_for_mode(false)
        } else {
            None
        };
        apply_hardware_volume_state(&self.state, bypasses, hardware.as_ref(), &self.volume);
    }

    pub fn set_volume(&self, volume: f32) -> Result<()> {
        // Bit-perfect, DoP and native DSD bypass the software gain, so the only
        // honest volume control is the device's own hardware control. When the
        // output has none, reject rather than silently changing samples.
        if self.volume_bypasses() {
            return self.set_bitperfect_volume(volume);
        }

        self.send(PlayerCommand::SetVolume(volume))
    }

    /// Re-reads the system default sink and resolves its PCM hardware control.
    /// `pw-dump`/`pactl` are subprocesses, so this runs on output changes, not
    /// on every volume step.
    pub(crate) fn refresh_output_info(&self) {
        refresh_output_info(&self.output);
    }

    /// PCM hardware volume for the sink the stream is connected to.
    fn hardware_for_output(&self, allow_default: bool) -> Option<HardwareVolume> {
        let mut output = self.output.lock().ok()?;
        if !output.probed || (allow_default && output.hardware.is_none()) {
            if !allow_default {
                return None;
            }
            *output = resolve_output_state();
        }
        output.hardware.clone()
    }

    /// The active hardware control for the current playback mode: the native
    /// DSD/DoP mixer installed by the backend, or the PCM output's mixer.
    fn hardware_for_mode(&self, allow_default: bool) -> Option<HardwareVolume> {
        if self.native_active.load(Ordering::Relaxed) || self.dop_active.load(Ordering::Relaxed) {
            return self.hardware.lock().ok().and_then(|slot| slot.clone());
        }
        self.hardware_for_output(allow_default)
    }

    /// Stable key of the hardware target currently owning the slider, for
    /// persisting the level per device.
    pub fn hardware_key(&self) -> Option<String> {
        self.hardware_for_mode(false)
            .map(|hardware| hardware.key().to_string())
    }

    /// Volume for [`AudioMode::Bitperfect`]: the output's hardware control, or
    /// an error when the sink has none (software gain would change samples).
    fn set_bitperfect_volume(&self, volume: f32) -> Result<()> {
        let volume = volume.clamp(0.0, 1.0);
        let hardware = self
            .hardware_for_mode(true)
            .ok_or_else(|| Error::Audio("bit-perfect：当前输出没有可用的硬件音量".into()))?;

        hardware.set(volume)?;
        if let Ok(mut saved) = self.saved_hardware.lock() {
            saved.insert(hardware.key().to_string(), volume);
        }

        if let Ok(mut state) = self.state.lock() {
            state.volume_control = Some(VolumeControl::Hardware);
            state.hardware_volume = Some(volume);
            state.volume = volume;
        }

        Ok(())
    }

    pub fn set_hardware_volume(&self, volume: f32) -> Result<()> {
        let volume = volume.clamp(0.0, 1.0);
        let hardware = self
            .hardware
            .lock()
            .map_err(|_| Error::Audio("hardware mixer state poisoned".into()))?
            .clone()
            .ok_or_else(|| Error::Audio("native DSD hardware volume unavailable".into()))?;
        hardware.set(volume)?;
        if let Ok(mut saved) = self.saved_hardware.lock() {
            saved.insert(hardware.key().to_string(), volume);
        }

        if let Ok(mut state) = self.state.lock() {
            state.volume_control = Some(VolumeControl::Hardware);
            state.hardware_volume = Some(volume);
            state.volume = volume;
        }

        Ok(())
    }

    /// Applies the persisted software volume and per-device hardware levels at
    /// engine start. Hardware levels are only written when a matching mixer is
    /// adopted later.
    pub fn set_startup_volume(&self, volume: f32, hardware_volumes: HashMap<String, f32>) {
        let volume = volume.clamp(0.0, 1.0);
        self.volume.store(volume.to_bits(), Ordering::Relaxed);
        if let Ok(mut state) = self.state.lock() {
            state.volume = volume;
        }
        if let Ok(mut saved) = self.saved_hardware.lock() {
            *saved = hardware_volumes
                .into_iter()
                .map(|(key, volume)| (key, volume.clamp(0.0, 1.0)))
                .collect();
        }
    }

    fn send(&self, command: PlayerCommand) -> Result<()> {
        self.tx
            .send(command)
            .map_err(|_| Error::Audio("player thread stopped".into()))
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.monitor_shutdown.store(true, Ordering::Relaxed);
        let _ = self.tx.send(PlayerCommand::Shutdown);
    }
}

/// Displays playback position aligned with what is audible: the FIR stage
/// delays output by a fixed number of frames, so those frames are not yet
/// heard and must not be counted in the progress position.
fn compensated_position_ms(frames: u64, current_start: u64, latency_frames: u32, rate: u64) -> u64 {
    frames
        .saturating_sub(current_start)
        .saturating_sub(u64::from(latency_frames))
        .saturating_mul(1_000)
        / rate.max(1)
}

/// Re-resolves the system default sink and its PCM hardware-volume control.
///
/// `pw-dump`/`pactl` are subprocesses, so this runs on an output change
/// (selection, default change, end of native DSD), never per volume step.
pub(crate) fn refresh_output_info(output: &Mutex<OutputState>) {
    if let Ok(mut slot) = output.lock() {
        *slot = resolve_output_state();
    }
}

fn resolve_output_state() -> OutputState {
    #[cfg(windows)]
    {
        OutputState {
            hardware: HardwareVolume::open_default(),
            probed: true,
            ..OutputState::default()
        }
    }

    #[cfg(not(windows))]
    {
        let Some(output) = crate::sink::default_output() else {
            return OutputState::default();
        };
        let hardware = HardwareVolume::for_output(&output);
        let description = output.description.or(Some(output.name));
        OutputState {
            description,
            hardware,
            probed: true,
        }
    }
}

/// Whether bit-perfect is actually in effect, not merely requested.
///
/// Windows only reaches it through an exclusive stream; a shared fallback keeps
/// the DSP bypass but cannot claim bit-exactness. Linux has no exclusive-mode
/// concept, so the requested policy is the claim there. DoP implies the bypass
/// on its own because the packed words must not be touched.
fn bitperfect_in_effect(
    mode: AudioMode,
    native_dsd: bool,
    exclusive: bool,
    dop: bool,
    requires_exclusive: bool,
) -> bool {
    dop || (mode == AudioMode::Bitperfect && !native_dsd && (!requires_exclusive || exclusive))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitperfect_needs_an_exclusive_stream_on_windows() {
        assert!(bitperfect_in_effect(
            AudioMode::Bitperfect,
            false,
            true,
            false,
            true
        ));
        assert!(!bitperfect_in_effect(
            AudioMode::Bitperfect,
            false,
            false,
            false,
            true
        ));
        // Linux has no exclusive mode; the requested policy is the claim.
        assert!(bitperfect_in_effect(
            AudioMode::Bitperfect,
            false,
            false,
            false,
            false
        ));
        assert!(!bitperfect_in_effect(
            AudioMode::Fixed48,
            false,
            true,
            false,
            true
        ));
        // Native DSD takes its own path and is never "bit-perfect PCM".
        assert!(!bitperfect_in_effect(
            AudioMode::Bitperfect,
            true,
            true,
            false,
            true
        ));
        // DoP is its own bypass and reports bit-perfect regardless of mode.
        assert!(bitperfect_in_effect(
            AudioMode::Fixed48,
            false,
            true,
            true,
            true
        ));
    }

    #[test]
    fn display_position_subtracts_fir_latency() {
        assert_eq!(compensated_position_ms(48_000, 0, 0, 48_000), 1_000);
        assert_eq!(compensated_position_ms(48_256, 0, 256, 48_000), 1_000);
        assert_eq!(compensated_position_ms(100, 0, 256, 48_000), 0);
        assert_eq!(
            compensated_position_ms(48_000 + 1_000, 1_000, 256, 48_000),
            994
        );
    }
}
