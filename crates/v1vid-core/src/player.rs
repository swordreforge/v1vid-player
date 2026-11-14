use std::borrow::Cow;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use std::process::Command;

use crossbeam_channel::{Receiver, Sender, unbounded};
use pipewire as pw;
use pipewire::properties::properties;
use pipewire::spa;
use pipewire::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pipewire::spa::pod::serialize::PodSerializer;
use pipewire::spa::pod::{
    Object as PodObject, Property as PodProperty, Value as PodValue, ValueArray,
};
use pipewire::spa::utils::Id as SpaId;
use rtrb::{Producer, PushError, RingBuffer};
use serde_json::Value as JsonValue;
use spa::pod::Pod;
use symphonia::core::codecs::audio::well_known::{CODEC_ID_AAC, CODEC_ID_OPUS};
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::packet::Packet;
use symphonia::core::units::Time;

use crate::aac::AacDecoder;
use crate::crossfeed::Crossfeed;
use crate::dsd::{DsfHeader, DsfRawReader, DsfReader};
use crate::eq::{EqControl, EqPreset, EqProcessor, soft_limit};
use crate::error::{Error, Result};
use crate::hardware_volume::HardwareVolume;
use crate::loudness::{EbuR128, LoudnessAnalysis};
use crate::model::{
    CrossfeedMode, DsdMode, LoopMode, PlaybackStatus, PlayerState, ReplayGainMode, Track,
};
use crate::replaygain;
use crate::resample::StreamResampler;

/// 读取内核隔离核列表（/sys/devices/system/cpu/isolated，例如 "18-19"）。
fn isolated_cpus() -> Vec<usize> {
    let Ok(text) = std::fs::read_to_string("/sys/devices/system/cpu/isolated") else {
        return Vec::new();
    };
    let mut cpus = Vec::new();
    for part in text.trim().split(',') {
        if part.is_empty() {
            continue;
        }
        match part.split_once('-') {
            Some((start, end)) => {
                if let (Ok(start), Ok(end)) = (start.parse::<usize>(), end.parse::<usize>()) {
                    cpus.extend(start..=end);
                }
            }
            None => {
                if let Ok(cpu) = part.parse::<usize>() {
                    cpus.push(cpu);
                }
            }
        }
    }
    cpus.retain(|&cpu| cpu < libc::CPU_SETSIZE as usize);
    cpus
}

/// 把当前线程钉到给定 CPU，成功返回 true。
fn pin_current_thread(cpus: &[usize]) -> bool {
    if cpus.is_empty() {
        return false;
    }
    unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        for &cpu in cpus {
            libc::CPU_SET(cpu, &mut set);
        }
        libc::sched_setaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &set) == 0
    }
}

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: usize = 2;
const RING_SECONDS: usize = 4;
const RING_SAMPLES: usize = SAMPLE_RATE as usize * CHANNELS * RING_SECONDS;
const DEFAULT_VOLUME: f32 = 0.7;

#[derive(Debug)]
pub enum PlayerCommand {
    Load { track: Box<Track> },
    PlayQueue { tracks: Vec<Track>, index: usize },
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
    queue_tracks: Arc<Mutex<Vec<Track>>>,
    position_frames: Arc<AtomicU64>,
    pending_track: Arc<Mutex<Option<(Track, u64)>>>,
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
    crossfeed: Arc<AtomicU8>,
    eq: Arc<EqControl>,
    native_active: Arc<AtomicBool>,
    hardware: Arc<Mutex<Option<HardwareVolume>>>,
}

impl Player {
    pub fn new() -> Result<Self> {
        let (producer, consumer) = RingBuffer::<f32>::new(RING_SAMPLES);
        let (tx, rx) = unbounded();

        let state = Arc::new(Mutex::new(PlayerState {
            volume: DEFAULT_VOLUME,
            ..Default::default()
        }));
        let queue_tracks = Arc::new(Mutex::new(Vec::new()));
        let position_frames = Arc::new(AtomicU64::new(0));
        let pending_track = Arc::new(Mutex::new(None));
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
        let crossfeed = Arc::new(AtomicU8::new(CrossfeedMode::Off.as_u8()));
        let native_active = Arc::new(AtomicBool::new(false));
        let hardware = Arc::new(Mutex::new(None));
        let pcm_connected = Arc::new(AtomicBool::new(true));
        let eq = Arc::new(EqControl::new(EqPreset::flat()));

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
            hardware: hardware.clone(),
            pcm_connected: pcm_connected.clone(),
        };

