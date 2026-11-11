use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};
use pipewire as pw;
use pipewire::properties::properties;
use pipewire::spa;
use rtrb::{Producer, PushError, RingBuffer};
use spa::pod::Pod;
use symphonia::core::codecs::audio::well_known::CODEC_ID_OPUS;
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::packet::Packet;
use symphonia::core::units::Time;

use crate::dsd::DsfReader;
use crate::error::{Error, Result};
use crate::model::{LoopMode, PlaybackStatus, PlayerState, Track};

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: usize = 2;
const RING_SECONDS: usize = 4;
const RING_SAMPLES: usize = SAMPLE_RATE as usize * CHANNELS * RING_SECONDS;
const DEFAULT_VOLUME: f32 = 0.7;

#[derive(Debug)]
pub enum PlayerCommand {
    Load { track: Box<Track> },
    PlayQueue { tracks: Vec<Track>, index: usize },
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
    position_frames: Arc<AtomicU64>,
    pending_track: Arc<Mutex<Option<(Track, u64)>>>,
    pending_start_frames: Arc<AtomicU64>,
    current_start_frames: Arc<AtomicU64>,
    finish_at_frames: Arc<AtomicU64>,
    pending_queue_index: Arc<AtomicUsize>,
    volume: Arc<AtomicU32>,
    loop_mode: Arc<AtomicU8>,
    crossfade_ms: Arc<AtomicU64>,
}