        let audio_paused = paused.clone();
        let audio_volume = volume.clone();
        let audio_position = position_frames.clone();
        let audio_flush_epoch = flush_epoch.clone();
        let audio_flush_ack = flush_ack.clone();
        let audio_native_active = native_active.clone();
        let audio_pcm_connected = pcm_connected.clone();
        let audio_eq = eq.clone();
        let audio_crossfeed = crossfeed.clone();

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
                        pcm_connected: audio_pcm_connected,
                        eq: audio_eq,
                        crossfeed: audio_crossfeed,
                    },
                ) {
                    tracing::error!("audio output stopped: {error}");
                }
            })?;

        std::thread::Builder::new()
            .name("v1vid-decoder".into())
            .spawn(move || run_decoder(rx, producer, shared))?;

        Ok(Self {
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
            crossfeed,
            eq,
            native_active,
            hardware,
        })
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
            if let Ok(mut shared) = self.state.lock() {
                shared.status = PlaybackStatus::Stopped;
            }
        }

        let current_start = self.current_start_frames.load(Ordering::Relaxed);
        state.position_ms = if state.status == PlaybackStatus::Stopped {
            if finished { state.duration_ms } else { 0 }
        } else {
            frames.saturating_sub(current_start).saturating_mul(1000) / SAMPLE_RATE as u64
        };
        state.volume = f32::from_bits(self.volume.load(Ordering::Relaxed));
        state.crossfade_ms = self.crossfade_ms.load(Ordering::Relaxed);
        state.dsd_mode = DsdMode::from_u8(self.dsd_mode.load(Ordering::Relaxed));
        state.eq_enabled = self.eq.enabled();
        state.eq_preset = self.eq.preset_name();
        state.replaygain_mode =
            ReplayGainMode::from_u8(self.replaygain_mode.load(Ordering::Relaxed));
        state.replaygain_target_lufs =
            f32::from_bits(self.replaygain_target_lufs.load(Ordering::Relaxed));
        state.crossfeed = CrossfeedMode::from_u8(self.crossfeed.load(Ordering::Relaxed));
        state.native_dsd = self.native_active.load(Ordering::Relaxed);
        state.hardware_volume = if state.native_dsd {
            self.hardware
                .lock()
                .ok()
                .and_then(|hardware| hardware.as_ref().and_then(HardwareVolume::read))
        } else {
            None
        };
        state
    }

    pub fn load(&self, track: Track) -> Result<()> {
        if let Ok(mut state) = self.state.lock() {
            state.status = PlaybackStatus::Playing;
            state.track = Some(track.clone());
            state.position_ms = 0;
            state.duration_ms = track.duration_ms;
            state.queue_len = 1;
            state.queue_index = 0;
        }

        self.send(PlayerCommand::Load {
            track: Box::new(track),
        })
    }

    pub fn play_queue(&self, tracks: Vec<Track>, index: usize) -> Result<()> {
        if tracks.is_empty() {
            return Err(Error::Audio("empty queue".into()));
        }

        let index = index.min(tracks.len() - 1);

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
            .map(|tracks| tracks.clone())
            .unwrap_or_default()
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

    pub fn set_crossfeed(&self, mode: CrossfeedMode) -> Result<()> {
        self.crossfeed.store(mode.as_u8(), Ordering::Relaxed);

        if let Ok(mut state) = self.state.lock() {
            state.crossfeed = mode;
        }

        Ok(())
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

    pub fn play(&self) -> Result<()> {
        self.send(PlayerCommand::Play)
    }

    pub fn pause(&self) -> Result<()> {
        self.send(PlayerCommand::Pause)
    }

    pub fn resume(&self) -> Result<()> {
        let status = self
            .state
            .lock()
            .map(|state| state.status)
            .unwrap_or(PlaybackStatus::Stopped);
        if status == PlaybackStatus::Stopped {
            self.send(PlayerCommand::Play)
        } else {
            self.send(PlayerCommand::Resume)
        }
    }

    pub fn stop(&self) -> Result<()> {
        self.send(PlayerCommand::Stop)
    }

    pub fn set_volume(&self, volume: f32) -> Result<()> {
        self.send(PlayerCommand::SetVolume(volume))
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

        if let Ok(mut state) = self.state.lock() {
            state.hardware_volume = Some(volume);
        }

        Ok(())
    }

    fn send(&self, command: PlayerCommand) -> Result<()> {
        self.tx
            .send(command)
            .map_err(|_| Error::Audio("player thread stopped".into()))
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.tx.send(PlayerCommand::Shutdown);
    }
}

#[derive(Clone)]
struct Shared {
    state: Arc<Mutex<PlayerState>>,
    queue_tracks: Arc<Mutex<Vec<Track>>>,
    paused: Arc<AtomicBool>,
    volume: Arc<AtomicU32>,
    position: Arc<AtomicU64>,
    pending_track: Arc<Mutex<Option<(Track, u64)>>>,
    pending_start: Arc<AtomicU64>,
    current_start: Arc<AtomicU64>,
    finish_at: Arc<AtomicU64>,
    pending_queue_index: Arc<AtomicUsize>,
    flush_epoch: Arc<AtomicU64>,
    flush_ack: Arc<AtomicU64>,
    loop_mode: Arc<AtomicU8>,
    crossfade_ms: Arc<AtomicU64>,
    dsd_mode: Arc<AtomicU8>,
    replaygain_mode: Arc<AtomicU8>,
    replaygain_target_lufs: Arc<AtomicU32>,
    native_active: Arc<AtomicBool>,
    hardware: Arc<Mutex<Option<HardwareVolume>>>,
    pcm_connected: Arc<AtomicBool>,
}

impl Shared {
    fn begin(&self, track: &Track) {
        self.flush();
        self.position.store(0, Ordering::Relaxed);
        self.pending_start.store(0, Ordering::Relaxed);
        self.current_start.store(0, Ordering::Relaxed);
        self.finish_at.store(0, Ordering::Relaxed);
        self.paused.store(false, Ordering::Relaxed);

        if let Ok(mut pending) = self.pending_track.lock() {
            *pending = None;
        }

        if let Ok(mut state) = self.state.lock() {
            state.status = PlaybackStatus::Playing;
            state.track = Some(track.clone());
            state.position_ms = 0;
            state.duration_ms = track.duration_ms;
            state.volume = f32::from_bits(self.volume.load(Ordering::Relaxed));
        }
    }

    fn begin_native(&self, track: &Track) {
        self.position.store(0, Ordering::Relaxed);
        self.pending_start.store(0, Ordering::Relaxed);
        self.current_start.store(0, Ordering::Relaxed);
        self.finish_at.store(0, Ordering::Relaxed);
        self.paused.store(false, Ordering::Relaxed);

        if let Ok(mut pending) = self.pending_track.lock() {
            *pending = None;
        }

        if let Ok(mut state) = self.state.lock() {
            state.status = PlaybackStatus::Playing;
            state.track = Some(track.clone());
            state.position_ms = 0;
            state.duration_ms = track.duration_ms;
            state.volume = f32::from_bits(self.volume.load(Ordering::Relaxed));
        }
    }

    fn advance_to(&self, track: &Track, pending_frames: u64) {
        let start = self
            .position
            .load(Ordering::Relaxed)
            .saturating_add(pending_frames);

        tracing::debug!(
            "advance_to title={} position={} pending={} start={}",
            track.title,
            self.position.load(Ordering::Relaxed),
            pending_frames,
            start
        );

        if let Ok(mut pending) = self.pending_track.lock() {
            *pending = Some((track.clone(), track.duration_ms));
        }
        self.pending_start.store(start, Ordering::Relaxed);
        self.finish_at.store(0, Ordering::Relaxed);
        self.paused.store(false, Ordering::Relaxed);

        if let Ok(mut state) = self.state.lock() {
            state.status = PlaybackStatus::Playing;
            state.volume = f32::from_bits(self.volume.load(Ordering::Relaxed));
        }
    }

    fn crossfade_frames(&self) -> usize {
        let millis = self.crossfade_ms.load(Ordering::Relaxed);
        ((millis.saturating_mul(SAMPLE_RATE as u64)) / 1000) as usize
    }

    fn pause(&self) {
        self.paused.store(true, Ordering::Relaxed);
        self.set_status(PlaybackStatus::Paused);
    }

    fn resume(&self) {
        self.paused.store(false, Ordering::Relaxed);
        self.set_status(PlaybackStatus::Playing);
    }

    fn stop(&self) {
        self.paused.store(true, Ordering::Relaxed);
        self.flush();
        self.position.store(0, Ordering::Relaxed);
        self.pending_start.store(0, Ordering::Relaxed);
        self.current_start.store(0, Ordering::Relaxed);
        self.finish_at.store(0, Ordering::Relaxed);
        if let Ok(mut pending) = self.pending_track.lock() {
            *pending = None;
        }
        self.set_status(PlaybackStatus::Stopped);
    }

    fn schedule_finish(&self, pending_frames: u64) {
        let at = self
            .position
            .load(Ordering::Relaxed)
            .saturating_add(pending_frames);
        self.finish_at.store(at, Ordering::Relaxed);
    }

    fn set_status(&self, status: PlaybackStatus) {
        if let Ok(mut state) = self.state.lock() {
            state.status = status;
            state.volume = f32::from_bits(self.volume.load(Ordering::Relaxed));
        }
    }

    fn set_volume(&self, volume: f32) {
        let volume = volume.clamp(0.0, 1.0);
        self.volume.store(volume.to_bits(), Ordering::Relaxed);
        if let Ok(mut state) = self.state.lock() {
            state.volume = volume;
        }
    }

    fn set_hardware(&self, hardware: Option<HardwareVolume>) {
        let volume = hardware.as_ref().and_then(HardwareVolume::read);

        if let Ok(mut slot) = self.hardware.lock() {
            *slot = hardware;
        }

        if let Ok(mut state) = self.state.lock() {
            state.hardware_volume = volume;
        }
    }

    fn mirror_queue(&self, tracks: &[Track]) {
        if let Ok(mut shared) = self.queue_tracks.lock() {
            shared.clear();
            shared.extend_from_slice(tracks);
        }
    }

    fn set_queue_info(&self, len: usize, index: usize, defer_index: bool) {
        if let Ok(mut state) = self.state.lock() {
            state.queue_len = len;
            state.loop_mode = self.loop_mode();

            if defer_index {
                self.pending_queue_index.store(index, Ordering::Relaxed);
            } else {
                state.queue_index = index;
            }
        }
    }

    fn loop_mode(&self) -> LoopMode {
        LoopMode::from_u8(self.loop_mode.load(Ordering::Relaxed))
    }

    fn dsd_mode(&self) -> DsdMode {
        DsdMode::from_u8(self.dsd_mode.load(Ordering::Relaxed))
    }

    fn replaygain_mode(&self) -> ReplayGainMode {
        ReplayGainMode::from_u8(self.replaygain_mode.load(Ordering::Relaxed))
    }

    fn replaygain_target_lufs(&self) -> f32 {
        f32::from_bits(self.replaygain_target_lufs.load(Ordering::Relaxed))
    }

    fn set_loop(&self, mode: LoopMode) {
        self.loop_mode.store(mode.as_u8(), Ordering::Relaxed);
        if let Ok(mut state) = self.state.lock() {
            state.loop_mode = mode;
        }
    }

    fn seek_to(&self, position_ms: u64) {
        let frames = position_ms.saturating_mul(SAMPLE_RATE as u64) / 1000;
        self.position.store(frames, Ordering::Relaxed);
        self.pending_start.store(0, Ordering::Relaxed);
        self.current_start.store(0, Ordering::Relaxed);
        self.finish_at.store(0, Ordering::Relaxed);
        if let Ok(mut pending) = self.pending_track.lock() {
            *pending = None;
        }
        if let Ok(mut state) = self.state.lock() {
            state.position_ms = position_ms;
        }
    }

    fn position_frames(&self) -> u64 {
        self.position.load(Ordering::Relaxed)
    }

    fn flush(&self) {
        let epoch = self.flush_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        let start = Instant::now();

        while self.flush_ack.load(Ordering::Acquire) < epoch
            && start.elapsed() < Duration::from_millis(500)
        {
            thread::sleep(Duration::from_millis(1));
        }
    }
}

enum Flow {
    Done { tail: Vec<f32> },
    NextTrack,
    PreviousTrack,
    JumpTo(usize),
    Load(Box<Track>),
    PlayQueue { tracks: Vec<Track>, index: usize },
    Stop,
    Shutdown,
}

struct Pending {
    track: Track,
    tail: Vec<f32>,
    auto: bool,
}

#[derive(Default)]
struct QueueState {
    tracks: Vec<Track>,
    index: usize,
}

impl QueueState {
    fn set(&mut self, tracks: Vec<Track>, index: usize) {
        self.tracks = tracks;
        self.index = if self.tracks.is_empty() {
            0
        } else {
            index.min(self.tracks.len() - 1)
        };
    }

    fn set_single(&mut self, track: Track) {
        self.tracks = vec![track];
        self.index = 0;
    }

    fn jump(&mut self, index: usize) -> Option<Track> {
        if index >= self.tracks.len() {
            return None;
        }
        self.index = index;
        self.current().cloned()
    }

    fn current(&self) -> Option<&Track> {
        self.tracks.get(self.index)
    }

    fn info(&self) -> (usize, usize) {
        (self.tracks.len(), self.index)
    }

    fn next(&mut self, mode: LoopMode) -> Option<Track> {
        if self.tracks.is_empty() {
            return None;
        }

        if self.index + 1 < self.tracks.len() {
            self.index += 1;
            self.current().cloned()
        } else if matches!(mode, LoopMode::All | LoopMode::One) {
            self.index = 0;
            self.current().cloned()
        } else {
            None
        }
    }

    fn previous(&mut self, mode: LoopMode) -> Option<Track> {
        if self.tracks.is_empty() {
            return None;
        }

        if self.index > 0 {
            self.index -= 1;
        } else if matches!(mode, LoopMode::All | LoopMode::One) {
            self.index = self.tracks.len() - 1;
        }

        self.current().cloned()
    }

    fn advance_on_eof(&mut self, mode: LoopMode) -> Option<Track> {
        if self.tracks.is_empty() {
            return None;
        }

        match mode {
            LoopMode::One => self.current().cloned(),
            LoopMode::All => {
                self.index = (self.index + 1) % self.tracks.len();
                self.current().cloned()
            }
            LoopMode::Off => {
                if self.index + 1 < self.tracks.len() {
                    self.index += 1;
                    self.current().cloned()
                } else {
                    None
                }
            }
        }
    }
}

fn run_decoder(rx: Receiver<PlayerCommand>, mut producer: Producer<f32>, shared: Shared) {
    let mut queue = QueueState::default();
    let mut pending: Option<Pending> = None;

    loop {
        if let Some(next) = pending.take() {
            let Pending { track, tail, auto } = next;

            if !auto {
                shared.begin(&track);
            }

            let (len, index) = queue.info();
            shared.set_queue_info(len, index, auto);
            shared.mirror_queue(&queue.tracks);

            match play_file(&track, &mut producer, &rx, &shared, auto, tail) {
                Ok(Flow::Done { tail }) => {
                    let crossfade = !tail.is_empty() && shared.crossfade_frames() > 0;

                    if let Some(next_track) = queue.advance_on_eof(shared.loop_mode()) {
                        if crossfade {
                            pending = Some(Pending {
                                track: next_track,
                                tail,
                                auto: true,
                            });
                        } else {
                            push_blocking(&mut producer, &tail);
                            pending = Some(Pending {
                                track: next_track,
                                tail: Vec::new(),
                                auto: true,
                            });
                        }
                    } else {
                        push_blocking(&mut producer, &tail);
                        shared.schedule_finish(pending_frames(&producer));
                    }
                }
                Ok(Flow::NextTrack) => {
                    if let Some(next_track) = queue.next(shared.loop_mode()) {
                        pending = Some(Pending {
                            track: next_track,
                            tail: Vec::new(),
                            auto: false,
                        });
                    } else {
                        shared.stop();
                    }
                }
                Ok(Flow::PreviousTrack) => {
                    if let Some(previous) = queue.previous(shared.loop_mode()) {
                        pending = Some(Pending {
                            track: previous,
                            tail: Vec::new(),
                            auto: false,
                        });
                    } else {
                        shared.stop();
                    }
                }
                Ok(Flow::JumpTo(index)) => {
                    if let Some(target) = queue.jump(index) {
                        pending = Some(Pending {
                            track: target,
                            tail: Vec::new(),
                            auto: false,
                        });
                    }
                }
                Ok(Flow::Load(track)) => {
                    queue.set_single((*track).clone());
                    pending = Some(Pending {
                        track: *track,
                        tail: Vec::new(),
                        auto: false,
                    });
                }
                Ok(Flow::PlayQueue { tracks, index }) => {
                    queue.set(tracks, index);
                    if let Some(track) = queue.current().cloned() {
                        pending = Some(Pending {
                            track,
                            tail: Vec::new(),
                            auto: false,
                        });
                    }
                }
                Ok(Flow::Stop) => shared.stop(),
                Ok(Flow::Shutdown) => return,
                Err(error) => {
                    tracing::warn!("play {}: {error}", track.path);
                    if let Some(next_track) = queue.next(shared.loop_mode()) {
                        pending = Some(Pending {
                            track: next_track,
                            tail: Vec::new(),
                            auto: false,
                        });
                    } else {
                        shared.stop();
                    }
                }
            }

            continue;
        }

        match rx.recv() {
            Ok(PlayerCommand::Load { track }) => {
                queue.set_single((*track).clone());
                pending = Some(Pending {
                    track: *track,
                    tail: Vec::new(),
                    auto: false,
                });
            }
            Ok(PlayerCommand::PlayQueue { tracks, index }) => {
                queue.set(tracks, index);
                if let Some(track) = queue.current().cloned() {
                    pending = Some(Pending {
                        track,
                        tail: Vec::new(),
                        auto: false,
                    });
                }
            }
            Ok(PlayerCommand::Play) => {
                if let Some(track) = queue.current().cloned() {
                    pending = Some(Pending {
                        track,
                        tail: Vec::new(),
                        auto: false,
                    });
                } else {
                    shared.stop();
                }
            }
            Ok(PlayerCommand::Next) => {
                if let Some(next_track) = queue.next(shared.loop_mode()) {
                    pending = Some(Pending {
                        track: next_track,
                        tail: Vec::new(),
                        auto: false,
                    });
                } else {
                    shared.stop();
                }
            }
            Ok(PlayerCommand::Previous) => {
                if let Some(previous) = queue.previous(shared.loop_mode()) {
                    pending = Some(Pending {
                        track: previous,
                        tail: Vec::new(),
                        auto: false,
                    });
                } else {
                    shared.stop();
                }
            }
            Ok(PlayerCommand::JumpTo(index)) => {
                if let Some(target) = queue.jump(index) {
                    pending = Some(Pending {
                        track: target,
                        tail: Vec::new(),
                        auto: false,
                    });
                }
            }
            Ok(PlayerCommand::SetLoop(mode)) => shared.set_loop(mode),
            Ok(PlayerCommand::Seek(_)) => {}
            Ok(PlayerCommand::Pause) => shared.pause(),
            Ok(PlayerCommand::Resume) => shared.resume(),
            Ok(PlayerCommand::Stop) => shared.stop(),
            Ok(PlayerCommand::SetVolume(volume)) => shared.set_volume(volume),
            Ok(PlayerCommand::Shutdown) | Err(_) => return,
        }
    }
}

struct PlaybackContext<'a> {
    track: &'a Track,
    fade_start_frame: usize,
    hold_enabled: bool,
    decoded_frames: usize,
    tail_hold: Vec<f32>,
    started: bool,
}

fn play_file(
    track: &Track,
    producer: &mut Producer<f32>,
    rx: &Receiver<PlayerCommand>,
    shared: &Shared,
    auto: bool,
    incoming_tail: Vec<f32>,
) -> Result<Flow> {
    if Path::new(&track.path)
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("dsf"))
        && let Some(flow) = play_native_dsd(track, rx, shared)?
    {
        return Ok(flow);
    }

    let mut reader = Reader::open(Path::new(&track.path))?;
    let fade_frames = shared.crossfade_frames();
    let duration_frames =
        ((track.duration_ms as usize).saturating_mul(SAMPLE_RATE as usize)) / 1000;

    tracing::debug!(
        "play_file title={} auto={} tail_frames={} fade_frames={} duration_frames={}",
        track.title,
        auto,
        incoming_tail.len() / 2,
        fade_frames,
        duration_frames
    );
    let hold_enabled =
        fade_frames > 0 && (duration_frames > fade_frames || !incoming_tail.is_empty());

    let mut ctx = PlaybackContext {
        track,
        fade_start_frame: duration_frames.saturating_sub(fade_frames),
        hold_enabled,
        decoded_frames: 0,
        tail_hold: Vec::new(),
        started: !auto,
    };

    if !incoming_tail.is_empty() {
        let wanted_frames = incoming_tail.len() / 2;
        let (mut head, remainder) = decode_head(&mut reader, wanted_frames)?;
        let rg_gain = replaygain::gain_for_track(
            track,
            shared.replaygain_mode(),
            shared.replaygain_target_lufs(),
        );
        if (rg_gain - 1.0).abs() > 1e-6 {
            for sample in &mut head {
                *sample *= rg_gain;
            }
        }
        ctx.decoded_frames = head.len() / 2;

        let mixed = crossfade_mix(&incoming_tail, &head);

        if !mixed.is_empty() {
            if !ctx.started {
                shared.advance_to(track, pending_frames(producer));
                ctx.started = true;
            }

            match push_pcm(producer, &mixed, &mut reader, rx, shared)? {
                PushOutcome::Complete => {}
                PushOutcome::Seeked => {
                    ctx.tail_hold.clear();
                    ctx.decoded_frames = shared.position_frames() as usize;
                    ctx.started = true;
                }
                PushOutcome::Flow(flow) => return Ok(flow),
            }
        }

        if !remainder.is_empty()
            && let Some(flow) =
                process_pcm(&remainder, &mut ctx, producer, &mut reader, rx, shared)?
        {
            return Ok(flow);
        }
    }

    loop {
        if shared.paused.load(Ordering::Relaxed) {
            match rx.try_recv() {
                Ok(PlayerCommand::Resume) => shared.resume(),
                Ok(PlayerCommand::Pause) => {}
                Ok(PlayerCommand::Stop) => return Ok(Flow::Stop),
                Ok(PlayerCommand::Next) => return Ok(Flow::NextTrack),
                Ok(PlayerCommand::Previous) => return Ok(Flow::PreviousTrack),
                Ok(PlayerCommand::JumpTo(index)) => return Ok(Flow::JumpTo(index)),
                Ok(PlayerCommand::Seek(position_ms)) => {
                    seek_to(&mut reader, position_ms, shared)?;
                    ctx.tail_hold.clear();
                    ctx.decoded_frames = shared.position_frames() as usize;
                    ctx.started = true;
                }
                Ok(PlayerCommand::SetLoop(mode)) => shared.set_loop(mode),
                Ok(PlayerCommand::PlayQueue { tracks, index }) => {
                    return Ok(Flow::PlayQueue { tracks, index });
                }
                Ok(PlayerCommand::Load { track }) => return Ok(Flow::Load(track)),
                Ok(PlayerCommand::SetVolume(volume)) => shared.set_volume(volume),
                Ok(PlayerCommand::Play) => shared.resume(),
                Ok(PlayerCommand::Shutdown) => return Ok(Flow::Shutdown),
                Err(_) => thread::sleep(Duration::from_millis(5)),
            }
            continue;
        }

        match rx.try_recv() {
            Ok(PlayerCommand::Pause) => {
                shared.pause();
                continue;
            }
            Ok(PlayerCommand::Resume) => shared.resume(),
            Ok(PlayerCommand::Stop) => return Ok(Flow::Stop),
            Ok(PlayerCommand::Next) => return Ok(Flow::NextTrack),
            Ok(PlayerCommand::Previous) => return Ok(Flow::PreviousTrack),
            Ok(PlayerCommand::JumpTo(index)) => return Ok(Flow::JumpTo(index)),
            Ok(PlayerCommand::Seek(position_ms)) => {
                seek_to(&mut reader, position_ms, shared)?;
                ctx.tail_hold.clear();
                ctx.decoded_frames = shared.position_frames() as usize;
                ctx.started = true;
                continue;
            }
            Ok(PlayerCommand::SetLoop(mode)) => shared.set_loop(mode),
            Ok(PlayerCommand::PlayQueue { tracks, index }) => {
                return Ok(Flow::PlayQueue { tracks, index });
            }
            Ok(PlayerCommand::Load { track }) => return Ok(Flow::Load(track)),
            Ok(PlayerCommand::SetVolume(volume)) => shared.set_volume(volume),
            Ok(PlayerCommand::Play) => {}
            Ok(PlayerCommand::Shutdown) => return Ok(Flow::Shutdown),
            Err(_) => {}
        }

        let Some(decoded) = reader.next_audio()? else {
            let tail_pcm = reader.finish_audio();
            if !tail_pcm.is_empty()
                && let Some(flow) =
                    process_pcm(&tail_pcm, &mut ctx, producer, &mut reader, rx, shared)?
            {
                return Ok(flow);
            }

            tracing::debug!(
                "done title={} decoded_frames={} tail_frames={}",
                track.title,
                ctx.decoded_frames,
                ctx.tail_hold.len() / 2
            );
            return Ok(Flow::Done {
                tail: ctx.tail_hold,
            });
        };

        if let Some(flow) = process_pcm(
            &decoded.samples,
            &mut ctx,
            producer,
            &mut reader,
            rx,
            shared,
        )? {
            return Ok(flow);
        }
    }
}

struct NativeAudioGuard {
    active: Arc<AtomicBool>,
    hardware: Arc<Mutex<Option<HardwareVolume>>>,
    state: Arc<Mutex<PlayerState>>,
}

impl Drop for NativeAudioGuard {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
        if let Ok(mut hardware) = self.hardware.lock() {
            *hardware = None;
        }
        if let Ok(mut state) = self.state.lock() {
            state.hardware_volume = None;
        }
    }
}

struct NativeSetup {
    sink_node: u64,
    sink_port: u64,
    positions: Vec<u32>,
    card_restore: Option<(String, String)>,
    previous_sink: Option<String>,
    hardware: Option<HardwareVolume>,
}