impl Player {
    pub fn new() -> Result<Self> {
        let (producer, consumer) = RingBuffer::<i16>::new(RING_SAMPLES);
        let (tx, rx) = unbounded();

        let state = Arc::new(Mutex::new(PlayerState {
            volume: DEFAULT_VOLUME,
            ..Default::default()
        }));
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

        let shared = Shared {
            state: state.clone(),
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
        };

        let audio_paused = paused.clone();
        let audio_volume = volume.clone();
        let audio_position = position_frames.clone();
        let audio_flush_epoch = flush_epoch.clone();
        let audio_flush_ack = flush_ack.clone();

        std::thread::Builder::new()
            .name("v1vid-audio".into())
            .spawn(move || {
                if let Err(error) = run_audio(
                    consumer,
                    audio_paused,
                    audio_volume,
                    audio_position,
                    audio_flush_epoch,
                    audio_flush_ack,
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
            position_frames,
            pending_track,
            pending_start_frames,
            current_start_frames,
            finish_at_frames,
            pending_queue_index,
            volume,
            loop_mode,
            crossfade_ms,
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
    Done { tail: Vec<i16> },
    NextTrack,
    PreviousTrack,
    Load(Box<Track>),
    PlayQueue { tracks: Vec<Track>, index: usize },
    Stop,
    Shutdown,
}

struct Pending {
    track: Track,
    tail: Vec<i16>,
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

fn run_decoder(rx: Receiver<PlayerCommand>, mut producer: Producer<i16>, shared: Shared) {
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
    tail_hold: Vec<i16>,
    started: bool,
}

fn play_file(
    track: &Track,
    producer: &mut Producer<i16>,
    rx: &Receiver<PlayerCommand>,
    shared: &Shared,
    auto: bool,
    incoming_tail: Vec<i16>,
) -> Result<Flow> {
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
        let (head, remainder) = decode_head(&mut reader, wanted_frames)?;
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

        let stereo = to_stereo(&decoded.samples, decoded.channels);
        let resampled = resample_stereo(&stereo, decoded.rate, SAMPLE_RATE);
        let pcm = to_i16(&resampled);

        if let Some(flow) = process_pcm(&pcm, &mut ctx, producer, &mut reader, rx, shared)? {
            return Ok(flow);
        }
    }
}

fn process_pcm(
    pcm: &[i16],
    ctx: &mut PlaybackContext<'_>,
    producer: &mut Producer<i16>,
    reader: &mut Reader,
    rx: &Receiver<PlayerCommand>,
    shared: &Shared,
) -> Result<Option<Flow>> {
    if pcm.is_empty() {
        return Ok(None);
    }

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
    producer: &mut Producer<i16>,
    pcm: &[i16],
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

fn decode_head(reader: &mut Reader, frames_wanted: usize) -> Result<(Vec<i16>, Vec<i16>)> {
    let mut all = Vec::new();

    while all.len() / 2 < frames_wanted {
        let Some(decoded) = reader.next_audio()? else {
            break;
        };

        let stereo = to_stereo(&decoded.samples, decoded.channels);
        let resampled = resample_stereo(&stereo, decoded.rate, SAMPLE_RATE);
        all.extend_from_slice(&to_i16(&resampled));
    }

    let split = (frames_wanted * 2).min(all.len());
    let remainder = all.split_off(split);
    Ok((all, remainder))
}

fn crossfade_mix(outgoing: &[i16], incoming: &[i16]) -> Vec<i16> {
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
            let a = outgoing[frame * 2 + channel] as f32 * gain_out;
            let b = incoming[frame * 2 + channel] as f32 * gain_in;
            mixed.push((a + b).clamp(-32768.0, 32767.0) as i16);
        }
    }

    if incoming.len() > frames * 2 {
        mixed.extend_from_slice(&incoming[frames * 2..]);
    }

    mixed
}

fn pending_frames(producer: &Producer<i16>) -> u64 {
    let used = RING_SAMPLES.saturating_sub(producer.slots());
    (used / CHANNELS) as u64
}

fn push_blocking(producer: &mut Producer<i16>, pcm: &[i16]) {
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
}

enum Reader {
    Symphonia {
        format: Box<dyn FormatReader>,
        decoder: Decoder,
        track_id: u32,
    },
    Dsf(Box<DsfReader>),
}

enum Decoder {
    Symphonia(Box<dyn AudioDecoder>),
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
            return Ok(Self::Dsf(Box::new(DsfReader::open(path)?)));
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

        let decoder = if audio_params.codec == CODEC_ID_OPUS {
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
        })
    }

    fn next_audio(&mut self) -> Result<Option<DecodedAudio>> {
        match self {
            Self::Symphonia {
                format,
                decoder,
                track_id,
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
                    return Ok(Some(decoded));
                }
            },
            Self::Dsf(reader) => {
                let rate = reader.output_rate();
                let channels = reader.channels();

                Ok(reader.next_pcm()?.map(|samples| DecodedAudio {
                    samples,
                    rate,
                    channels,
                }))
            }
        }
    }

    fn seek(&mut self, position_ms: u64) -> Result<()> {
        match self {
            Self::Symphonia {
                format,
                decoder,
                track_id,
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

                decoder.reset()
            }
            Self::Dsf(reader) => reader.seek(position_ms),
        }
    }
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

fn resample_stereo(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == 0 || to == 0 || from == to || input.is_empty() {
        return input.to_vec();
    }

    let frames = input.len() / 2;
    let mut left = Vec::with_capacity(frames);
    let mut right = Vec::with_capacity(frames);

    for frame in input.as_chunks::<2>().0 {
        left.push(frame[0]);
        right.push(frame[1]);
    }

    let left = resample_mono(&left, from, to);
    let right = resample_mono(&right, from, to);
    let frames = left.len().min(right.len());
    let mut output = Vec::with_capacity(frames * 2);

    for index in 0..frames {
        output.push(left[index]);
        output.push(right[index]);
    }

    output
}

fn resample_mono(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if input.is_empty() {
        return Vec::new();
    }

    let ratio = to as f64 / from as f64;
    let output_len = ((input.len() as f64) * ratio).round().max(1.0) as usize;
    let mut output = Vec::with_capacity(output_len);

    for index in 0..output_len {
        let position = index as f64 / ratio;
        let left = position.floor() as usize;
        let fraction = position - left as f64;
        let a = input.get(left).copied().unwrap_or(0.0);
        let b = input.get(left + 1).copied().unwrap_or(a);
        output.push(a + (b - a) * fraction as f32);
    }

    output
}

fn to_i16(samples: &[f32]) -> Vec<i16> {
    samples
        .iter()
        .map(|&sample| (sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16)
        .collect()
}

struct OutputData {
    consumer: rtrb::Consumer<i16>,
    paused: Arc<AtomicBool>,
    volume: Arc<AtomicU32>,
    position: Arc<AtomicU64>,
    flush_epoch: Arc<AtomicU64>,
    flush_ack: Arc<AtomicU64>,
    seen_epoch: u64,
}

fn run_audio(
    consumer: rtrb::Consumer<i16>,
    paused: Arc<AtomicBool>,
    volume: Arc<AtomicU32>,
    position: Arc<AtomicU64>,
    flush_epoch: Arc<AtomicU64>,
    flush_ack: Arc<AtomicU64>,
) -> Result<()> {
    pw::init();

    let mainloop = pw::main_loop::MainLoopRc::new(None)
        .map_err(|error| Error::Audio(format!("main loop: {error}")))?;
    let context = pw::context::ContextRc::new(&mainloop, None)
        .map_err(|error| Error::Audio(format!("context: {error}")))?;
    let core = context
        .connect_rc(None)
        .map_err(|error| Error::Audio(format!("connect: {error}")))?;

    let stream = pw::stream::StreamBox::new(
        &core,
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
    };

    let _listener = stream
        .add_local_listener_with_user_data(data)
        .process(|stream, data| {
            let epoch = data.flush_epoch.load(Ordering::Acquire);
            if epoch != data.seen_epoch {
                while data.consumer.pop().is_ok() {}
                data.seen_epoch = epoch;
                data.flush_ack.store(epoch, Ordering::Release);
            }

            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };

            let datas = buffer.datas_mut();
            if datas.is_empty() {
                return;
            }

            let output = &mut datas[0];
            let stride = std::mem::size_of::<i16>() * CHANNELS;
            let paused = data.paused.load(Ordering::Relaxed);
            let gain = f32::from_bits(data.volume.load(Ordering::Relaxed));

            let mut frames = 0usize;

            if let Some(slice) = output.data() {
                frames = slice.len() / stride;

                for frame in 0..frames {
                    for channel in 0..CHANNELS {
                        let sample = if paused {
                            0
                        } else {
                            data.consumer.pop().unwrap_or(0)
                        };
                        let value = (sample as f32 * gain).clamp(-32768.0, 32767.0) as i16;
                        let offset = frame * stride + channel * std::mem::size_of::<i16>();
                        slice[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
                    }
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
    audio_info.set_format(spa::param::audio::AudioFormat::S16LE);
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

    let pod = Pod::from_bytes(&values).ok_or_else(|| Error::Audio("invalid format pod".into()))?;
    let mut params = [pod];

    stream
        .connect(
            spa::utils::Direction::Output,
            None,
            pw::stream::StreamFlags::AUTOCONNECT
                | pw::stream::StreamFlags::MAP_BUFFERS
                | pw::stream::StreamFlags::RT_PROCESS,
            &mut params,
        )
        .map_err(|error| Error::Audio(format!("connect stream: {error}")))?;

    mainloop.run();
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
        let outgoing = vec![1000i16; 200];
        let incoming = vec![2000i16; 200];
        let mixed = crossfade_mix(&outgoing, &incoming);

        assert_eq!(mixed.len(), 200);
        assert!(mixed[0] >= 1000 && mixed[0] <= 1030);
        assert!(mixed[mixed.len() - 1] >= 1980 && mixed[mixed.len() - 1] <= 2000);
        assert!(mixed[100] > 1000 && mixed[100] < 2000);
    }

    #[test]
    fn crossfade_mix_keeps_remaining_incoming() {
        let outgoing = vec![1000i16; 100];
        let incoming = vec![2000i16; 200];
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
}