impl Drop for NativeSetup {
    fn drop(&mut self) {
        if let Some((card, profile)) = &self.card_restore {
            if let Err(error) = set_card_profile(card, profile) {
                tracing::warn!("restore DSD card profile: {error}");
            }
            if let Some(sink) = &self.previous_sink {
                thread::sleep(Duration::from_millis(100));
                let _ = Command::new("pactl")
                    .args(["set-default-sink", sink])
                    .status();
            }
        } else if self.sink_node != 0
            && let Err(error) = set_port_config(self.sink_node, "Input", "dsp", true)
        {
            tracing::warn!("restore DSD sink profile: {error}");
        }
    }
}

struct NativeDsdState {
    reader: DsfRawReader,
    track: Track,
    channels: usize,
    frame_rate: u32,
    buffer: Vec<u8>,
    buffer_offset: usize,
    frames_done: u64,
    paused: bool,
    started: bool,
    setup_ready: Arc<AtomicBool>,
    setup_error: Arc<Mutex<Option<String>>>,
    result: Option<Flow>,
    error: Option<String>,
    rx: Receiver<PlayerCommand>,
    shared: Shared,
}

fn play_native_dsd(
    track: &Track,
    rx: &Receiver<PlayerCommand>,
    shared: &Shared,
) -> Result<Option<Flow>> {
    let mode = shared.dsd_mode();
    if mode == DsdMode::Pcm {
        return Ok(None);
    }

    let path = Path::new(&track.path);
    let header = match DsfHeader::read(path) {
        Ok(header) => header,
        Err(error) => {
            if mode == DsdMode::Native {
                return Err(error);
            }
            tracing::warn!("native DSD unavailable: {error}");
            return Ok(None);
        }
    };

    let audio_guard = NativeAudioGuard {
        active: shared.native_active.clone(),
        hardware: shared.hardware.clone(),
        state: shared.state.clone(),
    };
    audio_guard.active.store(true, Ordering::Release);

    let wait_start = Instant::now();
    while (shared.pcm_connected.load(Ordering::Acquire) || pcm_stream_present())
        && wait_start.elapsed() < Duration::from_millis(2000)
    {
        thread::sleep(Duration::from_millis(10));
    }

    if shared.pcm_connected.load(Ordering::Acquire) || pcm_stream_present() {
        let error = Error::Audio("PCM output did not release the DSD sink".into());
        if mode == DsdMode::Native {
            return Err(error);
        }
        tracing::warn!("native DSD unavailable: {error}");
        return Ok(None);
    }

    let setup = match native_setup(&header) {
        Ok(setup) => setup,
        Err(error) => {
            if mode == DsdMode::Native {
                return Err(error);
            }
            tracing::warn!("native DSD unavailable: {error}");
            return Ok(None);
        }
    };

    shared.set_hardware(setup.hardware.clone());
    let outcome = native_play(track, path, &header, setup, rx, shared);
    match outcome {
        Ok(Some(flow)) => Ok(Some(flow)),
        Ok(None) => {
            if mode == DsdMode::Native {
                Err(Error::Audio("native DSD playback unavailable".into()))
            } else {
                Ok(None)
            }
        }
        Err(error) => Err(error),
    }
}

fn native_play(
    track: &Track,
    path: &Path,
    header: &DsfHeader,
    setup: NativeSetup,
    rx: &Receiver<PlayerCommand>,
    shared: &Shared,
) -> Result<Option<Flow>> {
    let reader = match DsfRawReader::open(path) {
        Ok(reader) => reader,
        Err(error) => {
            tracing::warn!("native DSD reader: {error}");
            return Ok(None);
        }
    };

    pw::init();

    let mainloop = match pw::main_loop::MainLoopRc::new(None) {
        Ok(mainloop) => mainloop,
        Err(error) => {
            tracing::warn!("native DSD mainloop: {error}");
            return Ok(None);
        }
    };

    let context = match pw::context::ContextRc::new(&mainloop, None) {
        Ok(context) => context,
        Err(error) => {
            tracing::warn!("native DSD context: {error}");
            return Ok(None);
        }
    };

    let core = match context.connect_rc(None) {
        Ok(core) => core,
        Err(error) => {
            tracing::warn!("native DSD connect: {error}");
            return Ok(None);
        }
    };

    let stream = match pw::stream::StreamBox::new(
        &core,
        "v1vid-dsd",
        properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_ROLE => "Music",
            *pw::keys::MEDIA_CATEGORY => "Playback",
            *pw::keys::AUDIO_CHANNELS => "2",
            "node.name" => "v1vid-dsd",
            "node.autoconnect" => "false",
            "target.object" => setup.sink_node.to_string(),
            "item.node.supports-encoded-fmts" => "true",
            "node.exclusive" => "true",
        },
    ) {
        Ok(stream) => stream,
        Err(error) => {
            tracing::warn!("native DSD stream: {error}");
            return Ok(None);
        }
    };

    let setup_ready = Arc::new(AtomicBool::new(false));
    let setup_error = Arc::new(Mutex::new(None));
    let cancel_setup = Arc::new(AtomicBool::new(false));

    let state = Arc::new(Mutex::new(NativeDsdState {
        reader,
        track: track.clone(),
        channels: header.channels,
        frame_rate: header.sample_rate / 32,
        buffer: Vec::new(),
        buffer_offset: 0,
        frames_done: 0,
        paused: false,
        started: false,
        setup_ready: setup_ready.clone(),
        setup_error: setup_error.clone(),
        result: None,
        error: None,
        rx: rx.clone(),
        shared: shared.clone(),
    }));

    let pin_cpus = isolated_cpus();
    let pinned = AtomicBool::new(false);

    let listener = stream
        .add_local_listener_with_user_data(state.clone())
        .state_changed(|_stream, state, _old, new| {
            if let pw::stream::StreamState::Error(error) = new
                && let Ok(mut state) = state.try_lock()
            {
                state.error = Some(format!("native DSD stream: {error}"));
            }
        })
        .process(move |stream, state| {
            if !pinned.swap(true, Ordering::Relaxed) && pin_current_thread(&pin_cpus) {
                tracing::info!("native DSD thread pinned to CPUs {pin_cpus:?}");
            }

            let Ok(mut state) = state.try_lock() else {
                return;
            };

            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };

            let datas = buffer.datas_mut();
            if datas.is_empty() {
                return;
            }

            let output = &mut datas[0];
            let length = output.data().map(|data| data.len()).unwrap_or(0);
            let stride = state.channels * 4;
            let mut written = 0;

            if state.started
                && !state.paused
                && let Some(data) = output.data()
            {
                while written < data.len() {
                    if state.buffer_offset >= state.buffer.len() {
                        match state.reader.next_block() {
                            Ok(Some(block)) => {
                                state.buffer = block;
                                state.buffer_offset = 0;
                            }
                            Ok(None) => {
                                state.result = Some(Flow::Done { tail: Vec::new() });
                                break;
                            }
                            Err(error) => {
                                state.error = Some(format!("native DSD read: {error}"));
                                break;
                            }
                        }
                    }

                    let available = state.buffer.len() - state.buffer_offset;
                    let take = available.min(data.len() - written);
                    data[written..written + take].copy_from_slice(
                        &state.buffer[state.buffer_offset..state.buffer_offset + take],
                    );
                    state.buffer_offset += take;
                    written += take;
                }
            }

            if length > written
                && let Some(data) = output.data()
            {
                data[written..].fill(0x96);
            }

            let frames = length / stride;
            if state.started && !state.paused {
                state.frames_done = state.frames_done.saturating_add(frames as u64);
                let position_ms =
                    state.frames_done.saturating_mul(1000) / state.frame_rate.max(1) as u64;
                state.shared.position.store(
                    position_ms.saturating_mul(SAMPLE_RATE as u64) / 1000,
                    Ordering::Relaxed,
                );
            }

            let chunk = output.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = stride as _;
            *chunk.size_mut() = length as _;
        })
        .register();

    let listener = match listener {
        Ok(listener) => listener,
        Err(error) => {
            tracing::warn!("native DSD listener: {error}");
            return Ok(None);
        }
    };

    let format = build_dsd_format(header.sample_rate / 8, header.channels, &setup.positions)?;
    let pod = Pod::from_bytes(&format).ok_or_else(|| Error::Audio("invalid DSD format".into()))?;
    let mut params = [pod];

    if let Err(error) = stream.connect(
        spa::utils::Direction::Output,
        None,
        pw::stream::StreamFlags::MAP_BUFFERS | pw::stream::StreamFlags::RT_PROCESS,
        &mut params,
    ) {
        tracing::warn!("native DSD connect stream: {error}");
        return Ok(None);
    }

    let setup_thread = {
        let ready = setup_ready.clone();
        let error = setup_error.clone();
        let cancel = cancel_setup.clone();
        let sink_port = setup.sink_port;
        thread::spawn(move || setup_native_stream(sink_port, ready, error, cancel))
    };

    let timer_state = state.clone();
    let timer_loop = mainloop.clone();
    let timer = mainloop.loop_().add_timer(move |_| {
        if let Ok(mut state) = timer_state.lock() {
            native_tick(&mut state, &timer_loop);
        }
    });

    let timer_result = timer.update_timer(
        Some(Duration::from_millis(20)),
        Some(Duration::from_millis(20)),
    );
    if let Err(error) = timer_result.into_result() {
        tracing::warn!("native DSD timer: {error}");
        return Ok(None);
    }

    mainloop.run();
    drop(timer);
    drop(listener);
    cancel_setup.store(true, Ordering::Release);
    let _ = setup_thread.join();

    let mut state = state.lock().unwrap();

    if !state.started {
        if let Some(error) = state.error.take() {
            tracing::warn!("native DSD setup: {error}");
        }
        return Ok(None);
    }

    if let Some(error) = state.error.take() {
        return Err(Error::Audio(error));
    }

    Ok(state
        .result
        .take()
        .or(Some(Flow::Done { tail: Vec::new() })))
}

fn setup_native_stream(
    sink_port: u64,
    ready: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    cancel: Arc<AtomicBool>,
) {
    let deadline = Instant::now() + Duration::from_secs(3);

    let node_id = loop {
        if cancel.load(Ordering::Acquire) {
            return;
        }

        if let Some(node_id) = find_stream_node_id() {
            break node_id;
        }

        if Instant::now() >= deadline {
            set_native_setup_error(&error, "native DSD stream node timeout".into());
            return;
        }

        thread::sleep(Duration::from_millis(20));
    };

    if let Err(err) = set_port_config(node_id, "Output", "passthrough", false) {
        set_native_setup_error(&error, format!("native DSD stream PortConfig: {err}"));
        return;
    }

    loop {
        if cancel.load(Ordering::Acquire) {
            return;
        }

        if Instant::now() >= deadline {
            set_native_setup_error(&error, "native DSD link timeout".into());
            return;
        }

        if let Some(stream_port) = find_stream_dsd_port() {
            match link_ports(stream_port, sink_port) {
                Ok(()) => {
                    ready.store(true, Ordering::Release);
                    return;
                }
                Err(err) => {
                    set_native_setup_error(&error, format!("native DSD link: {err}"));
                    return;
                }
            }
        }

        thread::sleep(Duration::from_millis(20));
    }
}

fn set_native_setup_error(error: &Arc<Mutex<Option<String>>>, message: String) {
    if let Ok(mut error) = error.lock() {
        *error = Some(message);
    }
}

fn native_tick(state: &mut NativeDsdState, mainloop: &pw::main_loop::MainLoopRc) {
    if state.result.is_some() || state.error.is_some() {
        mainloop.quit();
        return;
    }

    if let Ok(mut error) = state.setup_error.lock()
        && let Some(error) = error.take()
    {
        state.error = Some(error);
        mainloop.quit();
        return;
    }

    if !state.started && state.setup_ready.load(Ordering::Acquire) {
        let track = state.track.clone();
        state.shared.begin_native(&track);
        state.started = true;
    }

    while let Ok(command) = state.rx.try_recv() {
        match command {
            PlayerCommand::Stop => state.result = Some(Flow::Stop),
            PlayerCommand::Next => state.result = Some(Flow::NextTrack),
            PlayerCommand::Previous => state.result = Some(Flow::PreviousTrack),
            PlayerCommand::JumpTo(index) => state.result = Some(Flow::JumpTo(index)),
            PlayerCommand::Load { track } => state.result = Some(Flow::Load(track)),
            PlayerCommand::PlayQueue { tracks, index } => {
                state.result = Some(Flow::PlayQueue { tracks, index });
            }
            PlayerCommand::Shutdown => state.result = Some(Flow::Shutdown),
            PlayerCommand::Seek(position_ms) => {
                if let Err(error) = state.reader.seek(position_ms) {
                    state.error = Some(format!("native DSD seek: {error}"));
                    break;
                }

                state.buffer.clear();
                state.buffer_offset = 0;
                state.frames_done = position_ms.saturating_mul(state.frame_rate as u64) / 1000;
                state.shared.seek_to(position_ms);
            }
            PlayerCommand::Pause => {
                state.paused = true;
                state.shared.pause();
            }
            PlayerCommand::Resume | PlayerCommand::Play => {
                state.paused = false;
                state.shared.resume();
            }
            PlayerCommand::SetLoop(mode) => state.shared.set_loop(mode),
            PlayerCommand::SetVolume(volume) => state.shared.set_volume(volume),
        }
    }

    if state.result.is_some() || state.error.is_some() {
        mainloop.quit();
    }
}

fn native_setup(header: &DsfHeader) -> Result<NativeSetup> {
    let rate = header.sample_rate / 8;
    let (current_sink, _) = find_dsd_sink(rate, header.channels)?;
    let (card, profile, alsa_card) = sink_card_info(current_sink)?;
    let previous_sink = default_sink_name();
    let previous_profile = format!("output:{profile}");
    let switched_profile = profile != "pro-audio";

    let mut setup = NativeSetup {
        sink_node: 0,
        sink_port: 0,
        positions: Vec::new(),
        card_restore: switched_profile.then(|| (card.clone(), previous_profile.clone())),
        previous_sink,
        hardware: None,
    };

    if switched_profile {
        set_card_profile(&card, "pro-audio")?;
        thread::sleep(Duration::from_millis(300));
    }

    let (sink_node, _) = find_dsd_sink_retry(rate, header.channels, 15)?;
    setup.sink_node = sink_node;

    set_port_config(sink_node, "Input", "passthrough", true)?;
    let (sink_port, positions) = find_dsd_sink_port(sink_node, rate, header.channels)?;

    setup.sink_port = sink_port;
    setup.positions = positions;
    setup.hardware = alsa_card.and_then(HardwareVolume::open);
    Ok(setup)
}

fn find_dsd_sink_retry(rate: u32, channels: usize, attempts: usize) -> Result<(u64, String)> {
    let mut last = None;

    for _ in 0..attempts {
        match find_dsd_sink(rate, channels) {
            Ok(found) => return Ok(found),
            Err(error) => {
                last = Some(error);
                thread::sleep(Duration::from_millis(100));
            }
        }
    }

    Err(last.unwrap_or_else(|| Error::Audio("native DSD sink not found".into())))
}

fn sink_card_info(sink_node: u64) -> Result<(String, String, Option<u32>)> {
    let dump = pw_dump()?;
    let objects = dump
        .as_array()
        .ok_or_else(|| Error::Audio("invalid pw-dump output".into()))?;

    let device_id = objects
        .iter()
        .find_map(|object| {
            (object["type"] == "PipeWire:Interface:Node"
                && object["id"].as_u64() == Some(sink_node))
            .then(|| object["info"]["props"]["device.id"].as_u64())
            .flatten()
        })
        .ok_or_else(|| Error::Audio("DSD sink has no device".into()))?;

    let device = objects
        .iter()
        .find(|object| {
            object["type"] == "PipeWire:Interface:Device"
                && object["id"].as_u64() == Some(device_id)
        })
        .ok_or_else(|| Error::Audio("DSD device not found".into()))?;

    let card = device["info"]["props"]["device.name"]
        .as_str()
        .ok_or_else(|| Error::Audio("DSD card name not found".into()))?;
    let profile = device["info"]["props"]["device.profile.name"]
        .as_str()
        .unwrap_or("analog-stereo");
    let alsa_card = device["info"]["props"]["alsa.card"]
        .as_u64()
        .map(|card| card as u32)
        .or_else(|| {
            device["info"]["props"]["alsa.card"]
                .as_str()
                .and_then(|card| card.parse().ok())
        });

    Ok((card.to_string(), profile.to_string(), alsa_card))
}

fn default_sink_name() -> Option<String> {
    Command::new("pactl")
        .args(["get-default-sink"])
        .output()
        .ok()
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn set_card_profile(card: &str, profile: &str) -> Result<()> {
    let output = Command::new("pactl")
        .args(["set-card-profile", card, profile])
        .output()?;

    if !output.status.success() {
        return Err(Error::Audio(format!(
            "set card profile {profile} on {card}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    Ok(())
}

fn find_dsd_sink(rate: u32, channels: usize) -> Result<(u64, String)> {
    let dump = pw_dump()?;
    let default_sink = Command::new("pactl")
        .args(["get-default-sink"])
        .output()
        .ok()
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|value| value.trim().to_string());

    let mut fallback = None;

    for object in dump.as_array().into_iter().flatten() {
        if object["type"] != "PipeWire:Interface:Node" {
            continue;
        }

        let props = &object["info"]["props"];
        if props["media.class"] != "Audio/Sink" {
            continue;
        }

        if !dsd_formats_match(&object["info"]["params"]["EnumFormat"], rate, channels) {
            continue;
        }

        let Some(id) = object["id"].as_u64() else {
            continue;
        };
        let name = props["node.name"].as_str().unwrap_or_default().to_string();

        if default_sink.as_deref() == Some(name.as_str()) {
            return Ok((id, name));
        }

        if fallback.is_none() {
            fallback = Some((id, name));
        }
    }

    fallback.ok_or_else(|| Error::Audio("no PipeWire sink with native DSD support".into()))
}

fn find_dsd_sink_port(node_id: u64, rate: u32, channels: usize) -> Result<(u64, Vec<u32>)> {
    let dump = pw_dump()?;

    for object in dump.as_array().into_iter().flatten() {
        if object["type"] != "PipeWire:Interface:Port" {
            continue;
        }

        let props = &object["info"]["props"];
        if props["node.id"].as_u64() != Some(node_id) || props["port.direction"] != "in" {
            continue;
        }

        let formats = &object["info"]["params"]["EnumFormat"];
        if !dsd_formats_match(formats, rate, channels) {
            continue;
        }

        let Some(port_id) = object["id"].as_u64() else {
            continue;
        };

        let positions = formats
            .as_array()
            .into_iter()
            .flatten()
            .find(|format| format["mediaSubtype"] == "dsd")
            .and_then(|format| format["position"].as_array())
            .map(|positions| {
                positions
                    .iter()
                    .filter_map(|position| position.as_str())
                    .filter_map(channel_id)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        return Ok((port_id, positions));
    }

    Err(Error::Audio(
        "native DSD sink did not expose a DSD port".into(),
    ))
}

fn find_stream_node_id() -> Option<u64> {
    let dump = pw_dump().ok()?;

    dump.as_array()?.iter().find_map(|object| {
        if object["type"] != "PipeWire:Interface:Node" {
            return None;
        }

        (object["info"]["props"]["node.name"] == "v1vid-dsd")
            .then(|| object["id"].as_u64())
            .flatten()
    })
}

fn find_stream_dsd_port() -> Option<u64> {
    let dump = pw_dump().ok()?;
    let objects = dump.as_array()?;

    let node_id = objects.iter().find_map(|object| {
        if object["type"] != "PipeWire:Interface:Node" {
            return None;
        }

        (object["info"]["props"]["node.name"] == "v1vid-dsd")
            .then(|| object["id"].as_u64())
            .flatten()
    })?;

    objects.iter().find_map(|object| {
        if object["type"] != "PipeWire:Interface:Port" {
            return None;
        }

        let props = &object["info"]["props"];
        if props["node.id"].as_u64() != Some(node_id)
            || props["port.direction"] != "out"
            || !object["info"]["params"]["EnumFormat"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|format| format["mediaSubtype"] == "dsd")
        {
            return None;
        }

        object["id"].as_u64()
    })
}

fn build_dsd_format(rate: u32, channels: usize, positions: &[u32]) -> Result<Vec<u8>> {
    let positions = if positions.len() == channels {
        positions.to_vec()
    } else {
        vec![
            spa::sys::SPA_AUDIO_CHANNEL_FL,
            spa::sys::SPA_AUDIO_CHANNEL_FR,
        ]
    };

    let properties = vec![
        PodProperty::new(
            FormatProperties::MediaType.0,
            PodValue::Id(SpaId(MediaType::Audio.as_raw())),
        ),
        PodProperty::new(
            FormatProperties::MediaSubtype.0,
            PodValue::Id(SpaId(MediaSubtype::Dsd.as_raw())),
        ),
        PodProperty::new(
            FormatProperties::AudioBitorder.0,
            PodValue::Id(SpaId(spa::sys::SPA_PARAM_BITORDER_msb)),
        ),
        PodProperty::new(FormatProperties::AudioInterleave.0, PodValue::Int(4)),
        PodProperty::new(FormatProperties::AudioRate.0, PodValue::Int(rate as i32)),
        PodProperty::new(
            FormatProperties::AudioChannels.0,
            PodValue::Int(channels as i32),
        ),
        PodProperty::new(
            FormatProperties::AudioPosition.0,
            PodValue::ValueArray(ValueArray::Id(positions.into_iter().map(SpaId).collect())),
        ),
    ];

    let object = PodObject {
        type_: spa::sys::SPA_TYPE_OBJECT_Format,
        id: spa::sys::SPA_PARAM_EnumFormat,
        properties,
    };

    Ok(
        PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &PodValue::Object(object))
            .map_err(|error| Error::Audio(format!("DSD format: {error:?}")))?
            .0
            .into_inner(),
    )
}

fn set_port_config(node_id: u64, direction: &str, mode: &str, monitor: bool) -> Result<()> {
    let value = format!(
        "{{ \"direction\": \"{direction}\", \"mode\": \"{mode}\", \"monitor\": {monitor}, \"control\": false }}"
    );
    let output = Command::new("pw-cli")
        .args(["set-param", &node_id.to_string(), "PortConfig", &value])
        .output()?;

    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    if !output.status.success() || text.to_ascii_lowercase().contains("error") {
        return Err(Error::Audio(format!(
            "PortConfig {mode} on node {node_id}: {}",
            text.trim()
        )));
    }

    Ok(())
}

fn link_ports(output_port: u64, input_port: u64) -> Result<()> {
    let output = Command::new("pw-link")
        .args([output_port.to_string(), input_port.to_string()])
        .output()?;

    if !output.status.success() {
        return Err(Error::Audio(format!(
            "pw-link {} -> {}: {}",
            output_port,
            input_port,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    Ok(())
}

fn pw_dump() -> Result<JsonValue> {
    let output = Command::new("pw-dump").output()?;
    if !output.status.success() {
        return Err(Error::Audio(format!(
            "pw-dump: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    Ok(serde_json::from_slice(&output.stdout)?)
}

fn pcm_stream_present() -> bool {
    pw_dump()
        .ok()
        .and_then(|dump| {
            dump.as_array().map(|objects| {
                objects.iter().any(|object| {
                    object["type"] == "PipeWire:Interface:Node"
                        && object["info"]["props"]["node.name"] == "v1vid"
                })
            })
        })
        .unwrap_or(false)
}

fn dsd_formats_match(formats: &JsonValue, rate: u32, channels: usize) -> bool {
    formats.as_array().into_iter().flatten().any(|format| {
        format["mediaSubtype"] == "dsd"
            && format["channels"]
                .as_u64()
                .map(|value| value as usize >= channels)
                .unwrap_or(false)
            && rate_matches(&format["rate"], rate)
    })
}

fn rate_matches(rate: &JsonValue, wanted: u32) -> bool {
    if let Some(value) = rate.as_u64() {
        return value == wanted as u64;
    }

    let minimum = rate["min"].as_u64().unwrap_or(0);
    let maximum = rate["max"].as_u64().unwrap_or(u64::MAX);
    (wanted as u64) >= minimum && (wanted as u64) <= maximum
}

fn channel_id(name: &str) -> Option<u32> {
    Some(match name {
        "FL" => spa::sys::SPA_AUDIO_CHANNEL_FL,
        "FR" => spa::sys::SPA_AUDIO_CHANNEL_FR,
        "AUX0" => spa::sys::SPA_AUDIO_CHANNEL_AUX0,
        "AUX1" => spa::sys::SPA_AUDIO_CHANNEL_AUX1,
        _ => return None,
    })
}

fn process_pcm(
    pcm: &[f32],
    ctx: &mut PlaybackContext<'_>,
    producer: &mut Producer<f32>,
    reader: &mut Reader,
    rx: &Receiver<PlayerCommand>,
    shared: &Shared,
) -> Result<Option<Flow>> {
    if pcm.is_empty() {
        return Ok(None);
    }

    let rg_gain = replaygain::gain_for_track(
        ctx.track,
        shared.replaygain_mode(),
        shared.replaygain_target_lufs(),
    );
    let pcm = if (rg_gain - 1.0).abs() > 1e-6 {
        Cow::Owned(pcm.iter().map(|sample| sample * rg_gain).collect())
    } else {
        Cow::Borrowed(pcm)
    };
    let pcm = pcm.as_ref();

    let frames = pcm.len() / 2;

    if !ctx.hold_enabled {
        if !ctx.started {
            shared.advance_to(ctx.track, pending_frames(producer));
            ctx.started = true;
        }

        match push_pcm(producer, pcm, reader, rx, shared)? {
            PushOutcome::Complete => {}
            PushOutcome::Seeked => {
                ctx.tail_hold.clear();
                ctx.decoded_frames = shared.position_frames() as usize;
                ctx.started = true;
            }
            PushOutcome::Flow(flow) => return Ok(Some(flow)),
        }

        ctx.decoded_frames = ctx.decoded_frames.saturating_add(frames);
        return Ok(None);
    }

    let chunk_start = ctx.decoded_frames;
    let chunk_end = chunk_start.saturating_add(frames);

    if chunk_end <= ctx.fade_start_frame {
        if !ctx.started {
            shared.advance_to(ctx.track, pending_frames(producer));
            ctx.started = true;
        }

        match push_pcm(producer, pcm, reader, rx, shared)? {
            PushOutcome::Complete => {}
            PushOutcome::Seeked => {
                ctx.tail_hold.clear();
                ctx.decoded_frames = shared.position_frames() as usize;
                ctx.started = true;
            }
            PushOutcome::Flow(flow) => return Ok(Some(flow)),
        }
    } else if chunk_start >= ctx.fade_start_frame {
        ctx.tail_hold.extend_from_slice(pcm);
    } else {
        let split = (ctx.fade_start_frame - chunk_start) * 2;

        if split > 0 {
            if !ctx.started {
                shared.advance_to(ctx.track, pending_frames(producer));
                ctx.started = true;
            }

            match push_pcm(producer, &pcm[..split], reader, rx, shared)? {
                PushOutcome::Complete => {}
                PushOutcome::Seeked => {
                    ctx.tail_hold.clear();
                    ctx.decoded_frames = shared.position_frames() as usize;
                    ctx.started = true;
                }
                PushOutcome::Flow(flow) => return Ok(Some(flow)),
            }
        }

        ctx.tail_hold.extend_from_slice(&pcm[split..]);
    }

    ctx.decoded_frames = chunk_end;
    Ok(None)
}

enum PushOutcome {
    Complete,
    Seeked,
    Flow(Flow),
}

fn push_pcm(
    producer: &mut Producer<f32>,
    pcm: &[f32],
    reader: &mut Reader,
    rx: &Receiver<PlayerCommand>,
    shared: &Shared,
) -> Result<PushOutcome> {
    for &sample in pcm {
        let mut sample = sample;
        loop {
            match producer.push(sample) {
                Ok(()) => break,
                Err(PushError::Full(returned)) => {
                    sample = returned;

                    match rx.try_recv() {
                        Ok(PlayerCommand::Stop) => return Ok(PushOutcome::Flow(Flow::Stop)),
                        Ok(PlayerCommand::Next) => {
                            return Ok(PushOutcome::Flow(Flow::NextTrack));
                        }
                        Ok(PlayerCommand::Previous) => {
                            return Ok(PushOutcome::Flow(Flow::PreviousTrack));
                        }
                        Ok(PlayerCommand::JumpTo(index)) => {
                            return Ok(PushOutcome::Flow(Flow::JumpTo(index)));
                        }
                        Ok(PlayerCommand::Seek(position_ms)) => {
                            seek_to(reader, position_ms, shared)?;
                            return Ok(PushOutcome::Seeked);
                        }
                        Ok(PlayerCommand::SetLoop(mode)) => shared.set_loop(mode),
                        Ok(PlayerCommand::PlayQueue { tracks, index }) => {
                            return Ok(PushOutcome::Flow(Flow::PlayQueue { tracks, index }));
                        }
                        Ok(PlayerCommand::Load { track }) => {
                            return Ok(PushOutcome::Flow(Flow::Load(track)));
                        }
                        Ok(PlayerCommand::Shutdown) => {
                            return Ok(PushOutcome::Flow(Flow::Shutdown));
                        }
                        Ok(PlayerCommand::Pause) => shared.pause(),
                        Ok(PlayerCommand::Resume) => shared.resume(),
                        Ok(PlayerCommand::SetVolume(volume)) => shared.set_volume(volume),
                        Ok(PlayerCommand::Play) => {}
                        Err(_) => {}
                    }

                    thread::sleep(Duration::from_millis(2));
                }
            }
        }
    }

    Ok(PushOutcome::Complete)
}

fn decode_head(reader: &mut Reader, frames_wanted: usize) -> Result<(Vec<f32>, Vec<f32>)> {
    let mut all = Vec::new();

    while all.len() / 2 < frames_wanted {
        let Some(decoded) = reader.next_audio()? else {
            all.extend_from_slice(&reader.finish_audio());
            break;
        };

        all.extend_from_slice(&decoded.samples);
    }

    let split = (frames_wanted * 2).min(all.len());
    let remainder = all.split_off(split);
    Ok((all, remainder))
}

fn crossfade_mix(outgoing: &[f32], incoming: &[f32]) -> Vec<f32> {
    let frames = (outgoing.len() / 2).min(incoming.len() / 2);

    if frames == 0 {
        return incoming.to_vec();
    }

    let mut mixed = Vec::with_capacity(incoming.len());

    for frame in 0..frames {
        let position = (frame as f32 + 0.5) / frames as f32;
        let gain_out = 1.0 - position;
        let gain_in = position;

        for channel in 0..2 {
            let a = outgoing[frame * 2 + channel] * gain_out;
            let b = incoming[frame * 2 + channel] * gain_in;
            mixed.push((a + b).clamp(-1.0, 1.0));
        }
    }

    if incoming.len() > frames * 2 {
        mixed.extend_from_slice(&incoming[frames * 2..]);
    }

    mixed
}

fn pending_frames(producer: &Producer<f32>) -> u64 {
    let used = RING_SAMPLES.saturating_sub(producer.slots());
    (used / CHANNELS) as u64
}

fn push_blocking(producer: &mut Producer<f32>, pcm: &[f32]) {
    for &sample in pcm {
        let mut sample = sample;

        while let Err(PushError::Full(returned)) = producer.push(sample) {
            sample = returned;
            thread::sleep(Duration::from_millis(2));
        }
    }
}

fn seek_to(reader: &mut Reader, position_ms: u64, shared: &Shared) -> Result<()> {
    reader.seek(position_ms)?;
    shared.flush();
    shared.seek_to(position_ms);
    Ok(())
}

struct DecodedAudio {
    samples: Vec<f32>,
    rate: u32,
    channels: usize,
    mono: bool,
}

enum Reader {
    Symphonia {
        format: Box<dyn FormatReader>,
        decoder: Decoder,
        track_id: u32,
        resampler: Option<StreamResampler>,
    },
    Dsf(Box<DsfReader>, Option<StreamResampler>),
}

enum Decoder {
    Symphonia(Box<dyn AudioDecoder>),
    Aac(Box<AacDecoder>),
    Opus {
        decoder: Box<rusty_opus::OpusDecoder>,
        channels: usize,
    },
}

impl Reader {
    fn open(path: &Path) -> Result<Self> {
        if path
            .extension()
            .and_then(|value| value.to_str())
            .is_some_and(|value| value.eq_ignore_ascii_case("dsf"))
        {
            return Ok(Self::Dsf(Box::new(DsfReader::open(path)?), None));
        }

        let file = std::fs::File::open(path)?;
        let source = MediaSourceStream::new(Box::new(file), Default::default());

        let mut hint = Hint::new();
        if let Some(extension) = path.extension().and_then(|value| value.to_str()) {
            hint.with_extension(extension);
        }

        let format = symphonia::default::get_probe()
            .probe(
                &hint,
                source,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|error| Error::Audio(format!("probe: {error}")))?;

        let track = format
            .default_track(TrackType::Audio)
            .ok_or_else(|| Error::Audio("no audio track".into()))?;

        let audio_params = track
            .codec_params
            .as_ref()
            .and_then(|params| params.audio())
            .ok_or_else(|| Error::Audio("no audio codec parameters".into()))?;

        let decoder = if audio_params.codec == CODEC_ID_AAC {
            let asc = audio_params
                .extra_data
                .as_deref()
                .ok_or_else(|| Error::Audio("AAC track has no AudioSpecificConfig".into()))?;
            let rate = audio_params.sample_rate.unwrap_or(SAMPLE_RATE);
            let channels = audio_params
                .channels
                .as_ref()
                .map(|channels| channels.count())
                .unwrap_or(2)
                .max(1);

            Decoder::Aac(Box::new(AacDecoder::new(asc, rate, channels)?))
        } else if audio_params.codec == CODEC_ID_OPUS {
            let channels = audio_params
                .channels
                .as_ref()
                .map(|channels| channels.count())
                .unwrap_or(2)
                .max(1);

            Decoder::Opus {
                decoder: Box::new(new_opus_decoder(channels)?),
                channels,
            }
        } else {
            Decoder::Symphonia(
                symphonia::default::get_codecs()
                    .make_audio_decoder(audio_params, &AudioDecoderOptions::default())
                    .map_err(|error| Error::Audio(format!("decoder: {error}")))?,
            )
        };

        let track_id = track.id;

        Ok(Self::Symphonia {
            format,
            decoder,
            track_id,
            resampler: None,
        })
    }

    fn next_audio(&mut self) -> Result<Option<DecodedAudio>> {
        match self {
            Self::Symphonia {
                format,
                decoder,
                track_id,
                resampler,
            } => loop {
                let Some(packet) = format
                    .next_packet()
                    .map_err(|error| Error::Audio(format!("packet: {error}")))?
                else {
                    return Ok(None);
                };

                if packet.track_id != *track_id {
                    continue;
                }

                if let Some(decoded) = decoder.decode(&packet)? {
                    return Ok(Some(resample_decoded(decoded, resampler)));
                }
            },
            Self::Dsf(reader, resampler) => {
                let rate = reader.output_rate();
                let channels = reader.channels();

                Ok(reader.next_pcm()?.map(|samples| {
                    resample_decoded(
                        DecodedAudio {
                            samples,
                            rate,
                            channels,
                            mono: channels == 1,
                        },
                        resampler,
                    )
                }))
            }
        }
    }

    fn finish_audio(&mut self) -> Vec<f32> {
        match self {
            Self::Symphonia { resampler, .. } | Self::Dsf(_, resampler) => resampler
                .take()
                .map(|mut resampler| resampler.finish())
                .unwrap_or_default(),
        }
    }

    fn seek(&mut self, position_ms: u64) -> Result<()> {
        match self {
            Self::Symphonia {
                format,
                decoder,
                track_id,
                resampler,
            } => {
                format
                    .seek(
                        SeekMode::Accurate,
                        SeekTo::Time {
                            time: Time::from_millis(position_ms as i64),
                            track_id: Some(*track_id),
                        },
                    )
                    .map_err(|error| Error::Audio(format!("seek: {error}")))?;

                *resampler = None;
                decoder.reset()
            }
            Self::Dsf(reader, resampler) => {
                reader.seek(position_ms)?;
                *resampler = None;
                Ok(())
            }
        }
    }
}

pub fn analyze_loudness(path: &Path) -> Result<(f32, f32)> {
    analyze_loudness_blocks(path).map(|analysis| (analysis.lufs, analysis.peak))
}

pub fn analyze_loudness_blocks(path: &Path) -> Result<LoudnessAnalysis> {
    let mut reader = Reader::open(path)?;
    let mut analyzer = EbuR128::new();
    let mut mono = false;

    while let Some(decoded) = reader.next_audio()? {
        mono = decoded.mono;
        if mono {
            analyzer.add_mono_interleaved(&decoded.samples);
        } else {
            analyzer.add_interleaved(&decoded.samples);
        }
    }

    let tail = reader.finish_audio();
    if !tail.is_empty() {
        if mono {
            analyzer.add_mono_interleaved(&tail);
        } else {
            analyzer.add_interleaved(&tail);
        }
    }

    analyzer
        .finish_with_blocks()
        .ok_or_else(|| Error::Audio("track too short for EBU R128".into()))
}

impl Decoder {
    fn decode(&mut self, packet: &Packet) -> Result<Option<DecodedAudio>> {
        match self {
            Self::Symphonia(decoder) => {
                let audio = match decoder.decode(packet) {
                    Ok(audio) => audio,
                    Err(SymphoniaError::DecodeError(_)) | Err(SymphoniaError::IoError(_)) => {
                        return Ok(None);
                    }
                    Err(SymphoniaError::ResetRequired) => {
                        decoder.reset();
                        return Ok(None);
                    }
                    Err(error) => return Err(Error::Audio(error.to_string())),
                };

                let spec = audio.spec();
                let rate = spec.rate();
                let channels = spec.channels().count();
                let mut samples = vec![0.0f32; audio.samples_interleaved()];
                audio.copy_to_slice_interleaved(&mut samples);

                Ok(Some(DecodedAudio {
                    samples,
                    rate,
                    channels,
                    mono: channels == 1,
                }))
            }
            Self::Aac(decoder) => {
                let Some(decoded) = decoder.decode(
                    packet.data.as_ref(),
                    packet.trim_start.get() as usize,
                    packet.trim_end.get() as usize,
                )?
                else {
                    return Ok(None);
                };

                Ok(Some(DecodedAudio {
                    samples: decoded.samples,
                    rate: decoded.rate,
                    channels: decoded.channels,
                    mono: decoded.channels == 1,
                }))
            }
            Self::Opus { decoder, channels } => {
                const MAX_FRAMES: usize = 5760;
                let mut samples = vec![0.0f32; MAX_FRAMES * *channels];

                let frames = decoder
                    .decode(packet.data.as_ref(), MAX_FRAMES, &mut samples)
                    .map_err(|error| Error::Audio(format!("opus: {error}")))?;

                let start = (packet.trim_start.get() as usize).min(frames);
                let end = (packet.trim_end.get() as usize).min(frames.saturating_sub(start));
                let valid = frames - start - end;
                let begin = start * *channels;
                let end = begin + valid * *channels;

                Ok(Some(DecodedAudio {
                    samples: samples[begin..end].to_vec(),
                    rate: SAMPLE_RATE,
                    channels: *channels,
                    mono: *channels == 1,
                }))
            }
        }
    }

    fn reset(&mut self) -> Result<()> {
        match self {
            Self::Symphonia(decoder) => {
                decoder.reset();
                Ok(())
            }
            Self::Aac(decoder) => decoder.reset(),
            Self::Opus { decoder, channels } => {
                **decoder = new_opus_decoder(*channels)?;
                Ok(())
            }
        }
    }
}

fn new_opus_decoder(channels: usize) -> Result<rusty_opus::OpusDecoder> {
    rusty_opus::OpusDecoder::new(SAMPLE_RATE as i32, channels)
        .map_err(|error| Error::Audio(format!("opus decoder: {error}")))
}

fn resample_decoded(
    decoded: DecodedAudio,
    resampler: &mut Option<StreamResampler>,
) -> DecodedAudio {
    let mono = decoded.channels == 1;
    let stereo = to_stereo(&decoded.samples, decoded.channels);

    if decoded.rate == SAMPLE_RATE {
        return DecodedAudio {
            samples: stereo,
            rate: SAMPLE_RATE,
            channels: 2,
            mono,
        };
    }

    if resampler.is_none() {
        *resampler = Some(StreamResampler::new(decoded.rate));
    }

    let samples = resampler
        .as_mut()
        .map(|resampler| resampler.push(&stereo))
        .unwrap_or(stereo);

    DecodedAudio {
        samples,
        rate: SAMPLE_RATE,
        channels: 2,
        mono,
    }
}

fn to_stereo(samples: &[f32], channels: usize) -> Vec<f32> {
    match channels {
        0 => Vec::new(),
        1 => samples
            .iter()
            .flat_map(|&sample| [sample, sample])
            .collect(),
        2 => samples.to_vec(),
        count => samples
            .chunks_exact(count)
            .flat_map(|frame| [frame[0], frame[1]])
            .collect(),
    }
}

struct OutputData {
    consumer: rtrb::Consumer<f32>,
    paused: Arc<AtomicBool>,
    volume: Arc<AtomicU32>,
    position: Arc<AtomicU64>,
    flush_epoch: Arc<AtomicU64>,
    flush_ack: Arc<AtomicU64>,
    seen_epoch: u64,
    eq: EqProcessor,
    eq_control: Arc<EqControl>,
    seen_eq_version: u64,
    crossfeed: Crossfeed,
    crossfeed_mode: Arc<AtomicU8>,
}

struct AudioControl {
    paused: Arc<AtomicBool>,
    volume: Arc<AtomicU32>,
    position: Arc<AtomicU64>,
    flush_epoch: Arc<AtomicU64>,
    flush_ack: Arc<AtomicU64>,
    native_active: Arc<AtomicBool>,
    pcm_connected: Arc<AtomicBool>,
    eq: Arc<EqControl>,
    crossfeed: Arc<AtomicU8>,
}

fn run_audio(consumer: rtrb::Consumer<f32>, control: AudioControl) -> Result<()> {
    let AudioControl {
        paused,
        volume,
        position,
        flush_epoch,
        flush_ack,
        native_active,
        pcm_connected,
        eq,
        crossfeed,
    } = control;

    pw::init();

    let mainloop = pw::main_loop::MainLoopRc::new(None)
        .map_err(|error| Error::Audio(format!("main loop: {error}")))?;
    let context = pw::context::ContextRc::new(&mainloop, None)
        .map_err(|error| Error::Audio(format!("context: {error}")))?;
    let core = context
        .connect_rc(None)
        .map_err(|error| Error::Audio(format!("connect: {error}")))?;

    let stream = pw::stream::StreamRc::new(
        core.clone(),
        "v1vid playback",
        properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_ROLE => "Music",
            *pw::keys::MEDIA_CATEGORY => "Playback",
            *pw::keys::AUDIO_CHANNELS => "2",
            *pw::keys::NODE_ALWAYS_PROCESS => "true",
            *pw::keys::NODE_PAUSE_ON_IDLE => "false",
        },
    )
    .map_err(|error| Error::Audio(format!("stream: {error}")))?;

    let data = OutputData {
        consumer,
        paused,
        volume,
        position,
        flush_epoch,
        flush_ack,
        seen_epoch: 0,
        eq: EqProcessor::default(),
        eq_control: eq,
        seen_eq_version: 0,
        crossfeed: Crossfeed::new(),
        crossfeed_mode: crossfeed,
    };

    let process_native = native_active.clone();
    let pin_cpus = isolated_cpus();
    let pinned = AtomicBool::new(false);
    let _listener = stream
        .add_local_listener_with_user_data(data)
        .process(move |stream, data| {
            if !pinned.swap(true, Ordering::Relaxed) && pin_current_thread(&pin_cpus) {
                tracing::info!("audio thread pinned to CPUs {pin_cpus:?}");
            }

            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };

            let datas = buffer.datas_mut();
            if datas.is_empty() {
                return;
            }

            let output = &mut datas[0];
            let stride = std::mem::size_of::<f32>() * CHANNELS;

            if process_native.load(Ordering::Relaxed) {
                let length = output.data().map(|data| data.len()).unwrap_or(0);
                if let Some(slice) = output.data() {
                    slice.fill(0);
                }
                let chunk = output.chunk_mut();
                *chunk.offset_mut() = 0;
                *chunk.stride_mut() = stride as _;
                *chunk.size_mut() = length as _;
                data.eq.reset();
                data.crossfeed.reset();
                return;
            }

            let epoch = data.flush_epoch.load(Ordering::Acquire);
            if epoch != data.seen_epoch {
                while data.consumer.pop().is_ok() {}
                data.eq.reset();
                data.crossfeed.reset();
                data.seen_epoch = epoch;
                data.flush_ack.store(epoch, Ordering::Release);
            }

            let paused = data.paused.load(Ordering::Relaxed);
            let gain = f32::from_bits(data.volume.load(Ordering::Relaxed));
            let eq_enabled = data.eq_control.enabled();
            let crossfeed_mode =
                CrossfeedMode::from_u8(data.crossfeed_mode.load(Ordering::Relaxed));
            data.crossfeed.set_mode(crossfeed_mode);
            let effects_enabled = eq_enabled || crossfeed_mode != CrossfeedMode::Off;
            data.eq_control
                .apply(&mut data.eq, &mut data.seen_eq_version);

            let mut frames = 0usize;

            if let Some(slice) = output.data() {
                frames = slice.len() / stride;

                for frame in 0..frames {
                    if paused {
                        let offset = frame * stride;
                        slice[offset..offset + stride].fill(0);
                        continue;
                    }

                    let left = data.consumer.pop().unwrap_or(0.0);
                    let right = data.consumer.pop().unwrap_or(0.0);
                    let (left, right) = if eq_enabled {
                        data.eq.process(left, right)
                    } else {
                        (left, right)
                    };
                    let (left, right) = if crossfeed_mode != CrossfeedMode::Off {
                        data.crossfeed.process(left, right)
                    } else {
                        (left, right)
                    };

                    let left = if effects_enabled {
                        soft_limit(left * gain)
                    } else {
                        (left * gain).clamp(-1.0, 1.0)
                    };
                    let right = if effects_enabled {
                        soft_limit(right * gain)
                    } else {
                        (right * gain).clamp(-1.0, 1.0)
                    };

                    let offset = frame * stride;
                    slice[offset..offset + 4].copy_from_slice(&left.to_le_bytes());
                    slice[offset + 4..offset + 8].copy_from_slice(&right.to_le_bytes());
                }
            }

            if !paused {
                data.position.fetch_add(frames as u64, Ordering::Relaxed);
            }

            let chunk = output.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = stride as _;
            *chunk.size_mut() = (stride * frames) as _;
        })
        .register()
        .map_err(|error| Error::Audio(format!("listener: {error}")))?;

    let mut audio_info = spa::param::audio::AudioInfoRaw::new();
    audio_info.set_format(spa::param::audio::AudioFormat::F32LE);
    audio_info.set_rate(SAMPLE_RATE);
    audio_info.set_channels(CHANNELS as u32);

    let mut positions = [0u32; spa::param::audio::MAX_CHANNELS];
    positions[0] = spa::sys::SPA_AUDIO_CHANNEL_FL;
    positions[1] = spa::sys::SPA_AUDIO_CHANNEL_FR;
    audio_info.set_position(positions);

    let values: Vec<u8> = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(spa::pod::Object {
            type_: spa::sys::SPA_TYPE_OBJECT_Format,
            id: spa::sys::SPA_PARAM_EnumFormat,
            properties: audio_info.into(),
        }),
    )
    .map_err(|error| Error::Audio(format!("format: {error:?}")))?
    .0
    .into_inner();

    let flags = pw::stream::StreamFlags::AUTOCONNECT
        | pw::stream::StreamFlags::MAP_BUFFERS
        | pw::stream::StreamFlags::RT_PROCESS;

    let pod = Pod::from_bytes(&values).ok_or_else(|| Error::Audio("invalid format pod".into()))?;
    let mut params = [pod];

    stream
        .connect(spa::utils::Direction::Output, None, flags, &mut params)
        .map_err(|error| Error::Audio(format!("connect stream: {error}")))?;
    pcm_connected.store(true, Ordering::Release);

    let timer_stream = stream.clone();
    let timer_native = native_active.clone();
    let timer_connected = pcm_connected.clone();
    let timer_values = values.clone();
    let timer = mainloop.loop_().add_timer(move |_| {
        let active = timer_native.load(Ordering::Relaxed);
        let connected = timer_connected.load(Ordering::Relaxed);

        if active && connected {
            match timer_stream.disconnect() {
                Ok(()) => {
                    timer_connected.store(false, Ordering::Release);
                    tracing::debug!("PCM stream disconnected for native DSD");
                }
                Err(error) => {
                    tracing::warn!("PCM stream disconnect: {error}");
                }
            }
        } else if !active
            && !connected
            && let Some(pod) = Pod::from_bytes(&timer_values)
        {
            let mut params = [pod];
            if timer_stream
                .connect(spa::utils::Direction::Output, None, flags, &mut params)
                .is_ok()
            {
                timer_connected.store(true, Ordering::Release);
            }
        }
    });

    let timer_result = timer.update_timer(
        Some(Duration::from_millis(20)),
        Some(Duration::from_millis(20)),
    );
    if let Err(error) = timer_result.into_result() {
        return Err(Error::Audio(format!("audio timer: {error}")));
    }

    mainloop.run();
    drop(timer);
    drop(_listener);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(name: &str) -> Track {
        Track {
            path: name.into(),
            title: name.into(),
            ..Default::default()
        }
    }

    #[test]
    fn crossfade_mix_ramps_between_tracks() {
        let outgoing = vec![0.2f32; 200];
        let incoming = vec![0.8f32; 200];
        let mixed = crossfade_mix(&outgoing, &incoming);

        assert_eq!(mixed.len(), 200);
        assert!(mixed[0] >= 0.2 && mixed[0] <= 0.21);
        assert!(mixed[mixed.len() - 1] >= 0.79 && mixed[mixed.len() - 1] <= 0.8);
        assert!(mixed[100] > 0.2 && mixed[100] < 0.8);
    }

    #[test]
    fn crossfade_mix_keeps_remaining_incoming() {
        let outgoing = vec![0.2f32; 100];
        let incoming = vec![0.8f32; 200];
        let mixed = crossfade_mix(&outgoing, &incoming);

        assert_eq!(mixed.len(), 200);
        assert_eq!(&mixed[100..], &incoming[100..]);
    }

    #[test]
    fn queue_advances_and_wraps() {
        let mut queue = QueueState::default();
        queue.set(vec![track("a"), track("b")], 0);

        assert_eq!(queue.next(LoopMode::Off).unwrap().title, "b");
        assert!(queue.next(LoopMode::Off).is_none());

        queue.set(vec![track("a"), track("b")], 1);
        assert_eq!(queue.next(LoopMode::All).unwrap().title, "a");
        assert_eq!(queue.advance_on_eof(LoopMode::One).unwrap().title, "a");
    }

    #[test]
    fn queue_jump_moves_index_and_rejects_out_of_range() {
        let mut queue = QueueState::default();
        queue.set(vec![track("a"), track("b"), track("c")], 0);

        assert_eq!(queue.jump(2).unwrap().title, "c");
        assert_eq!(queue.info(), (3, 2));
        assert!(queue.jump(3).is_none());
        assert_eq!(queue.info(), (3, 2));
    }
}
